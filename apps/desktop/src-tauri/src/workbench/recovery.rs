//! 单次授权的有条件启动。保留预演，审批后再次核对现场。任何身份或权限不确定性都禁止补偿。
use super::{probes::Mark, topology::Check};
use crate::health::Source;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};

const VALID_FOR: Duration = Duration::from_secs(300);
const MAX_PENDING: usize = 32;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Copy)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Phase {
    AwaitingApproval,
    Rejected,
    Expired,
    Cancelled,
    Starting,
    Verifying,
    Recovered,
    RollingBack,
    RolledBack,
    ManualCheck,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Milestone {
    pub at: u64,
    pub phase: Phase,
    pub check: Option<Check>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Receipt {
    pub id: String,
    pub request_id: String,
    pub server_id: String,
    pub service_id: String,
    pub at: u64,
    pub phase: Phase,
    pub timeline: Vec<Milestone>,
}

struct Ticket {
    server_id: String,
    service_id: String,
    source: Source,
    revision: String,
    topology: i64,
    binding: String,
    before: Mark,
    created: Instant,
}

#[derive(Default)]
pub(super) struct Plans(Mutex<HashMap<String, Ticket>>);
impl Plans {
    pub(super) fn clear(&self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
    fn discard(&self, id: &str, source: Source) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|_, t| t.service_id != id || t.source != source);
    }
    fn put(&self, ticket: Ticket) -> Result<String, String> {
        let mut plans = self.0.lock().map_err(|_| "无法暂存预演")?;
        plans.retain(|_, p| {
            p.created.elapsed() < VALID_FOR
                && (p.service_id != ticket.service_id || p.source != ticket.source)
        });
        if plans.len() >= MAX_PENDING {
            return Err("未过期预演过多，请稍后重试".into());
        }
        let id = uuid::Uuid::new_v4().to_string();
        plans.insert(id.clone(), ticket);
        Ok(id)
    }
    fn take(&self, id: &str, owner: &str, service: &str, source: Source) -> Result<Ticket, String> {
        let mut plans = self.0.lock().map_err(|_| "无法读取预演")?;
        let msg = "预演已过期、已使用或与此次请求不匹配，请重新预演";
        let p = plans.get(id).ok_or(msg)?;
        if p.source != source || p.server_id != owner || p.service_id != service {
            return Err(msg.into());
        }
        let plan = plans.remove(id).ok_or(msg)?;
        if plan.created.elapsed() >= VALID_FOR {
            return Err(msg.into());
        }
        Ok(plan)
    }
}

use super::{
    access::{actor, topology, Scope},
    probes::{self, Snapshot},
    runtime::{signal, Job, Kind},
    topology::{Definition, Graph, Service, UnitState},
};
use crate::{
    approvals::ApprovalPreview,
    ipc, ops, review,
    state::AppState,
    store::ServerRow,
    tool_error::{ToolError, ToolResult},
};
use shared::action;
use std::sync::atomic::Ordering;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Preview {
    pub server_id: String,
    pub service_id: String,
    pub plan_id: Option<String>,
    pub expires_at: Option<u64>,
    pub before: Check,
    pub blockers: Vec<String>,
    pub steps: Vec<String>,
    pub affected: usize,
    pub impact: String,
}

fn inactive(snapshot: &Snapshot) -> Option<&Mark> {
    snapshot.mark.as_ref().filter(|m| {
        m.boot != 0
            && m.pid == 0
            && !m.running
            && snapshot.check.unit == Some(UnitState::Inactive)
            && snapshot.check.listening == Some(false)
    })
}

fn started<'a>(before: &Mark, current: &'a Snapshot) -> Option<&'a Mark> {
    current.mark.as_ref().filter(|m| {
        m.boot == before.boot
            && m.changed > before.changed
            && m.running
            && m.pid != 0
            && m.restarts == before.restarts
            && current.check.unit == Some(UnitState::Active)
    })
}

/// systemd 回收 inactive 单元后重新加载，时间戳可能归零。只在停止指令已确认成功、
/// 同一次开机且连续两次读到停止和端口空闲时接受该特例。
fn reverted(instance: &Mark, now: &Snapshot) -> bool {
    inactive(now).is_some_and(|m| {
        m.boot == instance.boot && (m.changed == 0 || m.changed > instance.changed)
    })
}

