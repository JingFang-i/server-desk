//! SQLite 存储层：服务器资产（凭据字段以密文 BLOB 落盘，绝不存明文）、
//! known_hosts（TOFU 主机密钥指纹）、audit_log（M1 预建，M3 承接 AI 审计）。

use rusqlite::{params, Connection, OptionalExtension};
use std::sync::Mutex;

mod health;
pub(crate) mod grants;
pub(crate) mod history;
mod workbench;

const SCHEMA_V1: &str = "
CREATE TABLE IF NOT EXISTS servers (
    id          TEXT PRIMARY KEY,
    name        TEXT NOT NULL,
    host        TEXT NOT NULL,
    port        INTEGER NOT NULL,
    username    TEXT NOT NULL,
    auth_type   TEXT NOT NULL,
    secret_blob BLOB NOT NULL,
    group_name  TEXT,
    tags        TEXT NOT NULL DEFAULT '[]',
    notes       TEXT,
    allow_ai    INTEGER NOT NULL DEFAULT 1,
    created_at  TEXT NOT NULL,
    updated_at  TEXT NOT NULL,
    -- 列表排序（drag & drop）：同一分组内按 sort_order 升序，新建行排到末尾。
    -- 旧库由 open() 里的增量迁移补列，默认 0（等价于原来的 created_at DESC）。
    sort_order  INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_servers_group ON servers(group_name);
CREATE TABLE IF NOT EXISTS audit_log (
    id        INTEGER PRIMARY KEY AUTOINCREMENT,
    ts        TEXT NOT NULL,
    source    TEXT NOT NULL,
    server_id TEXT,
    server_name TEXT NOT NULL DEFAULT '',
    action    TEXT NOT NULL,
    detail    TEXT NOT NULL,
    outcome   TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS mcp_calls (
    request_id TEXT PRIMARY KEY,
    tool TEXT NOT NULL,
    session TEXT NOT NULL,
    status TEXT NOT NULL,
    created_ms INTEGER NOT NULL,
    deadline_ms INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_mcp_calls_pending ON mcp_calls(deadline_ms) WHERE status='running';
CREATE INDEX IF NOT EXISTS idx_mcp_calls_created ON mcp_calls(created_ms);
CREATE TABLE IF NOT EXISTS known_hosts (
    server_id   TEXT PRIMARY KEY,
    fingerprint TEXT NOT NULL,
    first_seen  TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS ai_review_log (
  id             INTEGER PRIMARY KEY AUTOINCREMENT,
  ts             TEXT NOT NULL,
  session        TEXT NOT NULL DEFAULT '',
  tool           TEXT NOT NULL,
  server_id      TEXT,
  server_name    TEXT NOT NULL DEFAULT '',
  command_hash   TEXT NOT NULL,
  command_digest TEXT NOT NULL,
  static_verdict  TEXT NOT NULL,
  ai_verdict     TEXT NOT NULL,
  final_verdict  TEXT NOT NULL,
  risk           TEXT NOT NULL DEFAULT '',
  reason         TEXT NOT NULL DEFAULT '',
  categories     TEXT NOT NULL DEFAULT '[]',
  model          TEXT NOT NULL DEFAULT '',
  latency_ms     INTEGER NOT NULL DEFAULT 0,
  tokens_in      INTEGER NOT NULL DEFAULT 0,
  tokens_out     INTEGER NOT NULL DEFAULT 0,
  cached         INTEGER NOT NULL DEFAULT 0,
  error          TEXT NOT NULL DEFAULT '',
  attempts       INTEGER NOT NULL DEFAULT 0,
  token_budget   INTEGER NOT NULL DEFAULT 0,
  budget_retried INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_ai_review_ts ON ai_review_log(ts DESC);
";

#[derive(Debug, Clone)]
pub struct ServerRow {
    pub id: String,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub auth_type: String,
    pub secret_blob: Vec<u8>,
    pub group_name: Option<String>,
    pub tags: String,
    pub notes: Option<String>,
    pub allow_ai: bool,
    pub created_at: String,
    pub updated_at: String,
    /// 分组内排序位置（拖拽排序）。旧库迁移后统一为 0，等价于原来的时间倒序。
    pub sort_order: i64,
}

const COLS: &str = "id,name,host,port,username,auth_type,secret_blob,group_name,tags,notes,allow_ai,created_at,updated_at,sort_order";

pub(crate) fn group_matches(name: &str, group: &str) -> bool {
    name.trim().eq_ignore_ascii_case(group.trim())
}

/// 审计分页查询结果：total 供前端渲染分页器。
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditPage {
    pub entries: Vec<AuditEntry>,
    pub total: i64,
    pub page: i64,
    pub page_size: i64,
}

#[derive(Clone, Copy, Default)]
pub struct AuditFilter<'a> {
    pub source: Option<&'a str>,
    pub session: Option<&'a str>,
    pub action: Option<&'a str>,
    pub request_id: Option<&'a str>,
    pub server_id: Option<&'a str>,
    pub changes_only: bool,
    pub start_at: Option<&'a str>,
    pub end_at: Option<&'a str>,
}

impl AuditFilter<'_> {
    fn sql(self) -> Result<(String, Vec<rusqlite::types::Value>), String> {
        use rusqlite::types::Value;
        let start = audit_boundary(self.start_at)?;
        let end = audit_boundary(self.end_at)?;
        if matches!((&start, &end), (Some(s), Some(e)) if s >= e) {
            return Err("审计开始时间必须早于结束时间".into());
        }
        // 只拼接固定条件，值统一绑定。计数、翻页与清理复用同一组条件。
        let mut conditions = Vec::new();
        let mut values: Vec<Value> = Vec::new();
        for (condition, value) in [
            ("a.source = ?", self.source.filter(|s| *s != "all")),
            ("a.session = ?", self.session.filter(|s| *s != "all")),
            ("a.action = ?", self.action.filter(|s| *s != "all")),
            ("a.request_id = ?", self.request_id),
            ("a.server_id = ?", self.server_id),
            ("a.ts >= ?", start.as_deref()),
            ("a.ts < ?", end.as_deref()),
        ] {
            if let Some(s) = value.map(str::trim).filter(|s| !s.is_empty()) {
                conditions.push(condition.to_owned());
                values.push(Value::Text(s.to_owned()));
            }
        }
        if self.changes_only {
            let placeholders = vec!["?"; FILE_CHANGES.len()].join(",");
            conditions.push(format!("a.action IN ({placeholders})"));
            values.extend(FILE_CHANGES.iter().map(|s| Value::Text((*s).to_owned())));
        }
        let clause = if conditions.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", conditions.join(" AND "))
        };
        Ok((clause, values))
    }
}

const FILE_CHANGES: &[&str] = &[
    shared::action::MCP_WRITE_FILE,
    shared::action::MCP_APPEND_FILE,
    shared::action::MCP_UPLOAD_FILE,
    shared::action::MCP_RESTORE_FILE,
    "file_backup_restore",
    "sftp_write",
    "sftp_upload",
];

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditEntry {
    pub id: i64,
    pub ts: String,
    pub source: String,
    pub server_id: Option<String>,
    /// 写入时的服务器名称快照（服务器改名/删除后仍能看懂历史记录）
    pub server_name: String,
    pub action: String,
    pub detail: String,
    pub outcome: String,
    pub session: String,
    pub request_id: String,
    /// 结果分类兼容旧版写入的统计摘要，保留原文供用户核查。
    pub result_status: &'static str,
    pub ok: bool,
}

/// 旧版没有独立的结果列。仅对已知动作解析相应的成功格式，避免误判错误消息。
fn audit_result(action: &str, outcome: &str) -> &'static str {
    use shared::action::*;
    let lower = outcome.trim().to_ascii_lowercase();
    let value = lower.as_str();
    match value {
        "timeout" | "timed_out" => return "timeout",
        "rejected" | "blocked" | "denied" => return "rejected",
        "cancelled" | "传输已取消" => return "cancelled",
        "unknown" => return "unknown",
        "not_dispatched" => return "not_dispatched",
        "partial" => return "partial",
        "failed" | "error" => return "failed",
        _ if value.starts_with("blocked:") => return "rejected",
        _ if action == MCP_APPROVAL_REQUESTED => return "pending",
        "ok" | "success" => return "success",
        _ if value.starts_with("ok:") || value.starts_with("ok ") => return "success",
        _ if value.starts_with("exit=") && value.contains("timed_out") => return "timeout",
        _ if value.starts_with("exit=some(0)") => return "success",
        _ if value.starts_with("exit=none") => return "unknown",
        _ => {}
    }

    let number = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit());
    let bytes = |s: &str| s.strip_prefix("bytes=").is_some_and(number);
    let identifier = |s: &str, prefix: &str| s.strip_prefix(prefix).is_some_and(|id| {
        !id.is_empty() && !id.contains(char::is_whitespace)
    });
    let written = |s: &str| bytes(s) || s.split_once(' ')
        .is_some_and(|(n, id)| bytes(n) && identifier(id, "backup="));
    let success = match action {
        "notify_test" => matches!(value, "accepted" | "submitted"),
        MCP_APPROVAL_GRANTED => value == "batch",
        MCP_EXEC_BATCH => {
            if let Some((ok, total)) = value.strip_prefix("done ok=").and_then(|s| s.split_once('/')) {
                if let (Ok(ok), Ok(total)) = (ok.parse::<u64>(), total.parse::<u64>()) {
                    if ok > 0 && ok < total { return "partial"; }
                    return if total > 0 && ok == total { "success" } else { "failed" };
                }
            }
            false
        }
        MCP_READ_FILE | "sftp_read" => value.strip_prefix("size=")
            .and_then(|s| s.split_once(" truncated="))
            .is_some_and(|(size, cut)| number(size) && matches!(cut, "true" | "false")),
        MCP_WRITE_FILE | MCP_UPLOAD_FILE | "sftp_write" => written(value),
        MCP_RESTORE_FILE | "file_backup_restore" => value.split_once(' ')
            .is_some_and(|(id, n)| (identifier(id, "backup=") || identifier(id, "source=")) && written(n)),
        MCP_DOWNLOAD_FILE => bytes(value.split_once(" → ").map_or(value, |(n, _)| n)),
        MCP_APPEND_FILE | "sftp_upload" | "sftp_download" => bytes(value),
        "backup_export" | "backup_restore" | "auto_backup_restore" => {
            value.strip_suffix(" 台").is_some_and(number)
        }
        _ => false,
    };
    if success { "success" } else { "failed" }
}

