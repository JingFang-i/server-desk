//! AI 智能审查。入口负责配置快照、并发与缓存，判定仅由 verdict::merge 合并。
//! pipeline 负责正式审查，draft 负责隔离试审，两者共用 model 的受限调用与诊断。
//! 静态拒绝不送审，静态审批不能被 AI 放宽。

mod breaker;
pub mod cache;
pub mod client;
pub mod config;
mod display;
mod draft;
mod health;
mod history;
mod model;
mod pipeline;
pub mod prompt;
pub mod verdict;

use breaker::Breaker;
pub use draft::ReviewTestResult;
pub(crate) use health::{diagnose_health, rank_findings, HealthAdvice};
pub use history::ReviewEntry;
use model::{Mode, ModelCall, Report, Status};
pub(crate) use pipeline::review_and_merge;
pub use pipeline::ReviewOutcome;

use crate::guard::Decision;
use crate::review::cache::VerdictCache;
use crate::review::config::{load_config, save_config};
pub use crate::review::config::{ReviewConfig, ReviewInfo};
use crate::store::Store;
pub(crate) use display::{
    display_text, inherit_display_scope, with_display_redactor, with_display_scope, HIDDEN,
};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;
use zeroize::Zeroizing;

/// 审查调用独立限流（次/分钟）：与工具调用限流分开，保护审查 API 成本。
/// 超限时应用配置的失败策略，并标记降级审计。
const REVIEW_RATE_PER_MIN: u32 = 60;
/// 结论缓存容量（LRU）。
const CACHE_CAP: usize = 512;
/// 审查调用并发上限（批量 20 台时不打爆供应商）。
const REVIEW_CONCURRENCY: usize = 4;

/// 送审上下文。是否真的送出由 `cfg.send_server_context` 决定（D3）。
pub struct ReviewContext<'a> {
    pub group: Option<&'a str>,
    pub server_name: Option<&'a str>,
    /// 仅供本机核对授权。批量执行可按配置发送数量，绝不发送 ID。
    pub target_ids: &'a [String],
}

struct Settings {
    config: ReviewConfig,
    generation: u64,
    load_error: Option<String>,
}

/// 这两项操作直接作用于存量配置，不信任表单中为保护密钥而置空的字段。
#[derive(Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum SavedAction {
    Disable,
    ClearUnreadable,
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
    breaker: Breaker,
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
        self.reviewer
            .in_flight
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&self.key);
    }
}

impl Reviewer {
    /// 启动时从 meta 加载；未配置 = 审查关闭（行为与 R7 完全一致）。
    pub fn load(store: &Store) -> Self {
        let (config, load_error) = match load_config(store) {
            Ok(config) => (config, None),
            Err(error) => (ReviewConfig::default(), Some(error)),
        };
        let builder = || {
            reqwest::Client::builder()
                .connect_timeout(Duration::from_millis(1500))
                .redirect(reqwest::redirect::Policy::none())
        };
        Self {
            cfg: RwLock::new(Settings {
                config,
                generation: 0,
                load_error,
            }),
            http: builder().build().ok(),
            local_http: builder().no_proxy().build().ok(),
            cache: Mutex::new(VerdictCache::new(CACHE_CAP)),
            breaker: Breaker::default(),
            sem: Arc::new(Semaphore::new(REVIEW_CONCURRENCY)),
            in_flight: Mutex::new(HashMap::new()),
        }
    }

    pub fn config(&self) -> ReviewConfig {
        self.cfg
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .config
            .clone()
    }

    pub fn load_error(&self) -> Option<String> {
        self.cfg
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .load_error
            .clone()
    }

    /// 配置和凭据来自同一次读取，防止热更新时混用不同供应商的设置。
    pub fn request_settings(
        &self,
        store: &Store,
        vault: &crate::vault::Vault,
    ) -> (ReviewConfig, u64, Result<Option<Zeroizing<String>>, String>) {
        let settings = self.cfg.read().unwrap_or_else(|p| p.into_inner());
        let key = if settings.config.enabled {
            config::load_api_key(store, vault)
        } else {
            Ok(None)
        };
        (settings.config.clone(), settings.generation, key)
    }

