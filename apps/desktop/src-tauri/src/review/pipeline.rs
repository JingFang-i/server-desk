//! 正式命令审查。进入模型调用前处理本地规则，退出时统一合并、审计和生成审批意见。
use super::{history::History, *};

/// 审查步骤的结构化输出：合并后的最终判定 + 给审批卡展示的 AI 意见。
pub struct ReviewOutcome {
    pub decision: Decision,
    /// 免审只对本次配置快照有效，SSH 排队或建连后发送前再次核对。
    pub(crate) low_risk_generation: Option<u64>,
    /// 「仅高危转人工」自动放行只对本次配置快照有效，发送前再次核对。
    pub(crate) danger_only_generation: Option<u64>,
    /// None = 审查未介入（关闭或静态硬拒跳过）；Some = 有意见可展示
    pub ai_note: Option<crate::approvals::ApprovalReview>,
}

impl ReviewOutcome {
    pub(crate) fn plain(decision: Decision) -> Self {
        Self {
            decision,
            low_risk_generation: None,
            danger_only_generation: None,
            ai_note: None,
        }
    }
}

impl Reviewer {
    pub(crate) fn low_risk_authorized(&self, generation: u64) -> bool {
        let settings = self.cfg.read().unwrap_or_else(|p| p.into_inner());
        settings.generation == generation
            && settings.load_error.is_none()
            && settings.config.enabled
            && !settings.config.low_risk_manual_approval
    }

    pub(crate) fn danger_only_authorized(&self, generation: u64) -> bool {
        let settings = self.cfg.read().unwrap_or_else(|p| p.into_inner());
        settings.generation == generation
            && settings.load_error.is_none()
            && settings.config.enabled
            && settings.config.effective_threshold() == config::ApprovalThreshold::DangerousOnly
    }
}