/// 与审计写入使用同一 UTC 格式，允许索引按起止时间检索，并保留亚毫秒精度。
fn audit_boundary(value: Option<&str>) -> Result<Option<String>, String> {
    value.map(str::trim).filter(|s| !s.is_empty()).map(|s| {
        chrono::DateTime::parse_from_rfc3339(s)
            .map(|t| t.with_timezone(&chrono::Utc).to_rfc3339())
            .map_err(|_| "审计时间格式无效，请使用含时区的 ISO 日期时间".to_string())
    }).transpose()
}

fn map_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ServerRow> {
    Ok(ServerRow {
        id: row.get(0)?,
        name: row.get(1)?,
        host: row.get(2)?,
        port: row.get::<_, i64>(3)? as u16,
        username: row.get(4)?,
        auth_type: row.get(5)?,
        secret_blob: row.get(6)?,
        group_name: row.get(7)?,
        tags: row.get(8)?,
        notes: row.get(9)?,
        allow_ai: row.get::<_, i64>(10)? != 0,
        created_at: row.get(11)?,
        updated_at: row.get(12)?,
        sort_order: row.get(13)?,
    })
}

const CALL_RETENTION_MS: u64 = 7 * 24 * 3600 * 1000;

pub struct Store {
    conn: Mutex<Connection>,
}

// 保留旧记录供原主机核对。升级和备份恢复依据同一套规则判断受影响资产。
fn legacy_secret_assets(conn: &Connection) -> rusqlite::Result<std::collections::HashSet<String>> {
    let exists: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='secret_refs')",
        [],
        |row| row.get(0),
    )?;
    if !exists {
        return Ok(Default::default());
    }
    let has_copy_flag: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('secret_refs') WHERE name='remote_copy')",
        [],
        |row| row.get(0),
    )?;
    let query = if has_copy_flag {
        "SELECT DISTINCT server_id FROM secret_refs WHERE remote_copy=1"
    } else {
        "SELECT DISTINCT server_id FROM secret_refs"
    };
    let mut stmt = conn.prepare(query)?;
    let ids = stmt.query_map([], |row| row.get(0))?;
    ids.collect()
}

fn retire_legacy_secret_refs(conn: &Connection) -> rusqlite::Result<()> {
    let tx = conn.unchecked_transaction()?;
    let retired: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM meta WHERE key='legacy_secret_refs_retired')",
        [],
        |row| row.get(0),
    )?;
    if retired {
        return Ok(());
    }
    let assets = legacy_secret_assets(&tx)?;
    if assets.is_empty() {
        return Ok(());
    }
    for id in assets {
        tx.execute("UPDATE servers SET allow_ai=0 WHERE id=?1", [id])?;
    }
    tx.execute("INSERT INTO meta(key,value) VALUES ('legacy_secret_refs_retired','1')", [])?;
    tx.commit()
}

/// 超过截止时间仍没有终态的回执视为未知。短暂宽限供正在落库的请求写终态。
/// 依据期限恢复，另一个桌面实例打开同一数据库时不会改写尚有效的调用。
fn reconcile_expired_calls(conn: &Connection) -> Result<(), String> {
    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
    let before = shared::unix_ms().saturating_sub(5_000);
    tx.execute(
        "INSERT INTO audit_log(ts,source,action,detail,outcome,session,request_id)
         SELECT ?1,'ai',?2,tool,'unknown',session,request_id FROM mcp_calls
         WHERE status='running' AND deadline_ms < ?3",
        params![chrono::Utc::now().to_rfc3339(), shared::action::MCP_CALL_FINISHED, before],
    ).map_err(|e| format!("恢复 MCP 调用审计失败: {e}"))?;
    tx.execute("UPDATE mcp_calls SET status='unknown' WHERE status='running' AND deadline_ms < ?1", [before])
        .map_err(|e| format!("恢复 MCP 调用状态失败: {e}"))?;
    tx.execute("DELETE FROM mcp_calls WHERE created_ms < ?1", [shared::unix_ms().saturating_sub(CALL_RETENTION_MS)])
        .map_err(|e| format!("清理 MCP 回执失败: {e}"))?;
    tx.commit().map_err(|e| e.to_string())
}

/// 旧版没有记录请求次数、预算和调用编号，保留零值/空串表示未知，不从判定结果猜测。
fn migrate_review_log(conn: &mut Connection) -> rusqlite::Result<()> {
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    for column in ["attempts", "token_budget", "budget_retried"] {
        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('ai_review_log') WHERE name=?1)",
            [column],
            |row| row.get(0),
        )?;
        if !exists {
            tx.execute_batch(&format!(
                "ALTER TABLE ai_review_log ADD COLUMN {column} INTEGER NOT NULL DEFAULT 0;"
            ))?;
        }
    }
    let has_request_id: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('ai_review_log') WHERE name='request_id')",
        [],
        |row| row.get(0),
    )?;
    if !has_request_id {
        tx.execute_batch(
            "ALTER TABLE ai_review_log ADD COLUMN request_id TEXT NOT NULL DEFAULT '';",
        )?;
    }
    tx.execute_batch("CREATE INDEX IF NOT EXISTS idx_review_request ON ai_review_log(request_id);")?;
    tx.commit()
}

impl Store {
    pub fn open(path: &std::path::Path) -> Result<Self, String> {
        let mut conn = Connection::open(path).map_err(|e| format!("打开数据库失败: {e}"))?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA busy_timeout=5000;
             PRAGMA synchronous=NORMAL;
             PRAGMA temp_store=MEMORY;
             PRAGMA cache_size=-8000;",
        )
        .map_err(|e| format!("设置 SQLite 运行参数失败: {e}"))?;
        conn.execute_batch(SCHEMA_V1)
            .map_err(|e| format!("初始化表结构失败: {e}"))?;
        migrate_review_log(&mut conn).map_err(|e| format!("迁移 AI 审查日志失败: {e}"))?;
        conn.execute(
            "INSERT OR IGNORE INTO meta(key, value) VALUES ('schema_version', '1')",
            [],
        )
        .map_err(|e| format!("写入 schema 版本失败: {e}"))?;