    /// 数值研判可以由值守触发。读取当前凭据时不重置空闲锁定计时。
    fn diagnosis_settings(
        &self, store:&Store, vault:&crate::vault::Vault,
    ) -> (ReviewConfig, u64, Result<Option<Zeroizing<String>>,String>) {
        let settings=self.cfg.read().unwrap_or_else(|p|p.into_inner());
        let key=if settings.config.enabled {
            display::display_key(store,vault).map_err(|_|"无法读取研判配置".to_owned())
        } else {Ok(None)};
        (settings.config.clone(),settings.generation,key)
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

    pub(crate) fn save_draft(
        &self,
        store: &Store,
        vault: &crate::vault::Vault,
        guard: &crate::guard::Guard,
        cfg: ReviewConfig,
        update: KeyUpdate<'_>,
        saved_action: Option<SavedAction>,
    ) -> Result<(), String> {
        if !vault.is_unlocked() {
            return Err("请先解锁保险库".into());
        }
        if let Some(action) = saved_action {
            let mut settings = self.cfg.write().unwrap_or_else(|p| p.into_inner());
            let mut saved = settings.config.clone();
            match (action, update) {
                (SavedAction::Disable, KeyUpdate::Keep) if !cfg.enabled && saved.enabled => {
                    saved.enabled = false;
                    save_config(store, &saved, None)?;
                    self.replace_settings(&mut settings, saved);
                }
                (SavedAction::ClearUnreadable, KeyUpdate::Clear)
                    if !cfg.enabled && !saved.enabled =>
                {
                    // 只清除已确认损坏的密文。锁屏、存储失败或另一窗口刚替换成有效 Key 均不能触发清除。
                    let blob = store
                        .get_meta(config::META_KEY_BLOB)?
                        .filter(|s| !s.is_empty())
                        .ok_or("密钥状态已变化，请刷新设置")?;
                    let dek = vault.dek_for_display().map_err(|_| "请解锁保险库后重试")?;
                    if config::decode_key_blob(&dek, &blob)
                        .map(Zeroizing::new)
                        .is_ok()
                    {
                        return Err("当前密钥可正常读取，已取消清除，请刷新设置".into());
                    }
                    store.set_meta(config::META_KEY_BLOB, "")?;
                    // 配置本身也可能已损坏，清密钥不得顺带解除配置错误的拦截。
                    self.invalidate_runtime(&mut settings);
                }
                _ => return Err("审查配置或密钥状态已变化，请刷新设置后重试".into()),
            }
            return Ok(());
        }

        // 检查未截断的原始字段，避免提示词恰在密钥中间被截断后漏检。
        if let Some(field) = cfg.sensitive_field(&|text| guard.sanitize(text)) {
            return Err(format!("{field}可能含有凭据，请移除敏感内容后再保存"));
        }
        self.set_config(store, vault, cfg, update)
    }

    fn set_config(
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
        if let KeyUpdate::Replace(key) = update {
            check_config_key(&cfg, key)?;
        }
        let cfg = cfg.normalized();
        cfg.validate()?;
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
            KeyUpdate::Keep
                if settings.load_error.is_none() && settings.config.same_service(&cfg) =>
            {
                None
            }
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
        self.invalidate_runtime(settings);
    }

    fn invalidate_runtime(&self, settings: &mut Settings) {
        settings.generation += 1;
        self.cache.lock().unwrap_or_else(|p| p.into_inner()).clear();
        self.breaker.reset();
    }

    pub fn info(&self, store: &Store, vault: &crate::vault::Vault) -> ReviewInfo {
        let settings = self.cfg.read().unwrap_or_else(|p| p.into_inner());
        let mut info = ReviewInfo::of(store, vault, &settings.config, settings.load_error.clone());
        (info.service_failures, info.breaker_remaining_secs) = self.breaker.snapshot();
        info
    }

    /// 复用的 HTTP 连接池（连接超时 1.5s；总超时按每次请求的配置）。
    pub fn http(&self, cfg: &ReviewConfig) -> Result<&reqwest::Client, String> {
        let url = cfg.endpoint()?;
        let client = if config::is_loopback(&url) {
            &self.local_http
        } else {
            &self.http
        };
        client
            .as_ref()
            .ok_or_else(|| "无法初始化审查 HTTP 客户端".to_string())
    }

    async fn permit(&self) -> tokio::sync::SemaphorePermit<'_> {
        // 信号量从不 close，acquire 只会在应用关闭时失败
        self.sem.acquire().await.expect("审查并发信号量被意外关闭")
    }

