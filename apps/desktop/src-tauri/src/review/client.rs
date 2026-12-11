//! 审查模型客户端（最小实现），按配置协议二选一：
//! - OpenAI 兼容 `/chat/completions`（含 `response_format` 不支持时自动退化重试一次）；
//! - Anthropic Messages `/v1/messages`（`x-api-key` + `anthropic-version` 头，
//!   无 `response_format`，JSON 输出由提示词约束）。
//!
//! R8.1 只承载「测试连接」；R8.3 在其上叠加审查 prompt、JSON 解析容错。
//!
//! 失败语义（关键路径约定）：**不重试** 429/5xx 与网络错误——审查插在每条
//! AI 命令的关键路径上，等不起退避；失败直接上抛，由失败策略
//! （默认 `escalate`，转人工审批）兜底。

use crate::review::config::{Protocol, ReviewConfig};
use serde_json::{json, Value};
use std::time::Instant;

/// 一次成功调用的产物。
/// `tokens_in/out` 在 R8.1 仅采集不消费（R8.5 落入审查日志做成本观测），先显式豁免 dead_code。
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct ChatOutcome {
    pub content: String,
    pub model: String,
    pub latency_ms: u64,
    pub tokens_in: u32,
    pub tokens_out: u32,
    /// 输出被 `max_tokens` 截断：内容可能残缺，交由判定层降级或报明确错误。
    pub truncated: bool,
}

/// 单轮 chat 调用，要求 JSON 输出。按配置的协议分发；错误仅返回状态或
/// 通用说明，避免第三方错误正文携带凭据。
pub async fn chat_json(
    http: &reqwest::Client,
    cfg: &ReviewConfig,
    api_key: Option<&str>,
    system: &str,
    user: &str,
    deadline: Instant,
) -> Result<ChatOutcome, String> {
    match cfg.protocol {
        Protocol::OpenAiCompat => {
            chat_json_openai(http, cfg, api_key, system, user, deadline).await
        }
        Protocol::Anthropic => {
            chat_json_anthropic(http, cfg, api_key, system, user, deadline).await
        }
    }
}

/// OpenAI 兼容：供应商不支持 `response_format`（HTTP 400）时自动去掉该字段重试一次。
async fn chat_json_openai(
    http: &reqwest::Client,
    cfg: &ReviewConfig,
    api_key: Option<&str>,
    system: &str,
    user: &str,
    deadline: Instant,
) -> Result<ChatOutcome, String> {
    let url = cfg.endpoint()?;
    let started = Instant::now();
    for with_response_format in [true, false] {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err("审查请求超时".into());
        }
        let mut body = json!({
            "model": cfg.model,
            "temperature": 0,
            "max_tokens": cfg.max_tokens,
            "messages": [
                { "role": "system", "content": system },
                { "role": "user", "content": user },
            ],
        });
        if with_response_format {
            body["response_format"] = json!({ "type": "json_object" });
        }
        let mut req = http.post(url.clone()).timeout(remaining).json(&body);
        if let Some(key) = api_key.map(str::trim).filter(|k| !k.is_empty()) {
            req = req.bearer_auth(key);
        }
        let resp = send(req, cfg).await?;
        let status = resp.status();
        if status.as_u16() == 400 && with_response_format {
            continue;
        }
        if !status.is_success() {
            return Err(format!("审查服务返回 HTTP {}", status.as_u16()));
        }
        let body = read_response(resp).await?;
        let text = std::str::from_utf8(&body).map_err(|_| "审查响应编码无效".to_string())?;
        return parse_ok(text, started.elapsed().as_millis() as u64);
    }
    Err("审查服务未返回有效响应".into())
}

/// Anthropic Messages：`system` 独立字段 + 单条 user 消息；鉴权用
/// `x-api-key`，必须带 `anthropic-version`。无 `response_format` 可重试。
async fn chat_json_anthropic(
    http: &reqwest::Client,
    cfg: &ReviewConfig,
    api_key: Option<&str>,
    system: &str,
    user: &str,
    deadline: Instant,
) -> Result<ChatOutcome, String> {
    let url = cfg.endpoint()?;
    let started = Instant::now();
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err("审查请求超时".into());
    }
    let body = json!({
        "model": cfg.model,
        "temperature": 0,
        "max_tokens": cfg.max_tokens,
        "system": system,
        "messages": [
            { "role": "user", "content": user },
        ],
    });
    let mut req = http
        .post(url.clone())
        .timeout(remaining)
        .header("anthropic-version", ANTHROPIC_VERSION)
        .json(&body);
    if let Some(key) = api_key.map(str::trim).filter(|k| !k.is_empty()) {
        req = req.header("x-api-key", key);
    }
    let resp = send(req, cfg).await?;
    let status = resp.status();
    if !status.is_success() {
        return Err(format!("审查服务返回 HTTP {}", status.as_u16()));
    }
    let body = read_response(resp).await?;
    let text = std::str::from_utf8(&body).map_err(|_| "审查响应编码无效".to_string())?;
    parse_anthropic_ok(text, started.elapsed().as_millis() as u64)
}

