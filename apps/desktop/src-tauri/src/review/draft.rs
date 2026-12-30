//! 使用未保存的配置调试，仅模拟判定，不执行命令或改变线上缓存、熔断和审查记录。
use super::*;

pub(super) const VALIDATION_SAMPLE: &str = "uptime";

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewTestResult {
    pub ok: bool,
    pub response_received: bool,
    pub latency_ms: u64,
    pub model: String,
    pub static_verdict: &'static str,
    pub ai_verdict: &'static str,
    pub final_verdict: &'static str,
    pub reason: String,
    pub error: String,
    pub error_code: &'static str,
    pub attempts: u32,
    pub token_budget: u32,
    pub budget_retried: bool,
}

impl Reviewer {
    /// 未指定命令时验证固定只读样本。自定义样本先经过本机安全规则，调试仅模拟判定。
    pub(crate) async fn test_draft(
        &self,
        store: &Store,
        vault: &crate::vault::Vault,
        guard: &crate::guard::Guard,
        cfg: ReviewConfig,
        update: KeyUpdate<'_>,
        sample: Option<&str>,
    ) -> Result<ReviewTestResult, String> {
        let mode = if sample.is_none() {
            Mode::Validation
        } else {
            Mode::Draft
        };
        let command = sample.unwrap_or(VALIDATION_SAMPLE).trim();
        if command.is_empty() || command.len() > 65536 {
            return Err("请输入 1 至 65536 字节的调试命令".into());
        }
        let raw = cfg;
        let mut cfg = raw.clone().normalized();
        cfg.validate()?;
        cfg.endpoint()?;
        if cfg.model.is_empty() {
            return Err("请填写审查模型名称".into());
        }
        let (key, generation) = {
            let settings = self.cfg.read().unwrap_or_else(|p| p.into_inner());
            (
                Self::resolve_key(store, vault, &settings.config, &cfg, update)?,
                settings.generation,
            )
        };
        let key = key.as_deref().map(String::as_str);
        let ctx = ReviewContext {
            group: None,
            server_name: None,
            target_ids: &[],
        };
        let static_decision = mode.evaluate(guard, command);
        let static_verdict = decision_str(&static_decision);
        let started = Instant::now();
        let report = if matches!(static_decision, Decision::Blocked(_)) {
            Report::skipped("blocked_by_static", "本机静态规则已拦截此样本")
        } else if display::with_command_redactors(
            store,
            vault,
            guard,
            key,
            |redact, redact_command| {
                redact_command(command) != command || raw.sensitive_field(redact).is_some()
            },
        ) {
            Report::skipped(
                "credential_input",
                "样本或服务配置可能包含凭据，按本地策略转人工确认",
            )
        } else {
            match prompt::build_payload(
                &cfg,
                shared::action::MCP_EXEC_COMMAND,
                command,
                &ctx,
                static_verdict,
            ) {
                Err(reason) => Report::skipped("input_budget", &reason),
                Ok(payload) => {
                    let deadline = started + Duration::from_millis(u64::from(cfg.timeout_ms));
                    self.call_model(
                        ModelCall {
                            store,
                            vault,
                            guard,
                            generation,
                            command,
                            mode,
                            state: None,
                        },
                        &cfg,
                        key,
                        &payload,
                        deadline,
                    )
                    .await
                }
            }
        };
        // 自定义试审模拟启用后的策略，固定连通性样本仍验证模型是否真的判为放行。
        // 仅修改隔离的草稿，不改变当前审查状态或产生执行授权。
        cfg.enabled = sample.is_some();
        let final_decision = report.command_decision(
            shared::action::MCP_EXEC_COMMAND,
            command,
            &static_decision,
            &cfg,
        );
        let mut error_code = report.status.code();
        let error = match report.status {
            Status::Degraded(_) | Status::AccessChanged | Status::CallEnded => report.reason(),
            Status::Valid if sample.is_none() && report.label() != "allow" => {
                error_code = "unexpected_verdict";
                "只读样本 uptime 的预期判定为放行".into()
            }
            _ => String::new(),
        };
        let model = match &report.ai {
            Ok(review) => review.model.clone(),
            Err(_) => display::with_redactor(store, vault, guard, key, |redact| redact(&cfg.model)),
        };
        Ok(ReviewTestResult {
            ok: error_code.is_empty(),
            static_verdict,
            response_received: report.usage.received,
            latency_ms: started.elapsed().as_millis() as u64,
            model,
            ai_verdict: report.label(),
            final_verdict: decision_str(&final_decision.decision),
            reason: final_decision.reason(&report),
            error,
            error_code,
            attempts: report.usage.attempts,
            token_budget: report.usage.token_budget,
            budget_retried: report.usage.budget_retried,
        })
    }
}
