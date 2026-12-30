//! 正式审查统一写入审计与结构化日志。只记录安全摘要、稳定状态码和调用计数。
use super::{cache::cache_key, decision_str, display_text, model::CommandDecision, Report, ReviewConfig, Status};
use crate::{state::AppState, store::ReviewLogRow, text};

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub(super) struct History<'a> {
    pub server_id: Option<&'a str>,
    pub server_name: &'a str,
    pub tool: &'a str,
    pub command: &'a str,
    pub safe_command: &'a str,
    pub static_verdict: &'a str,
    pub config: &'a ReviewConfig,
}

impl Report {
    fn audit_outcome(&self, suffix: &str) -> String {
        match self.status {
            Status::Skipped(code) => format!("ok:ai_review:skipped:{code}"),
            Status::Degraded(_) | Status::AccessChanged | Status::CallEnded => {
                format!("ai_review:degraded:{}", self.status.code())
            }
            Status::Valid => {
                let cached = if self.cached() { "cached:" } else { "" };
                format!("ok:ai_review:{cached}{}{suffix}", self.label())
            }
        }
    }

    pub fn record(
        &self,
        state: &AppState,
        history: History<'_>,
        result: &CommandDecision,
        elapsed_ms: i64,
    ) {
        let History {
            server_id,
            server_name,
            tool,
            command,
            safe_command,
            static_verdict,
            config,
        } = history;
        // 参数语义仅用于决定能否送审。写入审计和历史前按通用规则重新脱敏，再截断。
        let digest = text::summary(
            &state.guard.sanitize(safe_command),
            text::COMMAND_DIGEST_MAX,
        );
        crate::ops::audit(
            state,
            "ai",
            server_id,
            shared::action::AI_REVIEW,
            &text::truncate(&format!("{tool}: {digest}"), text::AUDIT_DETAIL_MAX),
            &self.audit_outcome(result.audit_suffix()),
        );
        let review = self
            .ai
            .as_ref()
            .ok()
            .filter(|_| !matches!(self.status, Status::Skipped(_)));
        let row = ReviewLogRow {
            ts: chrono::Utc::now().to_rfc3339(),
            session: display_text(state, &crate::ops::current_session()),
            request_id: display_text(state, &crate::ipc::request_id().unwrap_or_default()),
            tool: tool.to_string(),
            server_id: server_id.map(|s| display_text(state, s)),
            server_name: text::summary(server_name, text::SERVER_NAME_MAX),
            command_hash: to_hex(&cache_key(tool, command, static_verdict, config)),
            command_digest: digest,
            static_verdict: static_verdict.to_string(),
            ai_verdict: self.label().to_string(),
            final_verdict: decision_str(&result.decision).to_string(),
            risk: review
                .map(|r| r.risk.as_str().to_owned())
                .unwrap_or_default(),
            reason: text::summary(&result.reason(self), text::ERROR_MAX),
            categories: review.map(|r| r.categories.clone()).unwrap_or_default(),
            model: review.map(|r| r.model.clone()).unwrap_or_default(),
            latency_ms: elapsed_ms,
            tokens_in: self.usage.tokens_in,
            tokens_out: self.usage.tokens_out,
            attempts: i64::from(self.usage.attempts),
            token_budget: i64::from(self.usage.token_budget),
            budget_retried: self.usage.budget_retried,
            cached: self.cached(),
            error: self.status.code().to_string(),
        };
        if let Err(e) = state.store.insert_review_log(&row) {
            eprintln!("审查日志写入失败: {e}");
        }
    }
}

