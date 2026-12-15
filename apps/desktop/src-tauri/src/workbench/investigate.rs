//! 一轮排查始终先取得基线，再检查登记服务，最后按证据动态追加最多四个步骤。
//! 同轮所有主机共用请求号；没有脱离调用期限的 SSH 子任务。
use super::{
    access::{actor, topology, Scope},
    incident::Transition,
    report::{self, Evidence, Focus, Planner, Report, ServiceEvidence},
    runtime::{cancelled, Job, Kind},
    topology::{Graph, Service},
};
use crate::{
    health::{self, ResultRow, Source},
    ipc, ops, review,
    state::AppState,
    store::ServerRow,
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use shared::action;
use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};

const MAX_STEPS: usize = 4;
pub(crate) const MAX_TARGETS: usize = 8;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Batch {
    pub status: &'static str,
    pub reports: Vec<Report>,
    pub skipped: Vec<String>,
}

/// 后台授权绑定具体服务地址、协议与模型。变更提供方后仍可本地排查，不再上传数字指标。
pub(super) fn provider(state: &AppState) -> Option<String> {
    let c = state.reviewer.config();
    if !c.enabled || state.reviewer.load_error().is_some() {
        return None;
    }
    let binding = serde_json::to_vec(&(c.base_url, c.protocol, c.model)).ok()?;
    Some(format!("{:x}", Sha256::digest(binding)))
}

struct Mission<'a> {
    state: &'a AppState,
    job: &'a Job<'a>,
    scope: Scope,
    focus: Focus,
    model: Option<String>,
}

#[derive(Default)]
struct Changes {
    alarm: bool,
    recovered: bool,
    checked: HashSet<String>,
}

