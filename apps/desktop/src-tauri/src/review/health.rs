//! 用户主动发起的数值研判。模型只在有对应证据的排查方向中排序。
//! 所有展示内容都来自本地，响应正文不进入页面、日志、命令或审批链。
use super::{client, config::Protocol, model, Reviewer, REVIEW_RATE_PER_MIN};
use crate::{
    guard::{AiRate, Guard},
    health::{signals, Metrics},
    state::AppState,
    store::Store,
    vault::Vault,
    workbench::{analysis::Support, report::Report, topology::Availability},
};
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

#[derive(Serialize, Debug)]
pub(crate) struct HealthAdvice {
    /// 仅供本地匹配固定只读步骤，界面和审计均不接收模型原文。
    #[serde(skip)]
    pub(crate) order: Vec<String>,
    pub summary: String,
    pub steps: Vec<String>,
    pub verification: String,
}

struct Check {
    code: &'static str,
    hypothesis: &'static str,
    evidence: String,
    step: &'static str,
    rule_out: &'static str,
}

/// 单项异常可有多个待排除假设。只有各自都有异常证据时才允许模型选择联动假设。
fn candidates(current: &Metrics, previous: Option<&Metrics>) -> Vec<Check> {
    let alerts = signals(current, previous);
    let mut checks = Vec::new();
    if alerts.is_empty() {
        // 无告警只能建议观察，缺测不能视作正常。上次有告警也不能据此宣告恢复。
        for (code, hypothesis, metric, read, step) in [
            (
                "load",
                "计算任务是否在排队",
                "每核一分钟负载",
                (|m: &Metrics| m.load) as fn(&Metrics) -> Option<u32>,
                "在相近业务负荷下复查每核负载，对照运行队列是否同步增长。",
            ),
            (
                "memory",
                "内存余量是否持续收窄",
                "内存使用率",
                |m| m.memory,
                "观察同一业务周期内的可用内存，核实业务高峰过后能否回升。",
            ),
            (
                "disk",
                "根分区空间是否持续减少",
                "根分区使用率",
                |m| m.disk,
                "复查根分区剩余容量，对照日志归档周期判断是短时积累还是连续增长。",
            ),
            (
                "inodes",
                "文件数量是否持续增加",
                "根分区 inode 使用率",
                |m| m.inodes,
                "对照任务高峰结束前后的可用文件节点数量，观察临时文件能否正常释放。",
            ),
            (
                "swap",
                "交换空间占用是否还在增加",
                "交换空间使用率",
                |m| m.swap,
                "核对换入换出速率和可用内存，仅凭交换空间已有占用无法判断性能压力。",
            ),
        ] {
            let Some(value) = read(current) else {
                continue;
            };
            let evidence = match previous.and_then(read) {
                Some(last) => format!("{metric}从 {last}% 到 {value}%"),
                None => format!("{metric}为 {value}%"),
            };
            checks.push(Check {
                code,
                hypothesis,
                evidence,
                step,
                rule_out:
                    "指标稳定或回落时，暂不支持持续恶化。若业务仍有异常，需另查业务延迟和错误率。",
            });
        }
        if current.failed == Some(0) {
            checks.push(Check {
                code: "services", hypothesis: "失败服务是否反复出现",
                evidence: "本次未发现失败的系统服务".into(),
                step: "对照近期服务状态变化和启动时间，核实是否存在短暂失败后自行恢复的情况。",
                rule_out: "连续采样未见失败且没有新增重启时，反复失败的可能性降低。仍需单独确认业务可用性。",
            });
        }
        return checks;
    }

    let mut add = |code, keys: &[&str], hypothesis, step, rule_out| {
        let evidence = keys
            .iter()
            .map(|key| {
                let signal = alerts.iter().find(|s| s.key == *key)?;
                Some(format!("{}（{}）", signal.title, signal.evidence))
            })
            .collect::<Option<Vec<_>>>();
        if let Some(parts) = evidence {
            checks.push(Check {
                code,
                hypothesis,
                evidence: parts.join("，"),
                step,
                rule_out,
            });
        }
    };
    add(
        "cpu",
        &["load"],
        "计算任务是否在争用处理器",
        "对照运行队列、繁忙核心数和处理器空闲比例，区分计算饱和与短暂峰值。",
        "负载仍高但处理器有明显空闲、运行队列短时，优先转查阻塞等待。",
    );
    add(
        "wait",
        &["load"],
        "读写等待是否推高负载",
        "对照不可中断睡眠任务数和设备等待时间，核实负载上升时两者是否同步增加。",
        "若阻塞任务很少且设备延迟稳定，读写等待的解释力较弱，再核对计算任务。",
    );
    add(
        "resident",
        &["memory"],
        "少数进程的常驻内存是否在增长",
        "按常驻内存比较同一批进程的连续快照，核对增长是否集中于同一进程。",
        "若各进程占用稳定，改查内核内存与缓存变化，不能直接判定内存泄漏。",
    );
    add(
        "kernel",
        &["memory"],
        "内核占用是否正在挤压可用内存",
        "将不可回收的内核缓存和页表占用与应用常驻内存分开比较，找出增长更快的一侧。",
        "若内核占用稳定且增长集中在应用侧，先核查常驻内存增长最快的进程。",
    );
    add(
        "swap",
        &["swap"],
        "交换区存留的是否为历史冷页",
        "同时观察一段时间内的换入、换出速率和可用内存，区分冷页存留与活跃交换。",
        "若换入换出持续活跃且内存余量下降，仅用历史冷页不能解释现象。",
    );
    add(
        "churn",
        &["swap"],
        "是否存在反复换页",
        "检查换入和换出是否持续交替出现，并比较相同时段的任务延迟。",
        "若交换区使用率虽高但换入换出接近零，反复换页的可能性较低。",
    );
    add(
        "reclaim",
        &["memory", "load"],
        "内存回收是否导致任务等待",
        "将内存压力等待时间和缺页活动与运行队列对齐，核实任务是否在等回收。",
        "若内存等待接近零且缺页活动平稳，优先排查计算争用或设备延迟。",
    );
    add(
        "paging",
        &["memory", "swap"],
        "当前工作集是否超出可用内存容量",
        "对照可用内存、活跃换页速率和任务延迟，查看三者是否同步恶化。",
        "若换页近乎停止且可用内存稳定，暂不支持持续换页造成性能下降。",
    );
    add(
        "growth",
        &["disk"],
        "是否有少量大文件占用根分区",
        "比较根分区上日志和应用数据的目录增量，核实增长是否集中在少数大文件。",
        "若可见文件占用远低于分区已用空间，改查未释放的文件句柄和文件系统保留空间。",
    );
    add(
        "handles",
        &["disk"],
        "文件删除后是否仍有进程占用空间",
        "对比根分区使用量和可见文件占用，核对进程仍打开的已删除文件总量。",
        "若没有显著占用差额，转查近期新增的大文件或持续增长的日志。",
    );
    add(
        "files",
        &["inodes"],
        "小文件积累是否使可用文件节点减少",
        "比较缓存、队列和会话目录的文件数量增幅，同时核对平均文件大小。",
        "若文件数没有增长，复核节点容量上限和统计范围，避免把旧积累当作新增。",
    );
    add(
        "capacity",
        &["inodes"],
        "现有文件节点容量是否适合业务规模",
        "核对文件节点总数和长期保留的正常文件数量，比较正常负荷下的余量。",
        "若常态下余量充足，仅近期文件数激增，先查新增文件的来源。",
    );
    add(
        "backlog",
        &["disk", "inodes"],
        "同一批积压文件是否同时消耗空间和节点",
        "按目录交叉比较文件数量增幅与字节增幅，核查是否集中在同一个队列或缓存中。",
        "若两类增量来自不同目录，应将空间和节点压力分别排查。",
    );
    add(
        "unit",
        &["failed"],
        "服务自身是否启动异常",
        "查看失败服务的首次失败时间、退出状态和依赖关系，先定位最早失败的单元。",
        "若服务没有自身启动错误且多个单元同时失败，优先核对共同依赖和资源限制。",
    );
    add(
        "dependency",
        &["failed"],
        "上游依赖是否先于服务出现异常",
        "沿失败服务的启动顺序检查上游依赖状态，比较首次失败时间与下游首次失败时间。",
        "若故障期间依赖可用且服务自身先报错，优先追踪其退出原因。",
    );
    add(
        "retry",
        &["load", "failed"],
        "服务重试是否反复消耗资源",
        "对照失败服务的重启次数增量与负载变化，核查是否出现短间隔的重复启动。",
        "若负载变化期间没有新增重启，服务重试难以解释本轮排队。",
    );
    add(
        "storage",
        &["disk", "failed"],
        "根分区余量不足是否影响服务写入",
        "核实失败服务的写入位置是否属于根分区，并比对首次失败时是否有空间不足记录。",
        "若写入发生在另一分区且没有相应错误，将服务失败和根分区压力分开处理。",
    );
    add(
        "allocation",
        &["inodes", "failed"],
        "文件节点不足是否影响服务创建文件",
        "对照失败服务创建临时文件的时间、所属分区和当时的可用文件节点。",
        "若失败时目标分区仍有足够节点，转查服务自身的权限或依赖。",
    );
    checks
}

