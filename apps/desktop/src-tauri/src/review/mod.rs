//! AI 智能审查（R8）模块入口。
//!
//! 分期落地（见 docs/r8-ai-review-design.md）：
//! - R8.1：配置/Key 存储、Reviewer 运行时、设置用 IPC 命令；
//! - R8.2：`verdict::merge` 合并判定 + `ops.rs` 管线接入 + 缓存/熔断/限流；
//! - R8.3：prompt v2（few-shot + categories）；
//! - R8.4：AI 意见上审批卡（ReviewOutcome.ai_note）；
//! - R8.5（本次）：`ai_review_log` 审查日志——审计之外再落一行结构化记录，
//!   供设置页「最近审查记录」与后续命中率/降级率统计。
//!
//! 安全不变式（方案 §1，verdict.rs 的穷举测试守护）：
//! 最终判定 = max(静态规则, AI 判定)，序关系 Allow < NeedsApproval < Blocked；
//! 静态 Blocked 的命令**不送审**——模型没有任何机会否决硬规则。

pub mod cache;
pub mod client;
pub mod config;
mod display;
pub mod prompt;
pub mod verdict;

pub(crate) use display::{display_text, inherit_display_scope, with_display_redactor, with_display_scope};
use crate::guard::Decision;
use crate::review::cache::{cache_key, VerdictCache};
use crate::review::config::{load_config, save_config};
pub use crate::review::config::{ReviewConfig, ReviewInfo};
use crate::store::{ReviewLogRow, Store};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;
use zeroize::Zeroizing;

/// 审查调用独立限流（次/分钟）：与工具调用限流分开，保护审查 API 成本。
/// 超限时应用配置的失败策略，并标记降级审计。
const REVIEW_RATE_PER_MIN: u32 = 60;
/// 熔断：连续失败 N 次后冷却（已拍板 D2 的一部分）。
const BREAKER_THRESHOLD: u32 = 3;
const BREAKER_COOLDOWN: Duration = Duration::from_secs(60);
/// 结论缓存容量（LRU）。
const CACHE_CAP: usize = 512;
/// 审查调用并发上限（批量 20 台时不打爆供应商）。
const REVIEW_CONCURRENCY: usize = 4;

/// 送审上下文。是否真的送出由 `cfg.send_server_context` 决定（D3）。
pub struct ReviewContext<'a> {
    pub group: Option<&'a str>,
    pub server_name: Option<&'a str>,
    /// 批量执行的目标台数（exec_batch 用）
    pub batch_size: Option<usize>,
}

/// 熔断器：连续失败计数 + 冷却截止。冷却期内不发起 HTTP（走失败策略）。
#[derive(Debug, Default)]
struct Breaker {
    fails: u32,
    open_until: Option<Instant>,
}

impl Breaker {
    fn is_open(&self) -> bool {
        self.open_until.is_some_and(|t| Instant::now() < t)
    }

    fn on_fail(&mut self) {
        self.fails = self.fails.saturating_add(1);
        if self.fails >= BREAKER_THRESHOLD {
            self.open_until = Some(Instant::now() + BREAKER_COOLDOWN);
        }
    }

    fn on_success(&mut self) {
        self.fails = 0;
        self.open_until = None;
    }
}

struct Settings {
    config: ReviewConfig,
    generation: u64,
    load_error: Option<String>,
}

/// 空白输入沿用原凭据，只有显式清除才删除。
#[derive(Clone, Copy)]
pub(crate) enum KeyUpdate<'a> {
    Keep,
    Clear,
    Replace(&'a str),
}

/// API Key 最短长度（字符数）：真实供应商的 Key 都远长于此。过短值若被用于
/// 展示层的全局子串替换，会把普通文本里的同名字符全部打码（如 Key 为 "1" 时
/// 时间 "10:02" → "[REDACTED]0:02"）；与 `config::mask_key` 的全打码阈值一致。
pub(crate) const MIN_API_KEY_LEN: usize = 8;

impl<'a> KeyUpdate<'a> {
    pub fn from_input(input: Option<&'a str>, clear: bool) -> Result<Self, String> {
        match (input.map(str::trim).filter(|key| !key.is_empty()), clear) {
            (Some(_), true) => Err("不能同时替换和清除 API Key".into()),
            (Some(key), false) if key.chars().count() < MIN_API_KEY_LEN => {
                Err(format!("API Key 过短（至少 {MIN_API_KEY_LEN} 个字符）"))
            }
            (Some(key), false) => Ok(Self::Replace(key)),
            (None, true) => Ok(Self::Clear),
            (None, false) => Ok(Self::Keep),
        }
    }
}

/// 审查器运行时：配置热更新 + 复用 HTTP 连接池 + 缓存 + 熔断 + 并发闸门。
/// API Key 不在此常驻——每次使用时经 `vault.dek()` 现解（见 config.rs 模块注释）。
pub struct Reviewer {
    cfg: RwLock<Settings>,
    http: Option<reqwest::Client>,
    local_http: Option<reqwest::Client>,
    cache: Mutex<VerdictCache>,
    breaker: Mutex<Breaker>,
    sem: Arc<Semaphore>,
    /// 每个在途项都持有一个模型并发许可，表的大小天然受 REVIEW_CONCURRENCY 约束。
    in_flight: Mutex<HashMap<[u8; 32], tokio::sync::watch::Sender<()>>>,
}

