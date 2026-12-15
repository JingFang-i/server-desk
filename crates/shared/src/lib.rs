//! 跨进程共享类型：服务器资产模型、工具契约、IPC 协议。
//! 主应用（Tauri）与 MCP sidecar 共同依赖本 crate，保证契约一致。

use serde::{Deserialize, Serialize};

/// 服务器资产（前端与 sidecar 共用的标准形态）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerConfig {
    pub id: String,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub auth: AuthMethod,
    #[serde(default)]
    pub group: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default = "default_true")]
    pub allow_ai: bool,
    pub created_at: String,
    pub updated_at: String,
}

fn default_true() -> bool {
    true
}

/// 认证方式：账密 或 SSH 私钥。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum AuthMethod {
    #[serde(rename_all = "camelCase")]
    Password {
        password: String,
    },
    #[serde(rename_all = "camelCase")]
    Key {
        private_key: String,
        passphrase: Option<String>,
    },
}

impl AuthMethod {
    pub fn kind(&self) -> &'static str {
        match self {
            AuthMethod::Password { .. } => "password",
            AuthMethod::Key { .. } => "key",
        }
    }
}

/// 连接测试结果（M1 为 TCP 层探测，M2 升级为完整 SSH 认证测试）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TestResult {
    pub ok: bool,
    pub latency_ms: Option<u64>,
    pub message: String,
}

// ---------- MCP sidecar ⇄ 主应用 的本地 IPC 契约 ----------

/// sidecar → 主应用 的工具调用请求（经 127.0.0.1 HTTP + Bearer token）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IpcRequest {
    pub tool: String,
    #[serde(default)]
    pub args: serde_json::Value,
    /// sidecar 进程级会话 id（同一次 MCP 客户端会话聚合审计用）
    #[serde(default)]
    pub session: String,
    #[serde(default)]
    pub request_id: Option<String>,
    #[serde(default)]
    pub deadline_ms: Option<u64>,
}

/// 主应用 → sidecar 的统一应答。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IpcResponse {
    pub ok: bool,
    #[serde(default)]
    pub data: serde_json::Value,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
}

impl IpcResponse {
    pub fn ok(data: serde_json::Value) -> Self {
        Self { ok: true, data, error: None, status: None }
    }
    pub fn err(msg: impl Into<String>) -> Self {
        Self { ok: false, data: serde_json::Value::Null, error: Some(msg.into()), status: None }
    }
}


/// 命令执行结果由远端退出码和本地计时器共同决定。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandOutcome {
    Succeeded,
    Failed,
    TimedOut,
    Unknown,
}

impl CommandOutcome {
    pub fn from_exit(exit_code: Option<u32>, timed_out: bool) -> Self {
        match (exit_code, timed_out) {
            (_, true) => Self::TimedOut,
            (Some(0), false) => Self::Succeeded,
            (Some(_), false) => Self::Failed,
            (None, false) => Self::Unknown,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Succeeded => "success",
            Self::Failed => "failed",
            Self::TimedOut => "timeout",
            Self::Unknown => "unknown",
        }
    }
}

/// 同机两进程交换绝对截止时间，在各自进程内换算为单调时钟。
pub fn unix_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default().as_millis() as u64
}

/// 包括语义审查、人工审批、建连和执行。批量最多 20 台、并发 5 台。
pub fn call_budget(tool: &str, args: &serde_json::Value) -> std::time::Duration {
    // 预留 120 秒审批，余量覆盖模型审查与连接建立。文件传输另留 I/O 预算。
    let timeout = args.get("timeout_secs").and_then(|v| v.as_u64()).unwrap_or(30);
    let secs = match tool {
        "list_servers" | "list_file_backups" | "get_call_status" => 15,
        "exec_command" => 180 + timeout.clamp(1, 300),
        "exec_batch" => 180 + 4 * (30 + timeout.clamp(5, 120)),
        "inspect_health" if args.get("mode").and_then(|v|v.as_str()) == Some("check") => 120,
        "inspect_health" => 15,
        "investigate" => 360,
        "list_incidents" | "service_topology" => 15,
        "plan_recovery" => 40,
        "apply_recovery" => 360,
        "upload_file" | "download_file" | "write_file" | "append_file" | "restore_file" => 600,
        _ => 180,
    };
    std::time::Duration::from_secs(secs)
}

/// 应用数据目录（主应用 Tauri app_data_dir 与 sidecar 推导保持一致）。
pub fn data_dir() -> Option<std::path::PathBuf> {
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME")
            .map(|h| std::path::PathBuf::from(h).join("Library/Application Support/com.qsmx.serverdesk"))
    }
    #[cfg(target_os = "windows")]
    {
        dirs::data_dir().map(|dir| dir.join("com.qsmx.serverdesk"))
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::env::var_os("HOME").map(|h| {
            let mut p = match std::env::var_os("XDG_DATA_HOME") {
                Some(x) => std::path::PathBuf::from(x),
                None => {
                    let mut p = std::path::PathBuf::from(h);
                    p.push(".local/share");
                    p
                }
            };
            p.push("com.qsmx.serverdesk");
            p
        })
    }
}

