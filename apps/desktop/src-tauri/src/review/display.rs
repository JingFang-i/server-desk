//! MCP 请求、审批和审计共用的展示文本脱敏。

use super::{client, config};
use crate::{guard::Guard, state::AppState, store::Store, vault::Vault};
use std::{future::Future, sync::Arc};
use zeroize::Zeroizing;

type KeyBlob = Result<Option<String>, String>;
pub(crate) const HIDDEN: &str = "（敏感内容已隐藏）";

tokio::task_local! {
    /// 排队期间仅保留入口时的密文；轮换或清除 Key 后，旧任务的动态内容全部隐藏。
    static ENTRY_BLOB: Arc<KeyBlob>;
}

fn key_blob(store: &Store) -> KeyBlob {
    store
        .get_meta(config::META_KEY_BLOB)
        .map(|blob| blob.filter(|s| !s.is_empty()))
}

pub(crate) fn with_display_scope<F: Future>(
    state: &AppState,
    future: F,
) -> impl Future<Output = F::Output> {
    ENTRY_BLOB.scope(Arc::new(key_blob(&state.store)), future)
}

/// tokio::spawn 不继承 task-local，必须在创建子任务时捕获快照。
pub(crate) fn inherit_display_scope<F: Future>(future: F) -> impl Future<Output = F::Output> {
    let entry = ENTRY_BLOB.try_with(Arc::clone).ok();
    async move {
        match entry {
            Some(blob) => ENTRY_BLOB.scope(blob, future).await,
            None => future.await,
        }
    }
}

pub(crate) fn display_text(state: &AppState, text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    with_display_redactor(state, |redact| redact(text))
}

/// 批量处理一个响应时只读取、解密一次，退出同步回调即清理明文。
pub(crate) fn with_display_redactor<R>(
    state: &AppState,
    use_redactor: impl FnOnce(&dyn Fn(&str) -> String) -> R,
) -> R {
    with_redactor(&state.store, &state.vault, &state.guard, None, use_redactor)
}

pub(super) fn with_redactor<R>(
    store: &Store,
    vault: &Vault,
    guard: &Guard,
    draft_key: Option<&str>,
    use_redactor: impl FnOnce(&dyn Fn(&str) -> String) -> R,
) -> R {
    with_command_redactors(store, vault, guard, draft_key, |redact, _| {
        use_redactor(redact)
    })
}

/// 命令和普通文本共用一次密钥快照。只有未命中任何已知 Key 的完整命令，
/// 才能根据参数位置排除短选项误报。输出、历史摘要及提示词始终走通用脱敏。
pub(super) fn with_command_redactors<R>(
    store: &Store,
    vault: &Vault,
    guard: &Guard,
    draft_key: Option<&str>,
    use_redactors: impl FnOnce(&dyn Fn(&str) -> String, &dyn Fn(&str) -> String) -> R,
) -> R {
    let key = display_key(store, vault);
    let redact = |text: &str, command: bool| {
        if text.is_empty() {
            return String::new();
        }
        let Ok(saved_key) = &key else {
            return HIDDEN.to_string();
        };
        // 草稿可同时涉及新旧两个 Key，较长者优先，以免残留共同前缀后的字符。
        let saved_key = saved_key.as_deref().map(String::as_str);
        let mut keys = [saved_key, draft_key];
        keys.sort_by_key(|k| std::cmp::Reverse(k.map_or(0, str::len)));
        if command
            && !keys
                .iter()
                .flatten()
                .any(|key| !key.is_empty() && text.contains(key))
        {
            return guard.sanitize_command(text);
        }
        match keys {
            [Some(first), Some(second)] if !second.is_empty() && first != second => {
                client::redact(guard, Some(second), &client::replace_key(text, first))
            }
            [key, _] => client::redact(guard, key, text),
        }
    };
    use_redactors(&|s| redact(s, false), &|s| redact(s, true))
}

pub(super) fn display_key(store: &Store, vault: &Vault) -> Result<Option<Zeroizing<String>>, ()> {
    let current = key_blob(store);
    if ENTRY_BLOB
        .try_with(|entry| **entry != current)
        .unwrap_or(false)
    {
        return Err(());
    }
    let Some(blob) = current.map_err(|_| ())? else {
        return Ok(None);
    };
    let dek = vault.dek_for_display().map_err(|_| ())?;
    let key = config::decode_key_blob(&dek, &blob).map_err(|_| ())?;
    // 存量过短 Key 按未配置处理（与 load_api_key 同一规则）。
    if key.trim().chars().count() < crate::review::MIN_API_KEY_LEN {
        return Ok(None);
    }
    Ok(Some(Zeroizing::new(key)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn sanitize(store: &Store, vault: &Vault, guard: &Guard, text: &str) -> String {
        with_redactor(store, vault, guard, None, |redact| redact(text))
    }

    #[tokio::test]
    async fn request_and_spawned_child_hide_rotated_keys() {
        let store = Arc::new(Store::open(Path::new(":memory:")).unwrap());
        let guard = Arc::new(Guard::load(&store));
        let vault = Arc::new(Vault::unlocked_for_test([7; 32]));
        let key = "fixture-display-key";
        let blob = config::encode_key_blob(&[7; 32], key).unwrap();
        store.set_meta(config::META_KEY_BLOB, &blob).unwrap();
        ENTRY_BLOB
            .scope(Arc::new(key_blob(&store)), async {
                let text = format!("服务 {} 的诊断", key);
                let safe = sanitize(&store, &vault, &guard, &text);
                assert!(safe.contains("服务") && !safe.contains(key));
                let child = {
                    let (store, vault, guard) = (store.clone(), vault.clone(), guard.clone());
                    inherit_display_scope(async move { sanitize(&store, &vault, &guard, &text) })
                };
                store.set_meta(config::META_KEY_BLOB, "").unwrap();
                assert_eq!(tokio::spawn(child).await.unwrap(), HIDDEN);
            })
            .await;
        assert_eq!(sanitize(&store, &vault, &guard, "ok"), "ok");
        store.set_meta(config::META_KEY_BLOB, &blob).unwrap();
        vault.lock();
        assert_eq!(sanitize(&store, &vault, &guard, key), HIDDEN);
    }
}
