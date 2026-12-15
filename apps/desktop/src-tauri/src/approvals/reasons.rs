//! 审批卡和历史统计共用原因分类。任何未识别的规则或模型文本均不回显。
use crate::guard::GuardRules;
use serde::Serialize;
use std::collections::HashMap;
use std::sync::LazyLock;

#[derive(Clone, Debug, Serialize)]
pub(crate) struct ApprovalStats {
    pub total: usize,
    pub reasons: Vec<ReasonCount>,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct ReasonCount {
    pub label: String,
    pub count: usize,
}

impl ApprovalStats {
    pub(crate) fn from_counts(counts: HashMap<String, usize>) -> Self {
        let mut reasons: Vec<_> = counts
            .into_iter()
            .map(|(label, count)| ReasonCount { label, count })
            .collect();
        reasons.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.label.cmp(&b.label)));
        Self {
            total: reasons.iter().map(|item| item.count).sum(),
            reasons,
        }
    }
}

const REVIEW_REASONS: &[(&str, &[&str])] = &[
    ("疑似凭据", &["credential_input"]),
    ("输入超出预算", &["input_budget"]),
    (
        "审查超时",
        &[
            "timeout", "connect_timeout", "queue_timeout", "deadline_elapsed",
            "response_timeout", "read_timeout", "provider_timeout",
        ],
    ),
    ("审查服务熔断", &["breaker"]),
    ("审查限流", &["rate_limited", "provider_rate_limited"]),
    (
        "审查请求配置异常",
        &["invalid_endpoint", "request_build", "client_init"],
    ),
    ("审查请求失败", &["http_error", "call_failed"]),
    (
        "审查输出异常",
        &[
            "truncated",
            "empty_output",
            "response_too_large",
            "invalid_encoding",
            "format",
            "parse",
            "invalid_json",
            "invalid_finish",
        ],
    ),
    (
        "审查密钥或认证异常",
        &["key_error", "no_key", "auth_failed"],
    ),
];
const UNAVAILABLE: &str = "审查服务不可用";

pub(crate) fn review_reason(code: &str) -> &'static str {
    REVIEW_REASONS
        .iter()
        .find_map(|(label, codes)| codes.contains(&code).then_some(*label))
        .unwrap_or(UNAVAILABLE)
}

/// 只保留内置规则名称。用户规则本身可能含有路径、地址或其他敏感数据。
fn rule_label(rule: &str) -> String {
    static RULES: LazyLock<Vec<String>> = LazyLock::new(|| GuardRules::default().approval);
    let known = RULES
        .iter()
        .map(|s| s.trim())
        .find(|name| name.eq_ignore_ascii_case(rule.trim()))
        .unwrap_or("自定义");
    format!("静态规则 · {known}")
}