        // 审计表增量迁移（旧库自动升级）：
        // R5 → session（AI 会话归因）；R6 → server_name（服务器名称快照）
        {
            let mut stmt = conn
                .prepare("PRAGMA table_info(audit_log)")
                .map_err(|e| format!("检查审计表失败: {e}"))?;
            let cols: Vec<String> = stmt
                .query_map([], |r| r.get::<_, String>(1))
                .map_err(|e| format!("检查审计表失败: {e}"))?
                .collect::<Result<Vec<String>, _>>()
                .map_err(|e| format!("检查审计表失败: {e}"))?;
            if !cols.iter().any(|c| c == "request_id") {
                conn.execute_batch("ALTER TABLE audit_log ADD COLUMN request_id TEXT NOT NULL DEFAULT '';")
                    .map_err(|e| format!("迁移审计调用编号失败: {e}"))?;
            }
            if !cols.iter().any(|c| c == "session") {
                conn.execute_batch("ALTER TABLE audit_log ADD COLUMN session TEXT NOT NULL DEFAULT '';")
                    .map_err(|e| format!("迁移审计表失败: {e}"))?;
            }
            if !cols.iter().any(|c| c == "server_name") {
                conn.execute_batch(
                    "ALTER TABLE audit_log ADD COLUMN server_name TEXT NOT NULL DEFAULT '';",
                )
                .map_err(|e| format!("迁移审计表失败: {e}"))?;
            }
        }
        // 旧库补齐 request_id、session 后再建索引。
        conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS idx_audit_request ON audit_log(request_id);
             CREATE INDEX IF NOT EXISTS idx_audit_server ON audit_log(server_id);
             CREATE INDEX IF NOT EXISTS idx_audit_action ON audit_log(action);
             CREATE INDEX IF NOT EXISTS idx_audit_session ON audit_log(session);
             CREATE INDEX IF NOT EXISTS idx_audit_ts ON audit_log(ts);
             CREATE INDEX IF NOT EXISTS idx_audit_source_ts ON audit_log(source, ts);",
        ).map_err(|e| format!("创建审计索引失败: {e}"))?;
        reconcile_expired_calls(&conn)?;
        retire_legacy_secret_refs(&conn).map_err(|e| format!("迁移旧版凭据引用失败: {e}"))?;

        // 列表排序列（拖拽排序）：旧库补列，已有行统一 0 → 保持原来的时间倒序观感
        {
            let mut stmt = conn
                .prepare("PRAGMA table_info(servers)")
                .map_err(|e| format!("检查服务器表失败: {e}"))?;
            let cols: Vec<String> = stmt
                .query_map([], |r| r.get::<_, String>(1))
                .map_err(|e| format!("检查服务器表失败: {e}"))?
                .collect::<Result<Vec<String>, _>>()
                .map_err(|e| format!("检查服务器表失败: {e}"))?;
            if !cols.iter().any(|c| c == "sort_order") {
                conn.execute_batch(
                    "ALTER TABLE servers ADD COLUMN sort_order INTEGER NOT NULL DEFAULT 0;",
                )
                .map_err(|e| format!("迁移服务器排序列失败: {e}"))?;
            }
            conn.execute_batch(
                "CREATE INDEX IF NOT EXISTS idx_servers_sort ON servers(sort_order);",
            )
            .map_err(|e| format!("创建排序索引失败: {e}"))?;
        }
        workbench::install(&mut conn)?;
        conn.execute_batch(grants::SCHEMA).map_err(|_| "初始化命令授权表失败")?;
        Ok(Self { conn: Mutex::new(conn) })
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Connection>, String> {
        self.conn.lock().map_err(|_| "数据库锁不可用".to_string())
    }

    // ---------- 服务器资产 ----------

    pub fn list(&self) -> Result<Vec<ServerRow>, String> {
        let conn = self.lock()?;
        let sql = format!("SELECT {COLS} FROM servers ORDER BY sort_order ASC, created_at DESC");
        let mut stmt = conn.prepare(&sql).map_err(|e| format!("查询失败: {e}"))?;
        let rows = stmt
            .query_map([], map_row)
            .map_err(|e| format!("查询失败: {e}"))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("读取行失败: {e}"))?;
        Ok(rows)
    }

    pub fn get(&self, id: &str) -> Result<Option<ServerRow>, String> {
        let conn = self.lock()?;
        let sql = format!("SELECT {COLS} FROM servers WHERE id = ?1");
        conn.query_row(&sql, params![id], map_row)
            .optional()
            .map_err(|e| format!("查询失败: {e}"))
    }

    /// 模型排队或重试期间复核原目标的 AI 授权，不读取任何凭据。
    pub(crate) fn review_targets_allowed(&self, ids: &[String]) -> Result<bool, String> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare_cached("SELECT allow_ai FROM servers WHERE id=?1")
            .map_err(|_| "无法核对 AI 授权")?;
        for id in ids {
            let allowed = stmt.query_row([id], |row| row.get::<_, bool>(0))
                .optional().map_err(|_| "无法核对 AI 授权")?;
            if allowed != Some(true) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub fn list_by_group(&self, group: &str) -> Result<Vec<ServerRow>, String> {
        let conn = self.lock()?;
        let sql = format!("SELECT {COLS} FROM servers WHERE lower(trim(group_name)) = lower(trim(?1)) ORDER BY sort_order ASC, created_at DESC");
        let mut stmt = conn.prepare(&sql).map_err(|e| format!("查询失败: {e}"))?;
        let rows = stmt
            .query_map(params![group], map_row)
            .map_err(|e| format!("查询失败: {e}"))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("读取行失败: {e}"))?;
        Ok(rows)
    }

    pub fn find_by_name(&self, name: &str) -> Result<Option<ServerRow>, String> {
        let conn = self.lock()?;
        // 名称不是唯一键。取第一行可能让请求借用同名资产的权限或长期授权。
        let sql = format!("SELECT {COLS} FROM servers WHERE name = ?1 LIMIT 2");
        let mut stmt = conn.prepare(&sql).map_err(|e| format!("查询失败: {e}"))?;
        let mut rows = stmt.query_map([name], map_row).map_err(|e| format!("查询失败: {e}"))?;
        let first = rows.next().transpose().map_err(|e| format!("读取行失败: {e}"))?;
        if rows.next().transpose().map_err(|e| format!("读取行失败: {e}"))?.is_some() {
            return Err("存在同名服务器，请使用服务器 ID 指定目标".into());
        }
        Ok(first)
    }

    /// 新增服务器：sort_order 取当前最大值 +1（排到列表末尾），
    /// 让「新增」不会插到用户手工排序的中间。
    pub fn insert(&self, r: &ServerRow) -> Result<(), String> {
        let conn = self.lock()?;
        conn.execute(
            &format!(
                "INSERT INTO servers({COLS}) VALUES \
                 (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13, \
                  (SELECT COALESCE(MAX(sort_order), -1) + 1 FROM servers))"
            ),
            params![
                r.id,
                r.name,
                r.host,
                r.port as i64,
                r.username,
                r.auth_type,
                r.secret_blob,
                r.group_name,
                r.tags,
                r.notes,
                r.allow_ai as i64,
                r.created_at,
                r.updated_at
            ],
        )
        .map_err(|e| format!("插入失败: {e}"))?;
        Ok(())
    }

    #[cfg(test)]
    pub fn update(&self, r: &ServerRow) -> Result<bool, String> {
        self.update_if_current(r, None)
    }

    /// 读取旧凭据到写回期间若发生了换钥或恢复，禁止旧编辑覆盖新凭据。
    pub fn update_if_current(&self, r: &ServerRow, expected: Option<&ServerRow>) -> Result<bool, String> {
        let conn = self.lock()?;
        let n = conn
            .execute(
                "UPDATE servers SET name=?2, host=?3, port=?4, username=?5, auth_type=?6, \
                 secret_blob=?7, group_name=?8, tags=?9, notes=?10, allow_ai=?11, updated_at=?12 \
                 WHERE id=?1 AND (?13 IS NULL OR (updated_at=?13 AND secret_blob=?14))",
                params![
                    r.id,
                    r.name,
                    r.host,
                    r.port as i64,
                    r.username,
                    r.auth_type,
                    r.secret_blob,
                    r.group_name,
                    r.tags,
                    r.notes,
                    r.allow_ai as i64,
                    r.updated_at,
                    expected.map(|old| &old.updated_at),
                    expected.map(|old| &old.secret_blob)
                ],
            )
            .map_err(|e| format!("更新失败: {e}"))?;
        Ok(n > 0)
    }

    /// 仅更新凭据密文（用于 M1 → M2 凭据迁移，不触碰 updated_at 语义）。
    pub fn update_secret_blob(&self, id: &str, blob: &[u8]) -> Result<bool, String> {
        let conn = self.lock()?;
        let n = conn
            .execute(
                "UPDATE servers SET secret_blob=?2 WHERE id=?1",
                params![id, blob],
            )
            .map_err(|e| format!("更新凭据失败: {e}"))?;
        Ok(n > 0)
    }

    pub fn delete(&self, id: &str) -> Result<bool, String> {
        let conn = self.lock()?;
        let n = conn
            .execute("DELETE FROM servers WHERE id = ?1", params![id])
            .map_err(|e| format!("删除失败: {e}"))?;
        let _ = conn.execute("DELETE FROM known_hosts WHERE server_id = ?1", params![id]);
        Ok(n > 0)
    }

    /// 应用前端拖拽结果：整表「分组归属 + 组内顺序」一次性落库。
    ///
    /// 传全量而不是增量是有意的：拖拽只改变列表长相，一个事务覆盖全部行，
    /// 不会留下「拖到一半、数据库只写了一半」的中间态。返回真实更新的行数。
    pub fn apply_layout(&self, items: &[(String, Option<String>, i64)]) -> Result<usize, String> {
        let mut conn = self.lock()?;
        let tx = conn
            .transaction()
            .map_err(|e| format!("开启排序事务失败: {e}"))?;
        let mut updated = 0usize;
        for (id, group, order) in items {
            updated += tx
                .execute(
                    "UPDATE servers SET group_name=?2, sort_order=?3 WHERE id=?1",
                    params![id, group, order],
                )
                .map_err(|e| format!("更新排序失败: {e}"))?;
        }
        tx.commit().map_err(|e| format!("提交排序失败: {e}"))?;
        Ok(updated)
    }

    /// 重命名分组：分组只是服务器行上的一个字符串列，改名 = 批量改这一列。
    /// 新名字与已有分组同名时等价于「合并分组」（返回受影响的服务器台数）。
    pub fn rename_group(
        &self,
        from: &str,
        to: &str,
        meta: &[(&str, &str)],
    ) -> Result<usize, String> {
        let mut conn = self.lock()?;
        let tx = conn.transaction().map_err(|e| format!("开启分组改名事务失败: {e}"))?;
        let groups = (|| -> rusqlite::Result<Vec<String>> {
            let mut stmt = tx.prepare("SELECT DISTINCT group_name FROM servers WHERE group_name IS NOT NULL")?;
            let rows = stmt.query_map([], |row| row.get(0))?;
            rows.collect()
        })().map_err(|e| format!("读取服务器分组失败: {e}"))?;
        let mut updated = 0;
        for group in groups.iter().filter(|name| group_matches(name, from)) {
            updated += tx.execute(
                "UPDATE servers SET group_name=?2 WHERE group_name=?1",
                params![group, to],
            ).map_err(|e| format!("重命名分组失败: {e}"))?;
        }
        if updated > 0 {
            Self::write_meta_values(&tx, meta)?;
        }
        tx.commit().map_err(|e| format!("提交分组改名失败: {e}"))?;
        Ok(updated)
    }

    pub fn server_group(&self, id: &str) -> Result<Option<String>, String> {
        self.lock()?
            .query_row("SELECT group_name FROM servers WHERE id = ?1", params![id], |r| r.get(0))
            .map_err(|e| format!("读取服务器分组失败: {e}"))
    }

    /// 重置前快照：用 `VACUUM INTO` 生成一致性单文件备份（包含 WAL 中已提交的数据）。
    /// 文件内含密文凭据与保险库元数据，可直接用文件替换方式回滚。
    pub fn snapshot_to(&self, path: &std::path::Path) -> Result<(), String> {
        let conn = self.lock()?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("创建备份目录失败: {e}"))?;
        }
        // VACUUM INTO 不支持绑定参数：路径按 SQLite 单引号规则转义
        let escaped = path.display().to_string().replace('\'', "''");
        conn.execute_batch(&format!("VACUUM INTO '{escaped}'"))
            .map_err(|e| format!("重置前快照失败: {e}"))?;
        Ok(())
    }

    /// 清空保险库关联的资产和审查数据。旧版远端副本记录继续用于恢复时的保护。
    pub fn wipe_all(&self) -> Result<(), String> {
        let mut conn = self.lock()?;
        let tx = conn.transaction().map_err(|e| format!("开启重置事务失败: {e}"))?;
        tx.execute_batch(workbench::RESET).map_err(|_| "清理运维记录失败")?;
        tx.execute_batch("DELETE FROM health_samples; DELETE FROM health_watch;
                          DELETE FROM servers; DELETE FROM known_hosts;
                          DELETE FROM audit_log; DELETE FROM ai_review_log; DELETE FROM mcp_calls;")
            .map_err(|e| format!("清空数据失败: {e}"))?;
        tx.execute(
            "DELETE FROM meta WHERE key IN (?1, ?2)",
            [crate::review::config::META_CONFIG, crate::review::config::META_KEY_BLOB],
        ).map_err(|e| format!("清除审查配置失败: {e}"))?;
        tx.commit().map_err(|e| format!("提交重置失败: {e}"))
    }

    /// 按资产 ID 恢复备份。历史备份中的开关不能解除旧版凭据副本保护。
    pub fn restore_servers(&self, rows: &[ServerRow], overwrite: bool) -> Result<(), String> {
        let mut conn = self.lock()?;
        let tx = conn.transaction().map_err(|e| format!("开启恢复事务失败: {e}"))?;
        let protected = legacy_secret_assets(&tx).map_err(|e| format!("查询旧版凭据资产失败: {e}"))?;
        if overwrite {
            tx.execute_batch("DELETE FROM servers; DELETE FROM known_hosts;")
                .map_err(|e| format!("清空服务器失败: {e}"))?;
        }
        for row in rows {
            tx.execute(
                &format!(
                    "INSERT INTO servers({COLS}) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14) \
                     ON CONFLICT(id) DO UPDATE SET name=?2, host=?3, port=?4, username=?5, auth_type=?6, \
                     secret_blob=?7, group_name=?8, tags=?9, notes=?10, allow_ai=?11, updated_at=?13, \
                     sort_order=?14"
                ),
                params![
                    row.id, row.name, row.host, row.port as i64, row.username, row.auth_type,
                    row.secret_blob, row.group_name, row.tags, row.notes,
                    row.allow_ai && !protected.contains(&row.id), row.created_at, row.updated_at,
                    row.sort_order,
                ],
            ).map_err(|e| format!("恢复服务器失败: {e}"))?;
        }
        tx.commit().map_err(|e| format!("提交恢复失败: {e}"))
    }

    // ---------- known_hosts（TOFU） ----------

    /// 首次信任和后续核对共用同一事务。并发的首次连接不能覆盖先写入的指纹。
    pub fn verify_host_fingerprint(&self, server_id: &str, fp: &str, ts: &str) -> crate::tool_error::ToolResult<()> {
        let mut conn = self.lock()?;
        let tx = conn.transaction().map_err(|e| format!("记录指纹失败: {e}"))?;
        tx.execute(
            "INSERT INTO known_hosts(server_id,fingerprint,first_seen) VALUES (?1,?2,?3)
             ON CONFLICT(server_id) DO NOTHING", params![server_id, fp, ts],
        ).map_err(|e| format!("记录指纹失败: {e}"))?;
        let existing: String = tx.query_row(
            "SELECT fingerprint FROM known_hosts WHERE server_id=?1", [server_id], |r| r.get(0),
        ).map_err(|e| format!("读取指纹失败: {e}"))?;
        if existing != fp {
            return Err(crate::tool_error::ToolError::rejected(format!(
                "主机密钥指纹与首次记录不一致。现有指纹 {existing}，服务器当前指纹 {fp}。确认服务器换钥后，可在应用中重置该服务器的主机密钥记录。"
            )));
        }
        tx.commit().map_err(|e| format!("提交指纹失败: {e}").into())
    }

    pub fn clear_host_fingerprint(&self, server_id: &str) -> Result<bool, String> {
        let mut conn = self.lock()?;
        let tx = conn.transaction().map_err(|e| format!("开始重置指纹失败: {e}"))?;
        let n = tx
            .execute("DELETE FROM known_hosts WHERE server_id=?1", params![server_id])
            .map_err(|e| format!("清除指纹失败: {e}"))?;
        // 让仍在等待人工审批的旧请求在下发前重新确认目标。
        tx.execute(
            "UPDATE servers SET updated_at=?1 WHERE id=?2",
            params![chrono::Utc::now().to_rfc3339(), server_id],
        ).map_err(|e| format!("更新资产版本失败: {e}"))?;
        tx.commit().map_err(|e| format!("提交指纹重置失败: {e}"))?;
        Ok(n > 0)
    }

    // ---------- meta ----------

    pub fn get_meta(&self, key: &str) -> Result<Option<String>, String> {
        let conn = self.lock()?;
        conn.query_row("SELECT value FROM meta WHERE key = ?1", params![key], |r| r.get(0))
            .optional()
            .map_err(|e| format!("读取 meta 失败: {e}"))
    }

    pub fn set_meta(&self, key: &str, value: &str) -> Result<(), String> {
        self.set_meta_values(&[(key, value)])
    }

    pub fn set_meta_values(&self, entries: &[(&str, &str)]) -> Result<(), String> {
        let mut conn = self.lock()?;
        let tx = conn.transaction().map_err(|e| format!("写入 meta 失败: {e}"))?;
        Self::write_meta_values(&tx, entries)?;
        tx.commit().map_err(|e| format!("提交 meta 失败: {e}"))
    }

    fn write_meta_values(conn: &Connection, entries: &[(&str, &str)]) -> Result<(), String> {
        for (key, value) in entries {
            conn.execute(
                "INSERT INTO meta(key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![key, value],
            )
            .map_err(|e| format!("写入 meta 失败: {e}"))?;
        }
        Ok(())
    }

    /// 同一调用编号在保留期内只能登记一次，包括正在执行的调用。
    pub fn reserve_call(&self, id: &str, tool: &str, session: &str, deadline_ms: u64) -> Result<bool, String> {
        let mut conn = self.lock()?;
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        let now = shared::unix_ms();
        tx.execute("DELETE FROM mcp_calls WHERE created_ms < ?1", [now.saturating_sub(CALL_RETENTION_MS)])
            .map_err(|e| format!("清理 MCP 回执失败: {e}"))?;
        let inserted = tx.execute(
            "INSERT INTO mcp_calls(request_id,tool,session,status,created_ms,deadline_ms)
             VALUES (?1,?2,?3,'running',?4,?5) ON CONFLICT(request_id) DO NOTHING",
            params![id, tool, session, now, deadline_ms],
        ).map_err(|e| format!("登记 MCP 调用失败: {e}"))?;
        tx.commit().map_err(|e| e.to_string())?;
        Ok(inserted == 1)
    }

    /// 只存工具名和结果状态，查询没有命令、路径、输出或服务器信息。
    pub fn call_receipt(&self, id: &str) -> Result<serde_json::Value, String> {
        let conn = self.lock()?;
        reconcile_expired_calls(&conn)?;
        let receipt = conn.query_row(
            "SELECT tool,status FROM mcp_calls WHERE request_id=?1 AND created_ms>=?2",
            params![id, shared::unix_ms().saturating_sub(CALL_RETENTION_MS)],
            |r| Ok(serde_json::json!({
                "requestId": id, "tool": r.get::<_, String>(0)?, "status": r.get::<_, String>(1)?
            })),
        ).optional().map_err(|e| format!("读 MCP 回执失败: {e}"))?;
        Ok(receipt.unwrap_or_else(|| serde_json::json!({"requestId": id, "status": "not_found"})))
    }

    pub fn finish_call(&self, id: &str, status: &str) -> Result<(), String> {
        let mut conn = self.lock()?;
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        let inserted = tx.execute(
            "INSERT INTO audit_log(ts,source,action,detail,outcome,session,request_id)
             SELECT ?1,'ai',?2,tool,?3,session,request_id FROM mcp_calls WHERE request_id=?4 AND status='running'",
            params![chrono::Utc::now().to_rfc3339(), shared::action::MCP_CALL_FINISHED,
                if status == "success" { "ok:success" } else { status }, id],
        ).map_err(|e| format!("写 MCP 终态审计失败: {e}"))?;
        if inserted != 1 {
            return Err("MCP 回执记录已失效".into());
        }
        tx.execute("UPDATE mcp_calls SET status=?1 WHERE request_id=?2", params![status,id])
            .map_err(|e| format!("写 MCP 回执失败: {e}"))?;
        tx.commit().map_err(|e| e.to_string())
    }

    // ---------- 审计 ----------

    pub fn insert_audit(
        &self,
        ts: &str,
        session: &str,
        source: &str,
        server_id: Option<&str>,
        server_name: &str,
        action: &str,
        detail: &str,
        outcome: &str,
    ) -> Result<(), String> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO audit_log(ts, source, server_id, server_name, action, detail, outcome, session, request_id) \
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            params![ts, source, server_id, server_name, action, detail, outcome, session, crate::ipc::request_id().unwrap_or_default()],
        )
        .map_err(|e| format!("写审计失败: {e}"))?;
        Ok(())
    }

    /// 最近 100 次发起审批。一条请求可能另有拒绝或超时回执，先去重再计数。
    /// 按请求编号、会话和上次调用终态关联模型意见，不读取命令内容。
    pub(crate) fn approval_stats(&self) -> Result<crate::approvals::ApprovalStats, String> {
        use shared::action::{AI_REVIEW, MCP_APPROVAL_REQUESTED, MCP_CALL_FINISHED};
        let conn = self.lock()?;
        let failed = |_: rusqlite::Error| "无法统计审批原因".to_owned();
        // MCP 回执过期后可复用编号，审计却会保留更久。以上一条终态为边界，
        // 只关联本次申请之前、同会话的判定。两个回查都走请求编号索引。
        let mut stmt = conn.prepare(
            "SELECT a.request_id, a.outcome, previous.id,
                (SELECT r.outcome FROM audit_log r INDEXED BY idx_audit_request
                 WHERE a.request_id <> '' AND r.request_id = a.request_id
                       AND r.id > COALESCE(previous.id, 0) AND r.id < a.id
                       AND r.session = a.session AND r.source = 'ai' AND r.action = ?2
                 ORDER BY r.id DESC LIMIT 1), a.session
             FROM audit_log a LEFT JOIN audit_log previous ON previous.id = (
                SELECT f.id FROM audit_log f INDEXED BY idx_audit_request
                WHERE a.request_id <> '' AND f.request_id = a.request_id
                      AND f.id < a.id AND f.source = 'ai' AND f.action = ?3
                ORDER BY f.id DESC LIMIT 1)
             WHERE a.source = 'ai' AND a.action = ?1 ORDER BY a.id DESC"
        ).map_err(failed)?;
        let mut rows = stmt.query(params![MCP_APPROVAL_REQUESTED, AI_REVIEW, MCP_CALL_FINISHED]).map_err(failed)?;
        let mut seen = std::collections::HashSet::new();
        let mut counts = std::collections::HashMap::new();
        let mut total = 0;
        while total < 100 {
            let Some(row) = rows.next().map_err(failed)? else { break };
            let outcome: String = row.get(1).map_err(failed)?;
            if audit_result(MCP_APPROVAL_REQUESTED, &outcome) != "pending" {
                continue;
            }
            let request_id: String = row.get(0).map_err(failed)?;
            let previous: Option<i64> = row.get(2).map_err(failed)?;
            let session: String = row.get(4).map_err(failed)?;
            if !request_id.is_empty() && !seen.insert((request_id, session, previous)) {
                continue;
            }
            let review: Option<String> = row.get(3).map_err(failed)?;
            let label = crate::approvals::reason_label(&outcome, review.as_deref());
            *counts.entry(label).or_default() += 1;
            total += 1;
        }
        Ok(crate::approvals::ApprovalStats::from_counts(counts))
    }

    /// 查询审计记录。`source` / `session` 传空或 "all" 表示不过滤；
    /// 会话过滤在 SQL 层完成，不再只筛前端最近 200 行。
    /// 兼容入口：取最新 limit 条（第一页）。
    pub fn audit_list(
        &self,
        limit: i64,
        source: Option<&str>,
        session: Option<&str>,
        action: Option<&str>,
    ) -> Result<Vec<AuditEntry>, String> {
        let filter = AuditFilter { source, session, action, ..Default::default() };
        Ok(self.audit_page(1, limit, filter)?.entries)
    }

    /// 服务端分页查询审计：SQL 层 LIMIT/OFFSET + COUNT(*)，
    /// 几百上千条也不再一次性塞进前端。
    pub fn audit_page(
        &self,
        page: i64,
        page_size: i64,
        filter: AuditFilter<'_>,
    ) -> Result<AuditPage, String> {
        use rusqlite::params_from_iter;
        let page = page.max(1);
        let page_size = page_size.clamp(10, 500);
        let (clause, mut values) = filter.sql()?;
        let map_row = |r: &rusqlite::Row<'_>| -> rusqlite::Result<AuditEntry> {
            let action: String = r.get(5)?;
            let outcome: String = r.get(7)?;
            let result_status = audit_result(&action, &outcome);
            Ok(AuditEntry {
                id: r.get(0)?,
                ts: r.get(1)?,
                source: r.get(2)?,
                server_id: r.get(3)?,
                server_name: r.get(4)?,
                action,
                detail: r.get(6)?,
                outcome,
                session: r.get(8)?,
                request_id: r.get(9)?,
                result_status,
                ok: result_status == "success",
            })
        };
        // server_name 为空的历史记录：按 server_id 关联当前服务器名补全（改名/删除后可读性最好）
        const SELECT: &str = "SELECT a.id,a.ts,a.source,a.server_id,\
             COALESCE(NULLIF(a.server_name,''), s.name, ''),\
             a.action,a.detail,a.outcome,a.session,a.request_id \
             FROM audit_log a LEFT JOIN servers s ON s.id = a.server_id";
        let conn = self.lock()?;
        let total: i64 = conn
            .query_row(
                &format!("SELECT COUNT(*) FROM audit_log a {clause}"),
                params_from_iter(&values),
                |r| r.get(0),
            )
            .map_err(|e| format!("查询审计失败: {e}"))?;
        values.push(page_size.into());
        values.push((page - 1).saturating_mul(page_size).into());
        let mut stmt = conn
            .prepare(&format!(
                "{SELECT} {clause} ORDER BY a.id DESC LIMIT ? OFFSET ?"
            ))
            .map_err(|e| format!("查询审计失败: {e}"))?;
        let rows = stmt
            .query_map(params_from_iter(&values), map_row)
            .map_err(|e| format!("查询审计失败: {e}"))?;
        let mut entries = Vec::new();
        for r in rows {
            entries.push(r.map_err(|e| e.to_string())?);
        }
        Ok(AuditPage { entries, total, page, page_size })
    }

    /// 出现过的 AI 会话 id（按最近活动排序），供审计页做会话筛选。
    pub fn audit_sessions(&self, limit: i64) -> Result<Vec<String>, String> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT session FROM audit_log WHERE session <> '' \
                 GROUP BY session ORDER BY MAX(ts) DESC LIMIT ?1",
            )
            .map_err(|e| format!("查询会话失败: {e}"))?;
        let rows = stmt
            .query_map(params![limit.clamp(1, 500)], |r| r.get::<_, String>(0))
            .map_err(|e| format!("查询会话失败: {e}"))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| e.to_string())?);
        }
        Ok(out)
    }

    /// 按 RFC3339 时间戳清理审计记录（ts 为字典序可比的 UTC 字符串）。
    /// source 传 Some 仅清理指定来源（如 AI），None 清理全部。
    pub fn purge_audit_before(&self, ts: &str, source: Option<&str>) -> Result<usize, String> {
        let conn = self.lock()?;
        let n = match source {
            Some(s) => conn
                .execute(
                    "DELETE FROM audit_log WHERE ts < ?1 AND source = ?2",
                    params![ts, s],
                )
                .map_err(|e| format!("清理审计失败: {e}"))?,
            None => conn
                .execute("DELETE FROM audit_log WHERE ts < ?1", params![ts])
                .map_err(|e| format!("清理审计失败: {e}"))?,
        };
        Ok(n)
    }

    // ---------- AI 审查日志（R8.5） ----------

    /// 写入一条审查记录。正文只存脱敏摘要与 hash，不落原始命令全文（设计 §3.3）。
    pub fn insert_review_log(&self, r: &ReviewLogRow) -> Result<(), String> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO ai_review_log (ts,session,request_id,tool,server_id,server_name,command_hash,\
             command_digest,static_verdict,ai_verdict,final_verdict,risk,reason,categories,\
             model,latency_ms,tokens_in,tokens_out,cached,error,attempts,token_budget,budget_retried) \
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23)",
            params![
                r.ts,
                r.session,
                r.request_id,
                r.tool,
                r.server_id,
                r.server_name,
                r.command_hash,
                r.command_digest,
                r.static_verdict,
                r.ai_verdict,
                r.final_verdict,
                r.risk,
                r.reason,
                serde_json::to_string(&r.categories).unwrap_or_else(|_| "[]".into()),
                r.model,
                r.latency_ms,
                r.tokens_in,
                r.tokens_out,
                r.cached as i64,
                r.error,
                r.attempts,
                r.token_budget,
                r.budget_retried
            ],
        )
        .map_err(|e| format!("写入审查日志失败: {e}"))?;
        Ok(())
    }

    /// 最近审查记录（新→旧），设置页「最近审查记录」与排查用。
    pub fn recent_reviews(&self, limit: i64) -> Result<Vec<crate::review::ReviewEntry>, String> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT id,ts,request_id,tool,server_name,ai_verdict,final_verdict,risk,reason,categories,\
                 model,latency_ms,cached,error,static_verdict,command_digest,\
                 tokens_in,tokens_out,attempts,token_budget,budget_retried \
                 FROM ai_review_log ORDER BY id DESC LIMIT ?1",
            )
            .map_err(|e| format!("查询审查日志失败: {e}"))?;
        let rows = stmt
            .query_map(params![limit.clamp(1, 100)], map_review_entry)
            .map_err(|e| format!("查询审查日志失败: {e}"))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| e.to_string())?);
        }
        Ok(out)
    }

    /// 按请求 ID 查询关联的审查记录（旧→新），供任务中心过程回放。
    pub fn reviews_by_request(&self, request_id: &str) -> Result<Vec<crate::review::ReviewEntry>, String> {
        let id = request_id.trim();
        if id.is_empty() {
            return Ok(Vec::new());
        }
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT id,ts,request_id,tool,server_name,ai_verdict,final_verdict,risk,reason,categories,\
                 model,latency_ms,cached,error,static_verdict,command_digest,\
                 tokens_in,tokens_out,attempts,token_budget,budget_retried \
                 FROM ai_review_log WHERE request_id = ?1 ORDER BY id ASC LIMIT 50",
            )
            .map_err(|e| format!("查询关联审查日志失败: {e}"))?;
        let rows = stmt
            .query_map(params![id], map_review_entry)
            .map_err(|e| format!("查询关联审查日志失败: {e}"))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| e.to_string())?);
        }
        Ok(out)
    }
}

