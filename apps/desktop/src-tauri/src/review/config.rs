//! AI 智能审查（R8）配置与 API Key 存储。
//!
//! 持久化约定（对齐项目安全红线 1：任何代码路径不得输出明文凭据）：
//! - `ai_review_config`：非敏感配置，明文 JSON 存 meta 表；
//! - `ai_review_key_blob`：`base64(AES-256-GCM(保险库 DEK, api_key))`，绝不明文落盘；
//! - 任何 IPC 命令不得把明文 Key 回传前端，只给掩码（[`mask_key`]）；
//! - 保险库锁定时 `dek()` 失败 → Key 不可读。这与 MCP 工具的失败顺序天然一致：
//!   所有工具在此之前已因拿不到服务器凭据而失败。

use crate::crypto::{self, KEY_LEN};
use crate::store::Store;
use crate::vault::Vault;
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use serde::{Deserialize, Serialize};

pub const META_CONFIG: &str = "ai_review_config";
pub const META_KEY_BLOB: &str = "ai_review_key_blob";

/// 通信协议。两种均为单轮、提示词约束 JSON 输出（verdict 解析器容错扫描全文）：
/// - `OpenAiCompat`：`POST {base_url}/chat/completions`（DeepSeek / Kimi / GLM /
///   硅基流动 / OpenAI / Ollama / LM Studio 均兼容）；
/// - `Anthropic`：`POST {base_url}/v1/messages`（Anthropic Messages 协议，
///   `x-api-key` + `anthropic-version` 头，无 `response_format`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    OpenAiCompat,
    Anthropic,
}

impl Default for Protocol {
    fn default() -> Self {
        Self::OpenAiCompat
    }
}

/// 审查调用失败（超时 / 网络 / 解析失败）时的行为。
/// D2 已拍板（2026-11-25）：默认 `Escalate`——降级到人工审批兜底，而不是静默放行。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FailurePolicy {
    /// 失败 → 转人工审批（默认；审计记 degraded）
    Escalate,
    /// 失败 → 按静态结论放行（等于该层静默失效，UI 必须明示）
    Allow,
    /// 失败 → 拒绝执行（高合规场景）
    Block,
}

impl Default for FailurePolicy {
    fn default() -> Self {
        Self::Escalate
    }
}

impl FailurePolicy {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Escalate => "escalate",
            Self::Allow => "allow",
            Self::Block => "block",
        }
    }
}

/// AI 判 deny 时的行为。
/// D1 已拍板（2026-11-25）：默认 `Escalate`——误判成本落在「多点一次审批」，
/// 而不是把合法操作硬堵死；人的最终裁决权保留（红线 3）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DenyMode {
    /// deny → 转人工审批（默认，审批卡标红 + AI 理由）
    Escalate,
    /// deny → 直接拒绝，不产生审批卡
    Reject,
}

impl Default for DenyMode {
    fn default() -> Self {
        Self::Escalate
    }
}

impl DenyMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Escalate => "escalate",
            Self::Reject => "reject",
        }
    }
}

/// 审批策略档位。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalThreshold {
    /// 保守模式（默认）：保持原有只收紧策略
    ManualAll,
    /// 低风险只读查询免审（兼容 R35）
    LowRiskQuery,
    /// 仅高危转人工：非高危日常运维与经 AI 确认安全的上下文命令自动放行
    DangerousOnly,
}

impl ApprovalThreshold {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::ManualAll => "manual_all",
            Self::LowRiskQuery => "low_risk_query",
            Self::DangerousOnly => "dangerous_only",
        }
    }
}