struct InFlight<'a> {
    reviewer: &'a Reviewer,
    key: [u8; 32],
}

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        // 移除时关闭通知通道。即使发送任务取消，等候者也会醒来重新读取缓存。
        self.reviewer.in_flight.lock().unwrap_or_else(|p| p.into_inner()).remove(&self.key);
    }
}

impl Reviewer {
    /// 启动时从 meta 加载；未配置 = 审查关闭（行为与 R7 完全一致）。
    pub fn load(store: &Store) -> Self {
        let (config, load_error) = match load_config(store) {
            Ok(config) => (config, None),
            Err(error) => (ReviewConfig::default(), Some(error)),
        };
        let builder = || reqwest::Client::builder()
            .connect_timeout(Duration::from_millis(1500))
            .redirect(reqwest::redirect::Policy::none());
        Self {
            cfg: RwLock::new(Settings { config, generation: 0, load_error }),
            http: builder().build().ok(),
            local_http: builder().no_proxy().build().ok(),
            cache: Mutex::new(VerdictCache::new(CACHE_CAP)),
            breaker: Mutex::new(Breaker::default()),
            sem: Arc::new(Semaphore::new(REVIEW_CONCURRENCY)),
            in_flight: Mutex::new(HashMap::new()),
        }
    }

    pub fn config(&self) -> ReviewConfig {
        self.cfg.read().unwrap_or_else(|p| p.into_inner()).config.clone()
    }

    pub fn load_error(&self) -> Option<String> {
        self.cfg.read().unwrap_or_else(|p| p.into_inner()).load_error.clone()
    }

    /// 配置和凭据来自同一次读取，防止热更新时混用不同供应商的设置。
    pub fn request_settings(
        &self,
        store: &Store,
        vault: &crate::vault::Vault,
    ) -> (ReviewConfig, u64, Result<Option<Zeroizing<String>>, String>) {
        let settings = self.cfg.read().unwrap_or_else(|p| p.into_inner());
        let key = if settings.config.enabled { config::load_api_key(store, vault) } else { Ok(None) };
        (settings.config.clone(), settings.generation, key)
    }

    /// 草稿试审和正式保存共用凭据选择规则，避免切换服务时复用旧 Key。
    fn resolve_key(
        store: &Store,
        vault: &crate::vault::Vault,
        previous: &ReviewConfig,
        draft: &ReviewConfig,
        update: KeyUpdate<'_>,
    ) -> Result<Option<Zeroizing<String>>, String> {
        let key = match update {
            KeyUpdate::Replace(key) => Some(Zeroizing::new(key.to_owned())),
            KeyUpdate::Keep if previous.same_service(draft) => config::load_api_key(store, vault)?,
            _ => None,
        };
        if draft.requires_key()? && key.is_none() {
            return Err("远端审查服务需要配置 API Key".into());
        }
        if let Some(key) = &key {
            check_config_key(draft, key)?;
        }
        Ok(key)
    }

    pub fn set_config(
        &self,
        store: &Store,
        vault: &crate::vault::Vault,
        cfg: ReviewConfig,
        update: KeyUpdate<'_>,
    ) -> Result<(), String> {
        let mut settings = self.cfg.write().unwrap_or_else(|p| p.into_inner());
        if let Ok(Some(key)) = display::display_key(store, vault) {
            check_config_key(&cfg, &key)?;
        }
        if cfg.enabled {
            Self::resolve_key(store, vault, &settings.config, &cfg, update)?;
        }
        let key_blob = match update {
            KeyUpdate::Replace(key) => {
                cfg.endpoint()?;
                check_config_key(&cfg, key)?;
                let dek = vault.dek().map_err(|e| e.to_string())?;
                Some(config::encode_key_blob(&dek, key)?)
            }
            KeyUpdate::Keep if settings.load_error.is_none() && settings.config.same_service(&cfg) => None,
            KeyUpdate::Keep | KeyUpdate::Clear => Some(String::new()),
        };
        save_config(store, &cfg, key_blob.as_deref())?;
        self.replace_settings(&mut settings, cfg);
        Ok(())
    }

    pub fn reset(&self, store: &Store, vault: &crate::vault::Vault) -> Result<(), String> {
        let mut settings = self.cfg.write().unwrap_or_else(|p| p.into_inner());
        store.wipe_all()?;
        self.replace_settings(&mut settings, ReviewConfig::default());
        vault.reset().map_err(|e| e.to_string())
    }

    fn replace_settings(&self, settings: &mut Settings, cfg: ReviewConfig) {
        settings.load_error = None;
        settings.config = cfg;
        settings.generation += 1;
        self.cache.lock().unwrap_or_else(|p| p.into_inner()).clear();
        *self.breaker.lock().unwrap_or_else(|p| p.into_inner()) = Breaker::default();
    }

    pub fn info(&self, store: &Store, vault: &crate::vault::Vault) -> ReviewInfo {
        let settings = self.cfg.read().unwrap_or_else(|p| p.into_inner());
        ReviewInfo::of(store, vault, &settings.config, settings.load_error.clone())
    }