const INVALID: &str = "模型未返回与本次指标匹配的排查顺序，请重试";
const ACCESS_CHANGED: &str = "授权、样本或审查配置已变化，请刷新后重试";

fn prompt(checks: &[Check]) -> String {
    let mut system = String::from(
        r#"你是 Linux 运维值班人员。根据 current 和 previous 两次数值样本选择最值得先验证的假设。
load 是每核一分钟负载百分比，可能超过 100，不是 CPU 使用率。disk 和 inodes 指根分区。failed 是失败服务数。其余是使用率百分比。null 表示缺测，两次采样间隔未知。
优先考虑能解释多个异常、符合前后变化、易于排除的假设。指标回落或证据有限时优先复查，不把相关性视为因果。
只从以下代号中选 1 至 3 个互补方向，按优先级排序，不重复。仅输出 JSON 对象 {"order":["代号"]}，不附解释。"#,
    );
    for check in checks {
        system.push_str(&format!("\n{} {}", check.code, check.hypothesis));
    }
    system
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    order: Vec<String>,
}

fn advice(checks: &[Check], content: &str) -> Result<HealthAdvice, String> {
    let raw = content.trim();
    let raw = raw
        .strip_prefix("```json")
        .and_then(|s| s.strip_suffix("```"))
        .unwrap_or(raw)
        .trim();
    if !raw.starts_with('{') || raw.len() > 512 {
        return Err(INVALID.into());
    }
    let plan: Plan = serde_json::from_str(raw).map_err(|_| INVALID)?;
    if !(1..=3).contains(&plan.order.len()) {
        return Err(INVALID.into());
    }
    let mut chosen = Vec::new();
    for (i, code) in plan.order.iter().enumerate() {
        if plan.order[..i].contains(code) {
            return Err(INVALID.into());
        }
        chosen.push(
            checks
                .iter()
                .find(|item| item.code == code)
                .ok_or(INVALID)?,
        );
    }
    let first = chosen[0];
    Ok(HealthAdvice {
        order: plan.order,
        summary: format!("{}。优先核实{}。", first.evidence, first.hypothesis),
        steps: chosen
            .into_iter()
            .enumerate()
            .map(|(index, check)| {
                if index == 0 {
                    check.step.to_owned()
                } else {
                    format!("{}？{}", check.hypothesis, check.step)
                }
            })
            .collect(),
        verification: first.rule_out.to_owned(),
    })
}

