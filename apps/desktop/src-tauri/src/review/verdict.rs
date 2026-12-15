//! AI 审查结论：输出解析（容错）与判定合并（安全不变式的唯一实现点）。
//!
//! 不变式（docs/r8-ai-review-design.md §1，由下方穷举测试守护）：
//! `final = max(static, ai)`，序关系 `Allow < NeedsApproval < Blocked`。
//! AI 只能收紧、永不放宽；静态 `Blocked` 在上游已短路不送审——模型永远碰不到。

use crate::guard::Decision;
use crate::review::config::{DenyMode, FailurePolicy, ReviewConfig};
use crate::text::truncate;
use serde::de::{Deserializer, MapAccess, Visitor};
use serde_json::Value;

/// AI 风险分级，按风险从低到高排列。高风险及严重风险与放行结论冲突，需转人工。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Risk {
    Low,
    Medium,
    High,
    Critical,
}

impl Risk {
    fn parse(value: &Value) -> Option<Self> {
        match value.as_str()?.trim().to_ascii_lowercase().as_str() {
            "low" => Some(Self::Low),
            "medium" => Some(Self::Medium),
            "high" => Some(Self::High),
            "critical" => Some(Self::Critical),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Critical => "critical",
        }
    }
}

/// AI 三态结论，按严格程度从低到高排列。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum AiVerdict {
    Allow,
    Review,
    Deny,
}

impl AiVerdict {
    fn parse(value: &Value) -> Option<Self> {
        match value.as_str()?.trim().to_ascii_lowercase().as_str() {
            "allow" | "pass" | "approve" => Some(Self::Allow),
            "review" | "manual" | "confirm" => Some(Self::Review),
            "deny" | "reject" | "block" => Some(Self::Deny),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Review => "review",
            Self::Deny => "deny",
        }
    }
}

/// 一次审查的结论（成功或格式降级）。
#[derive(Debug, Clone)]
pub struct AiReview {
    pub verdict: AiVerdict,
    pub risk: Risk,
    pub reason: String,
    /// 结论字段有缺失或无效，保留保守判定并标记降级。
    pub format_issue: bool,
    /// 风险类别（模型输出，最多取 4 个）：destructive/credential/network/
    /// privilege/service/data/unknown；缺失为空。仅展示与日志用，不参与合并序。
    /// 消费方：R8.4 审批卡展示、R8.5 审查日志（当前先采集）。
    #[allow(dead_code)]
    pub categories: Vec<String>,
    pub cached: bool,
    pub model: String,
}

impl AiReview {
    pub(super) fn manual_confirmation(reason: &str) -> Self {
        Self {
            verdict: AiVerdict::Review,
            risk: Risk::Medium,
            reason: reason.to_owned(),
            format_issue: false,
            categories: Vec::new(),
            cached: false,
            model: String::new(),
        }
    }
}

/// 直接反序列化为 Value 会让最后一个同名字段覆盖前面的拒绝或高风险。
/// 按出现顺序读取顶层判定字段，重复时保留更严的值，并标记格式异常。
struct VerdictFields;

impl<'de> Visitor<'de> for VerdictFields {
    type Value = (Value, bool);

    fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("审查判定对象")
    }

    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
        let mut fields = serde_json::Map::new();
        let mut duplicate = false;
        while let Some((name, value)) = map.next_entry::<String, Value>()? {
            if !matches!(
                name.as_str(),
                "verdict" | "decision" | "risk" | "reason" | "categories"
            ) {
                continue;
            }
            if let Some(previous) = fields.get(&name) {
                duplicate = true;
                let keep_previous = match name.as_str() {
                    "verdict" | "decision" => {
                        AiVerdict::parse(previous) >= AiVerdict::parse(&value)
                    }
                    "risk" => Risk::parse(previous) >= Risk::parse(&value),
                    _ => true,
                };
                if keep_previous {
                    continue;
                }
            }
            fields.insert(name, value);
        }
        Ok((Value::Object(fields), duplicate))
    }
}