impl Mission<'_> {
    fn current(&self, row: &ServerRow, sample_id: i64) -> bool {
        self.scope.verify(self.state, row).is_ok()
            && self
                .state
                .store
                .health_history(&row.id)
                .is_ok_and(|h| h.last().map(|(n, _)| *n) == Some(sample_id))
    }

    async fn plan(&self, row: &ServerRow, report: &mut Report) -> Vec<String> {
        let Some(binding) = &self.model else {
            return vec![];
        };
        if provider(self.state).as_ref() != Some(binding) {
            report.planner = Planner::ProviderChanged;
            return vec![];
        }
        if let Some(duty) = &self.scope.duty {
            if !self
                .state
                .store
                .reserve_diagnosis(duty, &row.id, shared::unix_ms())
                .unwrap_or(false)
            {
                report.planner = Planner::Quota;
                return vec![];
            }
        }
        self.job.stage("由模型选择有指标依据的排查方向");
        let allowed = || {
            self.current(row, report.sample_id) && provider(self.state).as_ref() == Some(binding)
        };
        let call = review::diagnose_health(
            self.state,
            &report.metrics,
            report.previous.as_ref(),
            allowed,
        );
        let advice = tokio::time::timeout(Duration::from_secs(31), call).await;
        let used = matches!(advice, Ok(Ok(_))) && allowed();
        ops::audit(
            self.state,
            actor(self.scope.source),
            Some(&row.id),
            action::HEALTH_DIAGNOSE,
            "仅根据本次和上次数字指标排序排查方向",
            if used { "ok" } else { "fallback" },
        );
        if let Ok(Ok(a)) = advice {
            if used {
                report.planner = Planner::Model;
                report.hypothesis = Some(a.summary);
                report.verification = Some(a.verification);
                return a.order;
            }
        }
        report.planner = Planner::Fallback;
        vec![]
    }

    async fn synthesize(&self, row: &ServerRow, report: &mut Report) {
        use super::analysis::{prioritize, Support};
        if self.scope.source != Source::Manual
            || report.planner != Planner::Model
            || report
                .findings
                .iter()
                .filter(|f| f.support == Support::Observed)
                .count()
                < 2
        {
            return;
        }
        let Some(binding) = self.model.as_ref() else {
            return;
        };
        self.job.stage("对照新增观测，复核排查优先级");
        let allowed = || {
            self.current(row, report.sample_id) && provider(self.state).as_ref() == Some(binding)
        };
        let result = tokio::time::timeout(
            Duration::from_secs(31),
            review::rank_findings(self.state, report, allowed),
        )
        .await;
        let order = result.ok().and_then(Result::ok).filter(|_| allowed());
        ops::audit(
            self.state,
            actor(self.scope.source),
            Some(&row.id),
            action::HEALTH_DIAGNOSE,
            "仅用新增数字指标和异常服务数量复核优先级",
            if order.is_some() { "ok" } else { "fallback" },
        );
        if let Some(codes) = order {
            prioritize(&mut report.findings, &codes);
            report.synthesis = Some(Planner::Model);
        } else {
            report.synthesis = Some(Planner::Fallback);
        }
    }

    async fn services(&self, row: &ServerRow, base: &ResultRow, nodes: &[Service]) -> Changes {
        let mut delta = Changes::default();
        let Some(sample) = &base.sample else {
            return delta;
        };
        let start = std::time::Instant::now();
        for service in nodes.iter().filter(|s| s.owner() == row.id) {
            if self.scope.verify(self.state, row).is_err() {
                break;
            }
            let event = if sample.valid() && start.elapsed() <= Duration::from_secs(30) {
                self.scope
                    .observe(self.state, row, &service.binding)
                    .await
                    .ok()
                    .map(|(_, e)| e)
            } else {
                None
            };
            let change = if let Some(event) = event {
                delta.checked.insert(service.id().to_owned());
                event
            } else {
                let missing = super::probes::Snapshot::unknown(shared::unix_ms());
                self.scope
                    .publish(self.state, row, &service.binding, &missing)
                    .ok()
                    .flatten()
            };
            delta.alarm |= matches!(
                change,
                Some(Transition::Detected | Transition::Escalated | Transition::Missing)
            );
            delta.recovered |=
                matches!(change, Some(Transition::Recovered | Transition::Rechecked));
        }
        delta
    }

    async fn one(
        &self,
        row: &ServerRow,
        base: &ResultRow,
        nodes: &[Service],
        changes: &Changes,
    ) -> Result<Report, String> {
        let state = self.state;
        let sample = base.sample.as_ref().ok_or("采集未完成")?;
        self.scope.verify(state, row)?;
        let history = health::history(state, &row.id)?;
        if history.last().map(|s| s.id) != Some(sample.id) {
            return Err("巡检基线已变化".into());
        }
        let previous = history.iter().find(|s| Some(s.id) == sample.baseline_id);
        let mut report = Report::new(
            &row.id,
            sample,
            previous,
            self.focus,
            ipc::request_id().ok_or("缺少任务编号")?,
        );
        let graph = Graph::new(nodes);
        let now = shared::unix_ms();
        for service in nodes.iter().filter(|s| s.owner() == row.id) {
            let relation = graph.relation(service, now);
            let check = service
                .latest
                .clone()
                .filter(|_| changes.checked.contains(service.id()))
                .unwrap_or_else(|| super::probes::Snapshot::unknown(now).check);
            report.services.push(ServiceEvidence {
                id: service.id().into(),
                check,
                upstream_alerts: relation.upstream_alerts.len() as u32,
                affected: relation.affected.len() as u32,
                uncertain: relation.uncertain,
            });
        }
        let abnormal = report.services.iter().any(|s| s.check.state.abnormal());
        if sample.valid() {
            let choice = if self.scope.source == Source::Watch
                && !((base.notify && sample.change != "recovered") || (changes.alarm && abnormal))
            {
                vec![]
            } else {
                self.plan(row, &mut report).await
            };
            let mut steps = report::queue(self.focus, &sample.metrics, &choice, abnormal);
            let mut checked = HashSet::new();
            let started = std::time::Instant::now();
            while let Some((probe, why)) = steps.pop_front() {
                if checked.len() >= MAX_STEPS || started.elapsed() > Duration::from_secs(30) {
                    break;
                }
                if !checked.insert(probe) {
                    continue;
                }
                self.scope.verify(state, row)?;
                self.job.stage(&format!(
                    "正在核查{} · 第 {} 步",
                    probe.label(),
                    checked.len()
                ));
                let data = self
                    .scope
                    .probe(state, row, probe)
                    .await
                    .unwrap_or_default();
                self.scope.verify(state, row)?;
                let (evidence, extra) = Evidence::analyze(probe, why, data);
                report.evidence.push(evidence);
                if let Some(step) = extra {
                    if self.focus != Focus::Full && !checked.contains(&step.0) {
                        steps.push_front(step);
                    }
                }
            }
        } else {
            report.planner = Planner::NoData;
        }
        self.scope.verify(state, row)?;
        report.conclude(&state.store.incidents(&row.id)?);
        self.synthesize(row, &mut report).await;
        self.scope.verify(state, row)?;
        state.store.save_run(
            &ops::asset_revision(row),
            &report,
            self.scope.version,
            self.scope.duty.as_ref(),
        )?;
        Ok(report)
    }

    async fn execute(
        &self,
        pairs: &[(ServerRow, ResultRow)],
        nodes: Vec<Service>,
    ) -> Result<(Batch, HashMap<String, Changes>), String> {
        let mut changes = HashMap::new();
        let mut reports = vec![];
        let mut skipped = vec![];
        self.job.stage("核对已登记的服务、端口和依赖");
        // 分两阶段检查，避免主机顺序影响对上游故障的解释。
        for group in pairs.chunks(3) {
            let nodes = &nodes;
            let collect = |index: usize| async move {
                let (row, base) = group.get(index)?;
                Some((row.id.clone(), self.services(row, base, nodes).await))
            };
            // 在当前调用内并发，不额外派生任务；状态机放到堆上避免调试构建的栈溢出。
            let (a, b, c) = tokio::join!(
                Box::pin(collect(0)),
                Box::pin(collect(1)),
                Box::pin(collect(2))
            );
            changes.extend([a, b, c].into_iter().flatten());
        }
        let (version, mut latest) = topology(self.state)?;
        if self.scope.version != version {
            return Err("拓扑已更新，请重新排查".into());
        }
        latest.retain(|s| nodes.iter().any(|n| n.id() == s.id()));
        for group in pairs.chunks(3) {
            let check = |index: usize| {
                let latest = &latest;
                let changes = &changes;
                async move {
                    let (row, base) = group.get(index)?;
                    let delta = changes.get(&row.id)?;
                    if self.scope.source == Source::Watch
                        && !(base.notify || delta.alarm || delta.recovered)
                    {
                        return None;
                    }
                    let result = self.one(row, base, latest, delta).await;
                    ops::audit(
                        self.state,
                        actor(self.scope.source),
                        Some(&row.id),
                        action::INVESTIGATE,
                        "按证据分步排查并生成处置和复核建议",
                        match &result {
                            _ if cancelled() => "cancelled",
                            Ok(r) if r.partial => "partial",
                            Ok(_) => "ok",
                            Err(_) => "failed",
                        },
                    );
                    Some((row.id.clone(), result))
                }
            };
            let (a, b, c) =
                tokio::join!(Box::pin(check(0)), Box::pin(check(1)), Box::pin(check(2)));
            for (id, result) in [a, b, c].into_iter().flatten() {
                match result {
                    Ok(r) => reports.push(r),
                    Err(_) => skipped.push(id),
                }
            }
        }
        if cancelled() {
            return Err("排查已停止，完成的报告仍可在工作台查看".into());
        }
        for (row, _) in pairs {
            self.scope.verify(self.state, row)?;
        }
        let status = if reports.is_empty() && !skipped.is_empty() {
            "failed"
        } else if !skipped.is_empty() || reports.iter().any(|r| r.partial) {
            "partial"
        } else {
            "success"
        };
        Ok((
            Batch {
                reports,
                skipped,
                status,
            },
            changes,
        ))
    }
}