/// AI 审查步骤：输入静态判定，输出合并结果（只会更严，见 verdict::merge）。
///
/// 先处理静态拒绝、敏感输入和输入预算，再尝试复用缓存或调用模型。
/// 权限失效直接阻断。模型失败按配置兜底，默认转人工审批。
pub(crate) async fn review_and_merge(
    state: &crate::state::AppState,
    tool: &str,
    command: &str,
    static_decision: Decision,
    ctx: &ReviewContext<'_>,
    server_id: Option<&str>,
) -> ReviewOutcome {
    let started = Instant::now();
    let (cfg, generation, api_key) = state.reviewer.request_settings(&state.store, &state.vault);
    if !cfg.enabled {
        return ReviewOutcome::plain(static_decision);
    }
    let key_text = api_key
        .as_ref()
        .ok()
        .and_then(Option::as_deref)
        .map(String::as_str);
    let (safe_command, safe_group, safe_name, sensitive_config) = display::with_command_redactors(
        &state.store,
        &state.vault,
        &state.guard,
        key_text,
        |redact, redact_command| {
            (
                redact_command(command),
                ctx.group.map(redact),
                ctx.server_name.map(redact),
                cfg.sensitive_field(redact).is_some(),
            )
        },
    );
    let safe_ctx = ReviewContext {
        group: safe_group.as_deref(),
        server_name: safe_name.as_deref(),
        target_ids: ctx.target_ids,
    };
    let static_str = decision_str(&static_decision);
    let finish = |mut report: Report| {
        // 重置和配置变更与本次提交互斥。旧调用不得回填已重置的日志。
        let settings = state.reviewer.cfg.read().unwrap_or_else(|p| p.into_inner());
        if settings.generation != generation {
            return ReviewOutcome::plain(Decision::Blocked("审查配置已变化，请重新提交".into()));
        }
        if !matches!(report.status, Status::Skipped(_))
            && (!state.vault.is_unlocked() || !state.guard.ai_enabled())
        {
            report.invalidate_access();
        }
        let result = report.command_decision(tool, command, &static_decision, &cfg);
        let elapsed_ms = started.elapsed().as_millis() as i64;
        report.record(
            state,
            History {
                server_id,
                server_name: safe_ctx.server_name.unwrap_or(""),
                tool,
                command,
                safe_command: &safe_command,
                static_verdict: static_str,
                config: &cfg,
            },
            &result,
            elapsed_ms,
        );
        let review_ref = report
            .ai
            .as_ref()
            .ok()
            .filter(|_| !matches!(report.status, Status::Skipped(_)));
        let (stage_status, stage_title) = match (&report.status, &result.decision) {
            (Status::Skipped(_), _) => ("skipped", "未送审"),
            (Status::Degraded(_) | Status::AccessChanged | Status::CallEnded, _) => ("failed", "审查降级"),
            (_, Decision::Blocked(_)) => ("blocked", "AI 审查拦截"),
            (_, Decision::Allow) if result.danger_only_auto() => ("passed", "AI 自动放行"),
            (_, Decision::Allow) if result.low_risk_auto() => ("passed", "低风险自动放行"),
            (_, Decision::Allow) => ("passed", "AI 审查放行"),
            (_, Decision::NeedsApproval(_)) => ("warn", "AI 建议审批"),
        };
        crate::task_trace::emit(
            state,
            "ai_review",
            stage_status,
            stage_title,
            &result.reason(&report),
            Some(serde_json::json!({
                "staticVerdict": static_str,
                "aiVerdict": report.label(),
                "finalVerdict": decision_str(&result.decision),
                "risk": review_ref.map(|r| r.risk.as_str()).unwrap_or(""),
                "categories": review_ref.map(|r| r.categories.clone()).unwrap_or_default(),
                "model": review_ref.map(|r| r.model.as_str()).unwrap_or(&cfg.model),
                "latencyMs": elapsed_ms,
                "tokensIn": report.usage.tokens_in,
                "tokensOut": report.usage.tokens_out,
                "attempts": report.usage.attempts,
                "tokenBudget": report.usage.token_budget,
                "budgetRetried": report.usage.budget_retried,
                "cached": report.cached(),
                "policyMode": result.policy_code(),
                "threshold": cfg.effective_threshold().as_str(),
                "errorCode": report.status.code(),
            })),
        );
        ReviewOutcome {
            low_risk_generation: result.low_risk_auto().then_some(generation),
            danger_only_generation: result.danger_only_auto().then_some(generation),
            ai_note: (!matches!(static_decision, Decision::Blocked(_))).then(|| report.note(&result)),
            decision: result.decision,
        }
    };
    if matches!(static_decision, Decision::Blocked(_)) {
        return finish(Report::skipped("blocked_by_static", "静态规则硬拒"));
    }
    if api_key.is_err() {
        if cfg.failure_policy == config::FailurePolicy::Allow
            && state.guard.sanitize_command(command) != command
        {
            return finish(Report::skipped(
                "credential_input",
                "命令可能含凭据，需人工确认",
            ));
        }
        return finish(Report::failed(
            "key_error",
            "读取审查 API Key 失败，请检查保险库或重新配置密钥",
        ));
    }
    let danger_only = cfg.effective_threshold() == config::ApprovalThreshold::DangerousOnly;
    if (!danger_only && safe_command != command)
        || sensitive_config
        || key_text.is_some_and(|key| check_config_key(&cfg, key).is_err())
    {
        return finish(Report::skipped(
            "credential_input",
            "识别到可能含凭据的命令或审查配置，需人工确认",
        ));
    }
    let payload = match prompt::build_payload(&cfg, tool, &safe_command, &safe_ctx, static_str) {
        Ok(payload) => payload,
        Err(reason) => return finish(Report::skipped("input_budget", &reason)),
    };
    if key_text.is_none() && cfg.requires_key() != Ok(false) {
        return finish(Report::failed("no_key", "未配置审查 API Key"));
    }
    let key = cache::request_key(tool, command, static_str, &cfg, &payload, generation);
    crate::task_trace::emit(
        state,
        "ai_review",
        "running",
        "AI 审查中",
        &format!("模型 {} · 静态判定 {}", cfg.model, static_str),
        Some(serde_json::json!({
            "model": cfg.model,
            "staticVerdict": static_str,
            "threshold": cfg.effective_threshold().as_str(),
        })),
    );
    let call = ModelCall {
        store: &state.store,
        vault: &state.vault,
        guard: &state.guard,
        generation,
        command,
        mode: Mode::Live(&state.review_rate, ctx.target_ids),
        state: Some(state),
    };
    finish(
        state
            .reviewer
            .run_live(call, &cfg, key_text, &payload, key)
            .await,
    )
}