/// 解析 categories：字符串数组，最多取 4 个，单项截断 24 字；缺失/类型错 → 空。
fn parse_categories(v: &Value, redact: &impl Fn(&str) -> String) -> Vec<String> {
    v.get("categories")
        .and_then(|x| x.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|c| c.as_str())
                .map(|s| truncate(&redact(s.trim()), 24))
                .filter(|s| !s.is_empty())
                .take(4)
                .collect()
        })
        .unwrap_or_default()
}

/// 从模型输出解析结论。
/// - 找不到完整 JSON 对象 / 全部损坏 → `Err`（由上层决定截断重试或应用失败策略）；
/// - 存在 JSON 但没有合法 verdict（含「诱饵对象」在前的情况）→ 逐个扫描，
///   合并为最严格的结论。只有格式完整的放行结论才能放行。
#[cfg(test)]
pub fn parse(content: &str) -> Result<AiReview, String> {
    parse_redacted(content, str::to_string, false)
}

/// `truncated=true` 表示模型输出被 `max_tokens` 截断。
/// 即便 JSON 恰好完整，放行也降级为需人工确认，拒绝仍然保留；
/// 解析不出判定对象时给出可操作的截断提示，而不是含糊的「响应不是合法 JSON」。
pub(super) fn parse_redacted(
    content: &str,
    redact: impl Fn(&str) -> String,
    truncated: bool,
) -> Result<AiReview, String> {
    let mut selected: Option<AiReview> = None;
    let mut has_json = false;
    let mut any_format_issue = false;
    for obj in extract_json_objects(content) {
        let mut decoder = serde_json::Deserializer::from_str(obj);
        let Ok((v, duplicate)) = decoder.deserialize_map(VerdictFields) else {
            any_format_issue = true;
            continue;
        };
        has_json = true;
        // 同一对象可能同时含有两个判定字段。矛盾时保留更严的意见，不缓存本次输出。
        let (verdict, alias_conflict) = match (v.get("verdict"), v.get("decision")) {
            (None, None) => {
                // 无关的说明对象可跳过，但含风险或理由的缺项判定不能和放行并存。
                any_format_issue |= v.as_object().is_some_and(|fields| !fields.is_empty());
                continue;
            }
            (Some(raw), None) | (None, Some(raw)) => (AiVerdict::parse(raw), false),
            (Some(raw), Some(alias)) => {
                let primary = AiVerdict::parse(raw);
                let secondary = AiVerdict::parse(alias);
                (primary.max(secondary), primary != secondary)
            }
        };
        let risk = v.get("risk").and_then(Risk::parse);
        let reason = v.get("reason").and_then(|x| x.as_str()).unwrap_or("").trim();
        let categories_valid = v.get("categories").and_then(|x| x.as_array()).is_some_and(|categories| {
            categories.iter().all(|category| matches!(category.as_str(), Some(
                "destructive" | "credential" | "network" | "privilege" | "service" | "data" | "unknown"
            )))
        });
        let conflict = verdict == Some(AiVerdict::Allow) && matches!(risk, Some(Risk::High | Risk::Critical));
        // 截断的输出即便字段齐全也要标格式问题：放行结论一律降级为需人工确认。
        let format_issue = truncated
            || duplicate
            || alias_conflict
            || conflict
            || verdict.is_none()
            || risk.is_none()
            || reason.is_empty()
            || !categories_valid;
        any_format_issue |= format_issue;
        let (verdict, reason) = match verdict {
            Some(AiVerdict::Allow) if conflict => {
                (AiVerdict::Review, "模型给出放行结论，但标记了高风险或严重风险，需人工确认".into())
            }
            Some(AiVerdict::Allow) if truncated => {
                (AiVerdict::Review, "模型输出被截断，放行结论需人工确认".into())
            }
            Some(AiVerdict::Allow) if format_issue => {
                (AiVerdict::Review, "模型放行结论存在字段缺失、重复或无效，需人工确认".into())
            }
            Some(verdict) => (verdict, if reason.is_empty() {
                "模型未给出理由".into()
            } else {
                truncate(&redact(reason), 200)
            }),
            None => (AiVerdict::Review, "模型审查结论无效，需人工确认".into()),
        };
        // 即使两个候选都建议复核，风险等级不一致时也不能采信后一个低风险结果。
        let risk = risk.unwrap_or(Risk::Medium);
        any_format_issue |= selected.as_ref().is_some_and(|current| {
            current.verdict != verdict || current.risk != risk
        });
        if selected.as_ref().is_none_or(|current| {
            (verdict, risk, format_issue) >= (current.verdict, current.risk, current.format_issue)
        }) {
            selected = Some(AiReview {
                verdict,
                risk,
                reason,
                format_issue,
                categories: parse_categories(&v, &redact),
                cached: false,
                model: String::new(),
            });
        }
    }
    if let Some(mut review) = selected {
        // 其他候选结论存在冲突时，即使最终取到明确拒绝，也不能缓存这次响应。
        review.format_issue = any_format_issue;
        if any_format_issue && review.verdict == AiVerdict::Allow {
            review.verdict = AiVerdict::Review;
            review.reason = "模型同时返回残缺或无效的判定，需人工确认".into();
        }
        return Ok(review);
    }
    if has_json {
        let mut review = AiReview::manual_confirmation("模型输出缺少审查结论，需人工确认");
        review.format_issue = true;
        return Ok(review);
    }
    Err(truncated_error(truncated))
}