    /// 复用的 HTTP 连接池（连接超时 1.5s；总超时按每次请求的配置）。
    pub fn http(&self, cfg: &ReviewConfig) -> Result<&reqwest::Client, String> {
        let url = cfg.endpoint()?;
        let client = if config::is_loopback(&url) { &self.local_http } else { &self.http };
        client.as_ref().ok_or_else(|| "无法初始化审查 HTTP 客户端".to_string())
    }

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
        let command = sample.unwrap_or("uptime").trim();
        if command.is_empty() || command.len() > 65536 {
            return Err("请输入 1 至 65536 字节的调试命令".into());
        }
        let cfg = cfg.normalized();
        cfg.validate()?;
        cfg.endpoint()?;
        if cfg.model.is_empty() {
            return Err("请填写审查模型名称".into());
        }
        let key = {
            let settings = self.cfg.read().unwrap_or_else(|p| p.into_inner());
            Self::resolve_key(store, vault, &settings.config, &cfg, update)?
        };
        let key = key.as_deref().map(String::as_str);
        let ctx = ReviewContext {
            group: None,
            server_name: None,
            batch_size: None,
        };
        let static_decision = match sample {
            Some(_) => guard.evaluate(command),
            None => Decision::Allow,
        };
        let static_verdict = decision_str(&static_decision);
        let local = |final_verdict, reason: &str| Ok(ReviewTestResult {
            ok: false, static_verdict, final_verdict, ai_verdict: "skipped",
            response_received: false, latency_ms: 0, model: String::new(),
            reason: reason.to_owned(), error: String::new(),
        });
        if matches!(static_decision, Decision::Blocked(_)) {
            return local("blocked", "本机静态规则已拦截此样本");
        }
        let sensitive = display::with_redactor(store, vault, guard, key, |redact| {
            [command, cfg.model.as_str(), cfg.system_prompt.as_str(), cfg.base_url.as_str()]
                .iter().any(|&text| redact(text) != text)
        });
        if sensitive {
            return local("approval", "样本或服务配置可能包含凭据，按本地策略转人工确认");
        }
        let payload = prompt::build_payload(
            &cfg,
            shared::action::MCP_EXEC_COMMAND,
            command,
            &ctx,
            static_verdict,
        );
        let payload = match payload {
            Ok(payload) => payload,
            Err(reason) => return local("approval", &reason),
        };
        let started = Instant::now();
        let deadline = started + Duration::from_millis(u64::from(cfg.timeout_ms));
        let result = self.call_model((store, vault, guard), &cfg, key, &payload, deadline).await;
        let response_received = !matches!(&result, Err((_, "call_failed")));
        let ai = result.map_err(|(reason, _)| reason);
        let final_decision = verdict::merge(&static_decision, &ai, &cfg);
        let note = ai_note_of(&ai);
        let error = match &ai {
            Ok(review) if review.format_issue => "模型判定字段无效或相互冲突".into(),
            Ok(review) if sample.is_none() && review.verdict != verdict::AiVerdict::Allow => {
                "只读样本 uptime 的预期判定为放行".into()
            }
            Ok(_) => String::new(),
            Err(reason) => reason.clone(),
        };
        Ok(ReviewTestResult {
            ok: error.is_empty(),
            static_verdict,
            response_received,
            latency_ms: ai.as_ref().map_or_else(
                |_| started.elapsed().as_millis() as u64,
                |review| review.latency_ms,
            ),
            model: ai.as_ref().map(|review| review.model.clone())
                .unwrap_or_else(|_| display::with_redactor(store, vault, guard, key, |redact| redact(&cfg.model))),
            ai_verdict: note.verdict,
            final_verdict: decision_str(&final_decision),
            reason: note.reason,
            error,
        })
    }

    async fn call_model(
        &self,
        (store, vault, guard): (&Store, &crate::vault::Vault, &crate::guard::Guard),
        cfg: &ReviewConfig,
        key: Option<&str>,
        payload: &str,
        deadline: Instant,
    ) -> Result<verdict::AiReview, (String, &'static str)> {
        let http = self.http(cfg).map_err(|reason| (reason, "call_failed"))?;
        let out = client::chat_json(http, cfg, key, &prompt::effective_prompt(cfg), payload, deadline)
            .await
            .map_err(|reason| (crate::text::summary(&reason, 120), "call_failed"))?;
        display::with_redactor(store, vault, guard, key, |redact| {
            let mut review = verdict::parse_redacted(&out.content, redact, out.truncated)
                .map_err(|reason| (reason, "parse"))?;
            review.latency_ms = out.latency_ms;
            review.model = crate::text::summary(&redact(&out.model), 120);
            review.tokens_in = out.tokens_in;
            review.tokens_out = out.tokens_out;
            Ok(review)
        })
    }

    async fn permit(&self) -> tokio::sync::SemaphorePermit<'_> {
        // 信号量从不 close，acquire 只会在应用关闭时失败
        self.sem
            .acquire()
            .await
            .expect("审查并发信号量被意外关闭")
    }

    async fn permit_for(
        &self, key: [u8; 32], cache_enabled: bool,
    ) -> (Option<InFlight<'_>>, tokio::sync::SemaphorePermit<'_>) {
        loop {
            let permit = self.permit().await;
            if !cache_enabled {
                return (None, permit);
            }
            let mut wait = {
                let mut active = self.in_flight.lock().unwrap_or_else(|p| p.into_inner());
                match active.entry(key) {
                    std::collections::hash_map::Entry::Occupied(entry) => entry.get().subscribe(),
                    std::collections::hash_map::Entry::Vacant(entry) => {
                        entry.insert(tokio::sync::watch::channel(()).0);
                        return (Some(InFlight { reviewer: self, key }), permit);
                    }
                }
            };
            drop(permit);
            let _ = wait.changed().await;
        }
    }

    fn cache_get(&self, key: &[u8; 32], ttl: Duration) -> Option<verdict::AiReview> {
        if ttl.is_zero() {
            return None;
        }
        self.cache
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(key, ttl)
    }

    fn cache_put(&self, key: [u8; 32], value: verdict::AiReview) {
        self.cache
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .put(key, value);
    }

    /// 获得并发额度后先复用排队期间的结果，实际要发送请求时才消耗限额。
    fn after_permit(
        &self,
        key: &[u8; 32],
        ttl: Duration,
        rate: &crate::guard::AiRate,
    ) -> Result<Option<verdict::AiReview>, (&'static str, &'static str)> {
        if let Some(hit) = self.cache_get(key, ttl) {
            return Ok(Some(hit));
        }
        if self.breaker_open() {
            return Err(("审查熔断中，暂不调用模型", "breaker"));
        }
        rate.check(REVIEW_RATE_PER_MIN).map_err(|_| ("审查速率已达上限", "rate_limited"))?;
        Ok(None)
    }

    fn breaker_open(&self) -> bool {
        self.breaker.lock().unwrap_or_else(|p| p.into_inner()).is_open()
    }

    fn breaker_fail(&self) {
        self.breaker
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .on_fail();
    }

    fn record_model_result(&self, key: [u8; 32], ttl: Duration, result: &Result<verdict::AiReview, String>) {
        if let Some(review) = result.as_ref().ok().filter(|review| !review.format_issue) {
            self.breaker.lock().unwrap_or_else(|p| p.into_inner()).on_success();
            if !ttl.is_zero() {
                self.cache_put(key, review.clone());
            }
        } else {
            self.breaker_fail();
        }
    }
}

