//! 本地 IPC 服务：MCP sidecar ⇄ 主应用。
//! 仅监听 127.0.0.1 随机端口；每次启动生成新 token（0600 文件），
//! sidecar 每次调用时从数据目录读取，应用重启后无需重新配置客户端。
//! 主应用持有全部凭据与 SSH 会话；sidecar 只能通过该通道走安全管线。

use crate::ops;
use crate::tool_error::ToolResult;
use crate::state::AppState;
use shared::{IpcRequest, IpcResponse};
use std::path::PathBuf;
use std::sync::Arc;
use tauri::Emitter;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::{Duration, Instant};
use std::sync::atomic::{AtomicU8, Ordering};

const DISPATCHED: u8 = 1;
const CLOSED: u8 = 2;

#[derive(Clone)]
pub struct CallContext {
    id: String,
    deadline: Instant,
    // 批量子任务与入口共享此状态，截止时原子禁止后续下发。
    dispatch: Arc<AtomicU8>,
}

tokio::task_local! { static CALL: Option<CallContext>; }

pub fn current_call() -> Option<CallContext> {
    CALL.try_with(Clone::clone).ok().flatten()
}

pub(crate) fn remaining_budget() -> Option<Duration> {
    // 异步审批意见可能在主调用结束后仍持有上下文。只读检查不能标记 SSH 已下发。
    current_call().map(|call| {
        if call.dispatch.load(Ordering::Acquire) & CLOSED != 0 {
            Duration::ZERO
        } else {
            call.deadline.saturating_duration_since(Instant::now())
        }
    })
}

// 手动任务与 MCP 的请求空间隔离，只用于关联审计，不继承 MCP 的调用权限。
tokio::task_local! { static DESKTOP_TASK: String; }

pub async fn with_desktop_task<F: std::future::Future>(id: Option<String>, fut: F) -> F::Output {
    match id.filter(|s| s.starts_with("desktop-") && s.len() <= 128
        && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')) {
        Some(id) => DESKTOP_TASK.scope(id, fut).await,
        None => fut.await,
    }
}

pub fn request_id() -> Option<String> {
    current_call().map(|call| call.id).or_else(|| DESKTOP_TASK.try_with(Clone::clone).ok())
}

pub async fn with_call<F: std::future::Future>(call: Option<CallContext>, fut: F) -> F::Output {
    CALL.scope(call, fut).await
}

#[cfg(test)]
pub(crate) fn test_call() -> (CallContext, impl FnOnce()) {
    let dispatch = Arc::new(AtomicU8::new(0));
    let call = CallContext {
        id: "test-review".into(),
        deadline: Instant::now() + Duration::from_secs(30),
        dispatch: Arc::clone(&dispatch),
    };
    (call, move || { dispatch.fetch_or(CLOSED, Ordering::AcqRel); })
}

/// 在实际下发前调用。已过期或结束的批量任务不可继续发送命令。
pub fn dispatch_checkpoint() -> Result<(), String> {
    if let Some(call) = current_call() {
        call.dispatch.fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| {
            (v & CLOSED == 0 && Instant::now() < call.deadline).then_some(v | DISPATCHED)
        }).map_err(|_| "调用已截止，未下发本次操作".to_string())?;
    }
    Ok(())
}


pub async fn serve(state: Arc<AppState>, dir: PathBuf) {
    let listener = match TcpListener::bind("127.0.0.1:0").await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("IPC 服务监听失败: {e}");
            return;
        }
    };
    let port = listener.local_addr().map(|a| a.port()).unwrap_or(0);
    let token: String = {
        use rand::{rngs::OsRng, RngCore};
        let mut b = [0u8; 32];
        OsRng.fill_bytes(&mut b);
        b.iter().map(|x| format!("{x:02x}")).collect()
    };
    if let Err(e) = std::fs::write(dir.join("ipc-port"), port.to_string()) {
        eprintln!("写入 ipc-port 失败: {e}");
        return;
    }
    if let Err(e) = write_token(&dir.join("ipc-token"), &token) {
        eprintln!("写入 ipc-token 失败: {e}");
        return;
    }
    eprintln!("IPC 服务就绪: 127.0.0.1:{port}（token 已更新）");

    loop {
        match listener.accept().await {
            Ok((stream, _)) => {
                let st = state.clone();
                let tk = token.clone();
                tokio::spawn(async move {
                    let _ = handle_conn(st, tk, stream).await;
                });
            }
            Err(e) => {
                eprintln!("IPC accept 错误: {e}");
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        }
    }
}

fn write_token(path: &std::path::Path, token: &str) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mut file = std::fs::OpenOptions::new().create(true).truncate(false).write(true).mode(0o600).open(path)?;
        // 旧版遗留文件也要先收紧权限，再写入本次启动的新密钥。
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        file.set_len(0)?;
        file.write_all(token.as_bytes())
    }
    #[cfg(not(unix))]
    {
        std::fs::write(path, token)
    }
}

