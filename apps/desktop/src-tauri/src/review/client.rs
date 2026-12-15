//! 单次审查请求和协议解析。调用方统一控制重试次数、总时限、限流和熔断。
//! 只保留可公开的错误类别和 HTTP 状态码，禁止转发请求地址、错误正文或推理过程。

use crate::review::config::{Protocol, ReviewConfig};
use serde::{de::IgnoredAny, Deserialize};
use serde_json::{json, Value};
use std::time::Instant;

const MAX_RESPONSE_BYTES: usize = 64 * 1024;
const ANTHROPIC_VERSION: &str = "2023-06-01";

/// 一次模型响应。截断时正文可能为空，保留明确的结束信号和已报告的用量。
#[cfg_attr(test, derive(Debug))]
pub(super) struct ChatOutcome {
    pub content: String,
    pub model: String,
    pub tokens_in: u32,
    pub tokens_out: u32,
    pub truncated: bool,
}

/// 不保存 reqwest::Error、URL、响应原文或第三方错误描述。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ClientError {
    InvalidEndpoint,
    RequestBuild,
    DeadlineElapsed,
    ConnectTimeout,
    Timeout,
    ConnectFailed,
    SendFailed,
    Http(u16),
    ReadTimeout,
    ReadFailed,
    ResponseTooLarge,
    InvalidEncoding,
    InvalidJson,
    InvalidFinish,
    EmptyOutput { tokens_in: u32, tokens_out: u32 },
}

impl ClientError {
    pub(super) fn code(&self) -> &'static str {
        match self {
            Self::InvalidEndpoint => "invalid_endpoint",
            Self::RequestBuild => "request_build",
            Self::ConnectTimeout => "connect_timeout",
            Self::DeadlineElapsed => "deadline_elapsed",
            Self::Timeout => "response_timeout",
            Self::ReadTimeout => "read_timeout",
            Self::Http(408 | 504) => "provider_timeout",
            Self::ConnectFailed => "connect_failed",
            Self::SendFailed => "send_failed",
            Self::Http(401 | 403) => "auth_failed",
            Self::Http(429) => "provider_rate_limited",
            Self::Http(500..=599) => "provider_unavailable",
            Self::Http(_) => "http_error",
            Self::ReadFailed => "read_failed",
            Self::ResponseTooLarge => "response_too_large",
            Self::InvalidEncoding => "invalid_encoding",
            Self::InvalidJson => "invalid_json",
            Self::InvalidFinish => "invalid_finish",
            Self::EmptyOutput { .. } => "empty_output",
        }
    }

    pub(super) fn message(&self) -> String {
        match self {
            Self::InvalidEndpoint => "审查服务地址无效，请检查 Base URL",
            Self::RequestBuild => "无法构造审查请求，请检查地址和 API Key 格式",
            Self::DeadlineElapsed => "发送前已用尽审查等待时间",
            Self::ConnectTimeout => "连接审查服务超时，请检查网络和服务地址",
            Self::Timeout => "等待审查服务返回响应头超时",
            Self::ConnectFailed => "无法连接审查服务，请检查网络和服务地址",
            Self::SendFailed => "审查请求发送失败，请检查网络和服务状态",
            Self::Http(status) => {
                let reason = match status {
                    401 | 403 => "审查服务拒绝访问，请检查 API Key 和模型权限",
                    408 => "审查服务报告请求超时",
                    429 => "审查服务限流，请检查配额或稍后再试",
                    504 => "网关等待上游模型服务超时",
                    500..=599 => "审查服务暂时不可用",
                    _ => "审查服务请求失败，请检查接口协议、模型和参数",
                };
                return format!("{reason}（HTTP {status}）");
            }
            Self::ReadTimeout => "已收到响应头，读取审查正文超时",
            Self::ReadFailed => "读取审查响应失败",
            Self::ResponseTooLarge => "审查响应超过 64 KiB",
            Self::InvalidEncoding => "审查响应编码无效，需要 UTF-8",
            Self::InvalidJson => "审查服务响应不是有效 JSON，请检查接口协议",
            Self::InvalidFinish => "审查响应缺少有效结束标记，请检查模型兼容性",
            Self::EmptyOutput { .. } => "模型未返回可用正文，请检查输出预算和模型兼容性",
        }
        .to_owned()
    }

    /// 本地检查失败尚未尝试发送，不能计入请求次数。
    pub(super) fn attempted(&self) -> bool {
        !matches!(
            self,
            Self::InvalidEndpoint | Self::RequestBuild | Self::DeadlineElapsed
        )
    }

    /// 收到响应头后读取正文失败，也属于已收到服务响应。
    pub(super) fn received(&self) -> bool {
        !matches!(
            self,
            Self::InvalidEndpoint
                | Self::RequestBuild
                | Self::DeadlineElapsed
                | Self::ConnectTimeout
                | Self::Timeout
                | Self::ConnectFailed
                | Self::SendFailed
        )
    }

    /// 仅服务不可用和传输故障计入熔断，鉴权失败与内容异常单独诊断。
    pub(super) fn service_failure(&self) -> bool {
        matches!(
            self,
            Self::ConnectTimeout
                | Self::Timeout
                | Self::ConnectFailed
                | Self::SendFailed
                | Self::Http(408 | 429 | 500..=599)
                | Self::ReadTimeout
                | Self::ReadFailed
        )
    }

    pub(super) fn retry_without_format(&self) -> bool {
        matches!(self, Self::Http(400))
    }

    fn from_send(error: reqwest::Error) -> Self {
        if error.is_builder() {
            Self::RequestBuild
        } else if error.is_connect() && error.is_timeout() {
            Self::ConnectTimeout
        } else if error.is_timeout() {
            Self::Timeout
        } else if error.is_connect() {
            Self::ConnectFailed
        } else {
            Self::SendFailed
        }
    }
}

