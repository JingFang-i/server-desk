//! 只对解锁的主窗口开放配置和复盘。侧车只能读取授权范围、请求排查和提交待审批的预演。
use super::{
    access::{confirm, topology},
    incident::{self, Cluster, Incident, Lesson, Recurrence},
    investigate::{self, Batch},
    recovery::{self, Preview, Receipt},
    report::{Focus, Report},
    runtime::{signal, Active},
    topology::{Definition, Graph, Relation, Service},
};
use crate::{
    health::{self, Source},
    ops, review,
    state::AppState,
    store::ServerRow,
};
use serde::Serialize;
use shared::action;
use std::{collections::HashSet, sync::Arc};
use tauri::{State, WebviewWindow};

type App<'a> = State<'a, Arc<AppState>>;

fn main_only(window: &WebviewWindow, state: &AppState) -> Result<(), String> {
    if window.label() != "main" || !state.vault.is_unlocked() {
        return Err("请先解锁主窗口".into());
    }
    Ok(())
}

fn single(state: &AppState, server_id: String) -> Result<ServerRow, String> {
    health::targets(state, &[server_id])?
        .pop()
        .ok_or_else(|| "请重新选择主机".into())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Host {
    id: String,
    revision: String,
    name: String,
    group: Option<String>,
    watch: bool,
    last_at: Option<u64>,
    level: Option<&'static str>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Case {
    #[serde(flatten)]
    item: Incident,
    memory: Recurrence,
}

pub(super) fn cases(items: &[Incident]) -> Vec<Case> {
    items
        .iter()
        .map(|i| Case {
            memory: incident::memory(items, i),
            item: i.clone(),
        })
        .collect()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct History {
    cases: Vec<Case>,
    reports: Vec<Report>,
    receipts: Vec<Receipt>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Overview {
    enabled: bool,
    model_ready: bool,
    excluded: usize,
    hosts: Vec<Host>,
    version: i64,
    services: Vec<Service>,
    relations: Vec<Relation>,
    clusters: Vec<Cluster>,
    forecasts: Vec<super::analysis::Forecast>,
    #[serde(flatten)]
    history: History,
    active: Vec<Active>,
    watch_ticket: Option<String>,
    interval_minutes: u32,
    duty: bool,
    duty_model: bool,
    provider_changed: bool,
}

pub(super) fn relations(list: &mut [Service]) -> Vec<Relation> {
    let graph = Graph::new(list);
    let now = shared::unix_ms();
    let relations = list.iter().map(|s| graph.relation(s, now)).collect();
    let visible: HashSet<_> = list.iter().map(|s| s.id().to_owned()).collect();
    for node in list {
        node.binding
            .config
            .requires
            .retain(|id| visible.contains(id));
    }
    relations
}

pub(super) fn overview(state: &AppState) -> Result<Overview, String> {
    let enabled = state.guard.access_error().is_none() && state.guard.ai_enabled();
    let provider = investigate::provider(state);
    let duty = state.store.duty()?;
    let watches = state.store.watches()?;
    let mut hosts = vec![];
    let mut all = vec![];
    let mut items = vec![];
    let mut reports = vec![];
    let mut receipts = vec![];
    let mut forecasts = vec![];
    let now = shared::unix_ms();
    let rows = state.store.list().map_err(|_| "无法读取资产")?;
    for row in &rows {
        if state.guard.check_health(&state.store, &row.id).is_err() {
            continue;
        }
        let id = &row.id;
        let records = health::history(state, id)?;
        forecasts.extend(super::analysis::forecast(id, &records, now));
        let last = records.last();
        let recent = state.store.incidents(id)?;
        items.extend(cases(&recent));
        all.extend(recent.into_iter().filter(|i| i.is_open()));
        reports.extend(state.store.runs(id, 3)?);
        receipts.extend(state.store.receipts(id, 3)?);
        hosts.push(Host {
            id: id.clone(),
            revision: ops::asset_revision(row),
            name: row.name.clone(),
            group: row.group_name.clone(),
            watch: watches.iter().any(|w| w.id == *id),
            last_at: last.as_ref().map(|s| s.at),
            level: last.map(|s| s.level),
        });
        confirm(state, row)?;
    }
    let (version, mut services) = topology(state)?;
    let present: HashSet<_> = hosts.iter().map(|h| h.id.as_str()).collect();
    services.retain(|s| present.contains(s.owner()));
    let relations = relations(&mut services);
    let clusters = incident::clusters(&all, now);
    forecasts.sort_by_key(|f| f.minutes_to_critical);
    items.sort_by_key(|c| {
        (
            !c.item.is_open(),
            c.item.acknowledged_at.is_some(),
            std::cmp::Reverse(c.item.severity),
            std::cmp::Reverse(c.item.last_at),
        )
    });
    items.truncate(all.len() + 80);
    reports.sort_by_key(|r| std::cmp::Reverse(r.at));
    receipts.sort_by_key(|r| std::cmp::Reverse(r.at));
    reports.truncate(32);
    receipts.truncate(32);
    let duty_model = duty.as_ref().is_some_and(|d| d.model);
    let provider_changed =
        duty_model && duty.as_ref().and_then(|d| d.provider.as_ref()) != provider.as_ref();
    let active = state
        .workbench
        .active()
        .into_iter()
        .filter(|j| j.servers.iter().all(|id| present.contains(id.as_str())))
        .collect();
    if !state.vault.is_unlocked() || (enabled && !state.guard.ai_enabled()) {
        return Err("授权已变化，请刷新".into());
    }
    Ok(Overview {
        enabled,
        model_ready: enabled && provider.is_some(),
        excluded: rows.len() - hosts.len(),
        hosts,
        version,
        services,
        relations,
        clusters,
        forecasts,
        history: History {
            cases: items,
            reports,
            receipts,
        },
        active,
        watch_ticket: watches.first().map(|w| w.ticket.clone()),
        interval_minutes: watches.first().map_or(15, |w| w.minutes),
        duty: duty.is_some(),
        duty_model,
        provider_changed,
    })
}

#[tauri::command]
pub(crate) async fn workbench_attention(
    window: WebviewWindow,
    state: App<'_>,
) -> Result<usize, String> {
    main_only(&window, &state)?;
    if !state.guard.ai_enabled() {
        return Ok(0);
    }
    let count = state
        .store
        .attention_counts()?
        .into_iter()
        .filter(|(id, _)| state.guard.check_health(&state.store, id).is_ok())
        .map(|(_, n)| n)
        .sum();
    main_only(&window, &state)?;
    Ok(count)
}

#[tauri::command]
pub(crate) async fn workbench_overview(
    window: WebviewWindow,
    state: App<'_>,
) -> Result<Overview, String> {
    main_only(&window, &state)?;
    overview(&state)
}

#[tauri::command]
pub(crate) async fn workbench_history(
    window: WebviewWindow,
    state: App<'_>,
    server_id: String,
) -> Result<History, String> {
    main_only(&window, &state)?;
    let row = single(&state, server_id)?;
    let items = state.store.incidents(&row.id)?;
    let history = History {
        cases: cases(&items),
        reports: state.store.runs(&row.id, 24)?,
        receipts: state.store.receipts(&row.id, 48)?,
    };
    confirm(&state, &row)?;
    Ok(history)
}

#[tauri::command]
pub(crate) async fn workbench_run(
    window: WebviewWindow,
    state: App<'_>,
    servers: Vec<String>,
    focus: Focus,
    use_model: bool,
) -> Result<Batch, String> {
    main_only(&window, &state)?;
    let rows = health::targets(&state, &servers)?;
    let result = investigate::run(&state, rows, focus, use_model, Source::Manual).await?;
    main_only(&window, &state)?;
    Ok(result)
}

#[tauri::command]
pub(crate) async fn workbench_cancel(
    window: WebviewWindow,
    state: App<'_>,
    job_id: String,
) -> Result<(), String> {
    main_only(&window, &state)?;
    state.workbench.cancel(&job_id)?;
    ops::audit(
        &state,
        "user",
        None,
        action::INVESTIGATE,
        "手工停止排查",
        "cancelled",
    );
    signal(&state);
    Ok(())
}

#[tauri::command]
pub(crate) async fn workbench_annotate(
    window: WebviewWindow,
    state: App<'_>,
    server_id: String,
    incident_id: String,
    lesson: Option<Lesson>,
) -> Result<(), String> {
    main_only(&window, &state)?;
    let row = single(&state, server_id)?;
    state
        .store
        .annotate_incident(&row.id, &incident_id, lesson)?;
    ops::audit(
        &state,
        "user",
        Some(&row.id),
        action::INCIDENT_UPDATE,
        if lesson.is_some() {
            "提交已恢复事件的复盘分类"
        } else {
            "确认已知悉事件"
        },
        "ok",
    );
    signal(&state);
    Ok(())
}

pub(super) fn save(
    state: &AppState,
    config: Definition,
    service_id: Option<String>,
    version: i64,
    revision: &str,
    drop_unavailable: bool,
) -> Result<String, String> {
    let row = single(state, config.server_id.clone())?;
    if ops::asset_revision(&row) != revision {
        return Err("资产信息已变化，需重新选择".into());
    }
    config.validate()?;
    for raw in [&config.application, &config.label, &config.unit] {
        if review::display_text(state, raw) != *raw {
            return Err("服务登记内容包含敏感信息，请使用普通标识".into());
        }
    }
    let (_, visible) = topology(state)?;
    if config
        .requires
        .iter()
        .any(|id| !visible.iter().any(|s| s.id() == id))
    {
        return Err("请选择当前有权限读取的依赖".into());
    }
    if let Some(old) = visible
        .iter()
        .find(|s| Some(s.id()) == service_id.as_deref())
    {
        if old
            .config()
            .requires
            .iter()
            .any(|id| !visible.iter().any(|s| s.id() == id))
            && (!drop_unavailable || config.allow_recovery)
        {
            return Err(
                "部分上游已移除或不可见。请核对依赖，确认移除失效关联并关闭启动修复后再保存。"
                    .into(),
            );
        }
    }
    let description = if config.allow_recovery {
        "登记服务监测与需审批的启动修复"
    } else {
        "登记只读服务监测"
    };
    let dek = state.vault.dek().map_err(|_| "请先解锁")?;
    let id = state
        .store
        .save_service(&dek, version, revision, service_id, config)?;
    state.workbench.plans.clear();
    ops::audit(
        state,
        "user",
        Some(&row.id),
        action::TOPOLOGY_UPDATE,
        description,
        "ok",
    );
    signal(state);
    Ok(id)
}

#[tauri::command]
pub(crate) async fn workbench_save_service(
    window: WebviewWindow,
    state: App<'_>,
    config: Definition,
    service_id: Option<String>,
    version: i64,
    revision: String,
    drop_unavailable: Option<bool>,
) -> Result<String, String> {
    main_only(&window, &state)?;
    save(
        &state,
        config,
        service_id,
        version,
        &revision,
        drop_unavailable.unwrap_or(false),
    )
}

#[tauri::command]
pub(crate) async fn workbench_remove_service(
    window: WebviewWindow,
    state: App<'_>,
    server_id: String,
    service_id: String,
    version: i64,
) -> Result<(), String> {
    main_only(&window, &state)?;
    let row = single(&state, server_id)?;
    state.store.remove_service(&service_id, &row.id, version)?;
    state.workbench.plans.clear();
    ops::audit(
        &state,
        "user",
        Some(&row.id),
        action::TOPOLOGY_UPDATE,
        "取消本机服务登记，远端未改动",
        "ok",
    );
    signal(&state);
    Ok(())
}

#[tauri::command]
pub(crate) async fn workbench_duty(
    window: WebviewWindow,
    state: App<'_>,
    ticket: Option<String>,
    use_model: bool,
) -> Result<(), String> {
    main_only(&window, &state)?;
    if let Some(ticket) = ticket.as_ref() {
        let watches = state.store.watches()?;
        if watches.is_empty() || watches.iter().any(|w| *ticket != w.ticket) {
            return Err("值守范围已变更，请刷新".into());
        }
        let ids: Vec<_> = watches.into_iter().map(|w| w.id).collect();
        health::targets(&state, &ids)?;
    }
    let binding = if ticket.is_some() && use_model {
        Some(investigate::provider(&state).ok_or("请先启用审查模型")?)
    } else {
        None
    };
    state
        .store
        .set_duty(ticket.as_deref(), binding.as_deref())?;
    let label = match (ticket, binding) {
        (None, _) => "关闭增强值守",
        (Some(_), Some(_)) => "启用增强值守和限额数字研判",
        _ => "启用本地只读增强值守",
    };
    ops::audit(&state, "user", None, action::DUTY_UPDATE, label, "ok");
    signal(&state);
    Ok(())
}

#[tauri::command]
pub(crate) async fn workbench_preview(
    window: WebviewWindow,
    state: App<'_>,
    server_id: String,
    service_id: String,
) -> Result<Preview, String> {
    main_only(&window, &state)?;
    let row = single(&state, server_id)?;
    Ok(recovery::preview(&state, row, service_id, Source::Manual).await?)
}

#[tauri::command]
pub(crate) async fn workbench_apply(
    window: WebviewWindow,
    state: App<'_>,
    server_id: String,
    service_id: String,
    plan_id: String,
) -> Result<Receipt, String> {
    main_only(&window, &state)?;
    let row = single(&state, server_id)?;
    Ok(recovery::apply(&state, row, service_id, plan_id, Source::Manual).await?)
}
