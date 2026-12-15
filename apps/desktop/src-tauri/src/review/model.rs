//! 调试与线上共用的审查调用。仅在这里决定是否重试，HTTP 客户端只发送一次。
//! 每次都核对配置、权限、限额和同一绝对截止时间，重试绝不重新执行服务器命令。
use super::{
    client, config::Protocol, display, prompt, verdict, ReviewConfig, Reviewer, REVIEW_RATE_PER_MIN,
};
use crate::{
    guard::{AiRate, Decision, Guard},
    store::Store,
    text,
    vault::Vault,
};
use std::time::{Duration, Instant};

/// 网关策略可能在运行中改变。兼容记录只影响请求格式，绝不替代审查结论。
const FORMAT_HINT_TTL: Duration = Duration::from_secs(300);

#[derive(Default)]
pub(super) struct Usage {
    pub attempts: u32,
    pub token_budget: u32,
    pub budget_retried: bool,
    pub tokens_in: i64,
    pub tokens_out: i64,
    pub received: bool,
}

#[derive(Clone, Copy)]
pub(super) enum Status {
    Valid,
    AccessChanged,
    CallEnded,
    Skipped(&'static str),
    Degraded(&'static str),
}

impl Status {
    pub fn code(self) -> &'static str {
        match self {
            Self::Valid => "",
            Self::AccessChanged => "access_changed",
            Self::CallEnded => "call_ended",
            Self::Degraded(code) | Self::Skipped(code) => code,
        }
    }
}

/// 判定与诊断相互独立。格式有误的拒绝依旧有效，不能被转换成可放行的调用错误。
pub(super) struct Report {
    pub ai: Result<verdict::AiReview, String>,
    pub status: Status,
    pub usage: Usage,
}

/// 保留模型原始建议，单独说明用户授权的免审策略是否适用。
enum LowRiskPolicy {
    Unchanged,
    Automatic,
    Mandatory,
    Unconfirmed,
}

pub(super) struct CommandDecision {
    pub decision: Decision,
    low_risk: LowRiskPolicy,
}

impl CommandDecision {
    pub fn low_risk_auto(&self) -> bool {
        matches!(self.low_risk, LowRiskPolicy::Automatic)
    }

    pub fn reason(&self, report: &Report) -> String {
        let explanation = match self.low_risk {
            LowRiskPolicy::Unchanged => return report.reason(),
            LowRiskPolicy::Automatic => "已按低风险设置自动放行只读查询。",
            LowRiskPolicy::Mandatory => "本机规则要求审批，低风险免审不适用。",
            LowRiskPolicy::Unconfirmed => "无法确认整条命令仅执行一次性只读查询，仍需人工审批。",
        };
        text::summary(&format!("{explanation}{}", report.reason()), text::ERROR_MAX)
    }
}

impl Report {
    pub fn valid(review: verdict::AiReview) -> Self {
        Self {
            ai: Ok(review),
            status: Status::Valid,
            usage: Usage::default(),
        }
    }

    pub fn failed(code: &'static str, reason: impl Into<String>) -> Self {
        Self {
            ai: Err(reason.into()),
            status: Status::Degraded(code),
            usage: Usage::default(),
        }
    }

    /// 只处理由有效模型意见新增的复核。静态审批、拒绝和异常处理不参与低风险免审。
    pub(super) fn command_decision(
        &self,
        tool: &str,
        command: &str,
        policy: &Decision,
        cfg: &ReviewConfig,
    ) -> CommandDecision {
        let mut decision = self.decision(policy, cfg);
        let mut low_risk = LowRiskPolicy::Unchanged;
        if cfg.enabled
            && !cfg.low_risk_manual_approval
            && matches!(decision, Decision::NeedsApproval(_))
            && matches!(tool, shared::action::MCP_EXEC_COMMAND | shared::action::MCP_EXEC_BATCH)
            && matches!(self.status, Status::Valid)
            && self.ai.as_ref().is_ok_and(|review| {
                !review.format_issue
                    && review.risk == verdict::Risk::Low
                    && review.verdict == verdict::AiVerdict::Review
            })
        {
            low_risk = if !matches!(policy, Decision::Allow) {
                LowRiskPolicy::Mandatory
            } else if prompt::file_effect(tool, command) || !crate::guard::low_risk_query(command) {
                LowRiskPolicy::Unconfirmed
            } else {
                decision = Decision::Allow;
                LowRiskPolicy::Automatic
            };
        } else if matches!(decision, Decision::Allow) && prompt::file_effect(tool, command) {
            decision = Decision::NeedsApproval("文件输出重定向".into());
        }
        CommandDecision { decision, low_risk }
    }