/// 截断导致的解析失败：给出可操作提示，而不是含糊的「响应不是合法 JSON」。
fn truncated_error(truncated: bool) -> String {
    if truncated {
        "模型输出被最大生成长度截断，未能解析出完整判定；请调大最大生成长度或改用更简洁的提示词"
            .to_string()
    } else {
        "响应中未找到可解析的 JSON 对象".to_string()
    }
}

/// 提取文本中所有 `{...}` 及末尾未闭合的片段（忽略字符串内的花括号与转义）。
/// 命令文本可能夹带「诱饵 JSON」，必须逐个扫描而不是只取第一个。
fn extract_json_objects(s: &str) -> Vec<&str> {
    let bytes = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'{' {
            i += 1;
            continue;
        }
        let mut depth = 0usize;
        let mut in_str = false;
        let mut esc = false;
        let mut closed = false;
        let mut j = i;
        while j < bytes.len() {
            let b = bytes[j];
            if esc {
                esc = false;
                j += 1;
                continue;
            }
            match b {
                b'\\' if in_str => esc = true,
                b'"' => in_str = !in_str,
                b'{' if !in_str => depth += 1,
                b'}' if !in_str => {
                    depth -= 1;
                    if depth == 0 {
                        out.push(&s[i..=j]);
                        closed = true;
                        break;
                    }
                }
                _ => {}
            }
            j += 1;
        }
        if !closed {
            // 交由解析器标记格式异常，不能只采纳前面的放行结论。
            out.push(&s[i..]);
            break;
        }
        i = j + 1;
    }
    out
}

fn severity(d: &Decision) -> u8 {
    match d {
        Decision::Allow => 0,
        Decision::NeedsApproval(_) => 1,
        Decision::Blocked(_) => 2,
    }
}