pub(crate) async fn diagnose_health(
    state: &AppState,
    current: &Metrics,
    previous: Option<&Metrics>,
    authorize: impl Fn() -> bool,
) -> Result<HealthAdvice, String> {
    Diagnosis::new(state)
        .run(current, previous, authorize)
        .await
}

// 仅手动委托的第二轮调用会用到。绝不序列化报告、名称、标识、原始输出或任务文本。
fn followup(report: &Report) -> (Vec<Check>, String, String) {
    let mut checks = Vec::new();
    let mut system = String::from(
        r#"根据新增观测选择最先复核的方向。current 和 previous 为两次主机指标，load 是每核负载百分比，failed 是失败服务数，其他为使用率百分比。wait 字段以万分之一表示近十秒的等待占比。pswpin 与 pswpout 是一秒换页增量。stopped 和 portDown 是异常服务数。缺测不能按零处理。仅从以下编号中选 1 至 3 个，优先考虑解释多项观测的方向，输出 {"order":["编号"]}，不要解释。"#,
    );
    for finding in &report.findings {
        // 只有同等级的观察结果需要排序，不把未经证实的线索交给模型做结论。
        if finding.support != Support::Observed {
            continue;
        }
        let kind = finding.kind;
        system.push_str(&format!("\n{} {}", kind.code(), kind.title()));
        checks.push(Check {
            code: kind.code(),
            hypothesis: kind.title(),
            evidence: "本轮只读检查".into(),
            step: kind.verify(),
            rule_out: kind.verify(),
        });
    }
    let mut extra = serde_json::Map::new();
    for key in [
        "load5",
        "cpuWait",
        "ioWait",
        "blocked",
        "memWait",
        "freeMiB",
        "totalMiB",
        "pswpin",
        "pswpout",
        "oom_kill",
        "spaceMiB",
        "freeInodes",
        "restarting",
    ] {
        if let Some(value) = report
            .evidence
            .iter()
            .find_map(|step| step.numbers.get(key))
        {
            extra.insert(key.to_owned(), serde_json::Value::from(*value));
        }
    }
    let count = |states: &[Availability]| {
        report
            .services
            .iter()
            .filter(|entry| states.contains(&entry.check.state))
            .count()
    };
    let payload = serde_json::json!({
        "current":numbers(&report.metrics),"previous":report.previous.as_ref().map(numbers),
        "extra":extra,
        "stopped":count(&[Availability::Stopped,Availability::Failed]),
        "portDown":count(&[Availability::PortDown]),
        "unknown":count(&[Availability::Unknown]),
    })
    .to_string();
    (checks, system, payload)
}