    /// 访问权限失效必须阻断，不能按模型故障的配置放行。
    pub fn decision(
        &self,
        policy: &crate::guard::Decision,
        cfg: &ReviewConfig,
    ) -> crate::guard::Decision {
        if matches!(self.status, Status::AccessChanged) {
            return crate::guard::Decision::Blocked(
                "审查期间配置或访问权限已变化，请重新提交".into(),
            );
        }
        if matches!(self.status, Status::CallEnded) {
            return crate::guard::Decision::Blocked("原调用已结束，停止后续审查".into());
        }
        let mut decision = verdict::merge(policy, &self.ai, cfg);
        // 本地跳过借用了人工复核判定。只纠正审批来源，不改变最终判定或静态原因。
        if let (crate::guard::Decision::Allow, crate::guard::Decision::NeedsApproval(reason)) =
            (policy, &mut decision)
        {
            if matches!(self.status, Status::Skipped(_) | Status::Degraded(_))
                && self.label() != "deny"
            {
                *reason = crate::approvals::review_reason(self.status.code()).to_owned();
            }
        }
        decision
    }

    pub fn access_changed(reason: &str) -> Self {
        Self {
            ai: Err(reason.into()),
            status: Status::AccessChanged,
            usage: Usage::default(),
        }
    }

    pub fn invalidate_access(&mut self) {
        *self = Self {
            usage: std::mem::take(&mut self.usage),
            ..Self::access_changed("审查期间配置或访问权限已变化，请重新提交")
        };
    }

    pub fn skipped(code: &'static str, reason: &str) -> Self {
        Self {
            ai: Ok(verdict::AiReview::manual_confirmation(reason)),
            status: Status::Skipped(code),
            usage: Usage::default(),
        }
    }

    pub fn label(&self) -> &'static str {
        match (&self.ai, self.status) {
            (_, Status::Skipped(_)) => "skipped",
            (Ok(review), Status::Valid) => review.verdict.as_str(),
            (Ok(review), _) if review.verdict == verdict::AiVerdict::Deny => "deny",
            _ => "error",
        }
    }

    pub fn cached(&self) -> bool {
        self.ai.as_ref().is_ok_and(|review| review.cached)
    }

    pub fn reason(&self) -> String {
        match &self.ai {
            Err(reason) => reason.clone(),
            Ok(review) => match self.status {
                Status::Degraded("format") => text::summary(
                    &format!("模型判定字段无效或相互冲突。{}", review.reason),
                    text::ERROR_MAX,
                ),
                Status::Degraded("truncated") => text::summary(
                    &format!("模型输出被截断，已保留保守判定。{}", review.reason),
                    text::ERROR_MAX,
                ),
                _ => review.reason.clone(),
            },
        }
    }

    pub fn note(&self, result: &CommandDecision) -> crate::approvals::ApprovalReview {
        let local = matches!(self.status, Status::Skipped(_));
        crate::approvals::ApprovalReview {
            verdict: if local { "local" } else { self.label() },
            risk: self
                .ai
                .as_ref()
                .ok()
                .filter(|_| !local)
                .map(|review| review.risk.as_str()),
            reason: result.reason(self),
            cached: self.cached(),
        }
    }
}

pub(super) enum Mode<'a> {
    /// 仅供程序内置的固定只读探针。自定义样本始终按普通命令处理。
    Validation,
    Draft,
    Live(&'a AiRate, &'a [String]),
}

impl Mode<'_> {
    pub(super) fn evaluate(&self, guard: &Guard, command: &str) -> crate::guard::Decision {
        match self {
            Self::Validation if command == super::draft::VALIDATION_SAMPLE => {
                guard.evaluate_fixed_template(command)
            }
            _ => guard.evaluate(command),
        }
    }
}