fn find_subsequence(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|w| w == needle)
}

async fn handle_conn(
    state: Arc<AppState>,
    token: String,
    mut stream: TcpStream,
) -> Result<(), String> {
    if !stream.peer_addr().is_ok_and(|peer| peer.ip().is_loopback()) {
        return Err("仅允许本机回环连接".into());
    }

    // 读取头部（≤16KB，5s 超时）
    let mut buf = vec![0u8; 4096];
    let mut head: Vec<u8> = Vec::new();
    let head_deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let n = tokio::time::timeout_at(head_deadline, stream.read(&mut buf))
            .await
            .map_err(|_| "读取头部超时".to_string())?
            .map_err(|e| e.to_string())?;
        if n == 0 {
            return Err("连接已关闭".into());
        }
        head.extend_from_slice(&buf[..n]);
        if find_subsequence(&head, b"\r\n\r\n").is_some() {
            break;
        }
        if head.len() > 16 * 1024 {
            return Err("请求头过大".into());
        }
    }
    let split = find_subsequence(&head, b"\r\n\r\n").ok_or("请求格式错误")?;
    if split > 16 * 1024 { return Err("请求头过大".into()); }
    let header = std::str::from_utf8(&head[..split]).map_err(|_| "请求头格式错误")?;
    let mut body = head[split + 4..].to_vec();

    let mut headers = header.lines();
    if headers.next() != Some("POST / HTTP/1.1") {
        return Err("仅支持 POST /".into());
    }
    let mut auth = None;
    let mut length = None;
    for line in headers {
        let (key, value) = line.split_once(':').ok_or("请求头格式错误")?;
        if key.eq_ignore_ascii_case("Authorization") && auth.replace(value.trim()).is_some() {
            return Err("重复鉴权字段".into());
        }
        if key.eq_ignore_ascii_case("Content-Length") && length.replace(value.trim()).is_some() {
            return Err("重复长度字段".into());
        }
    }
    if auth.and_then(|v| v.strip_prefix("Bearer ")) != Some(token.as_str()) {
        return Err("鉴权失败".into());
    }
    let content_length: usize = length.and_then(|v| v.parse().ok()).ok_or("请求长度错误")?;
    // 写文件最多 1 MiB 文本，JSON 转义后每字节最多占六个字节。
    if content_length > 7 * 1024 * 1024 {
        return Err("请求体过大".into());
    }
    let body_deadline = Instant::now() + Duration::from_secs(10);
    while body.len() < content_length {
        let n = tokio::time::timeout_at(body_deadline, stream.read(&mut buf))
            .await
            .map_err(|_| "读取请求体超时".to_string())?
            .map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&buf[..n]);
    }
    if body.len() != content_length { return Err("请求体长度不符".into()); }

    let req: IpcRequest =
        serde_json::from_slice(&body).map_err(|e| format!("请求体解析失败: {e}"))?;

    let resp = process_call(&state, req).await;
    let out = serde_json::to_vec(&resp).map_err(|e| e.to_string())?;
    let http = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        out.len()
    );
    tokio::time::timeout(Duration::from_secs(5), async {
        stream.write_all(http.as_bytes()).await?;
        stream.write_all(&out).await
    }).await.map_err(|_| "发送回执超时")?.map_err(|e| e.to_string())?;
    Ok(())
}

fn error_response(status: &str, message: impl Into<String>) -> IpcResponse {
    let mut resp = IpcResponse::err(message);
    resp.status = Some(status.into());
    resp
}

/// 只返回已登记调用的回执，原始输出不落库。
fn duplicate_response(tool: &str, mut receipt: serde_json::Value) -> IpcResponse {
    let Some(original_tool) = receipt["tool"].as_str() else {
        return error_response("unknown", "已有同编号调用，找不到原回执");
    };
    if original_tool != tool {
        return error_response("rejected", "该调用编号已用于其他工具");
    }
    let status = receipt["status"].as_str().unwrap_or("unknown").to_owned();
    receipt["duplicate"] = true.into();
    receipt["note"] = "同编号调用已登记，本次未重复执行。此回执仅包含原调用状态。".into();
    let mut response = IpcResponse::ok(receipt);
    response.status = Some(status);
    response
}

