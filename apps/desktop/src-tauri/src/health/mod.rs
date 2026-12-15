//! 运维中心。主窗口、值守与 MCP 使用同一条只读巡检路径。研判与执行隔离。
mod history;
mod mcp;
mod probe;
mod run;

use history::samples;
#[cfg(test)]
pub(crate) use history::samples as history_samples;
pub(crate) use history::Reading;
pub(crate) use history::{Sample, Source};
pub(crate) use mcp::inspect;
#[cfg(test)]
pub(crate) use probe::parse as parse_probe;
pub(crate) use probe::{signals, Metrics, COMMAND};
pub(crate) use run::{check, ResultRow};
pub(crate) use run::{watch_loop, Runtime};

use crate::{ops, review, state::AppState, store::ServerRow};
use serde::Serialize;
use shared::action;
use std::sync::Arc;
use tauri::{Emitter, State, WebviewWindow};

const LIMIT: usize = 20;

pub(crate) struct Watch {
    pub id: String,
    pub ticket: String,
    pub minutes: u32,
    pub last: Option<u64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Overview {
    enabled: bool,
    model_ready: bool,
    interval_minutes: u32,
    servers: Vec<Row>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Row {
    id: String,
    name: String,
    group: Option<String>,
    allow_ai: bool,
    strict: bool,
    watch: bool,
    running: bool,
    latest: Option<Sample>,
    history: Vec<Sample>,
}

fn require_main(window: &WebviewWindow, state: &AppState) -> Result<(), String> {
    if window.label() != "main" || !state.vault.is_unlocked() {
        return Err("请先解锁主窗口".into());
    }
    Ok(())
}

fn list(state: &AppState) -> Result<Vec<ServerRow>, String> {
    state.store.list().map_err(|_| "无法读取巡检资产".into())
}

pub(crate) fn targets(state: &AppState, ids: &[String]) -> Result<Vec<ServerRow>, String> {
    if ids.is_empty() || ids.len() > LIMIT {
        return Err("一次请选择 1 至 20 台服务器".into());
    }
    let mut selected = Vec::with_capacity(ids.len());
    for (idx, id) in ids.iter().enumerate() {
        if id.trim().is_empty() || id.len() > 128 || ids[..idx].contains(id) {
            return Err("巡检资产编号为空、重复或过长".into());
        }
        let row = state
            .store
            .get(id)
            .map_err(|_| "读取资产失败")?
            .ok_or("未找到选中资产，请刷新后重试")?;
        state.guard.check_health(&state.store, id)?;
        selected.push(row);
    }
    Ok(selected)
}

pub(crate) fn history(state: &AppState, id: &str) -> Result<Vec<Sample>, String> {
    Ok(samples(state.store.health_history(id)?))
}

#[tauri::command]
pub(crate) async fn health_overview(
    window: WebviewWindow,
    state: State<'_, Arc<AppState>>,
) -> Result<Overview, String> {
    require_main(&window, &state)?;
    let watches = state.store.watches()?;
    let enabled = state.guard.access_error().is_none() && state.guard.ai_enabled();
    let running = state.health.active();
    let mut servers = Vec::new();
    for row in list(&state)? {
        let id = &row.id;
        let strict = state.guard.server_requires_approval(&state.store, id)?;
        let history = if enabled && row.allow_ai && !strict {
            history(&state, id)?
        } else {
            vec![]
        };
        servers.push(Row {
            watch: watches.iter().any(|w| w.id == *id),
            running: running.contains(id),
            latest: history.last().cloned(),
            history,
            strict,
            id: row.id,
            name: row.name,
            group: row.group_name,
            allow_ai: row.allow_ai,
        });
    }
    require_main(&window, &state)?;
    Ok(Overview {
        enabled,
        model_ready: enabled
            && state.reviewer.config().enabled
            && state.reviewer.load_error().is_none(),
        interval_minutes: watches.first().map_or(15, |w| w.minutes),
        servers,
    })
}

#[tauri::command]
pub(crate) async fn health_check(
    window: WebviewWindow,
    state: State<'_, Arc<AppState>>,
    servers: Vec<String>,
) -> Result<(), String> {
    require_main(&window, &state)?;
    let rows = targets(&state, &servers)?;
    let results = run::desktop(&state, rows, None).await?;
    if results.iter().any(|r| r.sample.is_none()) {
        return Err("部分目标未完成，授权或配置可能已变化，请刷新核对".into());
    }
    Ok(())
}

#[tauri::command]
pub(crate) async fn health_set_watch(
    window: WebviewWindow,
    state: State<'_, Arc<AppState>>,
    servers: Vec<String>,
    interval_minutes: u32,
) -> Result<(), String> {
    require_main(&window, &state)?;
    if !matches!(interval_minutes, 5 | 15 | 30 | 60) {
        return Err("不支持的值守间隔".into());
    }
    // 即使关闭了 AI 或策略已损坏也允许用户停止值守。
    let selected = if servers.is_empty() {
        vec![]
    } else {
        targets(&state, &servers)?
            .iter()
            .map(|r| (r.id.clone(), ops::asset_revision(r)))
            .collect()
    };
    require_main(&window, &state)?;
    state.store.save_watches(&selected, interval_minutes)?;
    ops::audit(
        &state,
        "user",
        None,
        action::HEALTH_WATCH,
        &format!(
            "值守范围 {} 台，间隔 {} 分钟",
            selected.len(),
            interval_minutes
        ),
        "ok",
    );
    let _ = state.handle.emit("health-updated", ());
    state.health.wake.notify_one();
    Ok(())
}

#[tauri::command]
pub(crate) async fn health_diagnose(
    window: WebviewWindow,
    state: State<'_, Arc<AppState>>,
    server_id: String,
    sample_id: i64,
) -> Result<review::HealthAdvice, String> {
    require_main(&window, &state)?;
    state.guard.check_health(&state.store, &server_id)?;
    let mut all = history(&state, &server_id)?;
    let current = all
        .pop()
        .filter(|s| s.id == sample_id && s.valid())
        .ok_or("请选择最新的有效巡检结果")?;
    let prev = history::baseline(&all).map(|s| &s.metrics);
    let allowed = || {
        state.vault.is_unlocked()
            && state.guard.check_health(&state.store, &server_id).is_ok()
            && state
                .store
                .health_history(&server_id)
                .ok()
                .and_then(|h| h.last().map(|(id, _)| *id))
                == Some(sample_id)
    };
    let result = review::diagnose_health(&state, &current.metrics, prev, allowed).await;
    let result = if allowed() {
        result
    } else {
        Err("授权或样本已更新，已放弃本次研判".into())
    };
    ops::audit(
        &state,
        "user",
        Some(&server_id),
        action::HEALTH_DIAGNOSE,
        "仅使用巡检数字指标进行研判",
        if result.is_ok() { "ok" } else { "failed" },
    );
    result
}

#[cfg(test)]
pub(crate) mod tests;