fn steps(config: &Definition) -> Vec<String> {
    vec![
        "人工审批通过后再次检查资产、策略、单元和空闲端口。".into(),
        format!(
            "仅当单元仍处于停止状态时启动 {}，不更改开机启动设置。",
            config.unit
        ),
        format!(
            "连续两次核对进程身份，并确认 TCP {} 由该主进程监听。",
            config.port.unwrap_or_default()
        ),
        "若同一实例持续未监听验证端口，按本次授权停止该实例，并再次确认单元和端口状态。".into(),
        "如发现重启、所有者不明、权限变化或失联，立即停止并转人工核查。".into(),
    ]
}

fn policy(state: &AppState, service: &Service, mark: &Mark) -> Result<(), String> {
    for stop in [false, true] {
        let operation = probes::operation(service.config(), stop)?;
        let script = probes::mutation(service.config(), mark, stop)?;
        state
            .guard
            .check_workbench(&state.store, service.owner(), &script, Some(&operation))?;
    }
    Ok(())
}

fn blocked(
    state: &AppState,
    service: &Service,
    nodes: &[Service],
    snapshot: &Snapshot,
) -> Vec<String> {
    let config = service.config();
    let mut reasons = Vec::new();
    let mut add = |msg: &str| reasons.push(msg.to_owned());
    if !config.allow_recovery {
        add("此服务只允许观测。需由管理员登记启动许可和验证端口。");
    }
    if snapshot.check.unit != Some(UnitState::Inactive) {
        add("仅支持已停止的独立业务服务。运行中、启动失败、缺失或正在切换的单元需要人工核查。");
    }
    if snapshot.check.listening != Some(false) {
        add("验证端口并非明确空闲，不能启动。");
    }
    if snapshot.mark.is_none() {
        add("无法确认单元身份、依赖关系或可回退性。");
    }
    if snapshot.mark.is_some()
        && snapshot.check.unit == Some(UnitState::Inactive)
        && snapshot.check.listening == Some(false)
        && inactive(snapshot).is_none()
    {
        add("未取得一致的停止状态。");
    }
    let relation = Graph::new(nodes).relation(service, shared::unix_ms());
    if relation.uncertain || !relation.upstream_alerts.is_empty() {
        add("存在异常、缺测或超过 15 分钟未核查的上游依赖，请先复核依赖。");
    }
    if let Some(mark) = inactive(snapshot).filter(|_| config.allow_recovery) {
        if policy(state, service, mark).is_err() {
            add("当前只读、白名单或拦截规则不允许成对执行启动与回退。");
        }
    }
    reasons
}

fn find<'a>(nodes: &'a [Service], server: &str, id: &str) -> Result<&'a Service, String> {
    nodes
        .iter()
        .find(|s| s.owner() == server && s.id() == id)
        .ok_or_else(|| "未找到该主机上已授权的服务".into())
}

pub(super) async fn preview(
    state: &AppState,
    row: ServerRow,
    service_id: String,
    source: Source,
) -> ToolResult<Preview> {
    let job = Job::start(state, std::slice::from_ref(&row), Kind::Preview)?;
    state.workbench.plans.discard(&service_id, source);
    let result=job.run(source,review::with_display_scope(state,async{
        let (version,nodes)=topology(state)?;
        let node=find(&nodes,&row.id,&service_id)?;
        let scope=Scope{source,version,duty:None};
        job.stage("只读预演，核对单元状态和端口占用");
        let (snapshot,_)=scope.observe(state,&row,&node.binding).await?;
        scope.verify(state,&row)?;
        let blockers=blocked(state,node,&nodes,&snapshot);
        let affected=Graph::new(&nodes).relation(node,shared::unix_ms()).affected.len();
        let mut plan_id=None;
        let mut expires_at=None;
        if blockers.is_empty(){
            let mark=inactive(&snapshot).ok_or("未取得停止状态")?.clone();
            let ticket=Ticket{server_id:row.id.clone(),service_id:service_id.clone(),source,revision:ops::asset_revision(&row),
                topology:version,binding:node.binding.revision.clone(),before:mark,created:Instant::now()};
            expires_at=Some(shared::unix_ms()+VALID_FOR.as_millis() as u64);
            plan_id=Some(state.workbench.plans.put(ticket)?);
        }
        let steps=if node.config().allow_recovery { steps(node.config()) }else{vec![]};
        scope.verify(state,&row)?;
        Ok(Preview{server_id:row.id.clone(),service_id,plan_id,expires_at,before:snapshot.check,blockers,steps,affected,
            impact:"启动可能引发流量接入或应用自身的数据写入。回退仅恢复进程停止状态，无法撤销应用副作用。".into()})
    })).await;
    ops::audit(
        state,
        actor(source),
        Some(&row.id),
        action::RECOVERY_PLAN,
        "只读预演服务启动与条件回退",
        match &result {
            Ok(p) if p.plan_id.is_some() => "ok",
            Ok(_) => "blocked",
            Err(_) => "failed",
        },
    );
    result
}