/// AI 审查配置。默认值即 D1–D3 的拍板结论（见 docs/r8-ai-review-design.md §8）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ReviewConfig {
    pub enabled: bool,
    #[serde(alias = "base_url")]
    pub base_url: String,
    pub model: String,
    pub protocol: Protocol,
    /// 单次命令审查总超时（毫秒），保存时钳制到 1000–45000。
    #[serde(alias = "timeout_ms")]
    pub timeout_ms: u32,
    /// 送审文本（脱敏后）长度上限（字节），保存时钳制到 1024–65536
    #[serde(alias = "max_input_bytes")]
    pub max_input_bytes: usize,
    /// 单次审查的输出 token 预算，保存时钳制到 64–4096。
    /// 推理模型（如 DeepSeek-R1、openbmb MiniCPM）需要更大预算——
    /// 预算太小会截断思维链，content 恒为空，审查永远失败。
    #[serde(alias = "max_tokens")]
    pub max_tokens: u32,
    /// 仅当服务明确报告长度截断、且未解析出判定时，允许用剩余时间增大预算重试一次。
    #[serde(alias = "retry_truncated")]
    pub retry_truncated: bool,
    #[serde(alias = "failure_policy")]
    pub failure_policy: FailurePolicy,
    #[serde(alias = "deny_mode")]
    pub deny_mode: DenyMode,
    /// 保留原有人工审批。缺失此项的旧配置不能默认开启低风险自动处理。
    #[serde(alias = "low_risk_manual_approval")]
    pub low_risk_manual_approval: bool,
    /// 审批策略档位；旧配置缺失时由 low_risk_manual_approval 推导兼容。
    #[serde(default, alias = "approval_threshold")]
    pub approval_threshold: Option<ApprovalThreshold>,
    /// Phase 2 预留：文件类工具（write/append/upload）是否送审
    #[serde(alias = "review_files")]
    pub review_files: bool,
    /// D3 已拍板：是否把服务器分组/名称一并发给模型，默认 false
    #[serde(alias = "send_server_context")]
    pub send_server_context: bool,
    /// 审查结论缓存 TTL（秒），0 = 不缓存（R8.2 接入缓存）
    #[serde(alias = "cache_ttl_secs")]
    pub cache_ttl_secs: u64,
    /// 自定义提示词使用的版本，内置提示词以代码中的版本为准。
    #[serde(alias = "prompt_version")]
    pub prompt_version: String,
    /// 自定义系统提示词；留空白 = 使用内置默认（`prompt::system_prompt`）。
    /// 保存时钳制长度（UTF-8 边界安全），缓存 key 掺入生效提示词（cache::cache_key）。
    #[serde(alias = "system_prompt")]
    pub system_prompt: String,
}

/// 自定义系统提示词的字节上限：给模型配置留足空间，同时防止把超大文本
/// 拼进每次审查请求拖垮小模型（本地 2B 模型上下文有限）。
pub const SYSTEM_PROMPT_MAX_BYTES: usize = 20000;

impl Default for ReviewConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            base_url: String::new(),
            model: String::new(),
            protocol: Protocol::default(),
            timeout_ms: 15_000,
            max_input_bytes: 8192,
            max_tokens: 1024,
            retry_truncated: true,
            failure_policy: FailurePolicy::default(),
            deny_mode: DenyMode::default(),
            low_risk_manual_approval: true,
            approval_threshold: None,
            review_files: false,
            send_server_context: false,
            cache_ttl_secs: 1800,
            prompt_version: crate::review::prompt::DEFAULT_PROMPT_VERSION.to_string(),
            // 空 = 使用内置默认提示词
            system_prompt: String::new(),
        }
    }
}

impl ReviewConfig {
    pub fn effective_threshold(&self) -> ApprovalThreshold {
        self.approval_threshold.unwrap_or(if self.low_risk_manual_approval {
            ApprovalThreshold::ManualAll
        } else {
            ApprovalThreshold::LowRiskQuery
        })
    }

    pub(super) fn effective_prompt_version(&self) -> &str {
        if self.system_prompt.trim().is_empty() {
            crate::review::prompt::DEFAULT_PROMPT_VERSION
        } else {
            &self.prompt_version
        }
    }