/// 每次调用只发送一条 HTTP 请求。兼容回退和截断重试共用最初的 deadline。
pub(super) async fn chat_json(
    http: &reqwest::Client,
    cfg: &ReviewConfig,
    api_key: Option<&str>,
    system: &str,
    user: &str,
    deadline: Instant,
    with_response_format: bool,
) -> Result<ChatOutcome, ClientError> {
    let request = build_request(http, cfg, api_key, system, user, with_response_format)?;
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(ClientError::DeadlineElapsed);
    }
    let response = request
        .timeout(remaining)
        .send()
        .await
        .map_err(ClientError::from_send)?;
    if !response.status().is_success() {
        return Err(ClientError::Http(response.status().as_u16()));
    }
    let bytes = read_response(response).await?;
    let text = std::str::from_utf8(&bytes).map_err(|_| ClientError::InvalidEncoding)?;
    match cfg.protocol {
        Protocol::OpenAiCompat => parse_ok(text),
        Protocol::Anthropic => parse_anthropic_ok(text),
    }
}

fn build_request(
    http: &reqwest::Client,
    cfg: &ReviewConfig,
    api_key: Option<&str>,
    system: &str,
    user: &str,
    with_response_format: bool,
) -> Result<reqwest::RequestBuilder, ClientError> {
    let url = cfg.endpoint().map_err(|_| ClientError::InvalidEndpoint)?;
    // 本机 Ollama 的 MiniCPM5 在 JSON 分类时可能先用完整个推理预算，未产生最终正文。
    // 仅向已验证的回环服务和模型请求直接回答。400 兼容重试随 response_format 一并移除。
    let direct_json = with_response_format && super::config::is_loopback(&url)
        && url.port()==Some(11434) && url.path()=="/v1/chat/completions"
        && matches!(cfg.model.to_ascii_lowercase().as_str(),"openbmb/minicpm5-2b"|"openbmb/minicpm5-2b:latest");
    let mut req = http.post(url);
    let key = api_key.map(str::trim).filter(|k| !k.is_empty());
    let mut body = json!({
        "model": cfg.model,
        "temperature": 0,
        "max_tokens": cfg.max_tokens,
    });
    match cfg.protocol {
        Protocol::OpenAiCompat => {
            body["messages"] = json!([
                { "role": "system", "content": system },
                { "role": "user", "content": user },
            ]);
            if with_response_format {
                body["response_format"] = json!({ "type": "json_object" });
                if direct_json {body["reasoning_effort"]=json!("none");}
            }
            if let Some(key) = key {
                req = req.bearer_auth(key);
            }
        }
        Protocol::Anthropic => {
            body["system"] = json!(system);
            body["messages"] = json!([{ "role": "user", "content": user }]);
            req = req.header("anthropic-version", ANTHROPIC_VERSION);
            if let Some(key) = key {
                let mut value = reqwest::header::HeaderValue::from_bytes(key.as_bytes())
                    .map_err(|_| ClientError::RequestBuild)?;
                value.set_sensitive(true);
                req = req.header("x-api-key", value);
            }
        }
    }
    Ok(req.json(&body))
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

async fn read_response(mut response: reqwest::Response) -> Result<Vec<u8>, ClientError> {
    if response
        .content_length()
        .is_some_and(|n| n > MAX_RESPONSE_BYTES as u64)
    {
        return Err(ClientError::ResponseTooLarge);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|err| {
        if err.is_timeout() {
            ClientError::ReadTimeout
        } else {
            ClientError::ReadFailed
        }
    })? {
        append_response_chunk(&mut bytes, &chunk)?;
    }
    Ok(bytes)
}

fn append_response_chunk(bytes: &mut Vec<u8>, chunk: &[u8]) -> Result<(), ClientError> {
    if chunk.len() > MAX_RESPONSE_BYTES.saturating_sub(bytes.len()) {
        return Err(ClientError::ResponseTooLarge);
    }
    bytes.extend_from_slice(chunk);
    Ok(())
}

// 在转换为 Value 前由 serde 拒绝重复的判定来源或结束标记。
// flatten 保证按对象字段读取，不接受按位置传值的数组。模型名、用量等仍宽松解析。
#[derive(Deserialize)]
struct OpenAiReply {
    choices: Option<Vec<Choice>>,
    #[serde(flatten)]
    metadata: Value,
}

#[derive(Deserialize)]
struct Choice {
    #[serde(default)]
    finish_reason: Value,
    message: Option<AssistantMessage>,
    #[serde(flatten)]
    _other: IgnoredAny,
}

#[derive(Deserialize)]
struct AssistantMessage {
    #[serde(default)]
    content: Value,
    #[serde(flatten)]
    _other: IgnoredAny,
}

#[derive(Deserialize)]
struct AnthropicReply {
    #[serde(default)]
    stop_reason: Value,
    content: Option<AnthropicContent>,
    #[serde(flatten)]
    metadata: Value,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum AnthropicContent {
    Text(String),
    Blocks(Vec<ContentBlock>),
}

#[derive(Deserialize)]
struct ContentBlock {
    #[serde(default, rename = "type")]
    kind: Value,
    #[serde(default)]
    text: Value,
    #[serde(flatten)]
    _other: IgnoredAny,
}

/// 只读最终助手正文，不采纳 reasoning 或 reasoning_content 中的候选判定。
fn parse_ok(text: &str) -> Result<ChatOutcome, ClientError> {
    let reply: OpenAiReply = serde_json::from_str(text).map_err(|_| ClientError::InvalidJson)?;
    let choice = reply
        .choices
        .and_then(|choices| choices.into_iter().next())
        .ok_or(ClientError::InvalidFinish)?;
    let truncated = match choice.finish_reason.as_str() {
        Some("stop") => false,
        Some("length") => true,
        _ => return Err(ClientError::InvalidFinish),
    };
    let content = match choice.message.map(|message| message.content) {
        Some(Value::String(text)) => text,
        _ => String::new(),
    };
    outcome(
        &reply.metadata,
        content,
        truncated,
        "/usage/prompt_tokens",
        "/usage/completion_tokens",
    )
}

/// 仅拼接 text 块。部分 Anthropic 兼容网关直接返回字符串。
fn parse_anthropic_ok(text: &str) -> Result<ChatOutcome, ClientError> {
    let reply: AnthropicReply = serde_json::from_str(text).map_err(|_| ClientError::InvalidJson)?;
    let truncated = match reply.stop_reason.as_str() {
        Some("end_turn" | "stop_sequence") => false,
        Some("max_tokens") => true,
        _ => return Err(ClientError::InvalidFinish),
    };
    let content = match reply.content {
        Some(AnthropicContent::Blocks(blocks)) => blocks
            .iter()
            .filter(|b| b.kind.as_str() == Some("text"))
            .filter_map(|b| b.text.as_str())
            .filter(|s| !s.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        Some(AnthropicContent::Text(text)) => text,
        None => String::new(),
    };
    outcome(
        &reply.metadata,
        content,
        truncated,
        "/usage/input_tokens",
        "/usage/output_tokens",
    )
}

fn outcome(
    v: &Value,
    content: String,
    truncated: bool,
    input_path: &str,
    output_path: &str,
) -> Result<ChatOutcome, ClientError> {
    let tokens = |pointer: &str| {
        v.pointer(pointer)
            .and_then(Value::as_u64)
            .unwrap_or(0)
            .min(u32::MAX as u64) as u32
    };
    let tokens_in = tokens(input_path);
    let tokens_out = tokens(output_path);
    // 正常结束的空正文也可能消耗 token。截断信号另交调用方决定是否重试。
    if !truncated && content.trim().is_empty() {
        return Err(ClientError::EmptyOutput {
            tokens_in,
            tokens_out,
        });
    }
    Ok(ChatOutcome {
        content,
        model: v
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        tokens_in,
        tokens_out,
        truncated,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_failures_are_distinct_from_protocol_and_authentication_errors() {
        use ClientError::*;
        for (error, code, received, failure) in [
            (InvalidEndpoint, "invalid_endpoint", false, false),
            (RequestBuild, "request_build", false, false),
            (DeadlineElapsed, "deadline_elapsed", false, false),
            (ConnectTimeout, "connect_timeout", false, true),
            (Timeout, "response_timeout", false, true),
            (ConnectFailed, "connect_failed", false, true),
            (SendFailed, "send_failed", false, true),
            (Http(400), "http_error", true, false),
            (Http(401), "auth_failed", true, false),
            (Http(403), "auth_failed", true, false),
            (Http(404), "http_error", true, false),
            (Http(408), "provider_timeout", true, true),
            (Http(429), "provider_rate_limited", true, true),
            (Http(503), "provider_unavailable", true, true),
            (Http(504), "provider_timeout", true, true),
            (ReadTimeout, "read_timeout", true, true),
            (ReadFailed, "read_failed", true, true),
            (ResponseTooLarge, "response_too_large", true, false),
            (InvalidEncoding, "invalid_encoding", true, false),
            (InvalidJson, "invalid_json", true, false),
            (InvalidFinish, "invalid_finish", true, false),
            (
                EmptyOutput {
                    tokens_in: 2,
                    tokens_out: 5,
                },
                "empty_output",
                true,
                false,
            ),
        ] {
            assert_eq!(error.code(), code);
            assert_eq!(error.received(), received);
            assert_eq!(error.service_failure(), failure);
            assert_eq!(error.retry_without_format(), error == Http(400));
            if let Http(status) = error {
                assert!(error.message().contains(&format!("HTTP {status}")));
            }
        }
    }

    #[tokio::test]
    async fn local_errors_hide_keys_urls_and_provider_text() {
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let mut cfg = ReviewConfig {
            protocol: Protocol::Anthropic,
            base_url: "http://127.0.0.1/v1?fixture-secret".into(),
            ..Default::default()
        };
        let check = |error: ClientError, expected| {
            assert_eq!(error, expected);
            assert!(!error.message().contains("fixture-secret"));
            assert!(!error.message().contains("127.0.0.1"));
        };
        let invalid = build_request(&http, &cfg, None, "", "", false).unwrap_err();
        check(invalid, ClientError::InvalidEndpoint);
        cfg.base_url = "http://127.0.0.1/v1".into();
        let key = Some("fixture-secret\ninvalid");
        let invalid = build_request(&http, &cfg, key, "", "", false).unwrap_err();
        check(invalid, ClientError::RequestBuild);
        let expired = chat_json(&http, &cfg, None, "", "", Instant::now(), false)
            .await
            .unwrap_err();
        check(expired, ClientError::DeadlineElapsed);
        check(
            parse_ok("fixture-secret").unwrap_err(),
            ClientError::InvalidJson,
        );
        let invalid = parse_anthropic_ok(r#"{"stop_reason":"fixture-secret"}"#).unwrap_err();
        check(invalid, ClientError::InvalidFinish);
    }

    #[test]
    fn direct_json_is_restricted_to_the_verified_local_combination() {
        let client=reqwest::Client::builder().no_proxy().build().unwrap();
        let body=|base:&str,model:&str,format:bool| {
            let config=ReviewConfig{base_url:base.into(),model:model.into(),..Default::default()};
            let request=build_request(&client,&config,None,"规则","样本",format).unwrap().build().unwrap();
            serde_json::from_slice::<Value>(request.body().unwrap().as_bytes().unwrap()).unwrap()
        };
        let local="http://127.0.0.1:11434/v1";
        let model="openbmb/minicpm5-2b:latest";
        assert_eq!(body(local,model,true)["reasoning_effort"],"none");
        for other in [body(local,model,false),body(local,"other",true),
            body("https://fixture.invalid:11434/v1",model,true),body("http://localhost:1234/v1",model,true)]{
            assert!(other.get("reasoning_effort").is_none());
        }
    }

    #[test]
    fn request_format_and_auth_are_protocol_specific() {
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let request = |protocol, with_format| {
            let cfg = ReviewConfig {
                base_url: "http://127.0.0.1/v1".into(),
                max_tokens: 777,
                protocol,
                ..Default::default()
            };
            let key = "fixture-key";
            let req = build_request(&http, &cfg, Some(key), "规则", "样本", with_format)
                .unwrap()
                .build()
                .unwrap();
            let body: Value =
                serde_json::from_slice(req.body().unwrap().as_bytes().unwrap()).unwrap();
            assert!(!body.to_string().contains(key));
            assert_eq!(body["max_tokens"], 777);
            (req, body)
        };
        for with_format in [true, false] {
            let (req, body) = request(Protocol::OpenAiCompat, with_format);
            assert_eq!(body.get("response_format").is_some(), with_format);
            assert_eq!(body["messages"][0]["content"], "规则");
            assert!(req.headers()["authorization"].is_sensitive());
            assert!(!req.headers().contains_key("x-api-key"));
        }
        let (req, body) = request(Protocol::Anthropic, true);
        assert!(body.get("response_format").is_none());
        assert_eq!(body["system"], "规则");
        assert_eq!(body["messages"][0]["content"], "样本");
        assert!(req.headers()["x-api-key"].is_sensitive());
        assert!(!req.headers().contains_key("authorization"));
    }

    #[test]
    fn empty_answers_only_signal_truncation_when_the_provider_confirms_it() {
        let openai = |stop| {
            let response = json!({
                "choices": [{"finish_reason":stop, "message":{"content":null,"reasoning_content":"候选结论"}}],
                "usage": {"prompt_tokens":45, "completion_tokens":120}
            });
            parse_ok(&response.to_string())
        };
        let anthropic = |stop| {
            let response = json!({
                "stop_reason":stop, "content":[{"type":"thinking", "text":"候选结论"}],
                "usage":{"input_tokens":45, "output_tokens":120}
            });
            parse_anthropic_ok(&response.to_string())
        };
        for out in [openai("length").unwrap(), anthropic("max_tokens").unwrap()] {
            assert!(out.truncated);
            assert!(out.content.is_empty());
            assert_eq!(out.tokens_in, 45);
            assert_eq!(out.tokens_out, 120);
        }
        let empty = ClientError::EmptyOutput {
            tokens_in: 45,
            tokens_out: 120,
        };
        assert_eq!(openai("stop").unwrap_err(), empty);
        assert_eq!(anthropic("end_turn").unwrap_err(), empty);
    }

    #[test]
    fn ambiguous_envelopes_are_rejected_without_echoing_provider_data() {
        for result in [
            parse_ok(
                r#"{"choices":[],"choices":[{"finish_reason":"stop","message":{"content":"{}"}}]}"#,
            ),
            parse_ok(
                r#"{"choices":[{"finish_reason":"length","finish_reason":"stop","message":{"content":"{}"}}]}"#,
            ),
            parse_ok(
                r#"{"choices":[{"finish_reason":"stop","message":null,"message":{"content":"{}"}}]}"#,
            ),
            parse_ok(
                r#"{"choices":[{"finish_reason":"stop","message":{"content":"fixture-secret","cont\u0065nt":"{}"}}]}"#,
            ),
            parse_anthropic_ok(
                r#"{"stop_reason":"max_tokens","stop_reason":"end_turn","content":"{}"}"#,
            ),
            parse_anthropic_ok(r#"{"stop_reason":"end_turn","content":null,"content":"{}"}"#),
            parse_anthropic_ok(
                r#"{"stop_reason":"end_turn","content":[{"type":"thinking","type":"text","text":"{}"}]}"#,
            ),
            parse_anthropic_ok(
                r#"{"stop_reason":"end_turn","content":[{"type":"text","text":"fixture-secret","text":"{}"}]}"#,
            ),
        ] {
            let error = result.unwrap_err();
            assert_eq!(error, ClientError::InvalidJson);
            assert!(!error.message().contains("fixture-secret"));
        }
    }

    #[test]
    fn optional_metadata_does_not_change_the_answer() {
        let openai = r#"{"model":1,"usage":{"prompt_tokens":"x"},"extra":1,"extra":2,
            "choices":[{"finish_reason":"stop","message":{"content":"{}","reasoning":"忽略"}}]}"#;
        let anthropic = r#"{"model":null,"usage":[],"stop_reason":"end_turn",
            "content":[{"type":"thinking","text":"忽略"},{"type":"text","text":"{}"}]}"#;
        for out in [
            parse_ok(openai).unwrap(),
            parse_anthropic_ok(anthropic).unwrap(),
        ] {
            assert_eq!(out.content, "{}");
            assert_eq!(out.model, "");
            assert_eq!((out.tokens_in, out.tokens_out), (0, 0));
        }
    }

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
        let out = parse_ok(raw).unwrap();
        assert!(out.truncated);
        assert!(out.content.contains("deny"));
    }

    #[test]
    fn finished_openai_response_is_not_marked_truncated() {
        let raw =
            r#"{"model":"m","choices":[{"finish_reason":"stop","message":{"content":"{}"}}]}"#;
        assert!(!parse_ok(raw).unwrap().truncated);
    }

    #[test]
    fn anthropic_max_tokens_is_marked_truncated() {
        let raw = r#"{"model":"m","stop_reason":"max_tokens","content":[{"type":"text","text":"{\"verdict\":\"allow\"}"}]}"#;
        assert!(parse_anthropic_ok(raw).unwrap().truncated);
    }

    #[test]
    fn response_limit_applies_to_accumulated_chunks() {
        let mut bytes = Vec::new();
        let chunk = vec![0; MAX_RESPONSE_BYTES / 2];
        append_response_chunk(&mut bytes, &chunk).unwrap();
        append_response_chunk(&mut bytes, &chunk).unwrap();
        assert_eq!(
            append_response_chunk(&mut bytes, &[0]),
            Err(ClientError::ResponseTooLarge)
        );
        assert_eq!(bytes.len(), MAX_RESPONSE_BYTES);
    }

    #[test]
    fn parse_ok_reads_content_model_usage() {
        let raw = r#"{
            "model": "deepseek-chat",
            "choices": [ { "finish_reason": "stop", "message": { "role": "assistant", "content": "{\"verdict\":\"allow\"}" } } ],
            "usage": { "prompt_tokens": 300, "completion_tokens": 24 }
        }"#;
        let out = parse_ok(raw).unwrap();
        assert_eq!(out.content, r#"{"verdict":"allow"}"#);
        assert_eq!(out.model, "deepseek-chat");
        assert_eq!(out.tokens_in, 300);
        assert_eq!(out.tokens_out, 24);
    }

    #[test]
    fn parse_ok_rejects_missing_content() {
        assert!(parse_ok(r#"{"choices":[]}"#).is_err());
        assert!(parse_ok("not json").is_err());
    }

    #[test]
    fn only_completed_or_truncated_answers_are_accepted() {
        let answer = r#"{"verdict":"allow","risk":"low","reason":"只读","categories":[]}"#;
        // 未结束且不是截断（空 / 工具调用）依旧整体拒绝。
        for reason in [Value::Null, json!("tool_calls")] {
            let body = json!({"choices":[{"finish_reason":reason,"message":{"content":answer}}]});
            assert!(parse_ok(&body.to_string()).is_err());
        }
        // 被 max_tokens 截断：内容可被采纳，但必须打上截断标记，判定层据此
        // 把放行结论降级为需人工确认——收紧，不放宽。
        let body = json!({"choices":[{"finish_reason":"length","message":{"content":answer}}]});
        assert!(parse_ok(&body.to_string()).unwrap().truncated);
        let body = json!({"choices":[{"finish_reason":"stop","message":{
            "content":" ", "reasoning_content":answer, "reasoning":answer
        }}]});
        assert!(parse_ok(&body.to_string()).is_err());
        for reason in [Value::Null, json!("tool_use")] {
            let body = json!({"stop_reason":reason, "content":[{"type":"text","text":answer}]});
            assert!(parse_anthropic_ok(&body.to_string()).is_err());
        }
        let body = json!({"stop_reason":"max_tokens", "content":[{"type":"text","text":answer}]});
        assert!(parse_anthropic_ok(&body.to_string()).unwrap().truncated);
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
        let out = parse_anthropic_ok(raw).unwrap();
        assert_eq!(out.content, "{\"verdict\":\n\"allow\"}");
        assert_eq!(out.model, "claude-sonnet-4-5");
        assert_eq!(out.tokens_in, 512);
        assert_eq!(out.tokens_out, 48);
    }

    #[test]
    fn parse_anthropic_ok_accepts_string_content_and_rejects_empty() {
        let out = parse_anthropic_ok(
            r#"{"stop_reason":"end_turn","content":"{\"verdict\":\"deny\"}","model":"claude-x","usage":{"input_tokens":1,"output_tokens":2}}"#
        ).unwrap();
        assert_eq!(out.content, "{\"verdict\":\"deny\"}");
        assert_eq!(out.tokens_in, 1);
        assert_eq!(out.tokens_out, 2);
        assert!(parse_anthropic_ok(
            r#"{"stop_reason":"end_turn","content":[{"type":"thinking","text":"x"}]}"#
        )
        .is_err());
        assert!(parse_anthropic_ok("not json").is_err());
    }
}