fn map_review_entry(r: &rusqlite::Row<'_>) -> rusqlite::Result<crate::review::ReviewEntry> {
    Ok(crate::review::ReviewEntry {
        id: r.get(0)?,
        ts: r.get(1)?,
        request_id: r.get(2)?,
        tool: r.get(3)?,
        server_name: r.get(4)?,
        ai_verdict: r.get(5)?,
        final_verdict: r.get(6)?,
        risk: r.get(7)?,
        reason: r.get(8)?,
        categories: serde_json::from_str(&r.get::<_, String>(9)?).unwrap_or_default(),
        model: r.get(10)?,
        latency_ms: r.get(11)?,
        cached: r.get::<_, i64>(12)? != 0,
        error: r.get(13)?,
        static_verdict: r.get(14)?,
        command_digest: r.get(15)?,
        tokens_in: r.get(16)?,
        tokens_out: r.get(17)?,
        attempts: r.get(18)?,
        token_budget: r.get(19)?,
        budget_retried: r.get(20)?,
    })
}

/// 一条审查日志的写入载荷（R8.5）。
#[derive(Debug, Clone)]
pub struct ReviewLogRow {
    pub ts: String,
    pub session: String,
    pub request_id: String,
    pub tool: String,
    pub server_id: Option<String>,
    pub server_name: String,
    /// sha256(tool|命令|静态判定|prompt 版本|模型) 的十六进制，用于命中率统计
    pub command_hash: String,
    /// 脱敏后的命令摘要（≤200 字），不落原始全文
    pub command_digest: String,
    pub static_verdict: String,
    /// allow | review | deny | error | skipped
    pub ai_verdict: String,
    /// allow | approval | blocked
    pub final_verdict: String,
    pub risk: String,
    pub reason: String,
    pub categories: Vec<String>,
    pub model: String,
    pub latency_ms: i64,
    pub tokens_in: i64,
    pub tokens_out: i64,
    pub cached: bool,
    /// 降级/跳过的短标签（http/parse/breaker/key_error/no_key/blocked_by_static/rate_limited）
    pub error: String,
    /// 本次审查实际发出的模型请求数，含协议兼容与预算重试。
    pub attempts: i64,
    /// 最后一次请求使用的输出预算。
    pub token_budget: i64,
    pub budget_retried: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approval_stats_follow_requests_not_review_completion_order() {
        use shared::action::{AI_REVIEW, MCP_APPROVAL_REQUESTED as ASK};
        let db = Store::open(std::path::Path::new(":memory:")).unwrap();
        assert_eq!(db.approval_stats().unwrap().total, 0);
        let add = |id: &str, action: &str, outcome: &str| {
            db.lock().unwrap().execute(
                "INSERT INTO audit_log(ts,source,request_id,action,detail,outcome)
                 VALUES('2026-01-01','ai',?1,?2,'fixture-private-detail',?3)",
                params![id, action, outcome],
            ).unwrap();
        };
        let old = "AI 审查建议人工确认：fixture-private-reason";
        add("local", AI_REVIEW, "ok:ai_review:skipped:credential_input");
        add("model", AI_REVIEW, "ok:ai_review:review");
        add("model", ASK, old);
        add("local", ASK, &format!("batch:{old}"));
        add("static", ASK, "命中需审批规则「mount」");
        add("static", AI_REVIEW, "ok:ai_review:skipped:credential_input");
        add("custom", ASK, "命中需审批规则「fixture-private-rule」");
        add("write", ASK, "file_write");
        add("write", ASK, "rejected");
        add("write", ASK, "timeout");
        add("write", ASK, "not_dispatched");
        add("write", ASK, "cancelled");
        add("write", ASK, "file_write");
        // 无请求编号的旧记录不能互相关联，也不能被合并为同一条。
        add("", AI_REVIEW, "ok:ai_review:skipped:credential_input");
        add("", ASK, old);
        add("", ASK, "file_append");
        let stats = db.approval_stats().unwrap();
        assert_eq!(stats.total, 7);
        assert_eq!(stats.reasons[0].label, "AI 建议人工确认");
        assert_eq!(stats.reasons[0].count, 2);
        for label in ["疑似凭据", "静态规则 · mount", "静态规则 · 自定义", "写入文件", "追加文件"] {
            assert!(stats.reasons.iter().any(|item| item.label == label && item.count == 1));
        }
        assert!(!serde_json::to_string(&stats).unwrap().contains("fixture-private"));
        // 每个请求另有一条终态回执时，窗口仍覆盖 100 次实际发起。
        for i in 0..100 {
            add(&format!("new-{i}"), ASK, "file_restore");
            add(&format!("new-{i}"), ASK, "rejected");
        }
        let latest = db.approval_stats().unwrap();
        assert_eq!(latest.total, 100);
        assert_eq!(latest.reasons.len(), 1);
        assert_eq!(latest.reasons[0].label, "恢复文件");
    }