/// 仅返回命中字段和处理方法，避免把字段内容或密钥带入错误信息。
fn check_config_key(cfg: &ReviewConfig, key: &str) -> Result<(), &'static str> {
    if key.is_empty() {
        return Ok(());
    }
    // 过短的 Key 不做子串重合检查：单字符 Key 与任意地址、模型名几乎必然重合
    // （如 Key="1" 与 "http://127.0.0.1:11434/v1"），检查只会误报并挡住保存，
    // 连「清除密钥」都绕不过去。真正要防的是把长凭据误填进 BaseUrl 等字段，
    // 那类 Key 长度足够，检查照常生效。
    if key.chars().count() < MIN_API_KEY_LEN {
        return Ok(());
    }
    if cfg.base_url.contains(key) {
        return Err("BaseUrl 中包含与 API Key 相同的文本。请检查服务根地址，仅在 API Key 输入框填写密钥。");
    }
    if cfg.model.contains(key) {
        return Err("模型名称中包含与 API Key 相同的文本。请核对模型名称和 API Key 是否填写正确。");
    }
    if cfg.prompt_version.contains(key) {
        return Err("API Key 与提示词版本中的文本重合。请核对 API Key，必要时更换密钥。");
    }
    if cfg.system_prompt.trim().is_empty() {
        if prompt::system_prompt().contains(key) {
            return Err("API Key 与内置系统提示词中的文本重合。请核对 API Key；使用免鉴权的本机服务时可清除密钥。");
        }
    } else if cfg.system_prompt.contains(key) {
        return Err("自定义系统提示词中包含与 API Key 相同的文本。请从提示词中移除密钥后重试。");
    }
    Ok(())
}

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
}

#[cfg(test)]
#[test]
fn short_saved_key_does_not_block_saving_config() {
    // 存量 Key="1" 时，BaseUrl 里的 "127.0.0.1" 与它重合；
    // 早期实现用裸子串判定，把保存挡死，连「清除密钥」都绕不过去。
    let cfg = ReviewConfig {
        base_url: "http://127.0.0.1:11434/v1".into(),
        model: "openbmb/minicpm5-2b:latest".into(),
        ..ReviewConfig::default()
    };
    assert!(check_config_key(&cfg, "1").is_ok());
    // 长凭据误填进 BaseUrl 仍要拦截。
    assert!(check_config_key(&cfg, "sk-abcdef123456").is_ok());
    let leaked = ReviewConfig {
        base_url: "https://api.example.com/v1/sk-abcdef123456".into(),
        ..cfg.clone()
    };
    assert!(check_config_key(&leaked, "sk-abcdef123456").is_err());
    let model_leak = ReviewConfig {
        model: "sk-abcdef123456".into(),
        ..cfg
    };
    assert!(check_config_key(&model_leak, "sk-abcdef123456").is_err());
}