/// Anthropic Messages 必需的版本头（当前通用稳定版本）。
const ANTHROPIC_VERSION: &str = "2023-06-01";

async fn send(req: reqwest::RequestBuilder, cfg: &ReviewConfig) -> Result<reqwest::Response, String> {
    req.send().await.map_err(|e| {
        // 网络/超时：协议与请求体调整都救不了，直接失败。
        // 超时多半是「模型没在输出预算内收尾」而非网络故障，给出可操作提示。
        format!(
            "请求失败（timeout={}ms）：{}",
            cfg.timeout_ms,
            if e.is_timeout() {
                "审查超时——模型可能未在输出预算内收尾，请调大超时或调小最大生成长度"
            } else {
                "无法连接审查服务或发送请求"
            }
        )
    })
}

/// 遮盖已知凭据的统一替换入口：短于 `MIN_API_KEY_LEN` 的 Key 跳过裸替换、原样返回。
/// 单字符 Key 做全局子串替换会把普通文本（时间戳、端口号等）里的同名字符全部打码
/// （"10:02" → "[REDACTED]0:02"），反而破坏可读性；凭据兜底仍由 `guard.sanitize` 负责。
pub(crate) fn replace_key(text: &str, key: &str) -> String {
    if key.chars().count() >= super::MIN_API_KEY_LEN {
        text.replace(key, "[REDACTED]")
    } else {
        text.to_string()
    }
}

/// 先遮盖本次请求的已知凭据，再复用通用脱敏。
pub(crate) fn redact(guard: &crate::guard::Guard, key: Option<&str>, text: &str) -> String {
    match key.filter(|key| !key.is_empty()) {
        Some(key) => guard.sanitize(&replace_key(text, key)),
        None => guard.sanitize(text),
    }
}

const MAX_RESPONSE_BYTES: usize = 64 * 1024;

async fn read_response(mut response: reqwest::Response) -> Result<Vec<u8>, String> {
    if response.content_length().is_some_and(|n| n > MAX_RESPONSE_BYTES as u64) {
        return Err("审查响应超过 64 KiB".into());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| "读取审查响应失败".to_string())? {
        append_response_chunk(&mut bytes, &chunk)?;
    }
    Ok(bytes)
}

fn append_response_chunk(bytes: &mut Vec<u8>, chunk: &[u8]) -> Result<(), String> {
    if chunk.len() > MAX_RESPONSE_BYTES.saturating_sub(bytes.len()) {
        return Err("审查响应超过 64 KiB".into());
    }
    bytes.extend_from_slice(chunk);
    Ok(())
}

/// 只采纳正常结束的助手正文，推理过程可能包含尚未决定的候选判定。
/// `finish_reason=length` 表示输出被 `max_tokens` 截断：内容可能残缺，
/// 但只要还能解析出判定就照常判定（判定层会把它降级为需人工确认），不整条丢弃。
fn parse_ok(text: &str, latency_ms: u64) -> Result<ChatOutcome, String> {
    let v: Value =
        serde_json::from_str(text).map_err(|_| "响应不是合法 JSON".to_string())?;
    let finish = v
        .pointer("/choices/0/finish_reason")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let truncated = finish == "length";
    if finish != "stop" && !truncated {
        return Err("审查响应未正常结束，请检查输出预算与模型兼容性".into());
    }
    let content = v.pointer("/choices/0/message/content")
        .and_then(Value::as_str).unwrap_or_default().to_owned();
    if content.trim().is_empty() {
        return Err("模型输出为空（可能被 max_tokens 截断，可调大输出预算）".to_string());
    }
    let model = v
        .get("model")
        .and_then(|m| m.as_str())
        .unwrap_or_default()
        .to_string();
    let tokens = |pointer: &str| {
        v.pointer(pointer)
            .and_then(|t| t.as_u64())
            .unwrap_or(0)
            .min(u32::MAX as u64) as u32
    };
    Ok(ChatOutcome {
        content,
        model,
        latency_ms,
        tokens_in: tokens("/usage/prompt_tokens"),
        tokens_out: tokens("/usage/completion_tokens"),
        truncated,
    })
}

