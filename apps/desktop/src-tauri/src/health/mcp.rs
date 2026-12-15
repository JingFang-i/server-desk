//! inbox 永远不触发远端请求。check 必须明确范围，可指定原样本验证处置效果。
use super::{history, run, Sample, Source, LIMIT};
use crate::{
    ops,
    state::AppState,
    store::{group_matches, ServerRow},
    tool_error::{ToolError, ToolResult},
};
use serde::Deserialize;
use serde_json::{json, Value};
use shared::action::MCP_INSPECT_HEALTH;

#[derive(Default, Deserialize, PartialEq, Debug)]
#[serde(rename_all = "lowercase")]
enum Mode {
    #[default]
    Inbox,
    Check,
}

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
struct Request {
    #[serde(default)]
    mode: Mode,
    servers: Option<Vec<String>>,
    group: Option<String>,
    baseline_id: Option<i64>,
    offset: Option<usize>,
}

fn request(value: Value) -> ToolResult<Request> {
    // MCP 的无参调用可以省略 arguments。
    let value = if value.is_null() { json!({}) } else { value };
    if !value.is_object() {
        return Err(ToolError::rejected("巡检参数必须是对象"));
    }
    let req: Request =
        serde_json::from_value(value).map_err(|_| ToolError::rejected("巡检参数格式有误"))?;
    let size = req.servers.as_ref().map_or(0, Vec::len);
    if req.servers.is_some() && !(1..=LIMIT).contains(&size)
        || req
            .group
            .as_ref()
            .is_some_and(|s| s.trim().is_empty() || s.len() > 128)
        || req.servers.is_some() && req.group.is_some()
    {
        return Err(ToolError::rejected(
            "请提供一组 1 到 20 台的资产 ID，或一个精确分组",
        ));
    }
    if req.mode == Mode::Check && (req.offset.is_some() || (size == 0 && req.group.is_none())) {
        return Err(ToolError::rejected(
            "实时巡检必须指定资产或分组，不能使用分页",
        ));
    }
    if req
        .baseline_id
        .is_some_and(|id| id < 1 || req.mode != Mode::Check || size != 1)
    {
        return Err(ToolError::rejected("仅单台 check 可指定正整数 baseline_id"));
    }
    Ok(req)
}

fn scope(state: &AppState, req: &Request) -> ToolResult<(Vec<ServerRow>, usize)> {
    if let Some(ids) = &req.servers {
        return Ok((super::targets(state, ids).map_err(ToolError::rejected)?, 0));
    }
    let mut rows = Vec::new();
    let mut excluded = 0;
    for row in super::list(state)? {
        if req.group.as_ref().is_some_and(|group| {
            !row.group_name
                .as_ref()
                .is_some_and(|g| group_matches(g, group))
        }) {
            continue;
        }
        if !row.allow_ai
            || state
                .guard
                .server_requires_approval(&state.store, &row.id)?
        {
            excluded += 1;
            continue;
        }
        if req.mode == Mode::Check && rows.len() >= LIMIT {
            return Err(ToolError::rejected("分组超过 20 台，请按资产 ID 分批巡检"));
        }
        rows.push(row);
    }
    if rows.is_empty() && req.mode == Mode::Check {
        return Err(ToolError::rejected(
            "分组内无可巡检资产，严格分组请单独申请审批",
        ));
    }
    Ok((rows, excluded))
}

fn stale(at: u64, now: u64) -> bool {
    at > now || now - at >= 15 * 60 * 1000
}

fn inbox(state: &AppState, rows: Vec<ServerRow>, offset: usize) -> ToolResult<Value> {
    let now = shared::unix_ms();
    let total = rows.len();
    let (mut unmeasured, mut outdated, mut flagged) = (0, 0, 0);
    let mut queue = vec![];
    for row in rows {
        let Some(sample) = history(state, &row.id)?.pop() else {
            unmeasured += 1;
            continue;
        };
        let old = stale(sample.at, now);
        if old {
            outdated += 1;
        }
        if sample.rank() > 0 {
            flagged += 1;
        }
        if sample.rank() > 0 || sample.change == "recovered" || old {
            let revision = ops::asset_revision(&row);
            queue.push((row.id, sample, old, revision));
        }
    }
    queue.sort_by_key(|(_, s, _, _)| std::cmp::Reverse((s.rank(), s.at, s.id)));
    let count = queue.len();
    let mut entries = Vec::new();
    for (id, sample, old, revision) in queue.into_iter().skip(offset).take(LIMIT) {
        state
            .guard
            .check_health(&state.store, &id)
            .map_err(ToolError::rejected)?;
        if state
            .store
            .get(&id)?
            .is_none_or(|r| ops::asset_revision(&r) != revision)
        {
            return Err(ToolError::rejected("资产已发生变化，请重新查询巡检记录"));
        }
        entries.push(json!({"serverId":id,"latest":sample,"stale":old}));
    }
    let end = offset.saturating_add(entries.len());
    Ok(
        json!({"mode":"inbox","asOf":now,"eligible":total,"unmeasured":unmeasured,
        "stale":outdated,"flagged":flagged,"results":entries,"nextOffset":(end<count).then_some(end),
        "note":"只读本机快照，按严重度列出异常、缺测、刚恢复及超过 15 分钟的旧记录。未测与旧记录不代表当前健康。用 check 重新采集。"}),
    )
}