    /// 这些公开字段会持久化，其中部分会发往模型服务。只返回字段名，绝不回显输入。
    pub(super) fn sensitive_field(&self, redact: &dyn Fn(&str) -> String) -> Option<&'static str> {
        [
            ("服务地址", self.base_url.as_str()),
            ("模型名称", self.model.as_str()),
            ("自定义提示词", self.system_prompt.as_str()),
            ("提示词版本", self.prompt_version.as_str()),
        ].into_iter().find_map(|(field, raw)| (redact(raw) != raw).then_some(field))
    }

    /// 保存前的归一化：去空白、钳制数值范围。
    pub fn normalized(mut self) -> Self {
        self.base_url = self.base_url.trim().trim_end_matches('/').to_string();
        self.model = self.model.trim().to_string();
        // 慢网关允许更长的等待。单机调用的 180 秒额外预算仍为审批和建连留出 135 秒。
        self.timeout_ms = self.timeout_ms.clamp(1_000, 45_000);
        self.max_input_bytes = self.max_input_bytes.clamp(1024, 65536);
        self.max_tokens = self.max_tokens.clamp(64, 4096);
        self.cache_ttl_secs = self.cache_ttl_secs.min(86400);
        if let Some(threshold) = self.approval_threshold {
            self.low_risk_manual_approval = matches!(threshold, ApprovalThreshold::ManualAll);
        }
        self.system_prompt = self.system_prompt.trim().to_string();
        // 超长按 UTF-8 边界安全截断（截断后的提示词仍完整可用，只是少了尾巴）
        if self.system_prompt.len() > SYSTEM_PROMPT_MAX_BYTES {
            let mut end = SYSTEM_PROMPT_MAX_BYTES;
            while end > 0 && !self.system_prompt.is_char_boundary(end) {
                end -= 1;
            }
            self.system_prompt.truncate(end);
        }
        self
    }

    /// 结构校验：enabled 时 base_url 与 model 必填；协议必须是 https，
    /// 仅本机回环 http（Ollama / LM Studio 本地部署）放行。
    pub fn validate(&self) -> Result<(), String> {
        if self.enabled && (self.base_url.is_empty() || self.model.is_empty()) {
            return Err("启用 AI 审查前必须填写 BaseUrl 与模型名称".into());
        }
        if !self.base_url.is_empty() {
            self.endpoint()?;
        }
        if self.prompt_version.trim().is_empty() {
            return Err("prompt_version 不能为空".into());
        }
        Ok(())
    }

    pub(super) fn requires_key(&self) -> Result<bool, String> {
        Ok(!is_loopback(&self.endpoint()?))
    }

    pub(super) fn same_service(&self, other: &Self) -> bool {
        self.protocol == other.protocol
            && (self.base_url == other.base_url
                || self.endpoint().is_ok_and(|url| other.endpoint().is_ok_and(|other| url == other)))
    }

    pub fn endpoint(&self) -> Result<reqwest::Url, String> {
        let mut url = reqwest::Url::parse(&self.base_url)
            .map_err(|_| "BaseUrl 格式无效".to_string())?;
        let loopback = is_loopback(&url);
        if url.scheme() != "https" && !(url.scheme() == "http" && loopback) {
            return Err("BaseUrl 必须是 https://（或本机回环 HTTP）".into());
        }
        if url.host().is_none() || !url.username().is_empty() || url.password().is_some()
            || url.query().is_some() || url.fragment().is_some()
        {
            return Err("BaseUrl 必须是服务地址，不能携带凭据、查询参数或片段".into());
        }
        // Anthropic 约定 BaseUrl 不带 /v1（如 https://api.anthropic.com），
        // 但用户沿用 OpenAI 习惯多写一层 /v1 时避免拼出 /v1/v1/messages。
        let ends_with_v1 = url.path().trim_end_matches('/').ends_with("/v1");
        let suffix: &[&str] = match self.protocol {
            Protocol::OpenAiCompat => &["chat", "completions"],
            Protocol::Anthropic if ends_with_v1 => &["messages"],
            Protocol::Anthropic => &["v1", "messages"],
        };
        url.path_segments_mut()
            .map_err(|_| "BaseUrl 路径无效".to_string())?
            .pop_if_empty()
            .extend(suffix);
        Ok(url)
    }

}

pub(super) fn is_loopback(url: &reqwest::Url) -> bool {
    matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"))
}

/// 仅首次启动使用关闭状态。已有记录读取或校验失败时，由运行时阻止命令并提示修复。
pub fn load_config(store: &Store) -> Result<ReviewConfig, String> {
    let Some(raw) = store.get_meta(META_CONFIG).map_err(|_| "无法读取 AI 审查配置".to_owned())? else {
        return Ok(ReviewConfig::default());
    };
    let invalid = || "已保存的 AI 审查配置无效".to_owned();
    let value: serde_json::Value = serde_json::from_str(&raw).map_err(|_| invalid())?;
    if value.get("enabled").and_then(|enabled| enabled.as_bool()).is_none() {
        return Err(invalid());
    }
    // 必填字段单独校验。再从原文读取结构体，避免 Value 覆盖重复字段后悄悄关闭审查。
    let cfg: ReviewConfig = serde_json::from_str(&raw).map_err(|_| invalid())?;
    let cfg = cfg.normalized();
    cfg.validate().map_err(|_| invalid())?;
    Ok(cfg)
}

