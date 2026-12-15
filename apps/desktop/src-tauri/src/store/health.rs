//! 只保存数值、固定枚举与请求编号。删除、覆盖或改变资产时，取消值守并清除基线。
use super::{map_row, Store, COLS};
use crate::health::{Reading, Watch};
use crate::ops::asset_revision;
use rusqlite::{params, Connection, OptionalExtension};

pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS health_watch (
    server_id TEXT PRIMARY KEY,
    ticket TEXT NOT NULL,
    minutes INTEGER NOT NULL CHECK (minutes IN (5,15,30,60))
);
CREATE TABLE IF NOT EXISTS health_samples (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    server_id TEXT NOT NULL,
    at_ms INTEGER NOT NULL,
    reading TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_health_samples ON health_samples(server_id,id);
CREATE TRIGGER IF NOT EXISTS health_on_delete AFTER DELETE ON servers BEGIN
    DELETE FROM health_samples WHERE server_id=OLD.id;
    DELETE FROM health_watch WHERE server_id=OLD.id;
END;
CREATE TRIGGER IF NOT EXISTS health_on_change AFTER UPDATE ON servers
WHEN OLD.name IS NOT NEW.name OR OLD.host IS NOT NEW.host OR OLD.port IS NOT NEW.port
    OR OLD.username IS NOT NEW.username OR OLD.auth_type IS NOT NEW.auth_type
    OR OLD.secret_blob IS NOT NEW.secret_blob OR OLD.group_name IS NOT NEW.group_name
    OR OLD.allow_ai IS NOT NEW.allow_ai OR OLD.created_at IS NOT NEW.created_at
BEGIN
    DELETE FROM health_samples WHERE server_id=OLD.id;
    DELETE FROM health_watch WHERE server_id=OLD.id;
END;
";

fn failed(_: rusqlite::Error) -> String {
    "无法读写本机巡检记录".into()
}

pub(super) fn confirm(conn: &Connection, id: &str, revision: &str) -> Result<(), String> {
    let current = conn
        .query_row(
            &format!("SELECT {COLS} FROM servers WHERE id=?1"),
            [id],
            map_row,
        )
        .optional()
        .map_err(failed)?;
    if current.is_some_and(|row| row.allow_ai && asset_revision(&row) == revision) {
        Ok(())
    } else {
        Err("资产或授权已变更，请刷新后重试".into())
    }
}

impl Store {
    pub(crate) fn watches(&self) -> Result<Vec<Watch>, String> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT w.server_id,w.ticket,w.minutes,
                (SELECT at_ms FROM health_samples s WHERE s.server_id=w.server_id ORDER BY id DESC LIMIT 1)
             FROM health_watch w ORDER BY w.server_id LIMIT 21"
        ).map_err(failed)?;
        let watches = stmt
            .query_map([], |row| {
                Ok(Watch {
                    id: row.get(0)?,
                    ticket: row.get(1)?,
                    minutes: row.get(2)?,
                    last: row.get(3)?,
                })
            })
            .map_err(failed)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(failed)?;
        if watches.len() > 20
            || watches
                .iter()
                .any(|w| !matches!(w.minutes, 5 | 15 | 30 | 60))
        {
            return Err("值守设置无效，请重新保存".into());
        }
        Ok(watches)
    }

    pub(crate) fn watch_active(&self, id: &str, ticket: &str) -> Result<bool, String> {
        self.lock()?
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM health_watch WHERE server_id=?1 AND ticket=?2)",
                params![id, ticket],
                |r| r.get(0),
            )
            .map_err(failed)
    }

    pub(crate) fn save_watches(
        &self,
        selected: &[(String, String)],
        minutes: u32,
    ) -> Result<(), String> {
        let mut conn = self.lock()?;
        let tx = conn.transaction().map_err(failed)?;
        tx.execute("DELETE FROM health_watch", []).map_err(failed)?;
        let ticket = uuid::Uuid::new_v4().to_string();
        for (id, revision) in selected {
            confirm(&tx, id, revision)?;
            tx.execute(
                "INSERT INTO health_watch(server_id,ticket,minutes) VALUES(?1,?2,?3)",
                params![id, ticket, minutes],
            )
            .map_err(failed)?;
        }
        tx.commit().map_err(failed)
    }

    pub(crate) fn record_health(
        &self,
        id: &str,
        revision: &str,
        ticket: Option<&str>,
        reading: &Reading,
    ) -> Result<i64, String> {
        let raw = serde_json::to_string(reading).map_err(|_| "巡检数据格式错误")?;
        let mut conn = self.lock()?;
        let tx = conn.transaction().map_err(failed)?;
        confirm(&tx, id, revision)?;
        if let Some(expected) = ticket {
            let active: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM health_watch WHERE server_id=?1 AND ticket=?2)",
                    params![id, expected],
                    |r| r.get(0),
                )
                .map_err(failed)?;
            if !active {
                return Err("值守设置已变更".into());
            }
        }
        tx.execute(
            "INSERT INTO health_samples(server_id,at_ms,reading) VALUES(?1,?2,?3)",
            params![id, reading.at, raw],
        )
        .map_err(failed)?;
        let sample_id = tx.last_insert_rowid();
        super::workbench::on_health(&tx, id, sample_id, reading)?;
        tx.execute(
            "DELETE FROM health_samples WHERE server_id=?1 AND id <= (
            SELECT id FROM health_samples WHERE server_id=?1 ORDER BY id DESC LIMIT 1 OFFSET 48)",
            [id],
        )
        .map_err(failed)?;
        tx.commit().map_err(failed)?;
        Ok(sample_id)
    }

    pub(crate) fn health_history(&self, id: &str) -> Result<Vec<(i64, Reading)>, String> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare_cached(
            "SELECT id,reading FROM health_samples WHERE server_id=?1 ORDER BY id DESC LIMIT 48"
        ).map_err(failed)?;
        let mut rows = stmt.query([id]).map_err(failed)?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().map_err(failed)? {
            let raw: String = row.get(1).map_err(failed)?;
            let data = serde_json::from_str(&raw).map_err(|_| "巡检记录已损坏")?;
            out.push((row.get(0).map_err(failed)?, data));
        }
        out.reverse();
        Ok(out)
    }
}