pub(crate) async fn rank_findings(
    state: &AppState,
    report: &Report,
    authorize: impl Fn() -> bool,
) -> Result<Vec<String>, String> {
    let (checks, system, payload) = followup(report);
    if checks.len() < 2 {
        return Err("无需追加研判".into());
    }
    Diagnosis::new(state)
        .choose(checks, system, payload, authorize)
        .await
        .map(|answer| answer.order)
}

struct Diagnosis<'a> {
    store: &'a Store,
    vault: &'a Vault,
    guard: &'a Guard,
    reviewer: &'a Reviewer,
    rate: &'a AiRate,
}

/// 显式列出允许发送的数字。即使日后样本增加字段，研判也不会自动携带它们。
fn numbers(m: &Metrics) -> serde_json::Value {
    serde_json::json!({
        "load": m.load, "memory": m.memory, "disk": m.disk,
        "inodes": m.inodes, "failed": m.failed, "swap": m.swap,
    })
}

impl<'a> Diagnosis<'a> {
    fn new(state: &'a AppState) -> Self {
        Self {
            store: &state.store,
            vault: &state.vault,
            guard: &state.guard,
            reviewer: &state.reviewer,
            rate: &state.review_rate,
        }
    }

    async fn run(
        &self,
        current: &Metrics,
        previous: Option<&Metrics>,
        authorize: impl Fn() -> bool,
    ) -> Result<HealthAdvice, String> {
        let checks = candidates(current, previous);
        let system = prompt(&checks);
        let payload =
            serde_json::json!({"current": numbers(current), "previous": previous.map(numbers)})
                .to_string();
        self.choose(checks, system, payload, authorize).await
    }