// 明确列出基线中哪些信号仍在、哪些低于阈值、哪些无法核实。不能用新出现的问题抵消原问题。
fn verify(before: &Sample, now: &Sample) -> Value {
    let mut resolved = vec![];
    let mut remaining = vec![];
    let mut missing = vec![];
    let metrics = json!(now.metrics);
    for signal in &before.signals {
        let key = &signal.key;
        if !now.valid() || !metrics[key].is_number() {
            missing.push(key);
        } else if now.signals.iter().any(|s| s.key == *key) {
            remaining.push(key);
        } else {
            resolved.push(key);
        }
    }
    let added: Vec<_> = now
        .signals
        .iter()
        .filter(|s| !before.signals.iter().any(|old| old.key == s.key))
        .map(|s| &s.key)
        .collect();
    json!({"baselineId":before.id,"at":before.at,"metrics":before.metrics,
        "belowThreshold":resolved,"remaining":remaining,"unverified":missing,"new":added,
        "recovered":!before.signals.is_empty() && now.level=="healthy"})
}

pub(crate) async fn inspect(state: &AppState, args: Value) -> ToolResult<Value> {
    let req = request(args)?;
    let (rows, excluded) = scope(state, &req)?;
    if req.mode == Mode::Inbox {
        let mut result = inbox(state, rows, req.offset.unwrap_or(0))?;
        result["excludedCount"] = json!(excluded);
        if !state.vault.is_unlocked() || !state.guard.ai_enabled() {
            return Err(ToolError::rejected("巡检授权已变化"));
        }
        ops::audit(
            state,
            "ai",
            None,
            MCP_INSPECT_HEALTH,
            "读取本机巡检摘要",
            "ok",
        );
        return Ok(result);
    }
    let mut before = Vec::new();
    for row in &rows {
        let all = history(state, &row.id)?;
        let sample = if let Some(id) = req.baseline_id {
            Some(
                all.into_iter()
                    .find(|s| s.id == id && s.valid())
                    .ok_or_else(|| {
                        ToolError::rejected("基准不属于该资产、缺少有效指标或已过期，未发起巡检")
                    })?,
            )
        } else {
            history::baseline(&all).cloned()
        };
        before.push((ops::asset_revision(row), sample));
    }
    let checked = run::check(state, rows, Source::Mcp, None)
        .await
        .map_err(ToolError::rejected)?;
    let mut results = Vec::new();
    for (item, (revision, base)) in checked.into_iter().zip(before) {
        if !state.vault.is_unlocked()
            || state.guard.check_health(&state.store, &item.id).is_err()
            || state
                .store
                .get(&item.id)?
                .is_none_or(|row| ops::asset_revision(&row) != revision)
        {
            results.push(json!({"status":"rejected","error":"资产配置或授权已变化"}));
            continue;
        }
        let comparison = base
            .as_ref()
            .zip(item.sample.as_ref())
            .map(|(b, s)| verify(b, s));
        results.push(json!({"serverId":item.id,"status":item.status,"latest":item.sample,"comparison":comparison}));
    }
    let complete = excluded == 0
        && results
            .iter()
            .all(|r| r["status"] == "success" && r["latest"]["issue"].is_null());
    Ok(
        json!({"mode":"check","results":results,"excludedCount":excluded,"coverageComplete":complete,
        "note":"status 是采集回执，latest.level 才是健康结论。load 是每核一分钟负载百分比，failed 是失败服务数，其余为使用率百分比。null 表示缺测。未核实前不要宣称恢复。"}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn inbox_never_implicitly_runs_or_accepts_command_input() {
        assert_eq!(request(json!({})).unwrap().mode, Mode::Inbox);
        assert_eq!(request(Value::Null).unwrap().mode, Mode::Inbox);
        assert!(request(json!(["check", ["a"], null, null, null])).is_err());
        for bad in [
            json!({"mode":"check"}),
            json!({"mode":"check","group":" "}),
            json!({"servers":[]}),
            json!({"servers":["x"],"group":"all"}),
            json!({"servers":vec!["x";21]}),
            json!({"mode":"check","offset":0,"servers":["x"]}),
            json!({"mode":"inbox","baseline_id":1}),
            json!({"mode":"check","servers":["a","b"],"baseline_id":1}),
            json!({"mode":"check","servers":["x"],"command":"fixture"}),
        ] {
            assert!(request(bad).is_err());
        }
        assert!(request(json!({"mode":"check","servers":["a"],"baseline_id":1})).is_ok());
    }
    #[test]
    fn verification_preserves_missing_and_distinct_anomalies() {
        let mut old = super::super::Metrics {
            disk: Some(99),
            inodes: Some(89),
            memory: Some(96),
            ..Default::default()
        };
        let sample = |m| {
            super::super::history::samples(vec![(
                1,
                super::super::Reading {
                    at: 10,
                    source: Source::Mcp,
                    metrics: m,
                    issue: None,
                    request_id: None,
                },
            )])
            .pop()
            .unwrap()
        };
        let before = sample(old.clone());
        old.disk = Some(37);
        old.inodes = None;
        old.failed = Some(2);
        let comparison = verify(&before, &sample(old));
        assert_eq!(comparison["belowThreshold"], json!(["disk"]));
        assert_eq!(comparison["unverified"], json!(["inodes"]));
        assert_eq!(comparison["remaining"], json!(["memory"]));
        assert_eq!(comparison["new"], json!(["failed"]));
        assert_eq!(comparison["recovered"], false);
    }
}