pub(super) struct ModelCall<'a> {
    pub store: &'a Store,
    pub vault: &'a Vault,
    pub guard: &'a Guard,
    pub generation: u64,
    pub command: &'a str,
    pub mode: Mode<'a>,
}

impl ModelCall<'_> {
    /// 人工审批可能先于后台意见结束。禁止再发请求，但已返回的有效意见仍如实记录。
    pub(super) fn interrupted(&self, reviewer: &Reviewer) -> Option<Report> {
        if !self.authorized(reviewer) {
            return Some(Report::access_changed(
                "审查期间配置或访问权限已变化，请重新提交",
            ));
        }
        if matches!(self.mode, Mode::Live(..))
            && crate::ipc::remaining_budget().is_some_and(|t| t.is_zero())
        {
            return Some(Report {
                ai: Err("原调用已结束，停止后续审查".into()),
                status: Status::CallEnded,
                usage: Usage::default(),
            });
        }
        None
    }

    /// 排队、兼容回退和扩容都可能跨过锁屏或授权变更。
    fn authorized(&self, reviewer: &Reviewer) -> bool {
        let settings = reviewer.cfg.read().unwrap_or_else(|p| p.into_inner());
        if settings.generation != self.generation
            || !self.vault.is_unlocked()
            || matches!(
                self.mode.evaluate(self.guard, self.command),
                crate::guard::Decision::Blocked(_)
            )
        {
            return false;
        }
        match self.mode {
            Mode::Validation | Mode::Draft => true,
            Mode::Live(_, targets) => {
                self.guard.ai_enabled()
                    && self.store.review_targets_allowed(targets).unwrap_or(false)
            }
        }
    }
}

pub(super) fn expanded_budget(cfg: &ReviewConfig, already_retried: bool) -> Option<u32> {
    if already_retried || !cfg.retry_truncated || cfg.max_tokens >= 4096 {
        return None;
    }
    Some((cfg.max_tokens * 2).clamp(512, 4096))
}

