//! ServerDesk MCP sidecar：stdio MCP Server（newline-delimited JSON-RPC 2.0）。
//!
//! 职责：协议桥。把 tools/call 转发到主应用的本地 IPC（127.0.0.1 + Bearer token），
//! 全部安全策略（高危拦截/审批/审计/脱敏/凭据保密）由主应用执行。
//! sidecar 不读取数据库、不持有凭据；应用未运行或保险库锁定时工具调用返回明确错误。
//!
//! 工具：共 23 个（清单见 `tools_json()`，与 `shared::MCP_TOOL_NAMES` 保持一致）
//!
//! 接入示例（Claude Desktop / Cursor 等客户端配置）：
//! { "mcpServers": { "serverdesk": { "command": "/path/to/serverdesk-mcp", "args": [] } } }

use serde_json::{json, Value};
use shared::{IpcRequest, IpcResponse};
use std::path::PathBuf;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::task::JoinSet;
use tokio::time::Duration;

// 桌面先按共享截止时间停止操作，留出回传终态的时间。
const RESPONSE_GRACE: Duration = Duration::from_secs(3);
// 每个客户端单独限制在途调用。查询回执的名额独立，避免审批占满工作位。
const MAX_CALLS: usize = 4;
const MAX_QUERIES: usize = 2;

/// 进程级会话 id：同一次 MCP 客户端会话的调用在审计中聚合
static SESSION: std::sync::OnceLock<String> = std::sync::OnceLock::new();
fn session_id() -> String {
    SESSION.get().cloned().unwrap_or_default()
}

#[tokio::main]
async fn main() {
    let dir = match shared::data_dir() {
        Some(d) => d,
        None => {
            eprintln!("无法定位 ServerDesk 数据目录");
            std::process::exit(1);
        }
    };
    let _ = SESSION.set(format!(
        "s-{}",
        &uuid::Uuid::new_v4().simple().to_string()[..12]
    ));
    eprintln!(
        "serverdesk-mcp v{} 就绪（等待 MCP 客户端初始化）",
        env!("CARGO_PKG_VERSION")
    );

    let input = BufReader::new(tokio::io::stdin());
    let result = serve(input, tokio::io::stdout(), move |msg, available| {
        let dir = dir.clone();
        async move { handle_msg(&dir, msg, available).await }
    }).await;
    if result.is_err() {
        eprintln!("MCP 标准输入输出已中断");
    }
}

/// 按 JSON-RPC id 独立应答。只有这里写 stdout，保证多条响应不会交错。
/// 读到 EOF 后仍回传已经接收的任务结果，超额调用明确拒绝，不排入无界队列。
async fn serve<R, W, F, Fut>(input: R, mut output: W, handle: F) -> std::io::Result<()>
where
    R: AsyncBufRead + Unpin,
    W: AsyncWrite + Unpin,
    F: Fn(Value, bool) -> Fut,
    Fut: std::future::Future<Output = Option<Value>> + Send + 'static,
{
    let mut lines = input.lines();
    let mut eof = false;
    let mut calls = JoinSet::new();
    let mut queries = JoinSet::new();
    loop {
        let reply = tokio::select! {
            biased;
            // 优先收取完成的结果，释放名额。next_line 在被打断时保留未读完的行。
            Some(done) = calls.join_next(), if !calls.is_empty() => done.map_err(std::io::Error::other)?,
            Some(done) = queries.join_next(), if !queries.is_empty() => done.map_err(std::io::Error::other)?,
            line = lines.next_line(), if !eof => {
                let Some(line) = line? else {
                    eof = true;
                    continue;
                };
                let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue; };
                if msg["method"] == "tools/call" {
                    if msg.get("id").is_none() { continue; }
                    let (jobs, max) = if msg["params"]["name"] == "get_call_status" {
                        (&mut queries, MAX_QUERIES)
                    } else {
                        (&mut calls, MAX_CALLS)
                    };
                    if jobs.len() < max {
                        jobs.spawn(handle(msg, true));
                        continue;
                    }
                    handle(msg, false).await
                } else {
                    // ping、初始化、工具清单均为本地操作，无需等待 IPC。
                    handle(msg, true).await
                }
            }
            else => break,
        };
        if let Some(reply) = reply {
            let mut bytes = serde_json::to_vec(&reply)?;
            bytes.push(b'\n');
            output.write_all(&bytes).await?;
            output.flush().await?;
        }
    }
    Ok(())
}