    async fn choose(
        &self,
        checks: Vec<Check>,
        system: String,
        payload: String,
        authorize: impl Fn() -> bool,
    ) -> Result<HealthAdvice, String> {
        let started = Instant::now();
        let allowed = || {
            self.vault.is_unlocked()
                && self.guard.ai_enabled()
                && self.guard.access_error().is_none()
                && authorize()
        };
        if !allowed() {
            return Err(ACCESS_CHANGED.into());
        }
        if checks.is_empty() {
            return Err("没有可以研判的指标，请重新体检".into());
        }
        let reviewer = self.reviewer;
        let (mut cfg, generation, key) = reviewer.diagnosis_settings(self.store, self.vault);
        if !cfg.enabled || reviewer.load_error().is_some() {
            return Err("请先在设置中配置并启用 AI 审查".into());
        }
        // 工作台外层 31 秒后回退本机研判，命令审查的延长设置不挤占诊断时间。
        let deadline = started + Duration::from_millis(u64::from(cfg.timeout_ms.min(30_000)));
        let key = key.map_err(|_| "无法读取审查密钥，请检查保险库和模型设置")?;
        let key = key.as_deref().map(String::as_str);
        if key.is_none() && cfg.requires_key()? {
            return Err("请先配置审查 API Key".into());
        }
        let redact = |text: &str| client::redact(self.guard, key, text);
        if cfg.sensitive_field(&redact).is_some()
            || redact(&system) != system
            || redact(&payload) != payload
            || payload.len() > cfg.max_input_bytes
        {
            return Err("模型配置或样本未通过本机安全检查".into());
        }

        // 不进入命令审查流程，不读写审查结论或缓存，只观察已有的熔断状态。
        // 共用连接池、并发许可和调用频率，每次实际发送都重新检查授权与总时限。
        let http = reviewer.http(&cfg)?;
        let _permit = tokio::time::timeout_at(deadline.into(), reviewer.permit())
            .await
            .map_err(|_| "等待模型并发额度超时")?;
        let authorized = || {
            allowed()
                && reviewer
                    .cfg
                    .read()
                    .unwrap_or_else(|p| p.into_inner())
                    .generation
                    == generation
        };
        let mut with_format = cfg.protocol == Protocol::OpenAiCompat;
        let mut expanded = false;
        loop {
            if !authorized() {
                return Err(ACCESS_CHANGED.into());
            }
            if reviewer.breaker.is_open() {
                return Err("审查服务暂时熔断，请稍后重试".into());
            }
            if Instant::now() >= deadline {
                return Err("本次研判已超时".into());
            }
            self.rate.check(REVIEW_RATE_PER_MIN)?;
            let result =
                client::chat_json(http, &cfg, key, &system, &payload, deadline, with_format).await;
            if !authorized() {
                return Err(ACCESS_CHANGED.into());
            }
            let out = match result {
                Err(e) if with_format && e.retry_without_format() && !expanded => {
                    with_format = false;
                    continue;
                }
                Err(e) => return Err(e.message()),
                Ok(out) => out,
            };
            if out.truncated {
                if let Some(budget) = model::expanded_budget(&cfg, expanded) {
                    cfg.max_tokens = budget;
                    expanded = true;
                    continue;
                }
                return Err("研判响应被截断，请调高审查模型的输出预算".into());
            }
            let result = advice(&checks, &out.content)?;
            if redact(&result.summary) != result.summary
                || redact(&result.verification) != result.verification
                || result.steps.iter().any(|s| redact(s) != *s)
            {
                return Err("研判结果未通过本机安全检查".into());
            }
            return Ok(result);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review::{probe_tests::read_request, KeyUpdate, ReviewConfig};
    use serde_json::{json, Value};
    use std::path::Path;
    use tokio::{io::AsyncWriteExt, net::TcpListener};

    fn current() -> Metrics {
        Metrics {
            load: Some(202),
            memory: Some(91),
            failed: Some(2),
            ..Default::default()
        }
    }

    #[test]
    fn second_pass_never_exports_remote_text_labels_or_non_allowlisted_numbers() {
        let report:Report=serde_json::from_value(json!({
            "serverId":"private-server","requestId":"private-call","at":11,"source":"manual","focus":"full",
            "sampleId":123,"metrics":{"disk":97,"memory":91},"change":"private-change","planner":"model",
            "summary":"private-summary","partial":false,"services":[
                {"id":"private-id","check":{"at":11,"state":"stopped"},"upstreamAlerts":1,"affected":2,"uncertain":true}
            ],
            "findings":[
                {"kind":"capacity","title":"private-name","support":"observed","evidence":"private-details","verify":"private-check"},
                {"kind":"serviceDown","title":"private-service","support":"observed","evidence":"private-evidence","verify":"private-action"},
                {"kind":"upstream","title":"private-upstream","support":"correlated","evidence":"private-evidence","verify":"private-action"}
            ],
            "evidence":[{"probe":"storage","at":11,"reason":"private-reason","numbers":{"spaceMiB":385,"futureField":22,"pid":77},
                 "finding":"private-finding","noteworthy":true}],
            "response":[]
        })).unwrap();
        let (checks, prompt, payload) = followup(&report);
        assert!(!prompt.contains("private") && !payload.contains("private"));
        let sent: Value = serde_json::from_str(&payload).unwrap();
        assert_eq!(sent["extra"], json!({"spaceMiB":385}));
        assert_eq!(sent["stopped"], 1);
        assert_eq!(checks.len(), 2);
        assert!(advice(&checks, r#"{"order":["upstream"]}"#).is_err());
        assert!(advice(&checks, r#"{"order":["inactive","disk"]}"#).is_ok());
    }

    #[test]
    fn linked_hypotheses_use_local_evidence_and_follow_model_order() {
        let previous = Metrics {
            load: Some(176),
            failed: Some(1),
            ..Default::default()
        };
        let checks = candidates(&current(), Some(&previous));
        let advice = advice(&checks, r#"{"order":["retry","reclaim","cpu"]}"#).unwrap();
        assert!(advice.summary.contains("服务重试") && advice.summary.contains("202%"));
        assert!(advice.summary.contains("+26") && advice.summary.contains("+1"));
        assert!(advice.steps[0].contains("重启次数"));
        assert!(advice.steps[1].contains("内存压力"));
        assert!(advice.steps[2].contains("处理器"));
        assert!(advice.verification.contains("没有新增重启"));
        assert!(candidates(&Metrics::default(), None).is_empty());
        let quiet = Metrics {
            memory: Some(37),
            ..Default::default()
        };
        let checks = candidates(&quiet, Some(&current()));
        assert_eq!(checks.len(), 1);
        assert!(checks[0].evidence.contains("91% 到 37%"));
    }

    #[test]
    fn every_alert_has_alternative_explanations_and_distinct_choices() {
        let all = Metrics {
            load: Some(201),
            memory: Some(95),
            disk: Some(96),
            inodes: Some(95),
            failed: Some(3),
            swap: Some(95),
        };
        let checks = candidates(&all, None);
        let unique = checks
            .iter()
            .map(|c| c.code)
            .collect::<std::collections::HashSet<_>>();
        assert_eq!(unique.len(), checks.len());
        for (key, value) in numbers(&all).as_object().unwrap() {
            let sample: Metrics = serde_json::from_value(json!({(key):value})).unwrap();
            assert!(candidates(&sample, None).len() >= 2, "{key}");
        }
    }

    #[test]
    fn no_untrusted_content_or_unsupported_diagnosis_can_reach_the_user() {
        let checks = candidates(&current(), None);
        for raw in [
            r#"{"order":["retry","retry"]}"#,
            r#"{"order":["retry"],"order":["reclaim"]}"#,
            r#"{"order":[]}"#,
            r#"{"order":["retry","reclaim","cpu","wait"]}"#,
            r#"{"order":["storage"]}"#, // 无磁盘样本
            r#"{"order":["paging"]}"#,  // 无交换样本
            r#"{"order":["cpu"],"command":"fixture-secret"}"#,
            r#"{"order":["fixture-secret"]}"#,
            r#"{"order":["cpu"]} 伪造指令"#,
            r#"[["cpu"]]"#,
        ] {
            assert_eq!(advice(&checks, raw).unwrap_err(), INVALID);
        }
    }

    struct Fixture {
        store: Store,
        vault: Vault,
        guard: Guard,
        reviewer: Reviewer,
        rate: AiRate,
    }

    impl Fixture {
        fn new() -> Self {
            let store = Store::open(Path::new(":memory:")).unwrap();
            let guard = Guard::load(&store);
            guard.set_ai_enabled(&store, true).unwrap();
            Self {
                reviewer: Reviewer::load(&store),
                store,
                guard,
                vault: Vault::unlocked_for_test([9; 32]),
                rate: AiRate::new(),
            }
        }
        fn configure(&self, protocol: Protocol, url: String) {
            self.reviewer
                .set_config(
                    &self.store,
                    &self.vault,
                    ReviewConfig {
                        protocol,
                        base_url: url,
                        enabled: true,
                        model: "fixture".into(),
                        send_server_context: true,
                        system_prompt: "不应发送的自定义审查内容".into(),
                        timeout_ms: 2500,
                        max_tokens: 96,
                        ..Default::default()
                    },
                    KeyUpdate::Replace("fixture-secret"),
                )
                .unwrap();
        }
        fn call(&self) -> Diagnosis<'_> {
            Diagnosis {
                store: &self.store,
                vault: &self.vault,
                guard: &self.guard,
                reviewer: &self.reviewer,
                rate: &self.rate,
            }
        }
    }

    #[tokio::test]
    async fn disabled_revoked_or_locked_diagnoses_never_use_model_quota() {
        async fn check(f: &Fixture, allowed: bool) -> String {
            f.call()
                .run(&current(), None, || allowed)
                .await
                .unwrap_err()
        }
        let f = Fixture::new();
        assert!(check(&f, true).await.contains("启用"));
        f.configure(Protocol::OpenAiCompat, "http://127.0.0.1:1/v1".into());
        assert_eq!(check(&f, false).await, ACCESS_CHANGED);
        f.vault.lock();
        assert_eq!(check(&f, true).await, ACCESS_CHANGED);
        assert!(f.rate.check(1).is_ok());
    }

    async fn reply(listener: &TcpListener, status: u16, body: Value) -> Value {
        let (socket, _) = tokio::time::timeout(Duration::from_secs(4), listener.accept())
            .await
            .unwrap()
            .unwrap();
        let (mut stream, _, request) = read_request(socket).await;
        let body = body.to_string();
        let data = format!("HTTP/1.1 {status} test\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        stream.write_all(data.as_bytes()).await.unwrap();
        request
    }

    #[tokio::test]
    #[ignore = "需要本机回环网络权限"]
    async fn both_protocols_send_only_numbers_and_retry_with_the_same_limits() {
        for protocol in [Protocol::OpenAiCompat, Protocol::Anthropic] {
            let f = Fixture::new();
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            f.configure(
                protocol,
                format!("http://{}/v1", listener.local_addr().unwrap()),
            );
            let current = current();
            let previous = Metrics {
                failed: Some(1),
                ..Default::default()
            };
            let content = r#"{"order":["retry","resident"]}"#;
            let gateway = async {
                let mut requests = Vec::new();
                match protocol {
                    Protocol::OpenAiCompat => {
                        requests
                            .push(reply(&listener, 400, json!({"error":"fixture-secret"})).await);
                        for finish in ["length", "stop"] {
                            let body = json!({"choices":[{
                                "finish_reason":finish,
                                "message":{"content":content,"reasoning_content":"fixture-secret"}
                            }]});
                            requests.push(reply(&listener, 200, body).await);
                        }
                        assert!(requests[0].get("response_format").is_some());
                        assert!(requests[1].get("response_format").is_none());
                        assert!(requests[2].get("response_format").is_none());
                        assert_eq!(requests[2]["max_tokens"], 512);
                    }
                    Protocol::Anthropic => {
                        let body = json!({"stop_reason":"end_turn","content":[
                            {"type":"thinking","text":"fixture-secret"},{"type":"text","text":content}
                        ]});
                        requests.push(reply(&listener, 200, body).await);
                    }
                }
                requests
            };
            let call = f.call();
            let (result, requests) =
                tokio::join!(call.run(&current, Some(&previous), || true), gateway);
            let result = result.unwrap();
            assert_eq!(result.steps.len(), 2);
            assert!(!result.summary.contains("fixture-secret"));
            assert!(f.rate.check(requests.len() as u32).is_err());
            assert_eq!(f.reviewer.breaker.snapshot(), (0, 0));
            for request in requests {
                let raw = request.to_string();
                assert!(!raw.contains("自定义审查内容") && !raw.contains("fixture-secret"));
                assert!(request.get("tools").is_none());
                let message = request["messages"].as_array().unwrap().last().unwrap();
                let payload: Value =
                    serde_json::from_str(message["content"].as_str().unwrap()).unwrap();
                assert_eq!(payload, json!({"current": current, "previous": previous}));
            }
        }
    }

    #[tokio::test]
    #[ignore = "需要本机回环网络权限"]
    async fn locking_cancels_format_retry_and_discards_the_reply() {
        let f = Fixture::new();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        f.configure(
            Protocol::OpenAiCompat,
            format!("http://{}/v1", listener.local_addr().unwrap()),
        );
        let current = current();
        let call = f.call();
        let (result, _) = tokio::join!(call.run(&current, None, || true), async {
            reply(&listener, 400, json!({"error":"fixture-secret"})).await;
            f.vault.lock();
        });
        assert_eq!(result.unwrap_err(), ACCESS_CHANGED);
        assert!(f.rate.check(2).is_ok());
    }
}