enum Dispatch {
    Applied,
    NotSent,
    Uncertain,
}

struct Recovery<'a> {
    state: &'a AppState,
    row: &'a ServerRow,
    service: &'a Service,
    ticket: &'a Ticket,
    scope: Scope,
    job: &'a Job<'a>,
    receipt: Receipt,
}

impl Recovery<'_> {
    fn stamp(&mut self, phase: Phase, check: Option<Check>) -> ToolResult<()> {
        self.receipt.phase = phase;
        self.receipt.timeline.push(Milestone {
            at: shared::unix_ms(),
            phase,
            check,
        });
        self.state.store.save_receipt(
            &self.ticket.revision,
            &self.ticket.binding,
            &self.receipt,
        )?;
        signal(self.state);
        Ok(())
    }

    fn verify(&self) -> ToolResult<()> {
        self.scope.verify(self.state, self.row)?;
        if self.ticket.revision != ops::asset_revision(self.row)
            || self.ticket.binding != self.service.binding.revision
            || self.ticket.topology != self.scope.version
            || self.ticket.source != self.scope.source
        {
            return Err(ToolError::rejected("资产、授权或配置与预演不一致"));
        }
        policy(self.state, self.service, &self.ticket.before).map_err(ToolError::rejected)?;
        Ok(())
    }

    async fn read(&self) -> ToolResult<Snapshot> {
        self.verify()?;
        self.scope
            .peek(self.state, self.row, &self.service.binding)
            .await
    }

    fn publish(&self, snapshot: &Snapshot) -> ToolResult<()> {
        self.scope
            .publish(self.state, self.row, &self.service.binding, snapshot)?;
        Ok(())
    }

    async fn precheck(&self) -> ToolResult<Snapshot> {
        if self.ticket.created.elapsed() >= VALID_FOR {
            return Err(ToolError::rejected("预演已过期"));
        }
        let current = self.read().await?;
        self.publish(&current)?;
        let (_, nodes) = topology(self.state)?;
        let node = find(&nodes, &self.row.id, self.service.id())?;
        if inactive(&current) != Some(&self.ticket.before)
            || !blocked(self.state, node, &nodes, &current).is_empty()
        {
            return Err(ToolError::rejected("服务、端口或依赖已变化，需重新预演"));
        }
        self.verify()?;
        Ok(current)
    }

    async fn approve(&self) -> ToolResult<()> {
        let cfg = ops::load_server_config(self.state, &self.row.id)?;
        if cfg.id != self.row.id || cfg.revision != self.ticket.revision {
            return Err(ToolError::rejected("资产与预演不符"));
        }
        let c = self.service.config();
        let unit = &c.unit;
        let port = c.port.ok_or("缺少端口")?;
        let details=format!("启动一次并进行条件回退\n+ systemctl start --no-ask-password --job-mode=fail -- {unit}\n\
            仅在本次实例持续未监听 TCP {port} 时\n- systemctl stop --no-ask-password --job-mode=fail -- {unit}\n\
            成功标准为同一主进程连续两次监听。停止无法撤销应用自身的数据写入，身份不明将保留现场。");
        let safe = review::display_text(self.state, &details);
        if safe != details {
            return Err(ToolError::rejected("无法完整展示变更，请检查脱敏规则"));
        }
        let preview = ApprovalPreview {
            targets: vec![cfg.name.clone()],
            changes: Some(safe),
            truncated: false,
        };
        let summary = format!("启动 {unit}，若同一实例持续未监听 TCP {port} 则停止回退");
        self.job.stage("等待在审批中心确认启动与条件回退");
        ops::request_approval(self.state, &cfg, &summary, "service_recovery", preview).await
    }

    async fn dispatch(&self, mark: &Mark, stop: bool) -> Dispatch {
        let state = self.state;
        let action = if stop {
            action::RECOVERY_ROLLBACK
        } else {
            action::RECOVERY_APPLY
        };
        let label = if stop {
            "对本次实例执行条件回退"
        } else {
            "执行已审批的单次启动"
        };
        let run = async {
            self.verify()?;
            let c = self.service.config();
            let script = probes::mutation(c, mark, stop)?;
            let operation = probes::operation(c, stop)?;
            let mut params = self
                .scope
                .params(state, self.row, &script, Some(&operation))?;
            let previous = params.check.take().ok_or("未建立权限检查")?;
            let created = self.ticket.created;
            params.check = Some(std::sync::Arc::new(move || {
                previous()?;
                if !stop && created.elapsed() >= VALID_FOR {
                    return Err(ToolError::rejected("预演已失效"));
                }
                Ok(())
            }));
            let failures = state.audit_failures.load(Ordering::Acquire);
            ops::audit(
                state,
                actor(self.scope.source),
                Some(&self.row.id),
                action,
                label,
                "dispatching",
            );
            if failures != state.audit_failures.load(Ordering::Acquire) {
                return Err(ToolError::from("审计写入失败"));
            }
            let cmd = state.ssh.exec(
                &state.store,
                &self.row.id,
                &params,
                &script,
                Duration::from_secs(18),
            );
            let result = match tokio::time::timeout(Duration::from_secs(24), cmd).await {
                Ok(Ok(r))
                    if !r.timed_out
                        && !r.truncated
                        && r.exit_code == Some(0)
                        && review::display_text(state, &r.stdout).trim() == "SD-APPLIED" =>
                {
                    Dispatch::Applied
                }
                Ok(Ok(r)) if !r.timed_out && r.exit_code == Some(70) => Dispatch::NotSent,
                Ok(Err(_)) => Dispatch::NotSent,
                _ => Dispatch::Uncertain,
            };
            Ok(result)
        }
        .await
        .unwrap_or(Dispatch::NotSent);
        ops::audit(
            state,
            actor(self.scope.source),
            Some(&self.row.id),
            action,
            label,
            match run {
                Dispatch::NotSent => "not_dispatched",
                Dispatch::Uncertain => "unknown",
                Dispatch::Applied => "ok",
            },
        );
        run
    }

    async fn execute(&mut self) -> ToolResult<Phase> {
        let snapshot = self.precheck().await?;
        self.stamp(Phase::AwaitingApproval, Some(snapshot.check))?;
        let failures = self.state.audit_failures.load(Ordering::Acquire);
        match self.approve().await {
            Err(ToolError::Rejected(_)) => return Ok(Phase::Rejected),
            Err(_) => return Ok(Phase::Expired),
            Ok(()) => {}
        }
        if failures != self.state.audit_failures.load(Ordering::Acquire) {
            return Ok(Phase::Cancelled);
        }
        self.job.stage("重新核对预演快照和依赖");
        if self.ticket.created.elapsed() >= VALID_FOR {
            return Ok(Phase::Expired);
        }
        let Ok(fresh) = self.precheck().await else {
            return Ok(Phase::Cancelled);
        };
        if ipc::remaining_budget().is_some_and(|budget| budget < Duration::from_secs(155)) {
            return Ok(Phase::Cancelled);
        }
        self.stamp(Phase::Starting, Some(fresh.check))?;
        self.job.stage("已批准，正在启动登记的服务");
        match self.dispatch(&self.ticket.before, false).await {
            Dispatch::NotSent => return Ok(Phase::Cancelled),
            Dispatch::Uncertain => return Ok(Phase::ManualCheck),
            Dispatch::Applied => {}
        }
        self.job.stage("复核实例身份和端口归属");
        let mut owned = None;
        let mut consecutive = 0;
        let mut seen_listener = false;
        for wait in [1, 2, 3, 4, 5] {
            tokio::time::sleep(Duration::from_secs(wait)).await;
            let current = self.read().await?;
            self.stamp(Phase::Verifying, Some(current.check.clone()))?;
            let Some(instance) = started(&self.ticket.before, &current) else {
                return Ok(Phase::ManualCheck);
            };
            if owned.get_or_insert_with(|| instance.clone()) != instance {
                return Ok(Phase::ManualCheck);
            }
            match current.check.listening {
                Some(true) if current.owns_listener => {
                    consecutive += 1;
                    seen_listener = true;
                    if consecutive == 2 {
                        self.publish(&current)?;
                        return Ok(Phase::Recovered);
                    }
                }
                Some(false) if !seen_listener => {
                    consecutive = 0;
                }
                _ => return Ok(Phase::ManualCheck),
            }
        }
        let Some(mark) = owned.filter(|_| !seen_listener) else {
            return Ok(Phase::ManualCheck);
        };
        self.stamp(Phase::RollingBack, None)?;
        self.job.stage("验证端口持续未监听，正在按授权回退");
        if !matches!(self.dispatch(&mark, true).await, Dispatch::Applied) {
            return Ok(Phase::ManualCheck);
        }
        for i in 0..2 {
            if i == 1 {
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            let snapshot = self.read().await?;
            let stopped = reverted(&mark, &snapshot);
            if stopped && i == 1 {
                self.publish(&snapshot)?;
            }
            self.stamp(Phase::RollingBack, Some(snapshot.check))?;
            if !stopped {
                return Ok(Phase::ManualCheck);
            }
        }
        Ok(Phase::RolledBack)
    }
}