async fn process_call(state: &Arc<AppState>, req: IpcRequest) -> IpcResponse {
    let id = match req.request_id {
        Some(raw) => match uuid::Uuid::parse_str(&raw) {
            Ok(id) => id,
            Err(_) => return error_response("not_dispatched", "调用编号必须是 UUID"),
        },
        None => uuid::Uuid::new_v4(),
    }.to_string();
    let tool = req.tool.strip_prefix("tracked/").unwrap_or(&req.tool);
    let now = shared::unix_ms();
    let max_deadline = now.saturating_add(shared::call_budget(tool, &req.args).as_millis() as u64);
    let deadline_ms = req.deadline_ms.unwrap_or(max_deadline).min(max_deadline);
    let call = CallContext {
        id,
        deadline: Instant::now() + Duration::from_millis(deadline_ms.saturating_sub(now)),
        dispatch: Arc::new(AtomicU8::new(0)),
    };
    // 会话号由 sidecar 生成，旧客户端可留空，拒绝把未约束的 IPC 自定义文本落入审计。
    let session = req.session.strip_prefix("s-")
        .filter(|s| s.len() == 12 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .map_or_else(String::new, |_| req.session.clone());
    if !shared::MCP_TOOL_NAMES.contains(&tool) {
        return error_response("rejected", "未知 MCP 工具");
    }
    let run = run_tracked_call(state, &call, tool, req.args, deadline_ms);
    with_call(Some(call.clone()), ops::with_session(session, crate::review::with_display_scope(state, run))).await
}

async fn run_tracked_call(
    state: &Arc<AppState>, call: &CallContext, tool: &str, args: serde_json::Value, deadline_ms: u64,
) -> IpcResponse {
    let gate = check_tool_access(state, tool);
    let query = tool == "get_call_status";
    if !query {
        match state.store.reserve_call(&call.id, tool, &ops::current_session(), deadline_ms) {
            Ok(true) => {}
            Ok(false) => {
                if let Err(e) = gate { return error_response("rejected", e); }
                let receipt = match state.store.call_receipt(&call.id) {
                    Ok(r) => r,
                    Err(_) => return error_response("unknown", "已有同编号调用，读取回执失败"),
                };
                return duplicate_response(tool, receipt);
            }
            Err(_) => return error_response("not_dispatched", "登记调用回执失败，操作未下发"),
        }
    }
    let ((server, server_id), detail) = if gate.is_ok() {
        (activity_target(state, tool, &args), activity_detail(state, tool, &args))
    } else {
        ((String::new(), None), String::new())
    };
    let _ = state.handle.emit("tool-activity", serde_json::json!({
        "id": call.id, "phase": "start", "tool": tool, "server": server, "detail": detail,
        "serverId": server_id,
    }));
    crate::task_trace::emit(
        state,
        "gate",
        if gate.is_ok() { "passed" } else { "blocked" },
        if gate.is_ok() { "接入校验通过" } else { "接入校验拦截" },
        match &gate {
            Ok(()) => "MCP 开关、保险库与速率检查通过",
            Err(e) => e.as_str(),
        },
        Some(serde_json::json!({ "tool": tool })),
    );
    let mut resp = match gate {
        Err(e) => error_response("rejected", e),
        Ok(()) => run_until_deadline(state, call, tool, args).await,
    };
    let status = resp.status.as_deref().unwrap_or("unknown");
    let finish_stage_status = match status {
        "success" => "passed",
        "partial" | "timeout" | "unknown" => "warn",
        "rejected" => "blocked",
        _ => "failed",
    };
    crate::task_trace::emit(
        state,
        "finish",
        finish_stage_status,
        "调用结束",
        &format!("最终状态：{status}"),
        Some(serde_json::json!({ "status": status })),
    );
    if query {
        ops::audit(state, "ai", None, shared::action::MCP_GET_CALL_STATUS, &detail,
            if status == "success" { "ok" } else { status });
    } else if state.store.finish_call(&call.id, status).is_err() {
        ops::note_audit_failure(state);
        resp = error_response("unknown", "调用终态未能落库，请核对审计和远端结果");
    }
    let (server, detail) = crate::review::with_display_redactor(state, |redact|
        (redact(&server), redact(&detail)));
    let _ = state.handle.emit("tool-activity", serde_json::json!({
        "id": call.id, "phase": "done", "tool": tool, "server": server, "detail": detail,
        "serverId": server_id,
        "ok": resp.status.as_deref() == Some("success"), "status": resp.status,
    }));
    if !query {
        crate::notify::task_ended(&state.handle, resp.status.as_deref().unwrap_or("unknown"));
    }
    resp
}

async fn run_until_deadline(
    state: &Arc<AppState>, call: &CallContext, tool: &str, args: serde_json::Value,
) -> IpcResponse {
    let result = if Instant::now() >= call.deadline {
        None
    } else {
        // 多机排查和文件操作包含多层并发。将分派器放在堆上，避免其最大分支放大所有 IPC 栈帧。
        tokio::time::timeout_at(call.deadline, Box::pin(handle_tool(state, tool, args))).await.ok()
    };
    let sent = call.dispatch.fetch_or(CLOSED, Ordering::AcqRel) & DISPATCHED != 0;
    match result {
        Some(Ok(mut data)) => {
            let status = result_status(tool, &data);
            if tool == "exec_batch" {
                data["status"] = serde_json::json!(status);
            }
            if tool != "get_call_status" {
                crate::review::with_display_redactor(state, |redact|
                    sanitize_data(&mut data, redact));
            }
            let mut resp = IpcResponse::ok(data);
            resp.status = Some(status.into());
            resp
        }
        Some(Err(e)) => error_response(e.status(sent), crate::review::display_text(state, e.message())),
        None if sent => error_response("unknown", "调用已截止，远端可能仍在执行，请核对结果"),
        None => error_response("not_dispatched", "调用已截止，操作未下发"),
    }
}

fn sanitize_data(data: &mut serde_json::Value, redact: &dyn Fn(&str) -> String) {
    match data {
        serde_json::Value::String(s) => *s = redact(s),
        serde_json::Value::Array(items) => items.iter_mut().for_each(|v| sanitize_data(v, redact)),
        serde_json::Value::Object(fields) => {
            for (key, value) in fields {
                if key == "status" && value.as_str().is_some_and(|s|
                    matches!(s, "success" | "failed" | "timeout" | "unknown" | "rejected" | "not_dispatched" | "partial")) {
                    continue;
                }
                sanitize_data(value, redact);
            }
        }
        _ => {}
    }
}

/// 实时活动窗口里显示的「服务器」标签。
///
/// AI 传的 `server` 既可能是服务器 id（UUID）也可能是名称；原样回显会让活动窗口里
/// 一半显示 UUID、一半显示名字（看起来就像「没显示服务器名」）。这里统一解析：
/// - 命中资产库（按 id 或名称）→ 回显**服务器名**
/// - `exec_batch` 按 servers 列表 / group 汇总成人类可读的一行
/// - 解析不到（服务器已删除等）→ 脱敏后原样回显，不留空
/// 只有单机操作携带从资产库解析的 ID，用于悬浮窗定位，不参与安全判定或 MCP 返回。
fn activity_target(state: &AppState, tool: &str, args: &serde_json::Value) -> (String, Option<String>) {
    let clean = |raw: &str| crate::text::summary(&crate::review::display_text(state, raw), 120);
    let resolve = |raw: &str| {
        let raw = raw.trim();
        if raw.is_empty() {
            return (String::new(), None);
        }
        match state.store.get(raw).ok().flatten()
            .or_else(|| state.store.find_by_name(raw).ok().flatten())
        {
            Some(row) => (clean(&row.name), Some(row.id)),
            None => (clean(raw), None),
        }
    };
    match tool {
        // 全局或批量读取不携带单机定位信息。
        "list_servers" => (String::new(), None),
        "inspect_health" => (String::from("运维中心"), None),
        "investigate"|"list_incidents"|"service_topology" => (String::from("AI 工作台"),None),
        "plan_recovery"|"apply_recovery" => match args["server"].as_str().and_then(|id|state.store.get(id).ok().flatten()) {
            Some(row) if state.guard.check_health(&state.store,&row.id).is_ok() => (clean(&row.name),Some(row.id)),
            _=>(String::from("服务修复"),None),
        },
        "exec_batch" => {
            if let Some(label) = args
                .get("servers")
                .and_then(|v| v.as_array())
                .and_then(|list| batch_activity_label(list, |raw| resolve(raw).0))
            {
                return (label, None);
            }
            let label = args.get("group").and_then(|v| v.as_str())
                .map(|group| clean(&format!("分组「{group}」"))).unwrap_or_default();
            (label, None)
        }
        _ => match args.get("server").and_then(|v| v.as_str()) {
            Some(server) => resolve(server),
            None => (args.get("group").and_then(|v| v.as_str())
                .map(|group| resolve(group).0).unwrap_or_default(), None),
        },
    }
}

fn batch_activity_label(
    list: &[serde_json::Value],
    resolve: impl FnMut(&str) -> String,
) -> Option<String> {
    let targets = list.iter().filter_map(|v| v.as_str()).filter(|s| !s.trim().is_empty());
    let count = targets.clone().count();
    if count == 0 {
        return None;
    }
    let names = targets.take(3).map(resolve).collect::<Vec<_>>().join("、");
    Some(if count <= 3 { names } else { format!("{names} 等 {count} 台") })
}

#[test]
fn batch_activity_resolves_only_displayed_targets() {
    let input = serde_json::json!(["a", " ", 1, "b", "c", "d", "e"]);
    let mut resolved = Vec::new();
    let label = batch_activity_label(input.as_array().unwrap(), |name| {
        resolved.push(name.to_string());
        name.to_uppercase()
    });
    assert_eq!(resolved, ["a", "b", "c"]);
    assert_eq!(label.as_deref(), Some("A、B、C 等 5 台"));
}

/// 活动记录展开时显示的内容：这条调用**到底做了什么**。
///
/// 只看工具名（`exec_command`）等于什么都没说，用户点开记录要的是那条命令/那个路径。
/// 统一走 `review::display_text`（口令、令牌、私钥片段一律 `[REDACTED]`）+ 字符截断，
/// 事件只发往本机两个 webview，不落盘、不出网。
fn activity_detail(state: &AppState, tool: &str, args: &serde_json::Value) -> String {
    use crate::text::{truncate, ACTIVITY_DETAIL_MAX};
    let clean = |raw: &str| truncate(&crate::review::display_text(state, raw), ACTIVITY_DETAIL_MAX);
    let arg = |key: &str| args.get(key).and_then(|v| v.as_str()).unwrap_or_default();
    match tool {
        "get_call_status" => uuid::Uuid::parse_str(arg("request_id"))
            .map(|id| clean(&format!("查询调用 {id}"))).unwrap_or_else(|_| "查询调用回执".into()),
        "list_servers" => "列出全部服务器资产".to_string(),
        "inspect_health" if arg("mode")=="check" => "只读巡检与前后对比".into(),
        "inspect_health" => "读取本机巡检摘要".into(),
        "investigate" => "分步排查并验证异常".into(),
        "list_incidents" => "读取事件和历史复盘".into(),
        "service_topology" => "读取应用服务依赖".into(),
        "plan_recovery" => "只读预演服务启动".into(),
        "apply_recovery" => "申请启动服务与条件回退".into(),
        "exec_command" => clean(arg("command")),
        "exec_batch" => {
            let targets = args
                .get("servers")
                .and_then(|v| v.as_array())
                .map(|list| list.len())
                .unwrap_or(0);
            let group = arg("group");
            let scope = if !group.is_empty() {
                format!("分组「{group}」")
            } else if targets > 0 {
                format!("{targets} 台")
            } else {
                "批量目标".to_string()
            };
            clean(&format!("[{scope}] {}", arg("command")))
        }
        "server_status" => "固定模板：uptime / CPU / 内存 / 磁盘 / 负载".to_string(),
        "read_file" | "list_files" => clean(&format!("{}", arg("path"))),
        "write_file" | "append_file" => clean(&format!(
            "{}（内容 {} 字符）",
            arg("path"),
            arg("content").chars().count()
        )),
        "upload_file" => clean(&format!("{} → {}", arg("local_path"), arg("remote_path"))),
        "download_file" => clean(arg("path")),
        "restore_file" => clean(&format!("备份回滚 {}", arg("backup_id"))),
        "list_file_backups" => {
            let server = arg("server");
            if server.is_empty() {
                "列出全部写前备份".to_string()
            } else {
                clean(&format!("「{server}」的写前备份"))
            }
        }
        "tail_log" => clean(&format!(
            "{}（末 {} 行）",
            arg("path"),
            args.get("lines").and_then(|v| v.as_u64()).unwrap_or(200)
        )),
        "log_search" => clean(&format!("{} 中搜索「{}」", arg("path"), arg("pattern"))),
        "list_services" => "列出 systemd 服务状态".to_string(),
        "port_check" => format!(
            "检查端口 {}",
            args.get("port").and_then(|v| v.as_u64()).unwrap_or(0)
        ),
        other => clean(other),
    }
}

fn command_status(data: &serde_json::Value) -> &'static str {
    shared::CommandOutcome::from_exit(
        data["exitCode"].as_u64().and_then(|code| u32::try_from(code).ok()),
        data["timedOut"].as_bool().unwrap_or(false),
    ).as_str()
}

