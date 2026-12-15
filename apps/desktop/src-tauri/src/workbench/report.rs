//! 固定的证据规则负责解释数据，模型仅调整可选探针的优先级。
//! 每项判断保留取样窗口、相反证据、人工处置建议与验证条件。
use super::{
    incident::{Incident, Symptom},
    probes::{Numbers, Probe},
    topology::{Availability, Check},
};
use crate::health::{signals, Metrics, Sample, Source};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Focus {
    General,
    Full,
    Cpu,
    Memory,
    Storage,
    Services,
    Verify,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Planner {
    Local,
    Model,
    Fallback,
    Quota,
    ProviderChanged,
    NoData,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Evidence {
    pub probe: Probe,
    pub at: u64,
    pub reason: String,
    pub numbers: Numbers,
    pub finding: String,
    pub noteworthy: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ServiceEvidence {
    pub id: String,
    pub check: Check,
    pub upstream_alerts: u32,
    pub affected: u32,
    pub uncertain: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Playbook {
    pub symptom: Symptom,
    pub incident_id: String,
    pub service_id: Option<String>,
    pub situation: String,
    pub next: String,
    pub verify: String,
    pub fallback: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Report {
    pub server_id: String,
    pub request_id: String,
    pub at: u64,
    pub source: Source,
    pub focus: Focus,
    pub sample_id: i64,
    pub metrics: Metrics,
    pub previous: Option<Metrics>,
    pub previous_at: Option<u64>,
    pub change: String,
    pub issue: Option<String>,
    pub planner: Planner,
    #[serde(default)]
    pub synthesis: Option<Planner>,
    #[serde(default)]
    pub findings: Vec<super::analysis::Finding>,
    pub hypothesis: Option<String>,
    pub verification: Option<String>,
    pub evidence: Vec<Evidence>,
    pub services: Vec<ServiceEvidence>,
    pub response: Vec<Playbook>,
    pub summary: String,
    pub partial: bool,
}

pub(super) fn queue(
    focus: Focus,
    m: &Metrics,
    codes: &[String],
    service_alarm: bool,
) -> VecDeque<(Probe, &'static str)> {
    use Probe::*;
    let mut queue = VecDeque::new();
    let mut include = |step, reason| {
        if !queue.iter().any(|(key, _)| *key == step) {
            queue.push_back((step, reason));
        }
    };
    let requested = match focus {
        Focus::Cpu => Some(Cpu),
        Focus::Memory => Some(Memory),
        Focus::Storage => Some(Storage),
        Focus::Services => Some(Services),
        _ => None,
    };
    if let Some(s) = requested {
        include(s, "按本次排查目标核实");
    }
    if focus == Focus::Full {
        for step in [Cpu, Memory, Storage, Services] {
            include(step, "按多项排查目标逐一核实");
        }
        return queue;
    }
    for code in codes {
        let step = match code.as_str() {
            "cpu" | "load" => Cpu,
            "wait" => Io,
            "memory" | "resident" | "kernel" | "reclaim" => Memory,
            "swap" | "churn" | "paging" => Paging,
            "growth" | "handles" | "files" | "capacity" | "backlog" | "storage" | "allocation"
            | "disk" | "inodes" => Storage,
            "services" | "unit" | "dependency" | "retry" => Services,
            _ => continue,
        };
        include(step, "按模型选出的假设补充证据");
    }
    if service_alarm {
        include(Services, "核对登记服务异常时的系统状态");
    }
    for s in signals(m, None) {
        match s.key.as_str() {
            "load" => {
                include(Cpu, "负载升高，检查运行队列");
                include(Io, "区分计算争用与读写阻塞");
            }
            "memory" => include(Memory, "核实可用内存和内核占用"),
            "swap" => include(Paging, "区分历史占用和正在换页"),
            "disk" | "inodes" => include(Storage, "把空间百分比换算为可用余量"),
            "failed" => include(Services, "核对失败与自动重启状态"),
            _ => {}
        }
    }
    // 指定目标即使没有异常也要做交叉验证。普通复核无需重复采集无关指标。
    match focus {
        Focus::Cpu => include(Io, "核实是否存在读写等待"),
        Focus::Memory => include(Paging, "检查换页与内存回收"),
        Focus::Storage => include(Io, "核实存储等待"),
        Focus::Services => include(Storage, "排除根分区已耗尽"),
        Focus::General => {
            include(Cpu, "检查短时排队是否被均值掩盖");
            include(Memory, "核对实时内存余量");
        }
        Focus::Full | Focus::Verify => {}
    }
    queue
}

impl Evidence {
    pub(super) fn analyze(
        probe: Probe,
        reason: &str,
        numbers: Numbers,
    ) -> (Self, Option<(Probe, &'static str)>) {
        use Probe::*;
        let n = |k: &str| numbers.get(k).copied();
        let positive = |k: &str| n(k).is_some_and(|v| v > 0);
        let mut follow = None;
        let mut hit = true;
        let conclusion = if numbers.is_empty() {
            hit = false;
            "未取得可用数据，不能据此排除问题"
        } else {
            match probe {
                Cpu if n("cpuWait").is_some_and(|v| v >= 1000) => {
                    follow = Some((Io, "处理器等待偏高，排查是否同时存在 I/O 等待"));
                    "近 10 秒有任务等待处理器的时间占比达到 10%，支持计算资源竞争的判断"
                }
                Cpu if n("load5").is_some_and(|v| v >= 100) => {
                    follow = Some((Io, "持续高负载，核对阻塞队列"));
                    "每核五分钟负载达到 1，仍需区分计算需求和等待"
                }
                Cpu => {
                    hit = false;
                    if n("cpuWait").is_some() {
                        "短时处理器等待低于 10%，暂时缺乏持续竞争的证据"
                    } else {
                        "缺少处理器等待指标，仅能核实负载或队列"
                    }
                }
                Io if n("ioWait").is_some_and(|v| v >= 500) || positive("blocked") => {
                    follow = Some((Paging, "出现读写阻塞，核对是否正在换页"));
                    "发现阻塞任务或近 10 秒 I/O 等待占比达到 5%，读写等待可能影响响应"
                }
                Io => {
                    hit = false;
                    if n("ioWait").is_some() {
                        "暂未观察到显著的读写等待"
                    } else {
                        "只观察到瞬时队列，尚不能排除间歇性等待"
                    }
                }
                Memory if n("memWait").is_some_and(|v| v >= 100) => {
                    follow = Some((Paging, "内存分配出现等待，确认是否同时换页"));
                    "近 10 秒内存等待占比达到 1%，支持存在回收压力的判断"
                }
                Memory
                    if n("freeMiB")
                        .zip(n("totalMiB"))
                        .is_some_and(|(a, t)| a * 100 < t * 15) =>
                {
                    follow = Some((Paging, "可用内存低于 15%，核对当前工作集"));
                    if n("slabMiB")
                        .zip(n("totalMiB"))
                        .is_some_and(|(s, t)| s * 10 >= t)
                    {
                        "可用内存低于 15%，不可回收的内核缓存占比至少为 10%"
                    } else {
                        "可用内存低于 15%，单凭占用无法断定出现内存泄漏"
                    }
                }
                Memory => {
                    hit = false;
                    if n("freeMiB").is_some() && n("totalMiB").is_some() {
                        "采样时可用内存尚有 15% 以上"
                    } else {
                        "内存构成数据不足，无法判断余量"
                    }
                }
                Paging if positive("oom_kill") => {
                    follow = Some((Memory, "观察到内存耗尽事件"));
                    "约一秒窗口内系统发生了内存耗尽终止进程事件"
                }
                Paging if positive("pswpin") || positive("pswpout") => {
                    follow = Some((Memory, "换页计数正在增加，查看内存余量"));
                    "约一秒窗口内存在实际换页活动；需要延长观察再判断是否持续"
                }
                Paging => {
                    hit = false;
                    if n("pswpin") == Some(0) && n("pswpout") == Some(0) {
                        "约一秒窗口内没有换页，交换空间占用可能来自历史冷页"
                    } else {
                        "换页样本不齐，无法验证当前是否频繁换页"
                    }
                }
                Storage if n("freeInodes") == Some(0) => "根分区可用文件节点为零，创建文件可能失败",
                Storage if n("spaceMiB").is_some_and(|v| v < 512) => {
                    follow = Some((Services, "根分区余量低于 512 MiB，查看服务失败情况"));
                    "根分区可写余量不足 512 MiB，优先核对写入路径及增长速度"
                }
                Storage => {
                    hit = false;
                    "此处仅核实根分区余量，无法认定具体目录或增长来源"
                }
                Services if positive("restarting") => {
                    follow = Some((Memory, "存在重试，排查资源紧张"));
                    "有服务正在自动重启，需先查退出原因和共同依赖"
                }
                Services if positive("failed") => {
                    follow = Some((Storage, "服务失败，核实是否存在空间不足"));
                    "存在失败的系统服务，尚不能认定与登记的应用相同"
                }
                Services => {
                    hit = false;
                    "本次未观测到失败或自动重启中的系统服务"
                }
            }
        };
        (
            Self {
                probe,
                reason: reason.into(),
                at: shared::unix_ms(),
                numbers,
                finding: conclusion.into(),
                noteworthy: hit,
            },
            follow,
        )
    }

    pub(super) fn complete(&self) -> bool {
        use Probe::*;
        let required: &[&str] = match self.probe {
            Cpu => &["cores", "load5", "cpuWait"],
            Io => &["blocked", "ioWait"],
            Memory => &["totalMiB", "freeMiB", "memWait"],
            Paging => &["pswpin", "pswpout"],
            Storage => &["spaceMiB", "freeInodes"],
            Services => &["failed", "restarting"],
        };
        required.iter().all(|k| self.numbers.contains_key(*k))
    }
}

fn guide(
    symptom: Symptom,
    service: Option<&ServiceEvidence>,
) -> (&'static str, &'static str, &'static str) {
    use Symptom::*;
    match symptom {
        Connection => (
            "在资产页核对主机身份、认证和网络连通性，再发起只读复核。",
            "收到有效的巡检指标并确认目标身份。",
            "保留原有信任记录；身份有变化时先向管理员确认。",
        ),
        Disk | Inodes => (
            "核实增长目录和保留规则，优先扩容或把已备份的冷数据分批迁出。",
            "复核根分区空间与文件节点，两项使用率均低于 80%。",
            "暂停迁移，保留源文件并用备份校验完整性。",
        ),
        Memory | Swap => (
            "结合换页活动和内存构成，分批削减非关键任务并发。",
            "内存回落到 85% 以下，换页不再增加，业务延迟回归基线。",
            "如出现请求积压，恢复原并发配置并评估增加容量。",
        ),
        Load => (
            "先区分计算竞争与读写等待，再限速或错开非关键批处理。",
            "每核一分钟负载低于 1，复查等待时间和业务延迟。",
            "恢复任务原调度，观察队列是否仍在增长。",
        ),
        Failed => (
            "核对失败单元的退出原因、资源限制与对应的最近变更。",
            "失败服务数归零，并验证应用入口。",
            "保留现场；只在确认版本兼容时回退最近一次部署。",
        ),
        Service if service.is_some_and(|s| s.upstream_alerts > 0) => (
            "先核实上游故障，再决定是否处理本服务。",
            "从最上游开始复核，最后确认应用入口。",
            "停止下游变更，保留当前配置。",
        ),
        Service if service.is_some_and(|s| s.check.state == Availability::PortDown) => (
            "进程处于活动状态，核对启动耗时、监听地址与端口配置。",
            "确认登记端口有 TCP 监听，再执行一次业务请求验证。",
            "不要重复启动；如刚修改配置，核实备份再恢复。",
        ),
        Service => (
            "先检查依赖、部署和维护计划。确认确实需要运行时，可为已授权的业务单元生成启动预演。",
            "两次检查均处于运行状态且验证端口已监听，再核对业务响应。",
            "仅对本次启动且身份未变化的实例执行已审批的条件回退。",
        ),
    }
}

impl Report {
    pub(super) fn new(
        id: &str,
        sample: &Sample,
        previous: Option<&Sample>,
        focus: Focus,
        request_id: String,
    ) -> Self {
        Self {
            server_id: id.into(),
            request_id,
            at: sample.at,
            source: sample.source,
            focus,
            sample_id: sample.id,
            metrics: sample.metrics.clone(),
            previous: previous.map(|p| p.metrics.clone()),
            previous_at: previous.map(|p| p.at),
            change: sample.change.into(),
            issue: sample.issue.map(str::to_owned),
            planner: Planner::Local,
            hypothesis: None,
            verification: None,
            evidence: vec![],
            services: vec![],
            response: vec![],
            findings: vec![],
            synthesis: None,
            summary: String::new(),
            partial: sample.issue.is_some(),
        }
    }

    pub(super) fn conclude(&mut self, items: &[Incident]) {
        self.findings = super::analysis::findings(self);
        self.response.clear();
        self.partial |= self.evidence.iter().any(|e| !e.complete())
            || self
                .services
                .iter()
                .any(|s| s.check.state == Availability::Unknown || s.uncertain);
        let mut open: Vec<_> = items.iter().filter(|i| i.is_open()).collect();
        open.sort_by_key(|i| (i.unverified, std::cmp::Reverse(i.severity), i.started_at));
        for i in open {
            let service = self
                .services
                .iter()
                .find(|s| Some(&s.id) == i.service_id.as_ref());
            let missing = i.unverified || (i.symptom == Symptom::Service && service.is_none());
            self.partial |= missing;
            let (next, verify, fallback) = if missing {
                (
                    "先补齐缺失证据，暂不安排变更。",
                    "重新采集同一目标并核实来源。",
                    "保留上次有效状态。",
                )
            } else {
                guide(i.symptom, service)
            };
            let situation = if missing {
                format!("{}仍待核实", i.symptom.title())
            } else if let Some(s) = service.filter(|s| s.upstream_alerts > 0) {
                format!("{}，上游有 {} 项异常", i.symptom.title(), s.upstream_alerts)
            } else {
                i.symptom.title().into()
            };
            self.response.push(Playbook {
                symptom: i.symptom,
                incident_id: i.id.clone(),
                service_id: i.service_id.clone(),
                situation,
                next: next.into(),
                verify: verify.into(),
                fallback: fallback.into(),
            });
        }
        self.summary = if let Some(first) = self.response.first() {
            format!(
                "有 {} 项事件未恢复，优先核对{}",
                self.response.len(),
                first.situation
            )
        } else if let Some(first) = self.findings.first() {
            format!("需进一步核实 · {}", first.title)
        } else if let Some(step) = self.evidence.iter().find(|e| e.noteworthy) {
            format!("{}需要继续观察", step.probe.label())
        } else if self.partial {
            "现有证据不足，建议补采后再判断".into()
        } else if self.change == "recovered" {
            "先前的主机异常已恢复，本次未发现新的告警".into()
        } else {
            "本次检查范围内未发现异常".into()
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn full_check_keeps_all_requested_areas() {
        let q = queue(Focus::Full, &Metrics::default(), &["wait".into()], true);
        assert_eq!(
            q.iter().map(|item| item.0).collect::<Vec<_>>(),
            [Probe::Cpu, Probe::Memory, Probe::Storage, Probe::Services]
        );
    }
    #[test]
    fn model_can_reorder_but_not_invent_a_probe_or_suppress_local_findings() {
        let q = queue(
            Focus::General,
            &Metrics {
                disk: Some(98),
                ..Default::default()
            },
            &["churn".into(), "unexpected".into(), "swap".into()],
            false,
        );
        assert_eq!(q.front().unwrap().0, Probe::Paging);
        assert_eq!(q.iter().filter(|(p, _)| *p == Probe::Paging).count(), 1);
        assert!(q.iter().any(|(p, _)| *p == Probe::Storage));
    }
    #[test]
    fn evidence_changes_the_next_step_and_uncertainty_survives() {
        let (e, follow) = Evidence::analyze(Probe::Io, "", Numbers::from([("blocked".into(), 4)]));
        assert!(e.noteworthy && !e.complete());
        assert_eq!(follow.unwrap().0, Probe::Paging);
        let (e, follow) = Evidence::analyze(Probe::Paging, "", Numbers::new());
        assert!(!e.complete() && !e.noteworthy && follow.is_none());
    }
}