/// 旧版本把跳过模型的本地判断记为 AI 建议。仅对原本由审查触发的记录，按同一
/// 请求的审查状态纠正归因。静态审批的后台意见即使更晚到达，也不改变原始原因。
pub(crate) fn reason_label(outcome: &str, review: Option<&str>) -> String {
    let reason = outcome.strip_prefix("batch:").unwrap_or(outcome);
    if let Some(rule) = reason
        .strip_prefix("命中需审批规则「")
        .and_then(|r| r.strip_suffix('」'))
        .or_else(|| reason.strip_prefix("静态规则 · "))
    {
        return rule_label(rule);
    }
    if let Some((label, _)) = REVIEW_REASONS.iter().find(|(label, _)| reason == *label) {
        return (*label).into();
    }
    let label = match reason {
        "file_write" | "写入文件" => "写入文件",
        "文件输出重定向" => "文件输出重定向",
        "file_append" | "追加文件" => "追加文件",
        "file_upload" | "上传文件" => "上传文件",
        "file_restore" | "恢复文件" => "恢复文件",
        "file_read" | "读取文件" => "读取文件",
        "observe" | "观测操作" => "观测操作",
        "service_recovery" | "服务启动与条件回退" => "服务启动与条件回退",
        "严格分组" | "严格分组要求人工审批" | "批量目标包含严格分组服务器：整批需人工审批" => {
            "严格分组"
        }
        ".env 环境文件" => ".env 环境文件",
        ".pem 证书或私钥" => ".pem 证书或私钥",
        "SSH 密钥目录" => "SSH 密钥目录",
        _ if reason.starts_with("命令涉及 .env") || reason.starts_with("读取 .env") => {
            ".env 环境文件"
        }
        "systemd 环境文件" => "systemd 环境文件",
        _ if reason.starts_with("读取 systemd 环境文件") => "systemd 环境文件",
        _ if reason.starts_with("命令涉及 .pem") || reason.starts_with("读取 .pem") => {
            ".pem 证书或私钥"
        }
        _ if reason.starts_with("命令涉及 SSH 密钥目录") => "SSH 密钥目录",
        "AI 建议人工确认" => "AI 建议人工确认",
        _ if reason.starts_with("AI 建议拒绝") => "AI 建议拒绝",
        _ if reason.starts_with("AI 审查建议人工确认") || reason.starts_with("AI 审查暂不可用") =>
        {
            let code = review.and_then(|s| {
                s.strip_prefix("ok:ai_review:skipped:")
                    .or_else(|| s.strip_prefix("ai_review:degraded:"))
            });
            match code {
                Some(code) => review_reason(code),
                None if reason.starts_with("AI 审查暂不可用") => UNAVAILABLE,
                None => "AI 建议人工确认",
            }
        }
        UNAVAILABLE => UNAVAILABLE,
        _ => "其他审批",
    };
    label.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_request_errors_and_invalid_responses_are_not_service_outages() {
        for (code, label) in [
            ("invalid_endpoint", "审查请求配置异常"),
            ("request_build", "审查请求配置异常"),
            ("client_init", "审查请求配置异常"),
            ("http_error", "审查请求失败"),
            ("call_failed", "审查请求失败"),
            ("response_too_large", "审查输出异常"),
            ("invalid_encoding", "审查输出异常"),
            ("provider_unavailable", "审查服务不可用"),
            ("response_timeout", "审查超时"),
            ("read_timeout", "审查超时"),
            ("provider_timeout", "审查超时"),
            ("deadline_elapsed", "审查超时"),
        ] {
            // 新版审批卡直接使用原因，旧审计按批量或单机请求的错误码恢复分类。
            assert_eq!(review_reason(code), label);
            assert_eq!(reason_label(label, None), label);
            assert_eq!(
                reason_label(
                    "batch:AI 审查暂不可用，已转人工确认",
                    Some(&format!("ai_review:degraded:{code}"))
                ),
                label,
            );
        }
    }

    #[test]
    fn only_known_reasons_are_published_and_new_labels_are_stable() {
        for (outcome, expected) in [
            ("batch:命中需审批规则「DD」", "静态规则 · dd"),
            ("命中需审批规则「fixture-secret」", "静态规则 · 自定义"),
            (
                "命令涉及 .env 环境文件（可能含凭据），需人工确认",
                ".env 环境文件",
            ),
            (
                "读取 .pem 文件（证书或私钥，可能含凭据）需人工确认",
                ".pem 证书或私钥",
            ),
            ("批量目标包含严格分组服务器：整批需人工审批", "严格分组"),
            (
                "读取 systemd 环境文件（可能含凭据）需人工确认",
                "systemd 环境文件",
            ),
            ("AI 审查建议人工确认：fixture-secret", "AI 建议人工确认"),
            ("AI 建议拒绝（high）：fixture-secret", "AI 建议拒绝"),
            ("fixture-secret", "其他审批"),
        ] {
            let label = reason_label(outcome, None);
            assert_eq!(label, expected);
            assert_eq!(reason_label(&label, None), label);
        }
        assert_eq!(
            reason_label(
                "AI 审查暂不可用，已转人工确认：等待响应",
                Some("ai_review:degraded:timeout")
            ),
            "审查超时"
        );
        assert_eq!(
            reason_label("file_write", Some("ai_review:degraded:timeout")),
            "写入文件"
        );
    }
}