/// 配置与密文同一次提交，避免重启后拿到另一端点的凭据。
pub fn save_config(store: &Store, cfg: &ReviewConfig, key_blob: Option<&str>) -> Result<(), String> {
    let json = serde_json::to_string(cfg).map_err(|e| e.to_string())?;
    match key_blob {
        Some(blob) => store.set_meta_values(&[(META_CONFIG, &json), (META_KEY_BLOB, blob)]),
        None => store.set_meta(META_CONFIG, &json),
    }
}

// ---------- API Key：加密落盘，绝不回传前端 ----------

/// 用 DEK 加密并 base64 编码（纯函数，便于单测）。
pub fn encode_key_blob(dek: &[u8; KEY_LEN], key: &str) -> Result<String, String> {
    let blob = crypto::encrypt(dek, key.trim().as_bytes())?;
    Ok(B64.encode(blob))
}

/// 解码并解密（纯函数，便于单测）。
pub fn decode_key_blob(dek: &[u8; KEY_LEN], blob: &str) -> Result<String, String> {
    let raw = B64
        .decode(blob)
        .map_err(|_| "API Key 数据损坏（base64）".to_string())?;
    let plain = crypto::decrypt(dek, &raw)?;
    String::from_utf8(plain).map_err(|_| "API Key 数据损坏（UTF-8）".to_string())
}

/// 读取 API Key（未配置返回 None；保险库锁定时返回错误）。
pub fn load_api_key(store: &Store, vault: &Vault) -> Result<Option<zeroize::Zeroizing<String>>, String> {
    let Some(blob) = store.get_meta(META_KEY_BLOB)?.filter(|blob| !blob.is_empty()) else {
        return Ok(None);
    };
    let dek = vault.dek().map_err(|e| e.to_string())?;
    let key = decode_key_blob(&dek, &blob)?;
    // 存量过短 Key（如历史遗留的 "1"）不是合法凭据，按未配置处理：
    // 否则它会参与字段重合检查与脱敏替换，造成误报（Key="1" 与 "127.0.0.1" 重合）。
    if key.trim().chars().count() < crate::review::MIN_API_KEY_LEN {
        return Ok(None);
    }
    Ok(Some(zeroize::Zeroizing::new(key)))
}

/// 是否已配置 Key（不读取内容）。
pub fn has_key(store: &Store) -> bool {
    store
        .get_meta(META_KEY_BLOB)
        .ok()
        .flatten()
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false)
}

/// Key 掩码：`sk-****wxyz`；过短或为空时全打码。
/// 这是唯一允许离开 Rust 层的 Key 形态。
pub fn mask_key(key: &str) -> String {
    let t = key.trim();
    if t.is_empty() {
        return String::new();
    }
    let chars: Vec<char> = t.chars().collect();
    if chars.len() <= 8 {
        return "*".repeat(chars.len());
    }
    format!(
        "{}****{}",
        chars[..3].iter().collect::<String>(),
        chars[chars.len() - 4..].iter().collect::<String>()
    )
}

/// 回传前端的完整信息：配置 + Key 掩码（绝无明文）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewInfo {
    pub enabled: bool,
    pub base_url: String,
    pub model: String,
    pub protocol: Protocol,
    pub timeout_ms: u32,
    pub max_input_bytes: usize,
    pub max_tokens: u32,
    pub retry_truncated: bool,
    pub service_failures: u32,
    pub breaker_remaining_secs: u64,
    pub approval_stats: Option<crate::approvals::ApprovalStats>,
    pub failure_policy: FailurePolicy,
    pub deny_mode: DenyMode,
    pub low_risk_manual_approval: bool,
    pub approval_threshold: ApprovalThreshold,
    pub review_files: bool,
    pub send_server_context: bool,
    pub cache_ttl_secs: u64,
    pub prompt_version: String,
    /// 自定义系统提示词（空白 = 使用默认）；原样回传供编辑，绝不含 Key
    pub system_prompt: String,
    /// 内置默认提示词：设置页展示与「恢复默认」用
    pub default_system_prompt: String,
    /// 「仅高危转人工」模式的内置默认提示词
    pub danger_only_system_prompt: String,
    pub load_error: Option<String>,
    pub key_unreadable: bool,
    pub has_key: bool,
    pub key_mask: String,
}