/// 审查日志条目（`ai_review_log` 的查询形态）。
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewEntry {
    pub id: i64,
    pub ts: String,
    pub request_id: String,
    pub tool: String,
    pub server_name: String,
    pub command_digest: String,
    pub static_verdict: String,
    /// AI 原始判定：allow | review | deny | error | skipped
    pub ai_verdict: String,
    /// 合并后的最终判定：allow | approval | blocked
    pub final_verdict: String,
    pub risk: String,
    pub reason: String,
    pub categories: Vec<String>,
    pub model: String,
    pub latency_ms: i64,
    pub tokens_in: i64,
    pub tokens_out: i64,
    pub attempts: i64,
    pub token_budget: i64,
    pub budget_retried: bool,
    pub cached: bool,
    pub error: String,
}

impl ReviewEntry {
    /// 历史记录可能存于脱敏规则升级前，展示前重新净化所有自由文本。
    pub(crate) fn sanitize(&mut self, redact: &dyn Fn(&str) -> String) {
        self.server_name = redact(&self.server_name);
        self.command_digest = redact(&self.command_digest);
        self.reason = redact(&self.reason);
        self.model = redact(&self.model);
        for category in &mut self.categories {
            *category = redact(category);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guard::Decision;
    use crate::review::{config::FailurePolicy, verdict};

    #[test]
    fn low_risk_auto_keeps_original_recommendation_and_separate_audit_marker() {
        let cfg = ReviewConfig {
            enabled: true,
            low_risk_manual_approval: false,
            ..Default::default()
        };
        let review = verdict::parse(
            r#"{"verdict":"review","risk":"low","reason":"查询磁盘","categories":[]}"#,
        ).unwrap();
        for (cached, code) in [
            (false, "ok:ai_review:review:low_risk_auto"),
            (true, "ok:ai_review:cached:review:low_risk_auto"),
        ] {
            let report = Report::valid(verdict::AiReview { cached, ..review.clone() });
            for tool in [shared::action::MCP_EXEC_COMMAND, shared::action::MCP_EXEC_BATCH] {
                let result = report.command_decision(tool, "df -h /", &Decision::Allow, &cfg);
                assert!(matches!(result.decision, Decision::Allow) && result.low_risk_auto());
                assert_eq!(report.label(), "review");
                assert_eq!(report.audit_outcome(result.audit_suffix()), code);
                assert!(result.reason(&report).contains("查询磁盘"));
                assert!(result.reason(&report).contains("低风险设置"));
            }
        }
    }

    #[test]
    fn skip_failure_and_cache_keep_distinct_codes_and_notes() {
        let cfg = ReviewConfig {
            failure_policy: FailurePolicy::Allow,
            ..Default::default()
        };
        let note = |report: &Report| {
            report.note(&report.command_decision(
                shared::action::MCP_EXEC_COMMAND, "uptime", &Decision::Allow, &cfg,
            ))
        };
        let skip = Report::skipped("credential_input", "疑似凭据");
        assert_eq!(
            skip.audit_outcome(""),
            "ok:ai_review:skipped:credential_input"
        );
        assert_eq!(note(&skip).verdict, "local");
        assert!(matches!(
            skip.decision(&Decision::Allow, &cfg),
            Decision::NeedsApproval(_)
        ));
        let mut error = Report::failed("empty_output", "模型正文为空");
        assert_eq!(error.audit_outcome(""), "ai_review:degraded:empty_output");
        assert_eq!(note(&error).verdict, "error");
        assert!(matches!(
            error.decision(&Decision::NeedsApproval("待审批".into()), &cfg),
            Decision::NeedsApproval(_)
        ));
        error.invalidate_access();
        assert!(matches!(
            error.decision(&Decision::Allow, &cfg),
            Decision::Blocked(_)
        ));
        assert_eq!(error.audit_outcome(""), "ai_review:degraded:access_changed");
        let mut review =
            verdict::parse(r#"{"verdict":"allow","risk":"low","reason":"只读","categories":[]}"#)
                .unwrap();
        review.cached = true;
        let cached = Report::valid(review);
        assert_eq!(cached.audit_outcome(""), "ok:ai_review:cached:allow");
        assert!(note(&cached).cached);
    }
}