/// MCP 工具清单。与 `shared::MCP_TOOL_NAMES` 必须一致（单测守护）。
fn tools_json() -> Value {
    let mut tools = json!(
[
                {
                    "name": "list_servers",
                    "description": "列出已录入的服务器（名称/地址/用户名等元信息；绝不包含密码或私钥）",
                    "inputSchema": { "type": "object", "properties": {}, "required": [] }
                },
                {
                    "name": "exec_command",
                    "description": "在指定服务器上执行 shell 命令。经过安全管线：凭据泄露类命令直接拒绝；高危命令需用户在 ServerDesk 应用内人工批准（120 秒超时）；输出自动脱敏。",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "server": { "type": "string", "description": "服务器 id 或精确名称" },
                            "command": { "type": "string", "description": "要执行的命令" },
                            "timeout_secs": { "type":"integer", "minimum":1, "maximum":300, "description": "超时秒数（1-300，默认 30）" }
                        },
                        "required": ["server", "command"]
                    }
                },
                {
                    "name": "server_status",
                    "description": "只读探查服务器状态：uptime / CPU 核数 / 内存 / 根分区磁盘 / 负载",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "server": { "type": "string", "description": "服务器 id 或精确名称" }
                        },
                        "required": ["server"]
                    }
                },
                {
                    "name": "list_files",
                    "description": "列出远程目录内容（ls -lah，最多 200 条）。命中敏感路径保护规则的目录会被拒绝。",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "server": { "type": "string", "description": "服务器 id 或精确名称" },
                            "path": { "type": "string", "description": "远程目录绝对路径" }
                        },
                        "required": ["server", "path"]
                    }
                },
                {
                    "name": "tail_log",
                    "description": "读取远程日志文件尾部（1-2000 行，默认 200），适合排查服务故障而不撑爆上下文。敏感路径保护生效。",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "server": { "type": "string", "description": "服务器 id 或精确名称" },
                            "path": { "type": "string", "description": "远程日志文件绝对路径" },
                            "lines": { "type":"integer", "minimum":1, "maximum":2000, "description": "尾部行数（默认 200，上限 2000）" }
                        },
                        "required": ["server", "path"]
                    }
                },
                {
                    "name": "log_search",
                    "description": "在远程日志中检索（grep，最多 200 个匹配、上下文 0-5 行）。敏感路径保护生效。",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "server": { "type": "string", "description": "服务器 id 或精确名称" },
                            "path": { "type": "string", "description": "远程日志文件绝对路径" },
                            "pattern": { "type": "string", "description": "检索文本（字面量，非正则）" },
                            "ignore_case": { "type": "boolean", "description": "忽略大小写（默认 false）" },
                            "max_matches": { "type":"integer", "minimum":1, "maximum":200, "description": "最大匹配数（默认 50，上限 200）" },
                            "context": { "type":"integer", "minimum":0, "maximum":5, "description": "上下文行数（默认 0，上限 5）" }
                        },
                        "required": ["server", "path", "pattern"]
                    }
                },
                {
                    "name": "list_services",
                    "description": "列出远程服务器的服务状态表（systemd/service），只读。",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "server": { "type": "string", "description": "服务器 id 或精确名称" }
                        },
                        "required": ["server"]
                    }
                },
                {
                    "name": "port_check",
                    "description": "检查远程服务器指定端口的监听状态（ss/netstat），只读。",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "server": { "type": "string", "description": "服务器 id 或精确名称" },
                            "port": { "type":"integer", "minimum":1, "maximum":65535, "description": "端口号（1-65535）" }
                        },
                        "required": ["server", "port"]
                    }
                },
                {
                    "name": "upload_file",
                    "description": "把本机（ServerDesk 所在电脑）文件上传到服务器。本地敏感路径（私钥目录、/etc/shadow 等）直接拒绝；.pem/.env 等可能含凭据的文件需用户人工批准；远端禁写路径直接拒绝；其余同样需用户人工批准（120 秒超时）。上限 512MB。",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "server": { "type": "string", "description": "服务器 id 或精确名称" },
                            "local_path": { "type": "string", "description": "本机文件绝对路径" },
                            "remote_path": { "type": "string", "description": "远端目标文件绝对路径（覆盖写）" }
                        },
                        "required": ["server", "local_path", "remote_path"]
                    }
                },
                {
                    "name": "download_file",
                    "description": "把服务器文件下载到本机受管下载目录（ai_downloads/，不能写任意本地路径），上限 100MB。远端敏感路径直接拒绝。返回 savedTo 本地路径。",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "server": { "type": "string", "description": "服务器 id 或精确名称" },
                            "path": { "type": "string", "description": "远端文件绝对路径" }
                        },
                        "required": ["server", "path"]
                    }
                },
                {
                    "name": "append_file",
                    "description": "向远程已有文件追加文本内容（不存在则拒绝，新建用 write_file；自动补换行）。远端禁写路径直接拒绝；其余需人工批准。上限 512KB。",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "server": { "type": "string", "description": "服务器 id 或精确名称" },
                            "path": { "type": "string", "description": "远端文件绝对路径" },
                            "content": { "type": "string", "description": "要追加的文本" }
                        },
                        "required": ["server", "path", "content"]
                    }
                },
                {
                    "name": "restore_file",
                    "description": "把远程文件回滚到某份写前备份（write_file 会自动备份原文件）。需人工批准。先用 list_file_backups 查 backup_id。",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "server": { "type": "string", "description": "服务器 id 或精确名称" },
                            "backup_id": { "type": "string", "description": "备份 id（来自 list_file_backups）" }
                        },
                        "required": ["server", "backup_id"]
                    }
                },
                {
                    "name": "list_file_backups",
                    "description": "列出 AI 写文件操作自动生成的写前备份（新→旧），可按服务器过滤。返回 id/path/size/ts。",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "server": { "type": "string", "description": "可选：按服务器 id 过滤" }
                        },
                        "required": []
                    }
                },
                {
                    "name": "exec_batch",
                    "description": "在多台服务器上批量执行同一条命令（最多 20 台，并发 5）。命令经安全管线一次判定/一次人工批准；每台独立检查 allow_ai 并逐台审计；输出已脱敏（每台截断至 4KB）。用 group（分组名）或 servers（id/名称数组）选目标。",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "group": { "type": "string", "description": "按分组选目标（如 prod）" },
                            "servers": { "type": "array", "maxItems":20, "items": { "type": "string" }, "description": "或按服务器 id/名称列表选目标" },
                            "command": { "type": "string", "description": "要在每台服务器执行的命令" },
                            "timeout_secs": { "type":"integer", "minimum":5, "maximum":120, "description": "单台超时秒数（5-120，默认 30）" }
                        },
                        "required": ["command"]
                    }
                },
                {
                    "name": "read_file",
                    "description": "读取远程服务器上的文本文件（上限 512KB，内容自动脱敏）。含凭据/敏感信息的路径（私钥、/etc/shadow、.env 等）会被直接拒绝。",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "server": { "type": "string", "description": "服务器 id 或精确名称" },
                            "path": { "type": "string", "description": "远程文件绝对路径" }
                        },
                        "required": ["server", "path"]
                    }
                },
                {
                    "name": "write_file",
                    "description": "写入远程服务器上的文本文件（上限 1MB，整文件覆盖）。需要用户在 ServerDesk 应用内人工批准（120 秒超时自动拒绝）；系统安全相关路径（sshd_config、authorized_keys、shell 配置等）直接拒绝。",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "server": { "type": "string", "description": "服务器 id 或精确名称" },
                            "path": { "type": "string", "description": "远程文件绝对路径" },
                            "content": { "type": "string", "description": "要写入的完整文本内容（覆盖原文件）" }
                        },
                        "required": ["server", "path", "content"]
                    }
                }
            ]
    );
    let entries = tools.as_array_mut().unwrap();
    entries.push(json!({
        "name": "inspect_health",
        "description": "优先用于 Linux 多机巡检和处理后复查。默认 inbox 只读本机已有异常及恢复记录，不发起 SSH；check 必须指定 1 到 20 个服务器 ID 或一个精确分组。每台只读采集六项指标，返回与历史的变化、缺测和排查方向。严格分组请单独使用 server_status。不要把缺测或旧快照当作当前正常；处理后用新调用编号再次 check 核实。",
        "inputSchema": {
            "type":"object", "additionalProperties":false,
            "properties":{
                "mode":{"type":"string","enum":["inbox","check"],"default":"inbox"},
                "servers":{"type":"array","items":{"type":"string","minLength":1,"maxLength":128},"minItems":1,"maxItems":20,"uniqueItems":true,"description":"使用 list_servers 返回的资产 ID，不能与 group 同传"},
                "group":{"type":"string","minLength":1,"maxLength":128,"description":"精确分组名，check 最多 20 台"},
                "baseline_id":{"type":"integer","minimum":1,"description":"单机 check 可指定此前 latest.id。返回同一资产处置前后的异常变化，避免中间巡检影响基准。"},
                "offset":{"type":"integer","minimum":0,"description":"仅 inbox 可用，按 nextOffset 继续查询"}
            }
        }
    }));
    let targets=json!({"type":"array","minItems":1,"maxItems":8,"uniqueItems":true,
        "items":{"type":"string","minLength":1,"maxLength":128},"description":"明确选择 list_servers 中 1 至 8 个资产 ID"});
    entries.push(json!({
        "name":"investigate",
        "description":"对已授权的 Linux 主机实时排查。先读取基线、登记服务和端口，再按证据追加至多四种固定探针。full 固定覆盖负载、内存、根分区和服务。区分直接观测、关联和待核实假设，返回处置建议与复核条件。只读，不调用额外模型。处理后用新调用编号和 verify 复核。",
        "inputSchema":{"type":"object","additionalProperties":false,"required":["servers"],"properties":{
            "servers":targets,"focus":{"type":"string","enum":["general","full","cpu","memory","storage","services","verify"],"default":"general"}
        }}
    }));
    entries.push(json!({
        "name":"list_incidents",
        "description":"只读取本机事件、基于历史的容量预警、复发记录和已确认的复盘分类。默认只列未恢复事件，最多 24 条。预警为趋势外推，同时发生不能证明因果。",
        "inputSchema":{"type":"object","additionalProperties":false,"required":["servers"],"properties":{
            "servers":targets,"include_resolved":{"type":"boolean","default":false},"offset":{"type":"integer","minimum":0}
        }}
    }));
    entries.push(json!({
        "name":"service_topology",
        "description":"只读取本机已登记应用、服务 ID、最新状态和依赖。仅展示指定主机间的关系。缺测时先用 investigate 更新，不推测隐藏节点。",
        "inputSchema":{"type":"object","additionalProperties":false,"required":["servers"],"properties":{"servers":targets}}
    }));
    let target=json!({"type":"string","minLength":1,"maxLength":128,"description":"主机资产 ID"});
    let service=json!({"type":"string","format":"uuid","description":"service_topology 返回的服务 ID"});
    entries.push(json!({
        "name":"plan_recovery",
        "description":"只读检查已登记服务，生成需人工批准的单次启动预演，五分钟有效。存在阻断项时没有 planId。请先说明副作用及回退条件，不得绕过限制。",
        "inputSchema":{"type":"object","additionalProperties":false,"required":["server","service_id"],
            "properties":{"server":target,"service_id":service}}
    }));
    entries.push(json!({
        "name":"apply_recovery",
        "description":"仅当用户明确要求恢复已登记且停止的业务服务时，提交本次预演到人工审批。审批后再核对现场，启动并验证主进程监听状态。仅当同一实例持续未监听时按授权停止回退。结果未知时禁止重试，请查询原调用编号并复核。",
        "inputSchema":{"type":"object","additionalProperties":false,"required":["server","service_id","plan_id"],
            "properties":{"server":target,"service_id":service,"plan_id":{"type":"string","format":"uuid","description":"本次预演返回的 planId"}}}
    }));
    for entry in entries.iter_mut() {
        entry["inputSchema"]["properties"]["request_id"] = json!({
            "type": "string", "format": "uuid",
            "description": "可选。调用前生成并保存唯一 UUID，七天内同一编号只执行一次。断线后用 get_call_status 查询。"
        });
    }
    entries.push(json!({
        "name": "get_call_status",
        "description": "用调用编号查询最近七天的执行状态。结果仅含状态和工具名。未找到回执时应人工核对。查询不会重新执行原操作。",
        "inputSchema": { "type": "object", "properties": {
            "request_id": {"type":"string","format":"uuid","description":"待查询的原始调用编号"}
        }, "required":["request_id"] }
    }));
    tools
}

