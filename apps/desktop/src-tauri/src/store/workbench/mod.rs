//! 运维工作台与健康采样共享同一 SQLite 事务。
//! 仅保存结构化观测；管理员登记的服务名称、探针和依赖整体加密。
mod cases;
mod history;
mod services;
#[cfg(test)]
mod tests;

use super::{health::confirm, Store};
use crate::workbench::incident::Incident;
use rusqlite::{params, Connection, OptionalExtension};

pub(super) use cases::on_health;

pub(super) fn install(conn: &mut Connection) -> Result<(), String> {
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(failed)?;
    // 备注、标签和排序只影响展示。升级旧触发器时保留历史与值守，正在执行的任务仍按资产版本校验。
    for name in ["health_on_change", "desk_rebind_asset"] {
        let legacy:bool=tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='trigger' AND name=?1 AND sql LIKE '%OLD.updated_at%')",
            [name],|r|r.get(0)).map_err(failed)?;
        if legacy {
            tx.execute_batch(&format!("DROP TRIGGER {name}"))
                .map_err(failed)?;
        }
    }
    tx.execute_batch(super::health::SCHEMA).map_err(failed)?;
    tx.execute_batch(SCHEMA).map_err(failed)?;
    // R23 数据库升级时按写入顺序回放仍保留的 48 次采样，不重新连接服务器。
    let initialized: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM desk_meta WHERE id=1)",
            [],
            |r| r.get(0),
        )
        .map_err(failed)?;
    if !initialized {
        let mut stmt = tx
            .prepare("SELECT id,server_id,reading FROM health_samples ORDER BY id")
            .map_err(failed)?;
        let mut rows = stmt.query([]).map_err(failed)?;
        while let Some(row) = rows.next().map_err(failed)? {
            let raw: String = row.get(2).map_err(failed)?;
            let Ok(reading) = serde_json::from_str(&raw) else {
                continue;
            };
            on_health(
                &tx,
                &row.get::<_, String>(1).map_err(failed)?,
                row.get(0).map_err(failed)?,
                &reading,
            )?;
        }
        tx.execute("INSERT INTO desk_meta(id,version) VALUES(1,0)", [])
            .map_err(failed)?;
    }
    tx.commit().map_err(failed)
}

pub(super) const RESET: &str = "
DELETE FROM desk_cases;
DELETE FROM desk_services;
DELETE FROM desk_runs;
DELETE FROM desk_duty;
DELETE FROM desk_changes;
UPDATE desk_meta SET version=version+1 WHERE id=1;
";

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS desk_meta(id INTEGER PRIMARY KEY CHECK(id=1),version INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS desk_cases(
    id TEXT PRIMARY KEY, server_id TEXT NOT NULL, service_id TEXT NOT NULL,
    symptom TEXT NOT NULL, last_ms INTEGER NOT NULL, resolved_ms INTEGER, doc TEXT NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_desk_case_active
    ON desk_cases(server_id,service_id,symptom) WHERE resolved_ms IS NULL;
CREATE INDEX IF NOT EXISTS idx_desk_case_history ON desk_cases(server_id,resolved_ms DESC);
CREATE TABLE IF NOT EXISTS desk_services(
    id TEXT PRIMARY KEY,server_id TEXT NOT NULL,rev TEXT NOT NULL,
    body BLOB NOT NULL,at_ms INTEGER,latest TEXT
);
CREATE INDEX IF NOT EXISTS idx_desk_service_owner ON desk_services(server_id);
CREATE TABLE IF NOT EXISTS desk_runs(
    id INTEGER PRIMARY KEY AUTOINCREMENT,server_id TEXT NOT NULL,
    at_ms INTEGER NOT NULL, request_id TEXT NOT NULL, doc TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_desk_runs_owner ON desk_runs(server_id,id DESC);
CREATE TABLE IF NOT EXISTS desk_changes(
    id TEXT PRIMARY KEY,server_id TEXT NOT NULL,service_id TEXT NOT NULL,
    at_ms INTEGER NOT NULL,doc TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_desk_change_owner ON desk_changes(server_id,at_ms DESC);
CREATE TABLE IF NOT EXISTS desk_duty(
    ticket TEXT PRIMARY KEY,version TEXT NOT NULL,model INTEGER NOT NULL DEFAULT 0,
    provider TEXT, used_at INTEGER, used INTEGER NOT NULL DEFAULT 0
);
CREATE TRIGGER IF NOT EXISTS desk_remove_watch AFTER DELETE ON health_watch BEGIN
    DELETE FROM desk_duty WHERE ticket=OLD.ticket;
END;
CREATE TRIGGER IF NOT EXISTS desk_remove_service AFTER DELETE ON desk_services BEGIN
    DELETE FROM desk_cases WHERE service_id=OLD.id;
    DELETE FROM desk_changes WHERE service_id=OLD.id;
    UPDATE desk_meta SET version=version+1 WHERE id=1;
END;
CREATE TRIGGER IF NOT EXISTS desk_remove_asset AFTER DELETE ON servers BEGIN
    DELETE FROM desk_cases WHERE server_id=OLD.id;
    DELETE FROM desk_runs WHERE server_id=OLD.id;
    DELETE FROM desk_changes WHERE server_id=OLD.id;
    DELETE FROM desk_services WHERE server_id=OLD.id;
END;
CREATE TRIGGER IF NOT EXISTS desk_rebind_asset AFTER UPDATE ON servers
WHEN OLD.name IS NOT NEW.name OR OLD.host IS NOT NEW.host OR OLD.port IS NOT NEW.port
    OR OLD.username IS NOT NEW.username OR OLD.auth_type IS NOT NEW.auth_type
    OR OLD.secret_blob IS NOT NEW.secret_blob OR OLD.group_name IS NOT NEW.group_name
    OR OLD.allow_ai IS NOT NEW.allow_ai OR OLD.created_at IS NOT NEW.created_at
BEGIN
    DELETE FROM desk_cases WHERE server_id=OLD.id;
    DELETE FROM desk_runs WHERE server_id=OLD.id;
    DELETE FROM desk_changes WHERE server_id=OLD.id;
    DELETE FROM desk_services WHERE server_id=OLD.id;
END;
";

fn failed(_: rusqlite::Error) -> String {
    "无法读写本机运维工作台记录".into()
}

fn encode<T: serde::Serialize>(doc: &T) -> Result<String, String> {
    serde_json::to_string(doc).map_err(|_| "无法保存运维记录".into())
}

fn decode<T: serde::de::DeserializeOwned>(doc: &str) -> Result<T, String> {
    serde_json::from_str(doc).map_err(|_| "运维记录格式无效".into())
}