impl ReviewInfo {
    pub fn of(store: &Store, vault: &Vault, cfg: &ReviewConfig, load_error: Option<String>) -> Self {
        let key = super::display::display_key(store, vault);
        let key_mask = match &key {
            Ok(Some(key)) => mask_key(key),
            Ok(None) => String::new(),
            Err(_) => "••••".to_string(),
        };
        let public_text = |text: &str| match &key {
            Ok(Some(key)) if !key.is_empty() => super::client::replace_key(text, key),
            Err(_) => String::new(),
            _ => text.to_string(),
        };
        Self {
            load_error,
            key_unreadable: key.is_err(),
            enabled: cfg.enabled,
            base_url: public_text(&cfg.base_url),
            model: public_text(&cfg.model),
            protocol: cfg.protocol,
            timeout_ms: cfg.timeout_ms,
            max_input_bytes: cfg.max_input_bytes,
            max_tokens: cfg.max_tokens,
            retry_truncated: cfg.retry_truncated,
            service_failures: 0,
            breaker_remaining_secs: 0,
            approval_stats: None,
            failure_policy: cfg.failure_policy,
            deny_mode: cfg.deny_mode,
            low_risk_manual_approval: cfg.low_risk_manual_approval,
            approval_threshold: cfg.effective_threshold(),
            review_files: cfg.review_files,
            send_server_context: cfg.send_server_context,
            cache_ttl_secs: cfg.cache_ttl_secs,
            prompt_version: public_text(cfg.effective_prompt_version()),
            system_prompt: public_text(&cfg.system_prompt),
            default_system_prompt: crate::review::prompt::system_prompt(),
            danger_only_system_prompt: crate::review::prompt::danger_only_system_prompt(),
            has_key: key.as_ref().map_or_else(|_| has_key(store), Option::is_some),
            key_mask,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_decisions() {
        let c = ReviewConfig::default();
        assert!(!c.enabled, "默认关闭：未配置时行为与 R7 一致");
        assert_eq!(c.deny_mode, DenyMode::Escalate, "D1：deny 转人工审批");
        assert!(c.low_risk_manual_approval);
        assert_eq!(
            c.failure_policy,
            FailurePolicy::Escalate,
            "D2：失败转人工审批"
        );
        assert!(!c.send_server_context, "D3：默认不发服务器上下文");
    }

    #[test]
    fn config_json_roundtrip_preserves_enums() {
        let mut c = ReviewConfig::default();
        c.failure_policy = FailurePolicy::Block;
        c.retry_truncated = false;
        c.deny_mode = DenyMode::Reject;
        c.low_risk_manual_approval = false;
        c.protocol = Protocol::Anthropic;
        let json = serde_json::to_string(&c).unwrap();
        let back: ReviewConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(back, c);
    }

    #[test]
    fn protocol_serializes_as_expected_wire_names() {
        let wire = |p: Protocol| {
            serde_json::to_value(ReviewConfig { protocol: p, ..ReviewConfig::default() })
                .unwrap()["protocol"]
                .clone()
        };
        assert_eq!(wire(Protocol::OpenAiCompat), "openaicompat");
        assert_eq!(wire(Protocol::Anthropic), "anthropic");
        // 旧存量配置无 protocol 字段 → 默认 OpenAI 兼容，升级后行为不变
        let legacy: ReviewConfig =
            serde_json::from_str(r#"{"enabled":true,"base_url":"https://x.invalid/v1","model":"m"}"#)
                .unwrap();
        assert_eq!(legacy.protocol, Protocol::OpenAiCompat);
    }

    #[test]
    fn settings_wire_format_and_legacy_stored_config_match() {
        let path = std::path::Path::new(":memory:");
        let store = Store::open(path).unwrap();
        let vault = Vault::open(std::path::Path::new("."), path).unwrap();
        let legacy = r#"{"enabled":true,"base_url":"https://review.example.invalid/v1","model":"test","timeout_ms":8500,"max_tokens":940,"failure_policy":"block","deny_mode":"reject","send_server_context":true}"#;
        store.set_meta(META_CONFIG, legacy).unwrap();
        let saved = load_config(&store).unwrap();
        saved.validate().unwrap();
        let info = serde_json::to_value(ReviewInfo::of(&store, &vault, &saved, None)).unwrap();
        assert_eq!(info["maxTokens"], 940);
        assert_eq!(info["retryTruncated"], true);
        assert_eq!(info["timeoutMs"], 8500);
        assert_eq!(info["failurePolicy"], "block");
        assert_eq!(info["lowRiskManualApproval"], true);
        assert_eq!(info["approvalThreshold"], "manual_all");
        assert_eq!(info["sendServerContext"], true);
        let mut request: ReviewConfig = serde_json::from_value(info).unwrap();
        // 旧存量配置无 approval_threshold 字段，反序列化后保留 None 语义推导。
        request.approval_threshold = saved.approval_threshold;
        assert_eq!(request, saved);
    }

    #[test]
    fn missing_fields_fall_back_to_defaults() {
        let back: ReviewConfig = serde_json::from_str(r#"{"enabled":true}"#).unwrap();
        assert!(back.enabled);
        assert_eq!(back.timeout_ms, 15_000);
        assert_eq!(back.max_tokens, 1024);
        assert!(back.retry_truncated);
        assert!(back.low_risk_manual_approval);
        assert_eq!(back.deny_mode, DenyMode::Escalate);
    }

    #[test]
    fn longer_model_timeout_is_explicit_and_bounded() {
        for (requested, expected) in [(15_000, 15_000), (30_000, 30_000), (42_500, 42_500), (999_999, 45_000)] {
            let c = ReviewConfig { timeout_ms: requested, ..Default::default() };
            assert_eq!(c.normalized().timeout_ms, expected);
        }
    }

    #[test]
    fn normalized_clamps_and_trims() {
        let mut c = ReviewConfig::default();
        c.base_url = " https://api.deepseek.com/v1/ ".into();
        c.model = " deepseek-chat ".into();
        c.timeout_ms = 50;
        c.max_input_bytes = 1;
        c.max_tokens = 1;
        c.cache_ttl_secs = 999_999;
        let n = c.normalized();
        assert_eq!(n.base_url, "https://api.deepseek.com/v1");
        assert_eq!(n.model, "deepseek-chat");
        assert_eq!(n.timeout_ms, 1000);
        assert_eq!(n.max_input_bytes, 1024);
        assert_eq!(n.max_tokens, 64);
        assert_eq!(n.cache_ttl_secs, 86400);
    }

    #[test]
    fn normalized_trims_and_clamps_system_prompt() {
        let mut c = ReviewConfig::default();
        c.system_prompt = "  自定义提示词  \n".into();
        assert_eq!(c.normalized().system_prompt, "自定义提示词", "两侧空白去除");
        // 多字节字符不得被切碎在字节边界上
        let mut c = ReviewConfig::default();
        c.system_prompt = "判".repeat(SYSTEM_PROMPT_MAX_BYTES / 3 + 50);
        let n = c.normalized();
        assert!(n.system_prompt.len() <= SYSTEM_PROMPT_MAX_BYTES, "超长必须钳制");
        assert!(std::panic::catch_unwind(|| n.system_prompt.chars().count()).is_ok());
    }

    /// 存量配置的内置提示词与版本随应用升级，自定义配置按原版本生效。
    #[test]
    fn legacy_config_without_system_prompt_uses_default() {
        let back: ReviewConfig =
            serde_json::from_str(r#"{"enabled":true,"base_url":"https://x.invalid/v1","model":"m"}"#)
                .unwrap();
        assert_eq!(back.system_prompt, "");
        assert_eq!(back.prompt_version, crate::review::prompt::DEFAULT_PROMPT_VERSION);
        let mut legacy: ReviewConfig = serde_json::from_str(
            r#"{"enabled":true,"base_url":"https://x.invalid/v1","model":"m","promptVersion":"v2"}"#,
        )
        .unwrap();
        assert_eq!(legacy.prompt_version, "v2");
        assert_eq!(legacy.effective_prompt_version(), crate::review::prompt::DEFAULT_PROMPT_VERSION);
        legacy.system_prompt = "自定义提示词".into();
        assert_eq!(legacy.effective_prompt_version(), "v2");
    }

    #[test]
    fn validate_requires_url_and_model_when_enabled() {
        let mut c = ReviewConfig::default();
        c.enabled = true;
        assert!(c.validate().is_err(), "缺 BaseUrl/model 必须拒绝");
        c.base_url = "ftp://x".into();
        c.model = "m".into();
        assert!(c.validate().is_err());
        c.base_url = "http://evil.example.com".into();
        assert!(c.validate().is_err(), "非回环 http 必须拒绝");
        c.base_url = "http://127.0.0.1:11434/v1".into();
        assert!(c.validate().is_ok(), "本地 Ollama 回环放行");
        c.base_url = "https://api.moonshot.cn/v1".into();
        assert!(c.validate().is_ok());
    }

    #[test]
    fn endpoint_only_allows_loopback_http_and_plain_base_paths() {
        let mut c = ReviewConfig::default();
        for base in [
            "http://localhost.invalid/v1",
            "http://127.0.0.1.invalid/v1",
            "https://example.invalid/v1?debug=true",
        ] {
            c.base_url = base.into();
            assert!(c.endpoint().is_err());
        }
        c.base_url = "http://[::1]:11434/v1/".into();
        assert_eq!(c.endpoint().unwrap().path(), "/v1/chat/completions");
    }

    #[test]
    fn endpoint_appends_anthropic_messages_path() {
        let mut c = ReviewConfig::default();
        c.protocol = Protocol::Anthropic;
        c.base_url = "https://api.anthropic.com".into();
        assert_eq!(c.endpoint().unwrap().path(), "/v1/messages");
        // 用户沿用 OpenAI 习惯多写一层 /v1 时，避免拼出 /v1/v1/messages
        c.base_url = "https://api.anthropic.com/v1".into();
        assert_eq!(c.endpoint().unwrap().path(), "/v1/messages");
        c.base_url = "https://gateway.example.com/anthropic/v1/".into();
        assert_eq!(c.endpoint().unwrap().path(), "/anthropic/v1/messages");
        // http 限制与 OpenAI 协议一致：仅回环放行
        c.base_url = "http://127.0.0.1:8082".into();
        assert!(c.endpoint().is_ok());
        c.base_url = "http://proxy.example.com".into();
        assert!(c.endpoint().is_err());
    }

    #[test]
    fn short_saved_key_reads_as_unconfigured() {
        let store = Store::open(std::path::Path::new(":memory:")).unwrap();
        let vault = crate::vault::Vault::unlocked_for_test([3; 32]);
        let dek = [3; 32];
        // 存量短 Key（如历史遗留的 "1"）读取时按未配置处理。
        store.set_meta(META_KEY_BLOB, &encode_key_blob(&dek, "1").unwrap()).unwrap();
        assert!(load_api_key(&store, &vault).unwrap().is_none());
        // 正常长 Key 照常读取。
        store.set_meta(META_KEY_BLOB, &encode_key_blob(&dek, "sk-abcdef123456").unwrap()).unwrap();
        let key = load_api_key(&store, &vault).unwrap().expect("长 Key 应可读");
        assert_eq!(key.as_str(), "sk-abcdef123456");
    }

    #[test]
    fn key_blob_roundtrip() {
        let dek = [7u8; KEY_LEN];
        let blob = encode_key_blob(&dek, "sk-abc123secret").unwrap();
        assert!(!blob.contains("secret"), "密文不得含明文片段");
        assert_eq!(decode_key_blob(&dek, &blob).unwrap(), "sk-abc123secret");
    }

    #[test]
    fn key_blob_rejects_wrong_dek_and_garbage() {
        let blob = encode_key_blob(&[1u8; KEY_LEN], "sk-x").unwrap();
        assert!(decode_key_blob(&[2u8; KEY_LEN], &blob).is_err(), "换 DEK 必须解不开");
        assert!(decode_key_blob(&[1u8; KEY_LEN], "not-base64!!").is_err());
    }

    #[test]
    fn mask_never_reveals_full_key() {
        assert_eq!(mask_key("sk-abcdef1234567890xyz"), "sk-****0xyz");
        assert_eq!(mask_key("short"), "*****");
        assert_eq!(mask_key(""), "");
        assert_eq!(mask_key("   "), "");
        let m = mask_key("sk-1234567890");
        assert!(!m.contains("1234567890"), "掩码不得残留可还原片段");
    }
}
