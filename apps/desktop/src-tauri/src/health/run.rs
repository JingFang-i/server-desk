//! 同时只允许一轮巡检，最多四台并发。按块轮询，不派生脱离调用截止时间的后台 SSH 任务。
use super::{
    history::{Issue, Reading, Sample, Source},
    probe, Watch, LIMIT,
};
use crate::{
    ipc, ops, review, ssh::ExecResult, state::AppState, store::ServerRow, tool_error::ToolError,
};
use shared::action;
use std::{
    collections::HashSet,
    sync::{Arc, Mutex},
    time::Duration,
};
use tauri::Emitter;
use tokio::sync::Notify;

#[derive(Default)]
pub(crate) struct Runtime {
    active: Mutex<Option<HashSet<String>>>,
    pub(super) wake: Notify,
}

impl Runtime {
    pub(super) fn active(&self) -> HashSet<String> {
        self.active
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
            .unwrap_or_default()
    }

    fn start(&self, rows: &[ServerRow]) -> Result<Round<'_>, String> {
        let mut busy = self.active.lock().map_err(|_| "无法启动巡检")?;
        if busy.is_some() {
            return Err("已有巡检正在进行，请稍后重试".into());
        }
        if rows.is_empty() || rows.len() > LIMIT {
            return Err("单轮巡检限 1 至 20 台".into());
        }
        *busy = Some(rows.iter().map(|r| r.id.clone()).collect());
        Ok(Round(self))
    }
}

struct Round<'a>(&'a Runtime);
impl Drop for Round<'_> {
    fn drop(&mut self) {
        self.0
            .active
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take();
    }
}

#[derive(Clone)]
pub(crate) struct ResultRow {
    pub id: String,
    pub sample: Option<Sample>,
    pub status: &'static str,
    pub(crate) notify: bool,
}

fn parse_result(output: ExecResult) -> Result<probe::Metrics, Issue> {
    if output.stdout == review::HIDDEN {
        return Err(Issue::Redaction);
    }
    if output.timed_out {
        return Err(Issue::Timeout);
    }
    if output.truncated || output.exit_code.is_none() {
        return Err(Issue::Incomplete);
    }
    if output.exit_code != Some(0) {
        return Err(Issue::Unsupported);
    }
    probe::parse(&output.stdout).ok_or(Issue::Incomplete)
}

async fn collect(
    state: &AppState,
    row: ServerRow,
    ticket: Option<String>,
) -> Result<Result<probe::Metrics, Issue>, ToolError> {
    let id = row.id.clone();
    let params = match ops::health_params(state, row, ticket) {
        Ok(params) => params,
        Err(e @ ToolError::Rejected(_)) => return Err(e),
        Err(_) => return Ok(Err(Issue::Credentials)),
    };
    let run = state.ssh.exec(
        &state.store,
        &id,
        &params,
        probe::COMMAND,
        Duration::from_secs(10),
    );
    let output = tokio::time::timeout(Duration::from_secs(18), run).await;
    params.check_access()?;
    match output {
        Err(_) => Ok(Err(Issue::Timeout)),
        // 上面已复核访问权限。连接本身被拒绝也要覆盖旧的正常状态，但不能回传 SSH 原文。
        Ok(Err(ToolError::Rejected(_))) => Ok(Err(Issue::Untrusted)),
        Ok(Err(_)) => Ok(Err(Issue::Connection)),
        Ok(Ok(mut out)) => {
            // 先统一脱敏，再按严格协议解析。任何原始输出、错误文本都不能离开本函数。
            out.stdout = review::display_text(state, &out.stdout);
            Ok(parse_result(out))
        }
    }
}

async fn check_one(
    state: &AppState,
    row: ServerRow,
    source: Source,
    ticket: Option<String>,
) -> Result<ResultRow, ToolError> {
    let id = row.id.clone();
    let revision = ops::asset_revision(&row);
    let result = collect(state, row, ticket.clone()).await?;
    let (metrics, issue, status) = match result {
        Ok(m) => (m, None, "success"),
        Err(e) => (
            Default::default(),
            Some(e),
            match e {
                Issue::Timeout => "timeout",
                Issue::Untrusted => "rejected",
                Issue::Credentials => "not_dispatched",
                _ => "failed",
            },
        ),
    };
    if !state.vault.is_unlocked() {
        return Err(ToolError::rejected("保险库已锁定"));
    }
    state
        .guard
        .check_health(&state.store, &id)
        .map_err(ToolError::rejected)?;
    let reading = Reading {
        at: shared::unix_ms(),
        source,
        metrics,
        issue,
        request_id: ipc::request_id(),
    };
    let sample_id = state
        .store
        .record_health(&id, &revision, ticket.as_deref(), &reading)?;
    let mut history = super::history(state, &id)?;
    let sample = history
        .pop()
        .filter(|s| s.id == sample_id)
        .ok_or("巡检结果已更新")?;
    let notify = sample.notify(history.last());
    Ok(ResultRow {
        id,
        sample: Some(sample),
        status,
        notify,
    })
}