pub(super) async fn apply(
    state: &AppState,
    row: ServerRow,
    service_id: String,
    plan_id: String,
    source: Source,
) -> ToolResult<Receipt> {
    let job = Job::start(state, std::slice::from_ref(&row), Kind::Repair)?;
    let result = job
        .run(
            source,
            review::with_display_scope(state, async {
                let ticket = state
                    .workbench
                    .plans
                    .take(&plan_id, &row.id, &service_id, source)
                    .map_err(ToolError::rejected)?;
                let (version, nodes) = topology(state)?;
                let node = find(&nodes, &row.id, &service_id)?;
                let receipt = Receipt {
                    id: uuid::Uuid::new_v4().to_string(),
                    request_id: ipc::request_id().ok_or("缺少请求编号")?,
                    server_id: row.id.clone(),
                    service_id,
                    at: shared::unix_ms(),
                    phase: Phase::AwaitingApproval,
                    timeline: vec![],
                };
                let mut r = Recovery {
                    state,
                    row: &row,
                    service: node,
                    ticket: &ticket,
                    job: &job,
                    scope: Scope {
                        source,
                        version,
                        duty: None,
                    },
                    receipt,
                };
                let phase = match r.execute().await {
                    Ok(phase) => phase,
                    Err(e) if r.receipt.timeline.is_empty() => return Err(e),
                    Err(_) if r.receipt.phase == Phase::AwaitingApproval => Phase::Cancelled,
                    Err(_) => Phase::ManualCheck,
                };
                if phase == Phase::ManualCheck {
                    let _ = r.publish(&Snapshot::unknown(shared::unix_ms()));
                }
                if r.stamp(phase, None).is_err() {
                    return Err(ToolError::from(
                        "修复结果未能完整保存，禁止直接重试，请手工核实服务状态和审计",
                    ));
                }
                r.scope.verify(state, &row)?;
                Ok(r.receipt)
            }),
        )
        .await;
    let outcome = match &result {
        Ok(r) => r.phase.status(),
        Err(ToolError::Rejected(_)) => "rejected",
        Err(_) => "unknown",
    };
    ops::audit(
        state,
        actor(source),
        Some(&row.id),
        action::RECOVERY_VERIFY,
        "核对修复结果",
        outcome,
    );
    result
}