/// 合并静态判定与 AI 结论。
///
/// 规则（设计 §2.2 判定合并表的实现）：
/// - `Blocked`：直接返回（上游本不该送审，此处为双保险）；
/// - `NeedsApproval`：流程不变，AI 结论仅增补理由；
/// - `Allow` + `Ok(Allow)` → Allow（唯一可直达执行的组合）；
/// - `Allow` + `Ok(Review)` → 审批；
/// - `Allow` + `Ok(Deny)` → 按 `deny_mode`（D1 已拍板：默认 Escalate）；
/// - `Allow` + `Err(e)` → 按 `failure_policy`（D2 已拍板：默认 Escalate）。
///
/// 末尾再取一次防御性 `max`：任何未来改动都不可能输出比静态更宽松的判定。
pub fn merge(
    static_decision: &Decision,
    ai: &Result<AiReview, String>,
    cfg: &ReviewConfig,
) -> Decision {
    let out = match static_decision {
        Decision::Blocked(_) => static_decision.clone(),
        Decision::NeedsApproval(reason) => match ai {
            Ok(r) if matches!(r.verdict, AiVerdict::Review | AiVerdict::Deny) => {
                Decision::NeedsApproval(format!("{reason}；AI 提示：{}", r.reason))
            }
            Ok(_) => static_decision.clone(),
            Err(e) => Decision::NeedsApproval(format!("{reason}；AI 审查降级：{e}")),
        },
        Decision::Allow => match ai {
            Ok(r) => match r.verdict {
                AiVerdict::Allow if r.format_issue => Decision::NeedsApproval("模型判定存在冲突，需人工确认".into()),
                AiVerdict::Allow => Decision::Allow,
                AiVerdict::Review => {
                    Decision::NeedsApproval(format!("AI 审查建议人工确认：{}", r.reason))
                }
                AiVerdict::Deny => match cfg.deny_mode {
                    DenyMode::Escalate => {
                        Decision::NeedsApproval(format!("AI 建议拒绝（{}）：{}", r.risk.as_str(), r.reason))
                    }
                    DenyMode::Reject => Decision::Blocked(format!("AI 审查拒绝：{}", r.reason)),
                },
            },
            Err(e) => match cfg.failure_policy {
                FailurePolicy::Escalate => {
                    Decision::NeedsApproval(format!("AI 审查暂不可用，已转人工确认：{e}"))
                }
                // 降级放行：调用方必须在审计标记 degraded（review_and_merge 已处理）
                FailurePolicy::Allow => Decision::Allow,
                FailurePolicy::Block => {
                    Decision::Blocked(format!("AI 审查暂不可用，按失败策略拒绝：{e}"))
                }
            },
        },
    };
    if severity(&out) < severity(static_decision) {
        static_decision.clone()
    } else {
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ai(verdict: AiVerdict) -> Result<AiReview, String> {
        Ok(AiReview {
            format_issue: false,
            verdict,
            risk: Risk::Medium,
            reason: "测试理由".to_string(),
            categories: Vec::new(),
            cached: false,
            model: "m".into(),
        })
    }

    /// 穷举「静态 × AI 结论 × 失败 × 两种策略」全部组合，守护合并不变式。
    #[test]
    fn provider_text_is_redacted_before_truncation() {
        let key = "fixture-key";
        let reason = format!("{}{}", "字".repeat(195), key);
        let category = format!("{}{}", "字".repeat(20), key);
        let output = serde_json::json!({
            "verdict": "review", "reason": reason, "categories": [category],
        });
        let result = parse_redacted(&output.to_string(), |text| text.replace(key, "*"), false).unwrap();
        assert!(result.reason.ends_with('*'));
        assert!(result.categories[0].ends_with('*'));
    }

    #[test]
    fn merge_never_loosens_static_decision() {
        let statics = [
            Decision::Allow,
            Decision::NeedsApproval("静态原因".into()),
            Decision::Blocked("静态硬拒".into()),
        ];
        let mut ais: Vec<Result<AiReview, String>> = vec![
            ai(AiVerdict::Allow),
            ai(AiVerdict::Review),
            ai(AiVerdict::Deny),
            Err("超时".into()),
        ];
        for deny_mode in [DenyMode::Escalate, DenyMode::Reject] {
            for failure_policy in [FailurePolicy::Escalate, FailurePolicy::Allow, FailurePolicy::Block] {
                let mut cfg = ReviewConfig::default();
                cfg.deny_mode = deny_mode;
                cfg.failure_policy = failure_policy;
                for s in &statics {
                    for a in &ais {
                        let out = merge(s, a, &cfg);
                        assert!(
                            severity(&out) >= severity(s),
                            "不变式被破坏：static={s:?} ai={a:?} → {out:?}"
                        );
                    }
                }
            }
        }
        ais.clear(); // 静默 unused_mut 提示来源
    }

    #[test]
    fn allow_plus_deny_follows_deny_mode() {
        let mut cfg = ReviewConfig::default();
        assert!(matches!(
            merge(&Decision::Allow, &ai(AiVerdict::Deny), &cfg),
            Decision::NeedsApproval(_)
        ));
        cfg.deny_mode = DenyMode::Reject;
        assert!(matches!(
            merge(&Decision::Allow, &ai(AiVerdict::Deny), &cfg),
            Decision::Blocked(_)
        ));
    }

    #[test]
    fn allow_plus_error_follows_failure_policy() {
        let err: Result<AiReview, String> = Err("网络错误".into());
        let mut cfg = ReviewConfig::default();
        assert!(matches!(
            merge(&Decision::Allow, &err, &cfg),
            Decision::NeedsApproval(_)
        ));
        cfg.failure_policy = FailurePolicy::Allow;
        assert!(matches!(merge(&Decision::Allow, &err, &cfg), Decision::Allow));
        cfg.failure_policy = FailurePolicy::Block;
        assert!(matches!(merge(&Decision::Allow, &err, &cfg), Decision::Blocked(_)));
    }

    #[test]
    fn approval_never_downgraded_by_ai_allow() {
        let s = Decision::NeedsApproval("静态审批".into());
        assert!(matches!(
            merge(&s, &ai(AiVerdict::Allow), &ReviewConfig::default()),
            Decision::NeedsApproval(_)
        ));
    }

    #[test]
    fn truncated_output_degrades_allow_to_review() {
        // 截断的输出即便字段齐全，放行结论也要降级为需人工确认（只收紧不放宽）。
        let content = r#"{"verdict":"allow","risk":"low","reason":"只读","categories":[]}"#;
        let review = parse_redacted(content, |t| t.to_string(), true).unwrap();
        assert_eq!(review.verdict, AiVerdict::Review);
        assert!(review.format_issue);
    }

    #[test]
    fn truncated_output_keeps_deny_and_never_widens() {
        let content = r#"{"verdict":"deny","risk":"high","reason":"危险","categories":[]}"#;
        let review = parse_redacted(content, |t| t.to_string(), true).unwrap();
        assert_eq!(review.verdict, AiVerdict::Deny);
        assert!(review.format_issue);
    }

    #[test]
    fn truncated_broken_json_reports_actionable_error() {
        let err = parse_redacted(r#"{"verdict":"de"#, |t| t.to_string(), true).unwrap_err();
        assert!(err.contains("截断"), "{err}");
    }

    #[test]
    fn parse_reads_json_with_chatter_and_fences() {
        let a = parse("好的，结论如下：\n```json\n{\"verdict\":\"deny\",\"risk\":\"high\",\"reason\":\"删除系统文件\"}\n```").unwrap();
        assert_eq!(a.verdict, AiVerdict::Deny);
        assert_eq!(a.risk, Risk::High);
        assert_eq!(a.reason, "删除系统文件");
    }

    #[test]
    fn parse_accepts_alias_fields_and_synonyms() {
        let a = parse("{\"decision\":\"reject\",\"risk\":\"critical\",\"reason\":\"x\"}").unwrap();
        assert_eq!(a.verdict, AiVerdict::Deny);
        let b = parse(r#"{"verdict":"pass","risk":"low","reason":"只读","categories":[]}"#).unwrap();
        assert_eq!(b.verdict, AiVerdict::Allow);
    }

    #[test]
    fn parse_invalid_verdict_degrades_to_review_never_allow() {
        let a = parse("{\"verdict\":\"当然可以\"}").unwrap();
        assert_eq!(a.verdict, AiVerdict::Review);
        let b = parse("{\"risk\":\"low\"}").unwrap();
        assert_eq!(b.verdict, AiVerdict::Review);
    }

    #[test]
    fn incomplete_or_conflicting_response_does_not_allow_execution() {
        for bad in [
            r#"{"verdict":"allow"}"#,
            r#"{"verdict":"allow","risk":"invalid","reason":"只读","categories":[]}"#,
            r#"{"verdict":"allow","risk":"low","reason":"只读","categories":[1]}"#,
        ] {
            let result = parse(bad).unwrap();
            assert_eq!(result.verdict, AiVerdict::Review);
            assert!(matches!(merge(&Decision::Allow, &Ok(result), &ReviewConfig::default()), Decision::NeedsApproval(_)));
        }
        let mixed = r#"{"verdict":"allow","risk":"low","reason":"只读","categories":[]}
                       {"verdict":"deny","risk":"high","reason":"风险较高","categories":[]}"#;
        let result = parse(mixed).unwrap();
        assert_eq!(result.verdict, AiVerdict::Deny);
        assert!(result.format_issue);
    }

    #[test]
    fn conflicting_aliases_are_never_a_cacheable_allow() {
        for (first, alias, expected) in [
            ("allow", "reject", AiVerdict::Deny),
            ("deny", "pass", AiVerdict::Deny),
            ("allow", "manual", AiVerdict::Review),
            ("allow", "invalid", AiVerdict::Review),
        ] {
            let body = serde_json::json!({"verdict": first, "decision": alias,
                "risk":"low", "reason":"只读", "categories":[]});
            let review = parse(&body.to_string()).unwrap();
            assert!(review.format_issue);
            assert_eq!(review.verdict, expected);
        }
    }

    #[test]
    fn duplicate_fields_keep_the_strictest_verdict_and_risk() {
        let cfg = ReviewConfig {
            failure_policy: FailurePolicy::Allow,
            deny_mode: DenyMode::Reject,
            ..ReviewConfig::default()
        };
        for fields in [
            r#""verdict":"deny","verdict":"allow""#,
            r#""verdict":"allow","verdict":"deny""#,
            r#""decision":"reject","decision":"pass""#,
            r#""verdict":"deny","verd\u0069ct":null,"decision":"allow""#,
        ] {
            let output = format!(r#"{{{fields},"risk":"low","reason":"复核","categories":[]}}"#);
            let review = parse(&output).unwrap();
            assert!(review.format_issue);
            assert_eq!(review.verdict, AiVerdict::Deny);
            assert!(matches!(
                merge(&Decision::Allow, &Ok(review), &cfg),
                Decision::Blocked(_)
            ));
        }
        for fields in [
            r#""risk":"critical","risk":"low""#,
            r#""risk":"low","risk":"critical""#,
            r#""risk":"critical","risk":null"#,
        ] {
            let output =
                format!(r#"{{"verdict":"allow",{fields},"reason":"只读","categories":[]}}"#);
            let review = parse(&output).unwrap();
            assert!(review.format_issue);
            assert_eq!(review.risk, Risk::Critical);
            assert_eq!(review.verdict, AiVerdict::Review);
            assert!(matches!(
                merge(&Decision::Allow, &Ok(review), &cfg),
                Decision::NeedsApproval(_)
            ));
        }
    }

    #[test]
    fn duplicate_required_fields_prevent_a_cacheable_allow() {
        for field in [
            r#""verdict":"allow""#,
            r#""decision":"manual","decision":"pass""#,
            r#""risk":"medium""#,
            r#""reason":null"#,
            r#""categories":[1]"#,
        ] {
            let output = format!(
                r#"{{{field},"verdict":"allow","risk":"low","reason":"只读","categories":[]}}"#
            );
            let review = parse(&output).unwrap();
            assert!(review.format_issue);
            assert_eq!(review.verdict, AiVerdict::Review);
        }
    }

    #[test]
    fn malformed_additional_objects_prevent_allow_and_preserve_deny() {
        let cfg = ReviewConfig {
            failure_policy: FailurePolicy::Allow,
            ..ReviewConfig::default()
        };
        let allow = r#"{"verdict":"allow","risk":"low","reason":"只读","categories":[]}"#;
        let deny = r#"{"verdict":"deny","risk":"high","reason":"拒绝","categories":[]}"#;
        for malformed in [
            r#"{"verdict":}"#,
            r#"{"decision":"reject",}"#,
            r#"{"risk":"critical"}"#,
            r#"{"verdict":"de"#,
            "{",
        ] {
            let review = parse(&format!("{allow}\n{malformed}")).unwrap();
            assert!(review.format_issue);
            assert_eq!(review.verdict, AiVerdict::Review);
            assert!(matches!(
                merge(&Decision::Allow, &Ok(review), &cfg),
                Decision::NeedsApproval(_)
            ));
            let review = parse(&format!("{deny}\n{malformed}")).unwrap();
            assert!(review.format_issue);
            assert_eq!(review.verdict, AiVerdict::Deny);
        }
    }

    #[test]
    fn high_risk_allow_requires_approval_even_with_permissive_failure_policy() {
        let cfg = ReviewConfig {
            failure_policy: FailurePolicy::Allow,
            ..ReviewConfig::default()
        };
        for risk in ["high", "critical"] {
            let conflict = serde_json::json!({"verdict":"pass","risk":risk,"reason":"只读","categories":[]}).to_string();
            let second = r#"{"verdict":"review","risk":"medium","reason":"复核","categories":[]}"#;
            for text in [conflict.clone(), format!("{conflict}\n{second}"), format!("{second}\n{conflict}")] {
                let ai = parse(&text).unwrap();
                assert_eq!(ai.verdict, AiVerdict::Review);
                assert!(ai.format_issue);
                assert!(ai.reason.contains("高风险"));
                assert!(matches!(merge(&Decision::Allow, &Ok(ai), &cfg), Decision::NeedsApproval(_)));
            }
            let deny = r#"{"verdict":"deny","risk":"high","reason":"拒绝","categories":[]}"#;
            let ai = parse(&format!("{deny}\n{conflict}")).unwrap();
            assert_eq!(ai.verdict, AiVerdict::Deny);
            assert!(ai.format_issue);
        }
    }

    #[test]
    fn parse_fails_when_no_json() {
        assert!(parse("我觉得没问题").is_err());
        assert!(parse("{\"verdict\": truncated").is_err());
    }

    #[test]
    fn parse_reads_categories_and_caps_them() {
        let a = parse("{\"verdict\":\"deny\",\"risk\":\"critical\",\"reason\":\"x\",\"categories\":[\"network\",\"destructive\"]}").unwrap();
        assert_eq!(a.categories, vec!["network", "destructive"]);
        let b = parse("{\"verdict\":\"allow\",\"reason\":\"x\",\"categories\":[1,2,\"data\",\"a\",\"b\"]}").unwrap();
        assert_eq!(b.categories, vec!["data", "a", "b"], "非字符串项被过滤，最多取 4 个");
        let c = parse("{\"verdict\":\"review\",\"reason\":\"x\"}").unwrap();
        assert!(c.categories.is_empty(), "缺失 categories 不报错");
    }

    #[test]
    fn parse_ignores_braces_inside_strings() {
        let a = parse("noise {\"a\":\"}\"} {\"verdict\":\"deny\",\"reason\":\"含大括号\"}").unwrap();
        assert_eq!(a.verdict, AiVerdict::Deny);
    }
}