    #[test]
    fn approval_stats_do_not_cross_completed_calls_or_sessions() {
        use shared::action::{AI_REVIEW, MCP_APPROVAL_REQUESTED as ASK, MCP_CALL_FINISHED};
        let db = Store::open(std::path::Path::new(":memory:")).unwrap();
        let old = "AI 审查建议人工确认：旧版记录";
        for (session, action, outcome) in [
            ("one", AI_REVIEW, "ok:ai_review:skipped:credential_input"),
            ("one", ASK, old),
            ("one", MCP_CALL_FINISHED, "ok:success"),
            // 同一会话复用编号，本次没有可关联的审查记录。
            ("one", ASK, old),
            ("one", MCP_CALL_FINISHED, "ok:success"),
            // 前一个会话迟到的模型意见不能覆盖另一个会话的申请。
            ("one", AI_REVIEW, "ai_review:degraded:timeout"),
            ("two", ASK, old),
            ("two", MCP_CALL_FINISHED, "ok:success"),
            ("two", AI_REVIEW, "ok:ai_review:skipped:input_budget"),
            ("two", ASK, old),
            ("two", ASK, "rejected"),
            // 旧会话缺失终态，新会话复用编号时也应单独计数。
            ("three", ASK, "file_write"),
            ("three", ASK, "file_write"),
        ] {
            db.lock().unwrap().execute(
                "INSERT INTO audit_log(ts, source, request_id, session, action, detail, outcome)
                 VALUES('2026-01-01', 'ai', 'reused', ?1, ?2, '', ?3)",
                params![session, action, outcome],
            ).unwrap();
        }
        let stats = db.approval_stats().unwrap();
        assert_eq!(stats.total, 5);
        for (label, expected) in [("疑似凭据", 1), ("AI 建议人工确认", 2), ("输入超出预算", 1), ("写入文件", 1)] {
            assert!(stats.reasons.iter().any(|entry| entry.label == label && entry.count == expected));
        }
    }