impl Phase {
    pub(crate) fn status(self) -> &'static str {
        match self {
            Phase::Recovered => "success",
            Phase::Rejected => "rejected",
            Phase::Expired | Phase::Cancelled => "not_dispatched",
            Phase::RolledBack => "failed",
            _ => "unknown",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        guard::{GuardRuleScope, GuardRules},
        health::tests::fixture,
        workbench::topology::Availability,
    };

    fn mark() -> Mark {
        Mark {
            boot: 14,
            pid: 0,
            changed: 0,
            restarts: 0,
            running: false,
        }
    }

    #[test]
    fn preflight_is_bound_to_the_caller_service_and_one_use() {
        let cache = Plans::default();
        let ticket = || Ticket {
            source: Source::Manual,
            server_id: "a".into(),
            service_id: "s".into(),
            revision: "rev".into(),
            topology: 2,
            binding: "service-rev".into(),
            before: mark(),
            created: Instant::now(),
        };
        let first = cache.put(ticket()).unwrap();
        assert!(cache.take(&first, "a", "s", Source::Mcp).is_err());
        assert!(cache.take(&first, "b", "s", Source::Manual).is_err());
        assert!(cache.take(&first, "a", "p", Source::Manual).is_err());
        let second = cache.put(ticket()).unwrap();
        assert!(cache.take(&first, "a", "s", Source::Manual).is_err());
        assert!(cache.take(&second, "a", "s", Source::Manual).is_ok());
        assert!(cache.take(&second, "a", "s", Source::Manual).is_err());
        let mut expired = ticket();
        expired.created -= VALID_FOR;
        let id = cache.put(expired).unwrap();
        assert!(cache.take(&id, "a", "s", Source::Manual).is_err());
    }