async fn one(
    state: &AppState,
    row: Option<ServerRow>,
    source: Source,
    ticket: Option<&str>,
) -> Option<ResultRow> {
    let row = row?;
    let id = row.id.clone();
    let (actor, action, detail) = match source {
        Source::Mcp => ("ai", action::MCP_INSPECT_HEALTH, "AI 只读巡检"),
        Source::Watch => ("system", action::HEALTH_CHECK, "自动值守"),
        Source::Manual => ("user", action::HEALTH_CHECK, "手动巡检"),
    };
    let result = check_one(state, row, source, ticket.map(str::to_owned))
        .await
        .unwrap_or_else(|e| ResultRow {
            id: id.clone(),
            sample: None,
            status: e.status(false),
            notify: false,
        });
    let outcome = match result.sample.as_ref() {
        Some(s) if result.status == "success" => format!("ok:{}", s.level),
        _ => result.status.into(),
    };
    ops::audit(state, actor, Some(&id), action, detail, &outcome);
    if let Some(active) = state
        .health
        .active
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .as_mut()
    {
        active.remove(&id);
    }
    let _ = state.handle.emit("health-updated", ());
    Some(result)
}

pub(crate) async fn check(
    state: &AppState,
    rows: Vec<ServerRow>,
    source: Source,
    ticket: Option<&str>,
) -> Result<Vec<ResultRow>, String> {
    let _round = state.health.start(&rows)?;
    let _ = state.handle.emit("health-updated", ());
    let mut results = Vec::with_capacity(rows.len());
    let mut rows = rows.into_iter();
    while rows.len() > 0 {
        let (a, b, c, d) = tokio::join!(
            Box::pin(one(state, rows.next(), source, ticket)),
            Box::pin(one(state, rows.next(), source, ticket)),
            Box::pin(one(state, rows.next(), source, ticket)),
            Box::pin(one(state, rows.next(), source, ticket))
        );
        results.extend([a, b, c, d].into_iter().flatten());
    }
    Ok(results)
}

pub(super) async fn desktop(
    state: &AppState,
    rows: Vec<ServerRow>,
    ticket: Option<&str>,
) -> Result<Vec<ResultRow>, String> {
    let source = if ticket.is_some() {
        Source::Watch
    } else {
        Source::Manual
    };
    let task = format!("desktop-health-{}", uuid::Uuid::new_v4());
    ipc::with_desktop_task(
        Some(task),
        review::with_display_scope(state, check(state, rows, source, ticket)),
    )
    .await
}

impl Watch {
    pub(super) fn due(&self, now: u64) -> bool {
        self.last
            .is_none_or(|at| at > now || now - at >= u64::from(self.minutes) * 60_000)
    }
}

async fn tick(state: &AppState) -> Result<(), String> {
    if !state.vault.is_unlocked() || !state.guard.ai_enabled() || !state.health.active().is_empty()
    {
        return Ok(());
    }
    let watches = state.store.watches()?;
    let Some(first) = watches.first() else {
        return Ok(());
    };
    let mut rows = Vec::new();
    let now = shared::unix_ms();
    for w in &watches {
        if w.ticket != first.ticket
            || !w.due(now)
            || state.workbench.busy(&w.id)
            || state.guard.check_health(&state.store, &w.id).is_err()
        {
            continue;
        }
        if let Some(row) = state.store.get(&w.id)? {
            rows.push(row);
        }
    }
    if rows.is_empty() {
        return Ok(());
    }
    let results = desktop(state, rows.clone(), Some(&first.ticket)).await?;
    let service_changes = crate::workbench::watch(state, rows, &results, &first.ticket)
        .await
        .unwrap_or_else(|_| {
            eprintln!("增强值守未完成，仍按基础巡检结果提醒");
            Default::default()
        });
    let (mut changed, mut recovered) = (0, 0);
    for r in results {
        let service = service_changes.get(&r.id).copied();
        if (!r.notify && service.is_none()) || !state.store.watch_active(&r.id, &first.ticket)? {
            continue;
        }
        let health = r
            .notify
            .then(|| r.sample.as_ref().is_some_and(|s| s.change == "recovered"));
        let open = state.store.incidents(&r.id)?.iter().any(|i| i.is_open());
        if verified_recovery(health, service, open) {
            recovered += 1;
        } else {
            changed += 1;
        }
    }
    if (changed > 0 || recovered > 0) && state.vault.is_unlocked() {
        crate::notify::health_changed(&state.handle, changed, recovered).await;
    }
    Ok(())
}

// 同一主机只提醒一次。任一新告警或仍未恢复的旧事件，都不能被另一项恢复抵消。
fn verified_recovery(health: Option<bool>, service: Option<bool>, open: bool) -> bool {
    !open
        && (health == Some(true) || service == Some(true))
        && health != Some(false)
        && service != Some(false)
}

#[cfg(test)]
#[test]
fn service_alerts_take_precedence_over_host_recovery() {
    assert!(!verified_recovery(Some(true), Some(false), false));
    assert!(!verified_recovery(Some(false), Some(true), false));
    assert!(!verified_recovery(None, Some(true), true));
    assert!(!verified_recovery(None, None, false));
    assert!(verified_recovery(Some(true), None, false));
    assert!(verified_recovery(None, Some(true), false));
    assert!(verified_recovery(Some(true), Some(true), false));
}

pub(crate) async fn watch_loop(state: Arc<AppState>) {
    loop {
        tokio::select! {
            _=tokio::time::sleep(Duration::from_secs(30))=>{},
            _=state.health.wake.notified()=>{},
        }
        if tick(&state).await.is_err() {
            eprintln!("本轮值守未完成，请检查巡检授权或本地存储");
        }
    }
}