fn result_status(tool: &str, data: &serde_json::Value) -> &'static str {
    match tool {
        "inspect_health" if data["mode"]=="inbox" => "success",
        "apply_recovery"|"investigate" => match data["status"].as_str() {
            Some("success")=>"success",Some("partial")=>"partial",Some("rejected")=>"rejected",
            Some("not_dispatched")=>"not_dispatched",Some("failed")=>"failed",_=>"unknown",
        },
        "exec_command" | "server_status" | "list_services" | "list_files" | "port_check"
        | "tail_log" | "log_search" => command_status(data),
        "exec_batch" | "inspect_health" => {
            let Some(entries) = data["results"].as_array() else { return "unknown"; };
            let mut statuses = entries.iter().map(|entry| match entry["status"].as_str() {
                Some("success") => "success",
                Some("failed") => "failed",
                Some("timeout") => "timeout",
                Some("rejected") => "rejected",
                Some("not_dispatched") => "not_dispatched",
                Some("unknown") => "unknown",
                _ if entry.get("exitCode").is_some() => command_status(entry),
                _ => "unknown",
            });
            let first = statuses.next().unwrap_or("not_dispatched");
            if statuses.all(|s| s == first) { first } else { "partial" }
        }
        _ => "success",
    }
}

fn tool_arg<'a>(args: &'a serde_json::Value, key: &str) -> Result<&'a str, String> {
    args.get(key)
        .and_then(|v| v.as_str())
        .ok_or_else(|| format!("缺少参数 {key}"))
}