    #[test]
    fn stopped_units_may_be_garbage_collected_but_port_drift_and_reboots_require_review() {
        let mut now = Snapshot::unknown(1);
        now.mark = Some(mark());
        now.check.unit = Some(UnitState::Inactive);
        now.check.listening = Some(false);
        now.check.state = Availability::Stopped;
        let instance = Mark {
            pid: 200,
            changed: 48,
            running: true,
            ..mark()
        };
        assert!(reverted(&instance, &now));
        now.check.listening = None;
        assert!(!reverted(&instance, &now));
        now.check.listening = Some(true);
        assert!(!reverted(&instance, &now));
        now.check.listening = Some(false);
        for (boot, changed, expected) in [
            (14, 12, false),
            (14, 48, false),
            (14, 49, true),
            (15, 0, false),
            (15, 52, false),
        ] {
            now.mark = Some(Mark {
                boot,
                changed,
                ..mark()
            });
            assert_eq!(reverted(&instance, &now), expected);
        }
        now.check.unit = Some(UnitState::Active);
        now.mark = Some(instance.clone());
        assert!(started(&mark(), &now).is_some());
        now.mark = Some(Mark {
            restarts: 1,
            ..instance
        });
        assert!(started(&mark(), &now).is_none());
    }

    #[test]
    fn both_commands_obey_all_guard_layers() {
        let (db, row, g) = fixture();
        g.set_ai_enabled(&db, true).unwrap();
        let mut config = Definition {
            server_id: row.id.clone(),
            label: "网关".into(),
            application: "示例".into(),
            unit: "sd-demo.service".into(),
            port: Some(9001),
            allow_recovery: true,
            requires: vec![],
        };
        for stop in [false, true] {
            let cmd = probes::mutation(&config, &mark(), stop).unwrap();
            let text = probes::operation(&config, stop).unwrap();
            let check = || g.check_workbench(&db, &row.id, &cmd, Some(&text));
            assert!(check().is_ok());
            for rules in [
                GuardRules {
                    readonly: true,
                    ..Default::default()
                },
                GuardRules {
                    whitelist_mode: true,
                    ..Default::default()
                },
                GuardRules {
                    deny: vec![text.clone()],
                    ..Default::default()
                },
                GuardRules {
                    strict_groups: vec!["示例组".into()],
                    ..Default::default()
                },
            ] {
                g.set_rules(&db, rules, GuardRuleScope::All).unwrap();
                assert!(check().is_err());
            }
            g.set_rules(&db, GuardRules::default(), GuardRuleScope::All)
                .unwrap();
        }
        config.allow_recovery = false;
        assert!(probes::mutation(&config, &mark(), false).is_err());
    }
}
