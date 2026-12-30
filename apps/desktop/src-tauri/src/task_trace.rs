//! 任务执行与 AI 审查实时阶段事件发射器。
//!
//! 所有阶段标题、摘要和附加字段在发送前统一经过展示层脱敏与截断（红线 1），
//! 且仅发送给已解锁的主窗口（不向悬浮窗或未解锁界面泄漏任务细节）。
use crate::{state::AppState, text};
use tauri::Emitter;

const MAX_TITLE: usize = 64;
const MAX_SUMMARY: usize = 320;
const MAX_META_TEXT: usize = 240;

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskStageEvent {
    pub request_id: String,
    /// gate | static_guard | ai_review | approval | execute | finish
    pub stage: &'static str,
    /// running | passed | warn | blocked | skipped | failed
    pub status: &'static str,
    pub title: String,
    pub summary: String,
    pub ts: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub meta: Option<serde_json::Value>,
}

fn sanitize_meta(value: &mut serde_json::Value, redact: &dyn Fn(&str) -> String) {
    match value {
        serde_json::Value::String(s) => {
            *s = text::summary(&redact(s), MAX_META_TEXT);
        }
        serde_json::Value::Array(items) => {
            for item in items.iter_mut().take(16) {
                sanitize_meta(item, redact);
            }
            if items.len() > 16 {
                items.truncate(16);
            }
        }
        serde_json::Value::Object(map) => {
            for (_, v) in map.iter_mut() {
                sanitize_meta(v, redact);
            }
        }
        _ => {}
    }
}

pub(crate) fn emit(
    state: &AppState,
    stage: &'static str,
    status: &'static str,
    title: &str,
    summary: &str,
    meta: Option<serde_json::Value>,
) {
    let Some(request_id) = crate::ipc::request_id() else {
        return;
    };
    if !state.vault.is_unlocked() {
        return;
    }
    let payload = crate::review::with_display_redactor(state, |redact| {
        let mut clean_meta = meta;
        if let Some(m) = clean_meta.as_mut() {
            sanitize_meta(m, redact);
        }
        TaskStageEvent {
            request_id,
            stage,
            status,
            title: text::summary(&redact(title), MAX_TITLE),
            summary: text::summary(&redact(summary), MAX_SUMMARY),
            ts: chrono::Utc::now().to_rfc3339(),
            meta: clean_meta,
        }
    });
    let _ = state.handle.emit_to("main", "task-stage", payload);
}
