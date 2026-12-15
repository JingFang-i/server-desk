//! MCP 不接收命令、端口、服务名、模型设置或新授权。接口只认已有资产和服务的标识。
//! 参数在桌面端独立校验，不能依赖客户端遵循工具说明。
use super::{
    access::{confirm, topology},
    desktop::relations,
    incident, investigate, recovery,
    report::Focus,
};
use crate::{
    health::{self, Source},
    ops,
    state::AppState,
    store::ServerRow,
    tool_error::{ToolError, ToolResult},
};
use serde::{de::DeserializeOwned, Deserialize};
use serde_json::{json, Value};
use shared::action;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Targets {
    servers: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Investigate {
    servers: Vec<String>,
    focus: Option<Focus>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Incidents {
    servers: Vec<String>,
    include_resolved: Option<bool>,
    offset: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ServiceRequest {
    server: String,
    service_id: uuid::Uuid,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    server: String,
    service_id: uuid::Uuid,
    plan_id: uuid::Uuid,
}

fn args<T: DeserializeOwned>(v: Value) -> ToolResult<T> {
    if !v.is_object() {
        return Err(ToolError::rejected("工作台参数必须是对象"));
    }
    serde_json::from_value(v)
        .map_err(|_| ToolError::rejected("工作台参数不合法，请核对允许的字段和编号"))
}

fn rows(state: &AppState, ids: Vec<String>) -> ToolResult<Vec<ServerRow>> {
    if !(1..=investigate::MAX_TARGETS).contains(&ids.len()) {
        return Err(ToolError::rejected("请明确指定 1 到 8 个资产 ID"));
    }
    health::targets(state, &ids).map_err(ToolError::rejected)
}

fn single(state: &AppState, id: String) -> ToolResult<ServerRow> {
    rows(state, vec![id])?
        .pop()
        .ok_or_else(|| ToolError::rejected("请选择主机"))
}

fn finish_read(
    state: &AppState,
    selected: &[ServerRow],
    action: &str,
    description: &str,
) -> ToolResult<()> {
    for row in selected {
        confirm(state, row).map_err(ToolError::rejected)?;
        ops::audit(state, "ai", Some(&row.id), action, description, "ok");
    }
    Ok(())
}

fn inbox(state: &AppState, request: Incidents) -> ToolResult<Value> {
    let selected = rows(state, request.servers)?;
    let mut all = Vec::new();
    let now = shared::unix_ms();
    let mut forecasts = Vec::new();
    for row in &selected {
        all.extend(state.store.incidents(&row.id)?);
        forecasts.extend(super::analysis::forecast(
            &row.id,
            &health::history(state, &row.id)?,
            now,
        ));
    }
    forecasts.sort_by_key(|f| f.minutes_to_critical);
    let groups = incident::clusters(&all, now);
    let include = request.include_resolved.unwrap_or(false);
    let offset = request.offset.unwrap_or(0);
    all.sort_by_key(|i| (!i.is_open(), std::cmp::Reverse(i.last_at)));
    let count = all.iter().filter(|i| i.is_open() || include).count();
    let page: Vec<_> = all
        .iter()
        .filter(|i| i.is_open() || include)
        .skip(offset)
        .take(24)
        .map(|item| {
            let mut doc = json!(item);
            doc["memory"] = json!(incident::memory(&all, item));
            doc["stale"] =
                json!(item.last_at > now || now - item.last_at >= super::topology::FRESH_MS);
            doc
        })
        .collect();
    let next = offset.saturating_add(page.len());
    finish_read(
        state,
        &selected,
        action::MCP_INCIDENTS,
        "读取授权范围内的运维事件和复盘分类",
    )?;
    Ok(
        json!({"at":now,"incidents":page,"clusters":groups,"forecasts":forecasts,"total":count,"nextOffset":(next<count).then_some(next)}),
    )
}

fn graph(state: &AppState, request: Targets) -> ToolResult<Value> {
    let selected = rows(state, request.servers)?;
    let (_, mut nodes) = topology(state)?;
    nodes.retain(|s| selected.iter().any(|r| r.id == s.owner()));
    let links = relations(&mut nodes);
    let now = shared::unix_ms();
    let services:Vec<_>=nodes.iter().map(|s|json!({
        "id":s.id(),"serverId":s.owner(),"application":s.config().application,"label":s.config().label,
        "unit":s.config().unit,"port":s.config().port,"requires":s.config().requires,
        "allowRecovery":s.config().allow_recovery,"latest":s.latest,
        "stale":!s.latest.as_ref().is_some_and(|c|c.fresh(now)),
    })).collect();
    finish_read(
        state,
        &selected,
        action::MCP_TOPOLOGY,
        "读取授权服务和依赖快照",
    )?;
    Ok(json!({"at":now,"services":services,"relations":links}))
}

pub(crate) async fn handle(state: &AppState, tool: &str, input: Value) -> ToolResult<Value> {
    match tool {
        "list_incidents" => inbox(state, args(input)?),
        "service_topology" => graph(state, args(input)?),
        "investigate" => {
            let request: Investigate = args(input)?;
            let selected = rows(state, request.servers)?;
            let reports = investigate::run(
                state,
                selected,
                request.focus.unwrap_or(Focus::General),
                false,
                Source::Mcp,
            )
            .await?;
            Ok(json!(reports))
        }
        "plan_recovery" => {
            let r: ServiceRequest = args(input)?;
            Ok(json!(
                recovery::preview(
                    state,
                    single(state, r.server)?,
                    r.service_id.to_string(),
                    Source::Mcp
                )
                .await?
            ))
        }
        "apply_recovery" => {
            let r: Change = args(input)?;
            let receipt = Box::pin(recovery::apply(
                state,
                single(state, r.server)?,
                r.service_id.to_string(),
                r.plan_id.to_string(),
                Source::Mcp,
            ))
            .await?;
            Ok(json!({"status":receipt.phase.status(),"receipt":receipt}))
        }
        _ => Err(ToolError::rejected("未知工作台工具")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn input_cannot_select_raw_actions_or_enroll_targets() {
        let id = uuid::Uuid::new_v4();
        assert!(args::<Targets>(json!([["demo"]])).is_err());
        assert!(args::<Incidents>(json!({"servers":["demo"],"offset":-1})).is_err());
        assert!(
            args::<Investigate>(json!({"servers":["demo"],"focus":"storage","model":true}))
                .is_err()
        );
        assert!(args::<Investigate>(json!({"servers":["demo"],"focus":"shell"})).is_err());
        assert!(args::<ServiceRequest>(
            json!({"server":"demo","service_id":id,"unit":"sd.service"})
        )
        .is_err());
        assert!(args::<Change>(
            json!({"server":"demo","service_id":id,"plan_id":id,"approved":true})
        )
        .is_err());
        assert!(args::<Change>(json!({"server":"demo","service_id":id})).is_err());
    }
}