/// 处理一条 MCP 消息；返回需要回发的 JSON-RPC 应答（通知类返回 None）。
async fn handle_msg(dir: &PathBuf, msg: Value, available: bool) -> Option<Value> {
    let method = msg.get("method").and_then(|m| m.as_str())?;
    let id = msg.get("id").cloned();
    let params = msg.get("params").cloned().unwrap_or(Value::Null);

    // 无 id 的消息按通知处理（不应答）
    let reply = |result: Result<Value, (i64, String)>| -> Option<Value> {
        let id = id.clone()?;
        Some(match result {
            Ok(v) => json!({ "jsonrpc": "2.0", "id": id, "result": v }),
            Err((code, message)) => json!({
                "jsonrpc": "2.0", "id": id,
                "error": { "code": code, "message": message }
            }),
        })
    };

    match method {
        "initialize" => {
            let requested = params
                .get("protocolVersion")
                .and_then(|v| v.as_str())
                .unwrap_or("2024-11-05")
                .to_string();
            reply(Ok(json!({
                "protocolVersion": requested,
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "serverdesk", "version": env!("CARGO_PKG_VERSION") }
            })))
        }
        "notifications/initialized" | "initialized" => None,
        "tools/list" => reply(Ok(json!({ "tools": tools_json() }))),
        "tools/call" => {
            if id.is_none() {
                return None;
            }
            let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let mut args = params.get("arguments").cloned().unwrap_or(Value::Null);
            // 查询工具的 request_id 指向被查的调用，与本次查询的编号不同。
            let supplied = if name == "get_call_status" { None } else {
                args.as_object_mut().and_then(|obj| obj.remove("request_id"))
            };
            let tracked = supplied.is_some();
            let request_id = match supplied {
                Some(raw) => match raw.as_str().and_then(|s| uuid::Uuid::parse_str(s).ok()) {
                    Some(id) => id,
                    None => return reply(Err((-32602, "request_id 必须是 UUID".into()))),
                },
                None => uuid::Uuid::new_v4(),
            }.to_string();
            let resp = if available {
                call_app(dir, name, &args, &request_id, tracked).await
            } else {
                IpcResponse {
                    status: Some("not_dispatched".into()),
                    ..IpcResponse::err("当前客户端并发调用已达上限，本次请求未下发，请稍后重试")
                }
            };
            let status = resp.status.as_deref().unwrap_or("untracked");
            let is_error = !resp.ok || !matches!(status, "success" | "untracked");
            let message = if resp.ok {
                serde_json::to_string_pretty(&resp.data).unwrap_or_default()
            } else {
                let error = resp.error.as_deref().unwrap_or("主应用未返回错误说明");
                format!("{error}（调用编号 {request_id}，状态 {status}）")
            };
            let mut text = json!({
                "content": [{ "type": "text", "text": message }],
                "_meta": {"requestId": request_id, "status": status}
            });
            if is_error {
                text["isError"] = json!(true);
                if resp.ok {
                    text["content"].as_array_mut().unwrap().push(json!({
                        "type":"text", "text": format!("调用编号 {request_id}，状态 {status}。可用 get_call_status 查询回执")
                    }));
                }
            }
            reply(Ok(text))
        }
        "ping" => reply(Ok(json!({}))),
        other => reply(Err((-32601, format!("未知方法: {other}")))),
    }
}