fn check_tool_access(state: &AppState, tool: &str) -> Result<(), String> {
    if state.guard.access_error().is_some() {
        return Err("安全策略读取失败，请在 ServerDesk 设置中检查并保存策略".into());
    }
    if !state.guard.ai_enabled() {
        return Err("MCP 工具已被禁用：请在应用「设置」中开启 AI 接入".into());
    }
    state
        .ai_rate
        .check(state.guard.rate_per_min())
        .map_err(|e| {
            ops::audit(state, "ai", None, "rate_limited", tool, "blocked");
            e
        })?;
    if !state.vault.is_unlocked() {
        return Err("保险库已锁定：请在应用中解锁后再使用 MCP 工具".into());
    }
    Ok(())
}

/// 已通过入口检查；各操作继续走自己的审批、审计与脱敏管线。
async fn handle_tool(
    state: &Arc<AppState>,
    tool: &str,
    args: serde_json::Value,
) -> ToolResult<serde_json::Value> {
    match tool {
        "inspect_health" => crate::health::inspect(state,args).await,
        "investigate"|"list_incidents"|"service_topology"|"plan_recovery"|"apply_recovery" =>
            Box::pin(crate::workbench::mcp::handle(state,tool,args)).await,
        "get_call_status" => {
            let target = uuid::Uuid::parse_str(tool_arg(&args, "request_id")?)
                .map_err(|_| "查询的调用编号必须是 UUID")?;
            Ok(state.store.call_receipt(&target.to_string())?)
        }
        "list_servers" => {
            let rows = state.store.list()?;
            let servers: Vec<serde_json::Value> = rows
                .iter()
                .map(|r| {
                    let tags: Vec<String> =
                        serde_json::from_str(&r.tags).unwrap_or_default();
                    serde_json::json!({
                        "id": r.id,
                        "name": r.name,
                        "host": r.host,
                        "port": r.port,
                        "username": r.username,
                        "group": r.group_name,
                        "tags": tags,
                        "allowAi": r.allow_ai,
                    })
                })
                .collect();
            ops::audit(state, "ai", None, shared::action::MCP_LIST_SERVERS, "列出服务器", "ok");
            Ok(serde_json::json!({ "servers": servers }))
        }
        "exec_command" => {
            let server = args
                .get("server")
                .and_then(|v| v.as_str())
                .ok_or("缺少参数 server（服务器 id 或名称）")?;
            let command = args
                .get("command")
                .and_then(|v| v.as_str())
                .ok_or("缺少参数 command")?;
            let timeout_secs = args.get("timeout_secs").and_then(|v| v.as_u64()).unwrap_or(30);
            let r = ops::run_command(state, server, command, timeout_secs, "ai").await?;
            Ok(serde_json::to_value(&r).map_err(|e| e.to_string())?)
        }
        "server_status" => {
            let server = args
                .get("server")
                .and_then(|v| v.as_str())
                .ok_or("缺少参数 server（服务器 id 或名称）")?;
            let cmd = "echo '=== uptime ==='; uptime; echo; \
                       echo '=== cpu ==='; nproc 2>/dev/null; echo; \
                       echo '=== mem ==='; free -m 2>/dev/null || vm_stat 2>/dev/null; echo; \
                       echo '=== disk(/) ==='; df -h / 2>/dev/null; echo; \
                       echo '=== load ==='; cat /proc/loadavg 2>/dev/null || sysctl -n vm.loadavg 2>/dev/null";
            let r = ops::run_fixed_template(state, server, shared::action::MCP_SERVER_STATUS, cmd, 30).await?;
            Ok(serde_json::json!({
                "server": server,
                "report": r.stdout,
                "status": shared::CommandOutcome::from_exit(r.exit_code, r.timed_out).as_str(),
                "exitCode": r.exit_code,
                "truncated": r.truncated,
                "timedOut": r.timed_out,
            }))
        }
        "read_file" => {
            let server = args
                .get("server")
                .and_then(|v| v.as_str())
                .ok_or("缺少参数 server（服务器 id 或名称）")?;
            let path = args
                .get("path")
                .and_then(|v| v.as_str())
                .ok_or("缺少参数 path（远程文件绝对路径）")?;
            let (content, size, truncated) =
                ops::remote_read_file(state, server, path, "ai").await?;
            Ok(serde_json::json!({
                "server": server, "path": path,
                "size": size, "truncated": truncated,
                "content": content,
                "note": "内容已脱敏；命中敏感文件保护规则的路径会被直接拒绝"
            }))
        }
        "write_file" => {
            let server = args
                .get("server")
                .and_then(|v| v.as_str())
                .ok_or("缺少参数 server（服务器 id 或名称）")?;
            let path = args
                .get("path")
                .and_then(|v| v.as_str())
                .ok_or("缺少参数 path（远程文件绝对路径）")?;
            let content = args
                .get("content")
                .and_then(|v| v.as_str())
                .ok_or("缺少参数 content（要写入的文本内容）")?;
            let bytes = ops::remote_write_file(state, server, path, content, "ai").await?;
            Ok(serde_json::json!({
                "server": server, "path": path, "bytesWritten": bytes,
                "note": "写入需用户在 ServerDesk 应用内人工批准（120 秒超时）；系统安全相关路径直接拒绝"
            }))
        }
        "list_files" => {
            let server = tool_arg(&args, "server")?;
            let path = tool_arg(&args, "path")?;
            let r = crate::observe::list_files(state, server, path).await?;
            Ok(serde_json::to_value(&r).map_err(|e| e.to_string())?)
        }
        "tail_log" => {
            let server = tool_arg(&args, "server")?;
            let path = tool_arg(&args, "path")?;
            let lines = args.get("lines").and_then(|v| v.as_u64()).unwrap_or(200).clamp(1, 2000) as u32;
            let r = crate::observe::tail_log(state, server, path, lines).await?;
            Ok(serde_json::to_value(&r).map_err(|e| e.to_string())?)
        }
        "log_search" => {
            let server = tool_arg(&args, "server")?;
            let path = tool_arg(&args, "path")?;
            let pattern = tool_arg(&args, "pattern")?;
            let ignore_case = args.get("ignore_case").and_then(|v| v.as_bool()).unwrap_or(false);
            let max = args.get("max_matches").and_then(|v| v.as_u64()).unwrap_or(50).clamp(1, 200) as u32;
            let ctx = args.get("context").and_then(|v| v.as_u64()).unwrap_or(0).min(5) as u32;
            let r = crate::observe::log_search(state, server, path, pattern, ignore_case, max, ctx).await?;
            Ok(serde_json::to_value(&r).map_err(|e| e.to_string())?)
        }
        "list_services" => {
            let server = tool_arg(&args, "server")?;
            let r = crate::observe::list_services(state, server).await?;
            Ok(serde_json::to_value(&r).map_err(|e| e.to_string())?)
        }
        "port_check" => {
            let server = tool_arg(&args, "server")?;
            let port = args.get("port").and_then(|v| v.as_u64()).and_then(|v| u16::try_from(v).ok())
                .filter(|v| *v > 0).ok_or("port 必须是 1–65535 的整数")?;
            let r = crate::observe::port_check(state, server, port).await?;
            Ok(serde_json::to_value(&r).map_err(|e| e.to_string())?)
        }
        "upload_file" => {
            let server = tool_arg(&args, "server")?;
            let local_path = tool_arg(&args, "local_path")?;
            let remote_path = tool_arg(&args, "remote_path")?;
            let bytes = ops::ai_upload_file(state, server, local_path, remote_path).await?;
            Ok(serde_json::json!({
                "bytesUploaded": bytes,
                "note": "本地敏感路径（私钥目录、/etc/shadow 等）直接拒绝；.pem/.env 等可能含凭据的文件需人工批准；远端禁写路径拒绝；其余需人工批准"
            }))
        }
        "download_file" => {
            let server = tool_arg(&args, "server")?;
            let remote_path = tool_arg(&args, "path")?;
            let saved = ops::ai_download_file(state, server, remote_path).await?;
            Ok(serde_json::json!({ "savedTo": saved }))
        }
        "append_file" => {
            let server = tool_arg(&args, "server")?;
            let path = tool_arg(&args, "path")?;
            let content = tool_arg(&args, "content")?;
            let bytes = ops::ai_append_file(state, server, path, content).await?;
            Ok(serde_json::json!({
                "bytesAfterAppend": bytes,
                "note": "仅限已有文件（追加语义）；远端禁写路径拒绝；需人工批准"
            }))
        }
        "restore_file" => {
            let server = tool_arg(&args, "server")?;
            let backup_id = tool_arg(&args, "backup_id")?;
            let bytes = ops::ai_restore_file(state, server, backup_id).await?;
            Ok(serde_json::json!({
                "bytesRestored": bytes,
                "note": "已回滚到写前备份状态（需人工批准）"
            }))
        }
        "list_file_backups" => {
            // 红线 4：每台服务器独立 allow_ai。备份注册表里有远端路径与大小，
            // 未开放 AI 的服务器不得被枚举。
            let allowed: std::collections::HashSet<String> = state
                .store
                .list()?
                .into_iter()
                .filter(|r| r.allow_ai)
                .map(|r| r.id)
                .collect();
            let filter = match args.get("server").and_then(|v| v.as_str()) {
                Some(reference) => {
                    let cfg = ops::load_server_config(state, reference)?;
                    ops::ai_gate(state, &cfg, shared::action::MCP_LIST_FILE_BACKUPS, reference)?;
                    Some(cfg.id)
                }
                None => None,
            };
            let items: Vec<_> = crate::fbackups::list(&state.dir, filter.as_deref())?
                .into_iter()
                .filter(|m| allowed.contains(&m.server_id))
                .collect();
            ops::audit(state, "ai", None, shared::action::MCP_LIST_FILE_BACKUPS, "列出写前备份", "ok");
            Ok(serde_json::to_value(&items).map_err(|e| e.to_string())?)
        }
        "exec_batch" => {
            let command = tool_arg(&args, "command")?;
            let servers: Option<Vec<String>> = match args.get("servers") {
                None => None,
                Some(value) => {
                    let list = value.as_array().ok_or("servers 必须是服务器名称或编号的数组")?;
                    if list.len() > ops::BATCH_MAX {
                        return Err(format!("批量提交最多 {} 个服务器目标", ops::BATCH_MAX).into());
                    }
                    Some(list.iter().map(|item| item.as_str().filter(|s| !s.trim().is_empty())
                        .map(str::to_owned).ok_or("servers 的每个目标都必须是非空字符串"))
                        .collect::<Result<_, _>>()?)
                }
            };
            let group = args.get("group").map(|v| v.as_str().ok_or("group 必须是分组名称")).transpose()?
                .map(String::from);
            let timeout_secs = args.get("timeout_secs").and_then(|v| v.as_u64()).unwrap_or(30);
            if servers.is_none() && group.is_none() {
                return Err("缺少参数 servers（数组）或 group（分组名）".into());
            }
            ops::exec_batch(state, servers.as_deref(), group.as_deref(), command, timeout_secs).await
        }
        _ => Err("未知 MCP 工具".into()),
    }
}