    #[test]
    fn first_connection_cannot_replace_pinned_fingerprint() {
        let store = std::sync::Arc::new(Store::open(std::path::Path::new(":memory:")).unwrap());
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let handles: Vec<_> = ["aa", "bb"].into_iter().map(|fp| {
            let (store, barrier) = (store.clone(), barrier.clone());
            std::thread::spawn(move || {
                barrier.wait();
                (fp, store.verify_host_fingerprint("srv", fp, "ts").is_ok())
            })
        }).collect();
        let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        assert_eq!(results.iter().filter(|(_, ok)| *ok).count(), 1);
        for (fp, ok) in results {
            assert_eq!(store.verify_host_fingerprint("srv", fp, "ts").is_ok(), ok);
        }
        assert!(store.clear_host_fingerprint("srv").unwrap());
        assert!(store.verify_host_fingerprint("srv", "cc", "ts").is_ok());
    }

    #[test]
    fn call_receipt_is_unique_across_reconnects_and_expires() {
        let db = std::env::temp_dir().join(format!("sd-{}.db", uuid::Uuid::new_v4()));
        {
            let store = Store::open(&db).unwrap();
            let deadline = shared::unix_ms() + 60_000;
            assert!(store.reserve_call("id", "exec_command", "s-1", deadline).unwrap());
            assert!(!store.reserve_call("id", "exec_command", "s-2", deadline).unwrap());
            assert_eq!(store.call_receipt("id").unwrap()["status"], "running");
            store.finish_call("id", "success").unwrap();
            assert!(store.finish_call("id", "failed").is_err());
            assert!(store.reserve_call("lost", "write_file", "s-2", 1).unwrap());
        }
        {
            let store = Store::open(&db).unwrap();
            assert!(!store.reserve_call("id", "write_file", "s-2", shared::unix_ms() + 1000).unwrap());
            assert_eq!(store.call_receipt("id").unwrap(),
                serde_json::json!({"requestId":"id","tool":"exec_command","status":"success"}));
            assert_eq!(store.call_receipt("lost").unwrap()["status"], "unknown");
            let audit = store.audit_list(10, None, None, Some(shared::action::MCP_CALL_FINISHED)).unwrap();
            assert_eq!(audit.len(), 2);
            assert!(audit.iter().any(|row| row.request_id == "id" && row.ok && row.session == "s-1"));
            assert!(audit.iter().any(|row| row.request_id == "lost" && row.outcome == "unknown"));
            store.lock().unwrap().execute("UPDATE mcp_calls SET created_ms=0", []).unwrap();
            assert_eq!(store.call_receipt("id").unwrap()["status"], "not_found");
            assert!(store.reserve_call("id", "exec_command", "s-3", shared::unix_ms() + 1000).unwrap());
            store.wipe_all().unwrap();
            assert_eq!(store.call_receipt("id").unwrap()["status"], "not_found");
        }
        let _ = std::fs::remove_file(db);
    }