/// MCP 工具名清单（顺序即 sidecar `tools/list` 的返回顺序）。
///
/// AGENTS.md 要求「新增工具时同步更新 sidecar → 共享契约 → guard 管线」；
/// 把清单放在这里，sidecar 的单测会逐一比对，漏改一处就会失败。
pub const MCP_TOOL_NAMES: &[&str] = &[
    "list_servers",
    "exec_command",
    "server_status",
    "list_files",
    "tail_log",
    "log_search",
    "list_services",
    "port_check",
    "upload_file",
    "download_file",
    "append_file",
    "restore_file",
    "list_file_backups",
    "exec_batch",
    "read_file",
    "write_file",
    "inspect_health",
    "investigate",
    "list_incidents",
    "service_topology",
    "plan_recovery",
    "apply_recovery",
    "get_call_status",
];

/// 审计动作名（单一来源）。Rust 写入、`api/index.ts` 的 `AuditAction`、前端筛选共用这一套。
/// 新增动作时必须同时更新：本清单 → TS 类型 → 前端按动作筛选的地方。
pub mod action {
    pub const MCP_EXEC_COMMAND: &str = "mcp_exec_command";
    pub const MCP_EXEC_BATCH: &str = "mcp_exec_batch";
    pub const MCP_READ_FILE: &str = "mcp_read_file";
    pub const MCP_WRITE_FILE: &str = "mcp_write_file";
    pub const MCP_APPEND_FILE: &str = "mcp_append_file";
    pub const MCP_UPLOAD_FILE: &str = "mcp_upload_file";
    pub const MCP_DOWNLOAD_FILE: &str = "mcp_download_file";
    pub const MCP_RESTORE_FILE: &str = "mcp_restore_file";
    pub const MCP_LIST_FILE_BACKUPS: &str = "mcp_list_file_backups";
    pub const MCP_LIST_FILES: &str = "mcp_list_files";
    pub const MCP_TAIL_LOG: &str = "mcp_tail_log";
    pub const MCP_LOG_SEARCH: &str = "mcp_log_search";
    pub const MCP_LIST_SERVICES: &str = "mcp_list_services";
    pub const MCP_PORT_CHECK: &str = "mcp_port_check";
    pub const MCP_SERVER_STATUS: &str = "mcp_server_status";
    pub const MCP_INSPECT_HEALTH: &str = "mcp_inspect_health";
    pub const HEALTH_CHECK: &str = "health_check";
    pub const HEALTH_WATCH: &str = "health_watch";
    pub const HEALTH_DIAGNOSE: &str = "health_diagnose";
    pub const INVESTIGATE: &str = "investigate";
    pub const EVIDENCE: &str = "evidence";
    pub const SERVICE_CHECK: &str = "service_check";
    pub const INCIDENT_UPDATE: &str = "incident_update";
    pub const TOPOLOGY_UPDATE: &str = "topology_update";
    pub const DUTY_UPDATE: &str = "duty_update";
    pub const RECOVERY_PLAN: &str = "recovery_plan";
    pub const RECOVERY_APPLY: &str = "recovery_apply";
    pub const RECOVERY_VERIFY: &str = "recovery_verify";
    pub const RECOVERY_ROLLBACK: &str = "recovery_rollback";
    pub const MCP_INCIDENTS: &str = "mcp_list_incidents";
    pub const MCP_TOPOLOGY: &str = "mcp_service_topology";
    pub const MCP_LIST_SERVERS: &str = "mcp_list_servers";
    pub const MCP_APPROVAL_REQUESTED: &str = "mcp_approval_requested";
    pub const MCP_APPROVAL_GRANTED: &str = "mcp_approval_granted";
    pub const MCP_GET_CALL_STATUS: &str = "mcp_get_call_status";
    pub const MCP_CALL_FINISHED: &str = "mcp_call_finished";
    pub const MCP_SET_ENABLED: &str = "mcp_set_enabled";
    /// AI 智能审查（R8）：审查步骤本身的审计动作，结论写在 outcome
    /// （约定：ok:ai_review:{verdict} 为正常路径；ai_review:degraded:* 为降级）
    pub const AI_REVIEW: &str = "ai_review";

    /// 全部已登记动作（可用于校验/导出）
    pub const ALL: &[&str] = &[
        MCP_EXEC_COMMAND,
        MCP_EXEC_BATCH,
        MCP_READ_FILE,
        MCP_WRITE_FILE,
        MCP_APPEND_FILE,
        MCP_UPLOAD_FILE,
        MCP_DOWNLOAD_FILE,
        MCP_RESTORE_FILE,
        MCP_LIST_FILE_BACKUPS,
        MCP_LIST_FILES,
        MCP_TAIL_LOG,
        MCP_LOG_SEARCH,
        MCP_LIST_SERVICES,
        MCP_PORT_CHECK,
        MCP_SERVER_STATUS,
        MCP_INSPECT_HEALTH,
        HEALTH_CHECK,
        HEALTH_WATCH,
        HEALTH_DIAGNOSE,
        INVESTIGATE,
        EVIDENCE,
        SERVICE_CHECK,
        INCIDENT_UPDATE,
        TOPOLOGY_UPDATE,
        DUTY_UPDATE,
        RECOVERY_PLAN,
        RECOVERY_APPLY,
        RECOVERY_VERIFY,
        RECOVERY_ROLLBACK,
        MCP_INCIDENTS,
        MCP_TOPOLOGY,
        MCP_LIST_SERVERS,
        MCP_APPROVAL_REQUESTED,
        MCP_APPROVAL_GRANTED,
        MCP_GET_CALL_STATUS,
        MCP_CALL_FINISHED,
        MCP_SET_ENABLED,
        AI_REVIEW,
    ];
}