pub(super) async fn run(
    state: &AppState,
    rows: Vec<ServerRow>,
    focus: Focus,
    use_model: bool,
    source: Source,
) -> Result<Batch, String> {
    if rows.is_empty() || rows.len() > MAX_TARGETS {
        return Err("一次排查请选择 1 至 8 台主机".into());
    }
    let job = Job::start(state, &rows, Kind::Investigate)?;
    let (version, mut nodes) = topology(state)?;
    // 外部调用只解释明确选中的资产，不展开或统计范围外的依赖。
    if source == Source::Mcp {
        nodes.retain(|s| rows.iter().any(|r| r.id == s.owner()));
    }
    let model = if use_model && source == Source::Manual {
        Some(provider(state).ok_or("请先启用审查模型")?)
    } else {
        None
    };
    let mission = Mission {
        state,
        job: &job,
        focus,
        model,
        scope: Scope {
            source,
            version,
            duty: None,
        },
    };
    job.run(
        source,
        review::with_display_scope(state, async {
            job.stage("采集主机基线并对比上次有效记录");
            let results = health::check(state, rows.clone(), source, None).await?;
            let pairs = rows.into_iter().zip(results).collect::<Vec<_>>();
            let (batch, _) = mission.execute(&pairs, nodes).await?;
            Ok(batch)
        }),
    )
    .await
}

/// 普通值守只做原有巡检。增强值守使用同一批样本，不重新采集，也不代替管理员做任何写入。
pub(crate) async fn watch(
    state: &AppState,
    rows: Vec<ServerRow>,
    results: &[ResultRow],
    ticket: &str,
) -> Result<HashMap<String, bool>, String> {
    let Some(duty) = state.store.duty()?.filter(|d| d.ticket == ticket) else {
        return Ok(HashMap::new());
    };
    let (version, mut nodes) = topology(state)?;
    let job = Job::start(state, &rows, Kind::Watch)?;
    nodes.retain(|s| rows.iter().any(|r| r.id == s.owner()));
    let id = results
        .iter()
        .find_map(|r| r.sample.as_ref()?.request_id.clone());
    let pairs = rows
        .into_iter()
        .zip(results.iter().cloned())
        .collect::<Vec<_>>();
    let mission = Mission {
        state,
        job: &job,
        focus: Focus::General,
        model: duty.provider.clone().filter(|_| duty.model),
        scope: Scope {
            source: Source::Watch,
            version,
            duty: Some(duty),
        },
    };
    let (_, changes) = ipc::with_desktop_task(
        id,
        job.run(
            Source::Watch,
            review::with_display_scope(state, mission.execute(&pairs, nodes)),
        ),
    )
    .await?;
    Ok(changes
        .into_iter()
        .filter_map(|(id, c)| (c.alarm || c.recovered).then_some((id, c.recovered && !c.alarm)))
        .collect())
}