#[cfg(test)]
#[test]
fn from_input_rejects_short_keys() {
    // 单字符 Key 曾把展示文本里的所有 "1" 全局打码（"10:02" → "[REDACTED]0:02"）。
    assert!(KeyUpdate::from_input(Some("1"), false).is_err());
    assert!(KeyUpdate::from_input(Some("  1234567  "), false).is_err());
    assert!(matches!(
        KeyUpdate::from_input(Some("12345678"), false),
        Ok(KeyUpdate::Replace("12345678"))
    ));
    // 非空输入 + 清除仍然互斥；空白输入视同未填。
    assert!(KeyUpdate::from_input(Some("1"), true).is_err());
    assert!(matches!(KeyUpdate::from_input(Some("  "), false), Ok(KeyUpdate::Keep)));
    assert!(matches!(KeyUpdate::from_input(None, true), Ok(KeyUpdate::Clear)));
}

#[cfg(test)]
#[test]
fn saving_config_survives_legacy_short_key() {
    // 旧版本曾允许把单字符 Key 存进库里；它与 "127.0.0.1" 重合，
    // 早期实现用裸子串判定，把保存挡死，连「清除密钥」都绕不过去。
    let path = std::path::Path::new(":memory:");
    let store = Store::open(path).unwrap();
    let vault = crate::vault::Vault::open(std::path::Path::new("."), path).unwrap();
    let dek = [9; 32];
    let blob = config::encode_key_blob(&dek, "1").unwrap();
    store.set_meta(config::META_KEY_BLOB, &blob).unwrap();
    let cfg = ReviewConfig {
        base_url: "http://127.0.0.1:11434/v1".into(),
        model: "openbmb/minicpm5-2b:latest".into(),
        ..ReviewConfig::default()
    };
    let reviewer = Reviewer::load(&store);
    // 保留旧 Key 也能保存成功。
    reviewer.set_config(&store, &vault, cfg.clone(), KeyUpdate::Keep).unwrap();
    // 显式清除旧 Key 同样能保存成功。
    reviewer.set_config(&store, &vault, cfg.clone(), KeyUpdate::Clear).unwrap();
    assert!(!config::has_key(&store));
    assert_eq!(config::load_config(&store).unwrap(), cfg);
}

#[cfg(test)]
#[test]
fn endpoint_change_clears_legacy_key_without_replacement() {
    let path = std::path::Path::new(":memory:");
    let store = Store::open(path).unwrap();
    let vault = crate::vault::Vault::open(std::path::Path::new("."), path).unwrap();
    let mut cfg = ReviewConfig {
        base_url: "https://first.example.invalid/v1".into(),
        ..ReviewConfig::default()
    };
    config::save_config(&store, &cfg, Some("fixture-blob")).unwrap();
    let reviewer = Reviewer::load(&store);
    reviewer.set_config(&store, &vault, cfg.clone(), KeyUpdate::Keep).unwrap();
    assert!(config::has_key(&store));
    cfg.base_url = "https://second.example.invalid/v1".into();
    reviewer.set_config(&store, &vault, cfg.clone(), KeyUpdate::Keep).unwrap();
    assert!(!config::has_key(&store));
    assert_eq!(config::load_config(&store).unwrap(), cfg);
}

#[cfg(test)]
#[test]
fn protocol_change_does_not_reuse_saved_key() {
    let path = std::path::Path::new(":memory:");
    let store = Store::open(path).unwrap();
    let vault = crate::vault::Vault::open(std::path::Path::new("."), path).unwrap();
    let mut cfg = ReviewConfig {
        base_url: "https://provider.example.invalid/v1".into(),
        model: "fixture-model".into(),
        ..ReviewConfig::default()
    };
    config::save_config(&store, &cfg, Some("fixture-blob")).unwrap();
    let reviewer = Reviewer::load(&store);
    cfg.protocol = config::Protocol::Anthropic;
    let error = Reviewer::resolve_key(&store, &vault, &reviewer.config(), &cfg, KeyUpdate::Keep).unwrap_err();
    assert_eq!(error, "远端审查服务需要配置 API Key");
    cfg.enabled = true;
    assert!(reviewer.set_config(&store, &vault, cfg.clone(), KeyUpdate::Keep).is_err());
    assert!(config::has_key(&store));
    cfg.enabled = false;
    reviewer.set_config(&store, &vault, cfg.clone(), KeyUpdate::Keep).unwrap();
    assert!(!config::has_key(&store));
    cfg.base_url = "http://127.0.0.1:11434/v1".into();
    cfg.enabled = true;
    reviewer.set_config(&store, &vault, cfg.clone(), KeyUpdate::Keep).unwrap();
    assert_eq!(reviewer.config(), cfg);
}

#[cfg(test)]
#[test]
fn invalid_stored_settings_require_explicit_recovery() {
    let path = std::path::Path::new(":memory:");
    let store = Store::open(path).unwrap();
    let vault = crate::vault::Vault::open(std::path::Path::new("."), path).unwrap();
    assert_eq!(config::load_config(&store).unwrap(), ReviewConfig::default());
    for invalid in ["{", "{}", r#"{"enabled":true}"#] {
        store.set_meta(config::META_CONFIG, invalid).unwrap();
        let reviewer = Reviewer::load(&store);
        assert!(reviewer.load_error().is_some());
        assert!(reviewer.info(&store, &vault).load_error.is_some());
        reviewer.set_config(&store, &vault, ReviewConfig::default(), KeyUpdate::Keep).unwrap();
        assert!(reviewer.load_error().is_none());
        assert!(Reviewer::load(&store).load_error().is_none());
    }
}