/// 解析 Anthropic Messages 成功响应：拼接 `content` 里的 text 块 + model + usage。
///
/// - `content` 是块数组（`{"type":"text","text":...}`），思维链块（`thinking`）跳过；
/// - 部分 Anthropic 兼容网关直接返回字符串，做回退兼容；
/// - usage 字段名与 OpenAI 不同：`input_tokens` / `output_tokens`。
fn parse_anthropic_ok(text: &str, latency_ms: u64) -> Result<ChatOutcome, String> {
    let v: Value =
        serde_json::from_str(text).map_err(|_| "响应不是合法 JSON".to_string())?;
    let stop = v.get("stop_reason").and_then(Value::as_str).unwrap_or_default();
    // max_tokens：输出被截断，与 OpenAI 兼容分支同样交给判定层降级处理。
    let truncated = stop == "max_tokens";
    if !matches!(stop, "end_turn" | "stop_sequence") && !truncated {
        return Err("审查响应未正常结束，请检查输出预算与模型兼容性".into());
    }
    let content = match v.get("content") {
        Some(Value::Array(blocks)) => blocks
            .iter()
            .filter_map(|b| {
                let is_text = b.get("type").and_then(Value::as_str) == Some("text");
                let text = b.get("text").and_then(Value::as_str).unwrap_or_default();
                (is_text && !text.trim().is_empty()).then_some(text)
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Some(Value::String(s)) if !s.trim().is_empty() => s.clone(),
        _ => String::new(),
    };
    if content.trim().is_empty() {
        return Err("模型输出为空（可能被 max_tokens 截断，可调大输出预算）".to_string());
    }
    let model = v
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let tokens = |pointer: &str| {
        v.pointer(pointer)
            .and_then(Value::as_u64)
            .unwrap_or(0)
            .min(u32::MAX as u64) as u32
    };
    Ok(ChatOutcome {
        content,
        model,
        latency_ms,
        tokens_in: tokens("/usage/input_tokens"),
        tokens_out: tokens("/usage/output_tokens"),
        truncated,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_keys_skip_literal_replacement() {
        // 单字符 Key 曾把 "10:02" 全局替换成 "[REDACTED]0:02"；短 Key 必须跳过裸替换。
        assert_eq!(replace_key("10:02 执行 uptime", "1"), "10:02 执行 uptime");
        assert_eq!(replace_key("端口 6379", "1234567"), "端口 6379");
        let long = "sk-abcdef123456";
        assert_eq!(replace_key(&format!("key={long}"), long), "key=[REDACTED]");
    }

    #[tokio::test]
    async fn redact_keeps_text_for_short_key_but_still_sanitizes() {
        let store = crate::store::Store::open(std::path::Path::new(":memory:")).unwrap();
        let guard = crate::guard::Guard::load(&store);
        let out = redact(&guard, Some("1"), "10:02 password=hunter2");
        assert!(out.contains("10:02"), "{out}");
        assert!(out.contains("[REDACTED"), "{out}");
        assert!(!out.contains("hunter2"), "{out}");
    }

    #[test]
    fn truncated_openai_response_is_kept_for_the_verdict_layer() {
        // finish_reason=length：内容可能残缺，但不该整条丢弃，交判定层降级处理。
        let raw = r#"{"model":"m","choices":[{"finish_reason":"length","message":{"role":"assistant","content":"{\"verdict\":\"deny\",\"risk\":\"high\"}"}}]}"#;
        let out = parse_ok(raw, 12).unwrap();
        assert!(out.truncated);
        assert!(out.content.contains("deny"));
    }

    #[test]
    fn finished_openai_response_is_not_marked_truncated() {
        let raw = r#"{"model":"m","choices":[{"finish_reason":"stop","message":{"content":"{}"}}]}"#;
        assert!(!parse_ok(raw, 1).unwrap().truncated);
    }

    #[test]
    fn anthropic_max_tokens_is_marked_truncated() {
        let raw = r#"{"model":"m","stop_reason":"max_tokens","content":[{"type":"text","text":"{\"verdict\":\"allow\"}"}]}"#;
        assert!(parse_anthropic_ok(raw, 1).unwrap().truncated);
    }

    #[test]
    fn response_limit_applies_to_accumulated_chunks() {
        let mut bytes = Vec::new();
        let chunk = vec![0; MAX_RESPONSE_BYTES / 2];
        append_response_chunk(&mut bytes, &chunk).unwrap();
        append_response_chunk(&mut bytes, &chunk).unwrap();
        assert!(append_response_chunk(&mut bytes, &[0]).is_err());
        assert_eq!(bytes.len(), MAX_RESPONSE_BYTES);
    }

    #[test]
    fn parse_ok_reads_content_model_usage() {
        let raw = r#"{
            "model": "deepseek-chat",
            "choices": [ { "finish_reason": "stop", "message": { "role": "assistant", "content": "{\"verdict\":\"allow\"}" } } ],
            "usage": { "prompt_tokens": 300, "completion_tokens": 24 }
        }"#;
        let out = parse_ok(raw, 321).unwrap();
        assert_eq!(out.content, r#"{"verdict":"allow"}"#);
        assert_eq!(out.model, "deepseek-chat");
        assert_eq!(out.latency_ms, 321);
        assert_eq!(out.tokens_in, 300);
        assert_eq!(out.tokens_out, 24);
    }

    #[test]
    fn parse_ok_rejects_missing_content() {
        assert!(parse_ok(r#"{"choices":[]}"#, 1).is_err());
        assert!(parse_ok("not json", 1).is_err());
    }

    #[test]
    fn only_completed_or_truncated_answers_are_accepted() {
        let answer = r#"{"verdict":"allow","risk":"low","reason":"只读","categories":[]}"#;
        // 未结束且不是截断（空 / 工具调用）依旧整体拒绝。
        for reason in [Value::Null, json!("tool_calls")] {
            let body = json!({"choices":[{"finish_reason":reason,"message":{"content":answer}}]});
            assert!(parse_ok(&body.to_string(), 1).is_err());
        }
        // 被 max_tokens 截断：内容可被采纳，但必须打上截断标记，判定层据此
        // 把放行结论降级为需人工确认——收紧，不放宽。
        let body = json!({"choices":[{"finish_reason":"length","message":{"content":answer}}]});
        assert!(parse_ok(&body.to_string(), 1).unwrap().truncated);
        let body = json!({"choices":[{"finish_reason":"stop","message":{
            "content":" ", "reasoning_content":answer, "reasoning":answer
        }}]});
        assert!(parse_ok(&body.to_string(), 1).is_err());
        for reason in [Value::Null, json!("tool_use")] {
            let body = json!({"stop_reason":reason, "content":[{"type":"text","text":answer}]});
            assert!(parse_anthropic_ok(&body.to_string(), 1).is_err());
        }
        let body = json!({"stop_reason":"max_tokens", "content":[{"type":"text","text":answer}]});
        assert!(parse_anthropic_ok(&body.to_string(), 1).unwrap().truncated);
    }

    #[test]
    fn parse_anthropic_ok_joins_text_blocks_and_usage() {
        let raw = r#"{
            "model": "claude-sonnet-4-5", "stop_reason": "end_turn",
            "content": [
                { "type": "thinking", "thinking": "先看风险等级", "text": "" },
                { "type": "text", "text": "{\"verdict\":" },
                { "type": "text", "text": "\"allow\"}" }
            ],
            "usage": { "input_tokens": 512, "output_tokens": 48 }
        }"#;
        let out = parse_anthropic_ok(raw, 77).unwrap();
        assert_eq!(out.content, "{\"verdict\":\n\"allow\"}");
        assert_eq!(out.model, "claude-sonnet-4-5");
        assert_eq!(out.latency_ms, 77);
        assert_eq!(out.tokens_in, 512);
        assert_eq!(out.tokens_out, 48);
    }

    #[test]
    fn parse_anthropic_ok_accepts_string_content_and_rejects_empty() {
        let out = parse_anthropic_ok(
            r#"{"stop_reason":"end_turn","content":"{\"verdict\":\"deny\"}","model":"claude-x","usage":{"input_tokens":1,"output_tokens":2}}"#,
            9,
        ).unwrap();
        assert_eq!(out.content, "{\"verdict\":\"deny\"}");
        assert_eq!(out.tokens_in, 1);
        assert_eq!(out.tokens_out, 2);
        assert!(parse_anthropic_ok(r#"{"stop_reason":"end_turn","content":[{"type":"thinking","text":"x"}]}"#, 1).is_err());
        assert!(parse_anthropic_ok("not json", 1).is_err());
    }
}