impl Reviewer {
    pub(super) async fn call_model(
        &self,
        call: ModelCall<'_>,
        cfg: &ReviewConfig,
        key: Option<&str>,
        payload: &str,
        deadline: Instant,
    ) -> Report {
        let http = match self.http(cfg) {
            Ok(client) => client,
            Err(reason) => return Report::failed("client_init", reason),
        };
        let system = prompt::effective_prompt(cfg);
        let mut request = cfg.clone();
        let mut usage = Usage::default();
        let mut with_format = cfg.protocol == Protocol::OpenAiCompat;
        let mut format_hint = None;
        let mut fell_back = false;
        // 许可覆盖完整的一次逻辑审查，兼容回退的 400 或首轮截断不能提前解除熔断。
        let mut permit = None;
        let mut result = loop {
            if let Some(stop) = call.interrupted(self) {
                break stop;
            }
            if Instant::now() >= deadline {
                break Report::failed("deadline_elapsed", "发送前已用尽审查等待时间");
            }
            if let Mode::Live(rate, _) = call.mode {
                // 在同一配置快照内申请或复核许可，防止旧请求进入热更新后的新熔断周期。
                let settings = self.cfg.read().unwrap_or_else(|p| p.into_inner());
                if settings.generation != call.generation {
                    break Report::access_changed("审查配置已变化，请重新提交");
                }
                if permit.is_none() {
                    permit = self.breaker.admit();
                    if with_format {
                        format_hint = settings.plain_json_until.filter(|until| *until > Instant::now());
                        with_format = format_hint.is_none();
                    }
                }
                if !permit.as_ref().is_some_and(|token| token.is_current()) {
                    break Report::failed("breaker", "审查服务暂时熔断，等待恢复");
                }
                if rate.check(REVIEW_RATE_PER_MIN).is_err() {
                    break Report::failed("rate_limited", "审查速率已达上限");
                }
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            let response =
                client::chat_json(http, &request, key, &system, payload, deadline, with_format)
                    .await;
            if !matches!(&response, Err(error) if !error.attempted()) {
                usage.attempts += 1;
                usage.budget_retried = request.max_tokens > cfg.max_tokens;
                usage.token_budget = request.max_tokens;
            }
            let out = match response {
                Err(error) => {
                    usage.received |= error.received();
                    if let client::ClientError::EmptyOutput {
                        tokens_in,
                        tokens_out,
                    } = error
                    {
                        usage.tokens_in += i64::from(tokens_in);
                        usage.tokens_out += i64::from(tokens_out);
                    }
                    // 兼容旧网关的 HTTP 400 退回普通格式。后续扩容沿用已选格式。
                    if with_format && error.retry_without_format() && !usage.budget_retried {
                        with_format = false;
                        fell_back = true;
                        continue;
                    }
                    if let Some(permit) = permit.take() {
                        if error.service_failure() {
                            permit.finish(false);
                        } else if error.received() {
                            permit.finish(true);
                        }
                    }
                    let mut reason = error.message();
                    if matches!(error, client::ClientError::Timeout | client::ClientError::ReadTimeout) {
                        reason.push_str(&format!(
                            "。第 {} 次请求发送前剩余约 {} ms，审查总时限 {} ms",
                            usage.attempts, remaining.as_millis(), cfg.timeout_ms,
                        ));
                    }
                    break Report::failed(error.code(), reason);
                }
                Ok(out) => out,
            };
            usage.received = true;
            usage.tokens_in += i64::from(out.tokens_in);
            usage.tokens_out += i64::from(out.tokens_out);
            let ai = display::with_redactor(call.store, call.vault, call.guard, key, |redact| {
                let mut review = verdict::parse_redacted(&out.content, redact, out.truncated)?;
                review.model = text::summary(&redact(&out.model), 120);
                Ok::<_, String>(review)
            });
            // 已有判定（尤其是拒绝）不得通过再次提问被覆盖。无截断信号的空正文也不猜测重试。
            if out.truncated && ai.is_err() && Instant::now() < deadline {
                if let Some(budget) = expanded_budget(cfg, usage.budget_retried) {
                    request.max_tokens = budget;
                    continue;
                }
            }
            if let Some(permit) = permit.take() {
                permit.finish(true);
            }
            let status = match &ai {
                _ if out.truncated => Status::Degraded("truncated"),
                Err(_) => Status::Degraded("parse"),
                Ok(review) if review.format_issue => Status::Degraded("format"),
                Ok(_) => Status::Valid,
            };
            break Report {
                ai,
                status,
                usage: Usage::default(),
            };
        };
        if !call.authorized(self) {
            result.invalidate_access();
        } else if matches!(call.mode, Mode::Live(..)) {
            // 仅在 HTTP 400 后以相同预算改用普通格式并取得完整判定时记住该格式。
            // 试审不读写此状态。配置变更、原调用结束或旧请求迟到时不回填。
            let valid = matches!(result.status, Status::Valid);
            let learn = fell_back && valid && !usage.budget_retried;
            let forget = format_hint.is_some() && !valid && usage.attempts > 0;
            if (learn || forget) && !crate::ipc::remaining_budget().is_some_and(|t| t.is_zero()) {
                let mut settings = self.cfg.write().unwrap_or_else(|p| p.into_inner());
                if settings.generation == call.generation {
                    if learn {
                        settings.plain_json_until = Some(Instant::now() + FORMAT_HINT_TTL);
                    } else if settings.plain_json_until == format_hint {
                        settings.plain_json_until = None;
                    }
                }
            }
        }
        result.usage = usage;
        result
    }
}

#[test]
fn low_risk_auto_never_replaces_mandatory_approval_or_an_invalid_review() {
    let auto = ReviewConfig {
        enabled: true,
        low_risk_manual_approval: false,
        ..Default::default()
    };
    let tool = shared::action::MCP_EXEC_COMMAND;
    let raw = r#"{"verdict":"review","risk":"low","reason":"只读查询","categories":[]}"#;
    let low = verdict::parse(raw).unwrap();
    let report = Report::valid(low.clone());
    let check = |result: CommandDecision| {
        assert!(!result.low_risk_auto());
        assert!(matches!(result.decision, Decision::NeedsApproval(_)));
    };
    for cfg in [
        ReviewConfig { enabled: true, ..Default::default() },
        ReviewConfig { enabled: false, ..auto.clone() },
    ] {
        check(report.command_decision(tool, "uptime", &Decision::Allow, &cfg));
    }
    for cmd in ["touch /tmp/file", "ls > result", "uptime && systemctl restart demo", "free -s 1", "uptime &"] {
        let result = report.command_decision(tool, cmd, &Decision::Allow, &auto);
        assert!(report.note(&result).reason.contains("一次性只读查询"));
        check(result);
    }
    check(report.command_decision("write_file", "uptime", &Decision::Allow, &auto));
    for tool in [tool, shared::action::MCP_EXEC_BATCH] {
        for reason in ["严格分组", "静态规则 · 自定义"] {
            let policy = Decision::NeedsApproval(reason.into());
            let result = report.command_decision(tool, "uptime", &policy, &auto);
            assert!(report.note(&result).reason.contains("本机规则要求审批"));
            check(result);
        }
        let block = Decision::Blocked("禁止".into());
        let result = report.command_decision(tool, "uptime", &block, &auto);
        assert!(matches!(result.decision, Decision::Blocked(_)) && !result.low_risk_auto());
    }
    for response in [
        raw.replace("review", "deny"),
        raw.replace("low", "medium"),
        raw.replace("low", "high"),
        raw.replace("low", "critical"),
        raw.replace("review", "invalid"),
        raw.replace("只读查询", ""),
        format!("{} {raw}", raw.replace("low", "high")),
        format!("{raw} {}", raw.replace("low", "high")),
    ] {
        let report = Report::valid(verdict::parse(&response).unwrap());
        check(report.command_decision(tool, "uptime", &Decision::Allow, &auto));
    }
    let degraded = Report {
        ai: Ok(low),
        status: Status::Degraded("truncated"),
        usage: Usage::default(),
    };
    for report in [degraded, Report::failed("timeout", "超时"), Report::skipped("credential_input", "敏感输入")] {
        check(report.command_decision(tool, "uptime", &Decision::Allow, &auto));
    }
}

#[test]
fn file_redirect_cannot_be_downgraded_by_a_permissive_model(){
    use crate::guard::Decision;
    let cfg=ReviewConfig::default();
    let report=Report{
        ai:verdict::parse(r#"{"verdict":"allow","risk":"low","reason":"只读","categories":[]}"#),
        status:Status::Valid,usage:Usage::default(),
    };
    for tool in [shared::action::MCP_EXEC_COMMAND,shared::action::MCP_EXEC_BATCH]{
        for cmd in ["echo ok > /tmp/test","ps >> history.log"]{
            assert!(matches!(report.command_decision(tool,cmd,&Decision::Allow,&cfg).decision,Decision::NeedsApproval(s) if s=="文件输出重定向"));
            assert!(matches!(report.command_decision(tool,cmd,&Decision::Blocked("拦截".into()),&cfg).decision,Decision::Blocked(_)));
        }
        for cmd in ["date 2>/dev/null","uptime 2>&1","awk '$1>3'"]{
            assert!(matches!(report.command_decision(tool,cmd,&Decision::Allow,&cfg).decision,Decision::Allow));
        }
    }
}

#[test]
fn local_or_failed_review_never_masquerades_as_an_ai_recommendation() {
    use crate::guard::Decision;
    let cfg = ReviewConfig::default();
    for (report, expected) in [
        (Report::skipped("credential_input", "本地拦截"), "疑似凭据"),
        (Report::skipped("input_budget", "输入过长"), "输入超出预算"),
        (Report::failed("timeout", "超时"), "审查超时"),
    ] {
        assert!(matches!(report.decision(&Decision::Allow, &cfg),
            Decision::NeedsApproval(reason) if reason == expected));
        assert!(
            matches!(report.decision(&Decision::NeedsApproval("静态原因".into()), &cfg),
            Decision::NeedsApproval(reason) if reason.starts_with("静态原因"))
        );
        assert!(matches!(
            report.decision(&Decision::Blocked("硬拒".into()), &cfg),
            Decision::Blocked(_)
        ));
    }
}