#[cfg(test)]
#[test]
fn explicit_key_removal_obeys_service_requirements() {
    let path = std::path::Path::new(":memory:");
    let store = Store::open(path).unwrap();
    let vault = crate::vault::Vault::open(std::path::Path::new("."), path).unwrap();
    let mut cfg = ReviewConfig {
        enabled: true,
        base_url: "https://remote.example.invalid/v1".into(),
        model: "fixture".into(),
        ..ReviewConfig::default()
    };
    config::save_config(&store, &cfg, Some("fixture-blob")).unwrap();
    let reviewer = Reviewer::load(&store);
    let clear = KeyUpdate::from_input(None, true).unwrap();
    assert!(KeyUpdate::from_input(Some("fixture"), true).is_err());
    assert!(reviewer.set_config(&store, &vault, cfg.clone(), clear).is_err());
    assert!(config::has_key(&store));
    cfg.base_url = "http://127.0.0.1:11434/v1".into();
    config::save_config(&store, &cfg, None).unwrap();
    let reviewer = Reviewer::load(&store);
    reviewer.set_config(&store, &vault, cfg.clone(), clear).unwrap();
    assert!(!config::has_key(&store));
    let reloaded = Reviewer::load(&store);
    let (saved, _, key) = reloaded.request_settings(&store, &vault);
    assert_eq!(saved, cfg);
    assert!(key.unwrap().is_none());
}