    async fn permit_for(
        &self,
        key: [u8; 32],
        cache_enabled: bool,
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
                        return (
                            Some(InFlight {
                                reviewer: self,
                                key,
                            }),
                            permit,
                        );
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

    /// 等待期间同一命令可能已经得到有效判定，必须先查缓存，再申请服务许可和限流额度。
    async fn run_live(
        &self,
        call: ModelCall<'_>,
        cfg: &ReviewConfig,
        key_text: Option<&str>,
        payload: &str,
        key: [u8; 32],
    ) -> Report {
        if let Some(stop) = call.interrupted(self) {
            return stop;
        }
        let ttl = Duration::from_secs(cfg.cache_ttl_secs);
        if let Some(hit) = self.cache_get(&key, ttl) {
            return Report::valid(hit);
        }
        if self.breaker.is_open() {
            return Report::failed("breaker", "审查服务暂时熔断，等待恢复");
        }
        let timeout = Duration::from_millis(u64::from(cfg.timeout_ms));
        let deadline = Instant::now()
            + crate::ipc::remaining_budget()
                .unwrap_or(timeout)
                .min(timeout);
        let Ok(_admission) =
            tokio::time::timeout_at(deadline.into(), self.permit_for(key, !ttl.is_zero())).await
        else {
            // 超时和取得许可都有可能发生在锁库、撤销授权或规则变化之后。
            return call
                .interrupted(self)
                .unwrap_or_else(|| Report::failed("queue_timeout", "等待审查并发额度超时"));
        };
        if let Some(hit) = self.cache_get(&key, ttl) {
            return call.interrupted(self).unwrap_or_else(|| Report::valid(hit));
        }
        let generation = call.generation;
        let result = self
            .call_model(call, cfg, key_text, payload, deadline)
            .await;
        if !crate::ipc::remaining_budget().is_some_and(|t| t.is_zero()) {
            self.cache_valid(key, ttl, generation, &result);
        }
        result
    }

    fn cache_valid(&self, key: [u8; 32], ttl: Duration, generation: u64, result: &Report) {
        if let (Ok(review), Status::Valid) = (&result.ai, result.status) {
            let settings = self.cfg.read().unwrap_or_else(|p| p.into_inner());
            if settings.generation == generation && !ttl.is_zero() && !review.format_issue {
                self.cache_put(key, review.clone());
            }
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
        return Err(
            "BaseUrl 中包含与 API Key 相同的文本。请检查服务根地址，仅在 API Key 输入框填写密钥。",
        );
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

/// 最终判定的字符串形态（日志用）：allow | approval | blocked。
fn decision_str(d: &Decision) -> &'static str {
    match d {
        Decision::Allow => "allow",
        Decision::NeedsApproval(_) => "approval",
        Decision::Blocked(_) => "blocked",
    }
}

#[cfg(test)]
mod model_tests;
#[cfg(test)]
mod probe_tests;
#[cfg(test)]
mod settings_tests;