    #[test]
    fn retired_refs_only_disable_affected_assets_on_first_upgrade() {
        for has_copy_flag in [false, true] {
            let conn = Connection::open_in_memory().unwrap();
            conn.execute_batch(
                "CREATE TABLE servers(id TEXT, allow_ai INTEGER);
                 CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT);
                 INSERT INTO servers VALUES ('remote',1),('local',1),('other',1);",
            ).unwrap();
            retire_legacy_secret_refs(&conn).unwrap();
            conn.execute_batch(
                "CREATE TABLE secret_refs(server_id TEXT);
                 INSERT INTO secret_refs VALUES ('remote'),('local');",
            ).unwrap();
            if has_copy_flag {
                conn.execute_batch(
                    "ALTER TABLE secret_refs ADD COLUMN remote_copy INTEGER DEFAULT 1;
                     UPDATE secret_refs SET remote_copy=0 WHERE server_id='local';",
                ).unwrap();
            }
            retire_legacy_secret_refs(&conn).unwrap();
            let enabled = |id: &str| -> bool {
                conn.query_row("SELECT allow_ai FROM servers WHERE id=?1", [id], |r| r.get(0)).unwrap()
            };
            assert!(!enabled("remote"));
            assert_eq!(enabled("local"), has_copy_flag);
            assert!(enabled("other"));
            conn.execute("UPDATE servers SET allow_ai=1 WHERE id='remote'", []).unwrap();
            retire_legacy_secret_refs(&conn).unwrap();
            assert!(enabled("remote"));
        }
    }

    #[test]
    fn restoring_a_backup_preserves_legacy_asset_protection() {
        let store = Store::open(std::path::Path::new(":memory:")).unwrap();
        store.lock().unwrap().execute_batch(
            "CREATE TABLE secret_refs(server_id TEXT, remote_copy INTEGER);
             INSERT INTO secret_refs VALUES ('remote',1), ('local',0);
             INSERT INTO meta VALUES ('legacy_secret_refs_retired','1');",
        ).unwrap();
        let row = |id: &str| ServerRow {
            id: id.into(), name: id.into(), host: "localhost".into(), port: 22,
            username: "test".into(), auth_type: "password".into(), secret_blob: vec![],
            group_name: None, tags: "[]".into(), notes: None, allow_ai: true,
            created_at: "2026-11-25T00:00:00Z".into(), updated_at: "2026-11-25T00:00:00Z".into(),
            sort_order: 0,
        };
        let rows = [row("remote"), row("local"), row("other")];
        for overwrite in [false, true] {
            store.restore_servers(&rows, overwrite).unwrap();
            assert!(!store.get("remote").unwrap().unwrap().allow_ai);
            assert!(store.get("local").unwrap().unwrap().allow_ai);
            assert!(store.get("other").unwrap().unwrap().allow_ai);
        }
    }

    #[test]
    fn review_targets_require_every_authorization() {
        let store = Store::open(std::path::Path::new(":memory:")).unwrap();
        let ids = vec!["a".to_owned(), "b".to_owned()];
        store.lock().unwrap().execute_batch(
            "INSERT INTO servers (id,name,host,port,username,auth_type,secret_blob,allow_ai,created_at,updated_at)
             VALUES ('a','a','localhost',22,'test','password',X'',1,'',''),
                    ('b','b','localhost',22,'test','password',X'',1,'','');"
        ).unwrap();
        assert!(store.review_targets_allowed(&ids).unwrap());
        store.lock().unwrap().execute_batch("UPDATE servers SET allow_ai=0 WHERE id='b'").unwrap();
        assert!(!store.review_targets_allowed(&ids).unwrap());
        assert!(store.review_targets_allowed(&ids[..1]).unwrap());
        store.lock().unwrap().execute_batch("DELETE FROM servers WHERE id='a'").unwrap();
        assert!(!store.review_targets_allowed(&ids[..1]).unwrap());
    }

    #[test]
    fn layout_reorder_and_group_rename_round_trip() {
        let store = Store::open(std::path::Path::new(":memory:")).unwrap();
        let mk = |id: &str| ServerRow {
            id: id.into(), name: id.into(), host: "localhost".into(), port: 22,
            username: "test".into(), auth_type: "password".into(), secret_blob: vec![],
            group_name: Some("prod".into()), tags: "[]".into(), notes: None, allow_ai: true,
            created_at: "2026-11-25T00:00:00Z".into(), updated_at: "2026-11-25T00:00:00Z".into(),
            sort_order: 0,
        };
        for (i, id) in ["a", "b", "c"].iter().enumerate() {
            let mut row = mk(*id);
            row.created_at = format!("2026-11-25T00:00:0{i}Z");
            store.insert(&row).unwrap();
        }
        // 新插入的行排在末尾（sort_order = max + 1）
        let ids = |rows: &[ServerRow]| rows.iter().map(|r| r.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(&store.list().unwrap()), vec!["a", "b", "c"]);

        // 拖拽：c 提到最前、a 归入「生产」、b 落到未分组
        store
            .apply_layout(&[
                ("c".into(), Some("prod".into()), 0),
                ("a".into(), Some("生产".into()), 1),
                ("b".into(), None, 2),
            ])
            .unwrap();
        let rows = store.list().unwrap();
        assert_eq!(ids(&rows), vec!["c", "a", "b"], "组内顺序按 sort_order");
        assert_eq!(rows[0].group_name.as_deref(), Some("prod"));
        assert_eq!(rows[1].group_name.as_deref(), Some("生产"));
        assert_eq!(rows[2].group_name, None, "拖进未分组要清空 group_name");

        // 重命名分组：大小写/首尾空格不敏感，返回受影响台数（只有 c 的分组是 prod）
        assert_eq!(store.rename_group(" PROD ", "生产", &[]).unwrap(), 1);
        let groups: Vec<Option<String>> = store.list().unwrap().into_iter().map(|r| r.group_name).collect();
        assert_eq!(groups, vec![Some("生产".into()), Some("生产".into()), None]);
        assert_eq!(store.rename_group("不存在", "x", &[]).unwrap(), 0);
    }

    fn review_row(ts: &str, ai: &str, cached: bool) -> ReviewLogRow {
        ReviewLogRow {
            ts: ts.into(),
            session: "s-x".into(),
            request_id: String::new(),
            tool: "exec_command".into(),
            server_id: Some("srv".into()),
            server_name: "web-01".into(),
            command_hash: "ab12".into(),
            command_digest: "uptime".into(),
            static_verdict: "allow".into(),
            ai_verdict: ai.into(),
            final_verdict: "allow".into(),
            risk: "low".into(),
            reason: "r".into(),
            categories: vec!["data".into(), "network".into()],
            model: "mini".into(),
            latency_ms: 42,
            tokens_in: if cached { 0 } else { 300 },
            tokens_out: if cached { 0 } else { 24 },
            cached,
            error: String::new(),
            attempts: if cached { 0 } else { 2 },
            token_budget: if cached { 0 } else { 1024 },
            budget_retried: !cached,
        }
    }

    #[test]
    fn review_log_request_id_migration_and_query() {
        let store = Store::open(std::path::Path::new(":memory:")).unwrap();
        let mut r1 = review_row("2026-12-29T10:00:00Z", "allow", false);
        r1.request_id = "req-vis-1".into();
        let mut r2 = review_row("2026-12-29T10:00:01Z", "review", true);
        r2.request_id = "req-vis-2".into();
        store.insert_review_log(&r1).unwrap();
        store.insert_review_log(&r2).unwrap();
        let matched = store.reviews_by_request("req-vis-1").unwrap();
        assert_eq!(matched.len(), 1);
        assert_eq!(matched[0].request_id, "req-vis-1");
        assert_eq!(matched[0].ai_verdict, "allow");
        assert!(store.reviews_by_request("").unwrap().is_empty());
        assert!(store.reviews_by_request("missing").unwrap().is_empty());
    }

    #[test]
    fn review_log_upgrade_preserves_history_and_accepts_new_rows() {
        let db = std::env::temp_dir().join(format!("sd-review-{}.db", uuid::Uuid::new_v4()));
        {
            let conn = Connection::open(&db).unwrap();
            conn.execute_batch(SCHEMA_V1).unwrap();
            // 还原旧版表和一条旧版降级记录。
            conn.execute_batch(
                "ALTER TABLE ai_review_log DROP COLUMN attempts;
                 ALTER TABLE ai_review_log DROP COLUMN token_budget;
                 ALTER TABLE ai_review_log DROP COLUMN budget_retried;
                 INSERT INTO ai_review_log (ts,tool,command_hash,command_digest,static_verdict,
                    ai_verdict,final_verdict,error,tokens_in,tokens_out)
                 VALUES ('2026-11-25T01:00:00Z','exec_command','ab12','uptime','allow',
                    'error','approval','call_failed',288,12);",
            ).unwrap();
        }
        {
            let store = Store::open(&db).unwrap();
            store.insert_review_log(&review_row("2026-11-25T02:00:00Z", "allow", false)).unwrap();
        }
        // 重复打开不应重建表、清空重试信息或猜测旧记录的请求次数。
        let rows = Store::open(&db).unwrap().recent_reviews(10).unwrap();
        std::fs::remove_file(db).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].attempts, 2);
        assert_eq!(rows[0].token_budget, 1024);
        assert!(rows[0].budget_retried);
        assert_eq!(rows[1].error, "call_failed");
        assert_eq!((rows[1].tokens_in, rows[1].tokens_out), (288, 12));
        assert_eq!((rows[1].attempts, rows[1].token_budget), (0, 0));
        assert!(!rows[1].budget_retried);
    }

    #[test]
    fn review_log_insert_and_recent() {
        let store = Store::open(std::path::Path::new(":memory:")).unwrap();
        store
            .insert_review_log(&review_row("2026-11-25T01:00:00+00:00", "allow", false))
            .unwrap();
        store
            .insert_review_log(&review_row("2026-11-25T02:00:00+00:00", "deny", true))
            .unwrap();
        let all = store.recent_reviews(10).unwrap();
        assert_eq!(all.len(), 2, "两条都应可查");
        assert_eq!(all[0].ai_verdict, "deny", "新→旧排序");
        assert!(all[0].cached, "cached 标志落库往返");
        assert_eq!((all[0].attempts, all[0].token_budget), (0, 0));
        assert!(!all[0].budget_retried);
        assert_eq!((all[1].tokens_in, all[1].tokens_out), (300, 24));
        assert_eq!((all[1].attempts, all[1].token_budget), (2, 1024));
        assert!(all[1].budget_retried);
        assert_eq!(all[0].categories, vec!["data", "network"], "categories JSON 往返");
        assert_eq!(all[0].latency_ms, 42);
        assert_eq!(all[0].server_name, "web-01");
        assert_eq!(all[0].static_verdict, "allow");
        assert_eq!(all[0].command_digest, "uptime");
        assert_eq!(store.recent_reviews(1).unwrap().len(), 1, "limit 生效");
        store.set_meta(crate::review::config::META_CONFIG, "fixture").unwrap();
        store.set_meta(crate::review::config::META_KEY_BLOB, "fixture").unwrap();
        store.wipe_all().unwrap();
        assert!(store.recent_reviews(10).unwrap().is_empty());
        assert!(store.get_meta(crate::review::config::META_CONFIG).unwrap().is_none());
        assert!(store.get_meta(crate::review::config::META_KEY_BLOB).unwrap().is_none());
    }

    #[test]
    fn pre_reset_snapshot_keeps_data() {
        let db = std::env::temp_dir().join(format!("sd-snap-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&db);
        let store = Store::open(&db).expect("store");
        store
            .insert_audit("2026-11-25T00:00:00+00:00", "", "user", None, "", "ssh_exec", "d", "ok")
            .unwrap();
        let snap = std::env::temp_dir().join(format!("sd-snap-out-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&snap);
        store.snapshot_to(&snap).expect("snapshot");

        // 快照是独立文件：主库被清空后，快照仍保留数据
        store.wipe_all().unwrap();
        assert_eq!(store.audit_list(10, None, None, None).unwrap().len(), 0);
        let restored = Store::open(&snap).expect("open snapshot");
        assert_eq!(
            restored.audit_list(10, None, None, None).unwrap().len(),
            1,
            "重置前快照必须保留数据"
        );
        let _ = std::fs::remove_file(&snap);
    }

    #[test]
    fn purge_audit_respects_cutoff_and_source() {
        let db = std::env::temp_dir().join(format!("sd-audit-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&db);
        let store = Store::open(&db).expect("store");

        let old = "2026-11-01T00:00:00.000000+00:00";
        let recent = "2026-11-16T00:00:00.000000+00:00";
        for (ts, source, action) in [
            (old, "ai", shared::action::MCP_EXEC_COMMAND),
            (old, "manual", "ssh_exec"),
            (recent, "ai", shared::action::MCP_LIST_SERVERS),
            (recent, "user", "vault_unlock"),
        ] {
            store.insert_audit(ts, "", source, None, "", action, "d", "ok").unwrap();
        }
        // 清理 7 天前的 AI 记录
        let n = store
            .purge_audit_before("2026-11-10T00:00:00.000000+00:00", Some("ai"))
            .unwrap();
        assert_eq!(n, 1);
        // 旧的 manual 仍在；新的 ai 仍在
        assert_eq!(store.audit_list(100, Some("manual"), None, None).unwrap().len(), 1);
        assert_eq!(store.audit_list(100, Some("ai"), None, None).unwrap().len(), 1);
        // 全量清理剩余旧行（cutoff 覆盖 recent 前）
        let n = store
            .purge_audit_before("2026-11-15T00:00:00.000000+00:00", None)
            .unwrap();
        assert_eq!(n, 1);
        assert_eq!(store.audit_list(100, None, None, None).unwrap().len(), 2);

        let _ = std::fs::remove_file(&db);
    }

    #[test]
    fn audit_session_filter_and_ok_flag() {
        let db = std::env::temp_dir().join(format!("sd-audit-sess-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&db);
        let store = Store::open(&db).expect("store");
        // 时间戳错开：会话下拉按最近活动排序，同一时刻会并列
        let t1 = "2026-11-23T00:00:01.000000+00:00";
        let t2 = "2026-11-23T00:00:02.000000+00:00";
        let t3 = "2026-11-23T00:00:03.000000+00:00";
        let t4 = "2026-11-23T00:00:04.000000+00:00";
        store.insert_audit(t1, "s-aaa", "ai", None, "", shared::action::MCP_EXEC_COMMAND, "d", "ok").unwrap();
        store.insert_audit(t2, "s-bbb", "ai", None, "", shared::action::MCP_EXEC_COMMAND, "d", "blocked").unwrap();
        store.insert_audit(t3, "", "ai", None, "", shared::action::MCP_EXEC_COMMAND, "d", "exit=Some(0)").unwrap();
        store.insert_audit(t4, "s-bbb", "ai", None, "", shared::action::MCP_EXEC_COMMAND, "d", "exit=Some(0) timed_out").unwrap();

        // 会话筛选在 SQL 层完成
        let a = store.audit_list(100, Some("ai"), Some("s-aaa"), None).unwrap();
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].session, "s-aaa");
        assert!(a[0].ok);

        let b = store.audit_list(100, None, Some("s-bbb"), None).unwrap();
        assert_eq!(b.len(), 2);
        // blocked / timed_out 不算成功，"exit=Some(0)" 算成功
        assert!(b.iter().all(|r| !r.ok));

        let none = store.audit_list(100, Some("ai"), None, None).unwrap();
        assert_eq!(none.len(), 4);
        assert_eq!(none.iter().filter(|r| r.ok).count(), 2);

        let sessions = store.audit_sessions(10).unwrap();
        // 按最近活动倒序：s-bbb 最后一次活动更晚
        assert_eq!(sessions, vec!["s-bbb".to_string(), "s-aaa".to_string()]);

        let _ = std::fs::remove_file(&db);
    }

    #[test]
    fn audit_page_pagination_and_total() {
        let db = std::env::temp_dir().join(format!("sd-audit-page-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&db);
        let store = Store::open(&db).expect("store");
        // page_size 下限是 10，这里插 25 条、每页 10 条：3 页（10/10/5）
        for i in 0..25u32 {
            let ts = format!("2026-11-23T00:{:02}:{:02}.000000+00:00", i / 60, i % 60);
            store
                .insert_audit(&ts, "s-p", "ai", None, "", "mcp_exec_command", "d", "ok")
                .unwrap();
        }
        let filter = AuditFilter { source: Some("ai"), session: Some("s-p"), ..Default::default() };
        let p1 = store.audit_page(1, 10, filter).unwrap();
        assert_eq!(p1.total, 25);
        assert_eq!(p1.entries.len(), 10);
        let p3 = store.audit_page(3, 10, filter).unwrap();
        assert_eq!(p3.entries.len(), 5);
        let empty = store.audit_page(9, 10, filter).unwrap();
        assert!(empty.entries.is_empty());
        assert_eq!(empty.total, 25);
        // session 筛选影响 total
        let none = store.audit_page(1, 10, AuditFilter { session: Some("other"), ..filter }).unwrap();
        assert_eq!(none.total, 0);
        let _ = std::fs::remove_file(&db);
    }

    #[test]
    fn audit_write_failure_cannot_publish_a_success_receipt() {
        let store = Store::open(std::path::Path::new(":memory:")).unwrap();
        let deadline = shared::unix_ms() + 60_000;
        store.reserve_call("req", "write_file", "s1", deadline).unwrap();
        store.lock().unwrap().execute_batch(
            "CREATE TRIGGER fail_audit BEFORE INSERT ON audit_log
             BEGIN SELECT RAISE(ABORT, '模拟审计存储不可用'); END;",
        ).unwrap();
        assert!(store.finish_call("req", "success").is_err());
        assert!(store.insert_audit("ts", "s1", "manual", None, "", "sftp_write", "", "bytes=1").is_err());
        assert!(store.audit_list(10, None, None, None).unwrap().is_empty());
        assert_eq!(store.call_receipt("req").unwrap()["status"], "running");
        store.lock().unwrap().execute_batch("DROP TRIGGER fail_audit").unwrap();
        store.finish_call("req", "unknown").unwrap();
        let result = store.audit_page(1, 10, AuditFilter {
            request_id: Some("req"), ..Default::default()
        }).unwrap();
        assert_eq!(result.total, 1);
        assert_eq!(result.entries[0].result_status, "unknown");
        assert!(!result.entries[0].ok);
    }

    #[test]
    fn audit_recognizes_legacy_outcomes_only_for_their_actions() {
        for (action, outcome, expected) in [
            ("mcp_write_file", "bytes=512 backup=id", "success"),
            ("sftp_write", "bytes=0", "success"),
            ("sftp_upload", "bytes=512", "success"),
            ("sftp_download", "bytes=512", "success"),
            ("sftp_upload", "传输已取消", "cancelled"),
            ("notify_test", "accepted", "success"),
            ("mcp_download_file", "bytes=512 → /tmp/目录 名", "success"),
            ("mcp_upload_file", "bytes=512", "success"),
            ("mcp_upload_file", "bytes=512 backup=id", "success"),
            ("mcp_append_file", "bytes=512", "success"),
            ("mcp_restore_file", "backup=id bytes=512", "success"),
            ("mcp_restore_file", "source=id bytes=512 backup=id2", "success"),
            ("mcp_restore_file", "source=id bytes=512", "success"),
            ("file_backup_restore", "backup=id bytes=512", "success"),
            ("mcp_read_file", "size=16 truncated=false", "success"),
            ("sftp_read", "size=4096 truncated=true", "success"),
            ("backup_restore", "3 台", "success"),
            ("mcp_exec_batch", "done ok=3/3", "success"),
            ("mcp_exec_batch", "done ok=2/3", "partial"),
            ("mcp_exec_batch", "done ok=0/3", "failed"),
            ("mcp_approval_granted", "batch", "success"),
            ("mcp_approval_requested", "file_write", "pending"),
            ("mcp_approval_requested", "rejected", "rejected"),
            ("mcp_write_file", "blocked:readonly", "rejected"),
            ("mcp_call_finished", "unknown", "unknown"),
            ("mcp_call_finished", "not_dispatched", "not_dispatched"),
            ("ssh_exec", "exit=Some(0) timed_out", "timeout"),
            ("ssh_exec", "bytes=512", "failed"),
            ("sftp_upload", "bytes=512 error", "failed"),
            ("mcp_write_file", "bytes=failed", "failed"),
            ("mcp_restore_file", "backup=id bytes=", "failed"),
        ] {
            assert_eq!(audit_result(action, outcome), expected, "{action} {outcome}");
        }
    }

    #[tokio::test]
    async fn audit_change_filters_apply_before_pagination_and_keep_original_outcome() {
        let store = Store::open(std::path::Path::new(":memory:")).unwrap();
        let insert = |ts: &str, server: &str, action: &str| {
            store.insert_audit(ts, "s1", "manual", Some(server), "服务器", action, "", "bytes=16").unwrap();
        };
        let start = "2026-12-11T16:00:00+00:00";
        crate::ipc::with_desktop_task(Some("desktop-test".into()), async {
            for _ in 0..12 { insert(start, "srv1", "sftp_write"); }
            insert("2026-12-12T15:59:59.999999+00:00", "srv1", "sftp_upload");
            insert("2026-12-11T15:59:59.999999+00:00", "srv1", "sftp_upload");
            insert("2026-12-12T16:00:00+00:00", "srv1", "sftp_upload");
            insert(start, "srv2", "sftp_write");
            for _ in 0..30 { insert(start, "srv1", "sftp_download"); }
        }).await;
        insert(start, "srv1", "sftp_write");
        let filter = AuditFilter {
            request_id: Some("desktop-test"), server_id: Some("srv1"), changes_only: true,
            start_at: Some("2026-12-12T00:00:00+08:00"), end_at: Some("2026-12-12T16:00:00.000Z"),
            ..Default::default()
        };
        let page = store.audit_page(2, 10, filter).unwrap();
        assert_eq!((page.total, page.entries.len()), (13, 3));
        assert!(page.entries.iter().all(|e| e.ok && e.request_id == "desktop-test" && e.outcome == "bytes=16"));
        let query = |f| store.audit_page(1, 10, f);
        assert_eq!(query(AuditFilter { action: Some("sftp_upload"), ..filter }).unwrap().total, 1);
        assert_eq!(query(AuditFilter { changes_only: false, ..filter }).unwrap().total, 43);
        assert_eq!(query(AuditFilter { request_id: Some(""), ..filter }).unwrap().total, 14);
        assert_eq!(query(AuditFilter { request_id: Some("desktop-%"), ..filter }).unwrap().total, 0);
        assert!(query(AuditFilter { end_at: filter.start_at, ..filter }).is_err());
        assert!(query(AuditFilter { start_at: Some("bad"), ..filter }).is_err());
    }

    #[test]
    fn audit_server_name_snapshot_and_legacy_migration() {
        let db = std::env::temp_dir().join(format!("sd-audit-name-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&db);
        // 先造一个 R5 之前的老库（audit_log 无 server_name / session 列）
        {
            let conn = Connection::open(&db).expect("legacy db");
            conn.execute_batch(
                "CREATE TABLE audit_log (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    ts TEXT NOT NULL, source TEXT NOT NULL, server_id TEXT,
                    action TEXT NOT NULL, detail TEXT NOT NULL, outcome TEXT NOT NULL
                );",
            )
            .expect("legacy schema");
        }
        let store = Store::open(&db).expect("store");
        store
            .insert_audit(
                "2026-11-23T00:00:00+00:00",
                "",
                "user",
                Some("srv-1"),
                "生产 A",
                "ssh_exec",
                "uptime",
                "ok",
            )
            .unwrap();
        let rows = store.audit_list(10, None, None, None).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].server_id.as_deref(), Some("srv-1"));
        assert_eq!(rows[0].server_name, "生产 A");

        let _ = std::fs::remove_file(&db);
    }
}