#[cfg(test)]
#[test]
fn repeated_incomplete_verdicts_open_the_breaker() {
    let store = Store::open(std::path::Path::new(":memory:")).unwrap();
    let reviewer = Reviewer::load(&store);
    let incomplete = verdict::parse("{}");
    let valid = verdict::parse(r#"{"verdict":"allow","reason":"只读","risk":"low","categories":[]}"#);
    let key = [2; 32];
    let ttl = Duration::from_secs(60);
    reviewer.record_model_result(key, ttl, &incomplete);
    assert!(reviewer.cache_get(&key, ttl).is_none());
    reviewer.record_model_result(key, ttl, &valid);
    for _ in 1..BREAKER_THRESHOLD {
        reviewer.record_model_result(key, ttl, &incomplete);
        assert!(!reviewer.breaker_open());
    }
    reviewer.record_model_result(key, ttl, &incomplete);
    assert!(reviewer.breaker_open());
}

#[cfg(test)]
#[tokio::test]
async fn queued_cache_hit_precedes_breaker_and_rate_limit() {
    let store = Store::open(std::path::Path::new(":memory:")).unwrap();
    let reviewer = Reviewer::load(&store);
    let rate = crate::guard::AiRate::new();
    let key = [3; 32];
    let ttl = Duration::from_secs(60);
    let permits = reviewer.sem.acquire_many(REVIEW_CONCURRENCY as u32).await.unwrap();
    assert!(reviewer.cache_get(&key, ttl).is_none());
    let waiter = reviewer.permit();
    tokio::pin!(waiter);
    tokio::select! {
        biased;
        _ = &mut waiter => panic!("并发额度尚未释放"),
        _ = tokio::task::yield_now() => {}
    }
    reviewer.cache_put(key, verdict::AiReview::manual_confirmation("需复核"));
    for _ in 0..BREAKER_THRESHOLD { reviewer.breaker_fail(); }
    drop(permits);
    let _permit = waiter.await;
    let hit = reviewer.after_permit(&key, ttl, &rate).unwrap().unwrap();
    assert!(hit.cached);
    assert_eq!(reviewer.after_permit(&key, Duration::ZERO, &rate).unwrap_err().1, "breaker");
    reviewer.breaker.lock().unwrap().on_success();
    for _ in 0..REVIEW_RATE_PER_MIN { rate.check(REVIEW_RATE_PER_MIN).unwrap(); }
    assert!(reviewer.after_permit(&key, ttl, &rate).unwrap().is_some());
    assert_eq!(reviewer.after_permit(&[4; 32], ttl, &rate).unwrap_err().1, "rate_limited");
}

#[cfg(test)]
mod probe_tests;

/// 审查步骤的结构化输出：合并后的最终判定 + 给审批卡展示的 AI 意见。
pub struct ReviewOutcome {
    pub decision: Decision,
    /// None = 审查未介入（关闭或静态硬拒跳过）；Some = 有意见可展示
    pub ai_note: Option<crate::approvals::ApprovalReview>,
}

impl ReviewOutcome {
    fn plain(decision: Decision) -> Self {
        Self { decision, ai_note: None }
    }
}

/// AI 审查步骤：输入静态判定，输出合并结果（只会更严，见 verdict::merge）。
///
/// 流程：关闭/Blocked 短路 → 缓存 → 熔断 → Key → 并发闸门 → 独立限流 →
/// 调模型（命令先过 `guard.sanitize`）→ 解析 → 记录（审计+日志）→ 合并。
/// 任何失败都按 `failure_policy`（D2 默认 Escalate=转人工审批）兜底并写审计。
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
    let key_text = api_key.as_ref().ok().and_then(Option::as_deref).map(String::as_str);
    let (safe_command, safe_group, safe_name) = display::with_redactor(
        &state.store, &state.vault, &state.guard, key_text,
        |redact| (redact(command), ctx.group.map(redact), ctx.server_name.map(redact)),
    );
    let safe_ctx = ReviewContext {
        group: safe_group.as_deref(),
        server_name: safe_name.as_deref(),
        batch_size: ctx.batch_size,
    };
    let static_str = decision_str(&static_decision);
    let finish = |ai: Result<verdict::AiReview, String>, tag: &str| {
        // 配置更新或重置后，旧任务不能回填审查日志、缓存或熔断状态。
        let settings = state.reviewer.cfg.read().unwrap_or_else(|p| p.into_inner());
        if settings.generation != generation {
            return ReviewOutcome::plain(Decision::Blocked("审查配置已变化，请重新提交".into()));
        }
        let decision = verdict::merge(&static_decision, &ai, &cfg);
        let skipped = matches!(tag, "blocked_by_static" | "credential_input" | "input_budget");
        let (label, cached) = match &ai {
            _ if skipped => ("skipped", false),
            Ok(review) if review.format_issue && review.verdict != verdict::AiVerdict::Deny => {
                ("error", false)
            }
            Ok(review) => (review.verdict.as_str(), review.cached),
            Err(_) => ("error", false),
        };
        let mut outcome = record_review(
            state, server_id, tool, command, &safe_command, static_str, label, &decision,
            &ai, tag, cached, started.elapsed().as_millis() as i64, &cfg, &safe_ctx,
        );
        if tag != "blocked_by_static" {
            let mut note = ai_note_of(&ai);
            if skipped {
                note.verdict = "local";
                note.risk = None;
            }
            outcome.ai_note = Some(note);
        }
        outcome
    };
    if matches!(static_decision, Decision::Blocked(_)) {
        return finish(Err("静态规则硬拒".into()), "blocked_by_static");
    }

    if let Err(reason) = &api_key {
        // 无法读取 Key 时展示文本已隐藏；保留配置的失败策略和真实的错误类型。
        if cfg.failure_policy == config::FailurePolicy::Allow && state.guard.sanitize(command) != command {
            return finish(Ok(verdict::AiReview::manual_confirmation("命令可能含凭据，需人工确认")), "credential_input");
        }
        return finish(Err(format!("读取审查 API Key 失败：{reason}")), "key_error");
    }
    if safe_command != command || key_text.is_some_and(|key| check_config_key(&cfg, key).is_err()) {
        // 命中凭据规则的命令由本地人工判断，避免将部分脱敏的参数送出。
        let reason = "识别到可能含凭据的命令或审查配置，需人工确认";
        return finish(Ok(verdict::AiReview::manual_confirmation(reason)), "credential_input");
    }
    let payload = match prompt::build_payload(&cfg, tool, &safe_command, &safe_ctx, static_str) {
        Ok(payload) => payload,
        Err(reason) => {
            return finish(Ok(verdict::AiReview::manual_confirmation(&reason)), "input_budget");
        }
    };
    let key = cache::request_key(tool, command, static_str, &cfg, &payload, generation);
    let ttl = Duration::from_secs(cfg.cache_ttl_secs);
    if key_text.is_none() && cfg.requires_key() != Ok(false) {
        return finish(Err("未配置审查 API Key".into()), "no_key");
    }
    if let Some(hit) = state.reviewer.cache_get(&key, ttl) {
        return finish(Ok(hit), "");
    }
    if state.reviewer.breaker_open() {
        return finish(Err("审查熔断中，暂不调用模型".into()), "breaker");
    }

    let deadline = Instant::now() + Duration::from_millis(u64::from(cfg.timeout_ms));
    let Ok(admission) = tokio::time::timeout_at(
        deadline.into(), state.reviewer.permit_for(key, !ttl.is_zero()),
    ).await else {
        return finish(Err("等待审查并发额度超时".into()), "queue_timeout");
    };
    {
        let settings = state.reviewer.cfg.read().unwrap_or_else(|p| p.into_inner());
        if settings.generation != generation || !state.vault.is_unlocked() || !state.guard.ai_enabled() {
            return ReviewOutcome::plain(Decision::Blocked("审查期间配置或访问权限已变化，请重新提交".into()));
        }
    }
    match state.reviewer.after_permit(&key, ttl, &state.review_rate) {
        Ok(Some(hit)) => {
            drop(admission);
            return finish(Ok(hit), "");
        }
        Err((reason, tag)) => {
            drop(admission);
            return finish(Err(reason.into()), tag);
        }
        Ok(None) => {}
    }
    let (ai, tag) = match state.reviewer.call_model(
        (&state.store, &state.vault, &state.guard), &cfg, key_text, &payload, deadline,
    ).await {
        Ok(review) if review.format_issue => (Ok(review), "format"),
        Ok(review) => (Ok(review), ""),
        Err((reason, tag)) => (Err(reason), tag),
    };
    {
        let settings = state.reviewer.cfg.read().unwrap_or_else(|p| p.into_inner());
        if settings.generation == generation {
            state.reviewer.record_model_result(key, ttl, &ai);
        }
    }
    drop(admission);
    finish(ai, tag)
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// 最终判定的字符串形态（日志用）：allow | approval | blocked。
fn decision_str(d: &Decision) -> &'static str {
    match d {
        Decision::Allow => "allow",
        Decision::NeedsApproval(_) => "approval",
        Decision::Blocked(_) => "blocked",
    }
}