#[cfg(test)]
mod call_tests {
    use super::*;
    use serde_json::json;

    #[cfg(unix)]
    #[test]
    fn token_has_owner_only_permissions_on_start_and_rotation() {
        use std::os::unix::fs::PermissionsExt;
        let path = std::env::temp_dir().join(format!("sd-token-{}", uuid::Uuid::new_v4()));
        write_token(&path, "first").unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        write_token(&path, "next").unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "next");
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn duplicate_call_returns_the_original_status_without_reexecution() {
        for status in ["success", "running", "failed", "unknown"] {
            let receipt = json!({"requestId":"id", "tool":"read_file", "status":status});
            let response = duplicate_response("read_file", receipt.clone());
            assert!(response.ok);
            assert_eq!(response.status.as_deref(), Some(status));
            assert_eq!(response.data["status"], status);
            assert_eq!(response.data["duplicate"], true);
            let conflict = duplicate_response("write_file", receipt);
            assert!(!conflict.ok);
            assert_eq!(conflict.status.as_deref(), Some("rejected"));
        }
    }

    #[tokio::test]
    async fn checkpoint_closes_all_batch_copies_at_deadline_or_completion() {
        let call = CallContext { id: "id".into(), deadline: Instant::now() + Duration::from_secs(30),
            dispatch: Arc::new(AtomicU8::new(0)) };
        with_call(Some(call.clone()), async {
            assert_eq!(request_id().as_deref(), Some("id"));
            assert!(remaining_budget().unwrap() > Duration::ZERO);
            assert_eq!(call.dispatch.load(Ordering::Acquire), 0);
            tokio::spawn(with_call(current_call(), async { dispatch_checkpoint() })).await.unwrap().unwrap();
            assert_eq!(call.dispatch.fetch_or(CLOSED, Ordering::AcqRel), DISPATCHED);
            assert_eq!(remaining_budget(), Some(Duration::ZERO));
            assert!(dispatch_checkpoint().is_err());
        }).await;
        let expired = CallContext { deadline: Instant::now(), dispatch: Arc::new(AtomicU8::new(0)), ..call };
        with_call(Some(expired.clone()), async {
            assert!(dispatch_checkpoint().is_err());
            assert_eq!(expired.dispatch.load(Ordering::Acquire), 0);
        }).await;
        assert!(dispatch_checkpoint().is_ok());
    }

    #[test]
    fn status_covers_all_command_tools_and_every_batch_target() {
        for tool in ["exec_command","server_status","tail_log","list_files","list_services","port_check","log_search"] {
            assert_eq!(result_status(tool, &json!({"exitCode":0})), "success");
            assert_eq!(result_status(tool, &json!({"exitCode":2})), "failed");
            assert_eq!(result_status(tool, &json!({"exitCode":0,"timedOut":true})), "timeout");
            assert_eq!(result_status(tool, &json!({"exitCode":null})), "unknown");
        }
        assert_eq!(result_status("exec_batch", &json!({"results":[{"status":"timeout"}]})), "timeout");
        assert_eq!(result_status("exec_batch", &json!({"results":[{"status":"success"},{"status":"failed"}]})), "partial");
    }

    #[test]
    fn redacts_nested_result_values_and_keeps_protocol_status() {
        let mut value = json!({"status":"success","results":[{"name":"secret","stderr":"secret","status":"unknown"}]});
        sanitize_data(&mut value, &|_| "已隐藏".into());
        assert_eq!(value,json!({"status":"success","results":[{"name":"已隐藏","stderr":"已隐藏","status":"unknown"}]}));
    }
}