/// 读取端口/token 并调用主应用 IPC（每次调用都重读，兼容应用重启换端口）。
async fn call_app(dir: &PathBuf, tool: &str, args: &Value, id: &str, tracked: bool) -> IpcResponse {
    let mut sent = false;
    let budget = shared::call_budget(tool, args);
    let deadline = tokio::time::Instant::now() + budget;
    let deadline_ms = shared::unix_ms().saturating_add(budget.as_millis() as u64);
    let exchange = async {
        let port_path = dir.join("ipc-port");
        let token_path = dir.join("ipc-token");
        let port: u16 = std::fs::read_to_string(&port_path)
            .map_err(|_| "ServerDesk 应用未运行（无法读取 ipc-port）；请先启动 ServerDesk".to_string())?
            .trim()
            .parse()
            .map_err(|_| "ipc-port 内容损坏".to_string())?;
        let token = std::fs::read_to_string(&token_path)
            .map_err(|_| "无法读取 ipc-token（请确认由同一用户运行）".to_string())?
            .trim()
            .to_string();

        let body = serde_json::to_vec(&IpcRequest {
            // 显式请求去重的客户端需要主程序支持。旧版遇到此工具名会安全拒绝。
            tool: if tracked { format!("tracked/{tool}") } else { tool.to_string() },
            request_id: Some(id.to_owned()),
            deadline_ms: Some(deadline_ms),
            args: args.clone(),
            session: session_id(),
        })
        .map_err(|e| e.to_string())?;

        let mut stream =
            tokio::time::timeout(Duration::from_secs(5), TcpStream::connect(("127.0.0.1", port)))
                .await
                .map_err(|_| "连接主应用超时".to_string())?
                .map_err(|e| format!("连接主应用失败（请确认 ServerDesk 正在运行）：{e}"))?;

        let req = format!(
            "POST / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream
            .write_all(req.as_bytes())
            .await
            .map_err(|e| e.to_string())?;
        // 发送完整请求体之前的 I/O 错误也可能发生在对端已收到时，保守报告未知。
        sent = true;
        stream.write_all(&body).await.map_err(|e| e.to_string())?;

        let mut raw = Vec::new();
        stream.take(8 * 1024 * 1024).read_to_end(&mut raw).await
            .map_err(|e| format!("读取响应失败: {e}"))?;

        let split = raw
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .ok_or("响应格式错误")?;
        let body = &raw[split + 4..];
        let resp: IpcResponse = serde_json::from_slice(body).map_err(|e| format!("响应解析失败: {e}"))?;
        if tracked && resp.status.is_none() {
            return Ok(IpcResponse { status: Some("not_dispatched".into()),
                ..IpcResponse::err("当前桌面版本不支持带编号的调用，请升级 ServerDesk") });
        }
        Ok::<_, String>(resp)
    };
    match tokio::time::timeout_at(deadline + RESPONSE_GRACE, exchange).await {
        Ok(Ok(resp)) => resp,
        failed => {
            let message = match failed {
                Ok(Err(e)) => e,
                _ => "等待桌面应用回执超时".into(),
            };
            let (status, message) = if sent {
                ("unknown", format!("{message}。请用 get_call_status 查询原编号；避免重复执行"))
            } else { ("not_dispatched", message) };
            IpcResponse { status: Some(status.into()), ..IpcResponse::err(message) }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 工具清单必须与共享契约一致：新增/删除工具时两边一起改，否则这里会红。
    #[test]
    fn tools_match_shared_contract() {
        let listed: Vec<String> = tools_json()
            .as_array()
            .expect("tools 数组")
            .iter()
            .map(|t| t["name"].as_str().expect("工具名").to_string())
            .collect();
        let expected: Vec<String> = shared::MCP_TOOL_NAMES.iter().map(|s| s.to_string()).collect();
        assert_eq!(listed, expected, "sidecar 工具清单与 shared::MCP_TOOL_NAMES 不一致");
        assert_eq!(listed.len(), 23, "README 承诺 23 个工具");
    }
    #[tokio::test]
    async fn unavailable_app_returns_stable_id_and_undispatched_status() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let id = uuid::Uuid::new_v4().to_string();
        let call = json!({"id":"rpc-1","method":"tools/call","params":{
            "name":"exec_command","arguments":{"request_id":id,"command":"uptime","server":"test"}
        }});
        let result = handle_msg(&dir, call, true).await.unwrap()["result"].clone();
        assert_eq!(result["_meta"],json!({"requestId":id,"status":"not_dispatched"}));
        assert_eq!(result["isError"],true);
        assert!(result["content"][0]["text"].as_str().unwrap().contains(&id));
    }

    #[test]
    fn call_budgets_include_approval_and_maximum_execution() {
        assert!(shared::call_budget("exec_command", &json!({"timeout_secs":300})).as_secs() >= 420);
        assert!(shared::call_budget("exec_batch", &json!({"timeout_secs":120})).as_secs() >= 600);
        assert_eq!(shared::call_budget("get_call_status", &Value::Null).as_secs(),15);
    }

    /// 用信号量模拟审批和查询等待，不依赖真实桌面、网络或定时竞态。
    async fn assert_concurrency_limit(slow_tool: &str, limit: usize, fast_tool: &str) {
        use std::sync::Arc;
        use tokio::sync::Semaphore;

        let request_id = uuid::Uuid::new_v4().to_string();
        let mut input = String::from("{\"method\":\"notifications/initialized\"}\n");
        for id in 0..limit {
            let call = json!({"id":id,"method":"tools/call","params":{"name":slow_tool}});
            input.push_str(&format!("{call}\n"));
        }
        let extra = json!({"id":"full","method":"tools/call","params":{
            "name":slow_tool,"arguments":{"request_id":request_id}
        }});
        let fast = json!({"id":"fast","method":"tools/call","params":{"name":fast_tool}});
        let ping = json!({"id":"heartbeat","method":"ping"});
        input.push_str(&format!("{extra}\n{fast}\n{ping}\n"));
        let gate = Arc::new(Semaphore::new(0));
        let (reader, writer) = tokio::io::duplex(4096);
        let server = serve(input.as_bytes(), writer, |msg, available| {
            let gate = Arc::clone(&gate);
            let slow = msg["params"]["name"] == slow_tool;
            async move {
                if available && msg["method"] == "tools/call" {
                    if slow { gate.acquire().await.unwrap().forget(); }
                    return Some(json!({"id":msg["id"],"result":{"ok":true}}));
                }
                handle_msg(&PathBuf::new(), msg, available).await
            }
        });
        let client = async {
            let mut lines = BufReader::new(reader).lines();
            let mut received = std::collections::HashMap::new();
            for _ in 0..3 {
                let line = lines.next_line().await.unwrap().unwrap();
                let msg: Value = serde_json::from_str(&line).unwrap();
                received.insert(msg["id"].as_str().unwrap().to_owned(), msg["result"].clone());
            }
            assert_eq!(received["heartbeat"], json!({}));
            assert_eq!(received["fast"]["ok"], true);
            assert_eq!(received["full"]["isError"], true);
            assert_eq!(received["full"]["_meta"]["status"], "not_dispatched");
            if slow_tool != "get_call_status" {
                assert_eq!(received["full"]["_meta"]["requestId"], request_id);
            }
            // 输入已结束，已接收的在途调用仍应各有一条完整应答。
            gate.add_permits(limit);
            let mut ids = Vec::new();
            while let Some(line) = lines.next_line().await.unwrap() {
                let msg: Value = serde_json::from_str(&line).unwrap();
                ids.push(msg["id"].as_u64().unwrap() as usize);
            }
            ids.sort_unstable();
            assert_eq!(ids, (0..limit).collect::<Vec<_>>());
        };
        tokio::time::timeout(Duration::from_secs(3), async {
            let (done, ()) = tokio::join!(server, client);
            done.unwrap();
        }).await.expect("等待中的工具不应阻塞心跳或另一类请求");
    }

    #[tokio::test]
    async fn approvals_do_not_block_status_queries_or_ping() {
        assert_concurrency_limit("exec_command", MAX_CALLS, "get_call_status").await;
    }

    #[tokio::test]
    async fn queries_are_bounded_independently() {
        assert_concurrency_limit("get_call_status", MAX_QUERIES, "list_servers").await;
    }

}