/// 每次审查统一出口：写审计行 + 落 `ai_review_log` 结构化日志。
/// 审计 outcome 约定：`ok:ai_review:*` 正常；`ai_review:degraded:*` 降级显红。
#[allow(clippy::too_many_arguments)]
fn record_review(
    state: &crate::state::AppState,
    server_id: Option<&str>,
    tool: &str,
    command: &str,
    safe_command: &str,
    static_verdict: &str,
    ai_verdict: &str,
    final_decision: &Decision,
    ai: &Result<verdict::AiReview, String>,
    error_tag: &str,
    cached: bool,
    elapsed_ms: i64,
    cfg: &ReviewConfig,
    ctx: &ReviewContext<'_>,
) -> ReviewOutcome {
    // 审计行
    let outcome = if ai_verdict == "skipped" {
        format!("ok:ai_review:skipped:{error_tag}")
    } else if ai_verdict == "error" || error_tag == "format" {
        format!("ai_review:degraded:{error_tag}")
    } else {
        format!(
            "ok:ai_review:{}{}",
            if cached { "cached:" } else { "" },
            ai_verdict
        )
    };
    audit_review(state, server_id, tool, safe_command, &outcome);

    // 结构化日志（正文只存脱敏摘要 + hash，不落原始命令全文）
    let (risk, reason, categories, model, tokens_in, tokens_out) = match ai {
        Ok(v) => (
            v.risk.as_str().to_string(),
            if v.format_issue {
                crate::text::summary(&format!("模型判定字段无效或相互冲突。{}", v.reason), 200)
            } else {
                v.reason.clone()
            },
            v.categories.clone(),
            v.model.clone(),
            if cached { 0 } else { v.tokens_in as i64 },
            if cached { 0 } else { v.tokens_out as i64 },
        ),
        Err(reason) => (
            String::new(),
            crate::text::summary(reason, 200),
            Vec::new(),
            String::new(),
            0,
            0,
        ),
    };
    let digest = crate::text::summary(safe_command, crate::text::COMMAND_DIGEST_MAX);
    let row = ReviewLogRow {
        ts: chrono::Utc::now().to_rfc3339(),
        session: display_text(state, &crate::ops::current_session()),
        tool: tool.to_string(),
        server_id: server_id.map(|s| display_text(state, s)),
        server_name: crate::text::summary(ctx.server_name.unwrap_or(""), crate::text::SERVER_NAME_MAX),
        command_hash: to_hex(&cache_key(tool, command, static_verdict, cfg)),
        command_digest: digest.clone(),
        static_verdict: static_verdict.to_string(),
        ai_verdict: ai_verdict.to_string(),
        final_verdict: decision_str(final_decision).to_string(),
        risk,
        reason: reason.clone(),
        categories,
        model,
        latency_ms: elapsed_ms,
        tokens_in,
        tokens_out,
        cached,
        error: error_tag.to_string(),
    };
    if let Err(e) = state.store.insert_review_log(&row) {
        // 日志写失败不阻断判定链路，但必须留痕（对齐审计失败计数的精神）
        eprintln!("审查日志写入失败: {e}");
    }
    ReviewOutcome::plain(final_decision.clone())
}

/// 审计行：action=ai_review，detail=脱敏摘要。
fn audit_review(
    state: &crate::state::AppState,
    server_id: Option<&str>,
    tool: &str,
    command: &str,
    outcome: &str,
) {
    let digest = crate::text::summary(command, crate::text::COMMAND_DIGEST_MAX);
    crate::ops::audit(
        state,
        "ai",
        server_id,
        shared::action::AI_REVIEW,
        &crate::text::truncate(&format!("{tool}: {digest}"), crate::text::AUDIT_DETAIL_MAX),
        outcome,
    );
}

/// 将结构化审查结论交给审批界面。
fn ai_note_of(ai: &Result<verdict::AiReview, String>) -> crate::approvals::ApprovalReview {
    match ai {
        Ok(review) => crate::approvals::ApprovalReview {
            verdict: if review.format_issue && review.verdict != verdict::AiVerdict::Deny {
                "error"
            } else {
                review.verdict.as_str()
            },
            risk: Some(review.risk.as_str()),
            reason: review.reason.clone(),
            cached: review.cached,
        },
        Err(reason) => crate::approvals::ApprovalReview {
            verdict: "error",
            risk: None,
            reason: reason.clone(),
            cached: false,
        },
    }
}

/// 审查日志条目（`ai_review_log` 的查询形态）。
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewEntry {
    pub id: i64,
    pub ts: String,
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
