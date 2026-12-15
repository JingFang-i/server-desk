use super::*;
use crate::health::Reading;
use crate::workbench::incident::{self, Lesson, Observation, Transition};

fn save(conn: &Connection, case: &Incident) -> Result<(), String> {
    conn.execute(
        "INSERT INTO desk_cases(id,server_id,service_id,symptom,last_ms,resolved_ms,doc)
                  VALUES(?1,?2,?3,?4,?5,?6,?7)
                  ON CONFLICT(id) DO UPDATE SET last_ms=excluded.last_ms,
                    resolved_ms=excluded.resolved_ms,doc=excluded.doc",
        params![
            case.id,
            case.server_id,
            case.service_id.as_deref().unwrap_or_default(),
            case.symptom.code(),
            case.last_at,
            case.resolved_at,
            encode(case)?
        ],
    )
    .map_err(failed)?;
    if !case.is_open() {
        conn.execute(
            "DELETE FROM desk_cases WHERE id IN (
            SELECT id FROM desk_cases WHERE server_id=?1 AND resolved_ms IS NOT NULL
            ORDER BY resolved_ms DESC,rowid DESC LIMIT -1 OFFSET 80)",
            [&case.server_id],
        )
        .map_err(failed)?;
    }
    Ok(())
}

pub(super) fn apply(
    conn: &Connection,
    server_id: &str,
    observation: &Observation,
    at: u64,
    sample: Option<i64>,
    request: Option<&str>,
) -> Result<Option<Transition>, String> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT doc FROM desk_cases
        WHERE server_id=?1 AND service_id=?2 AND symptom=?3 AND resolved_ms IS NULL",
            params![
                server_id,
                observation.service_id.as_deref().unwrap_or_default(),
                observation.symptom.code()
            ],
            |r| r.get(0),
        )
        .optional()
        .map_err(failed)?;
    let mut item = match raw {
        Some(doc) => decode::<Incident>(&doc)?,
        None => match Incident::create(server_id, at, observation) {
            Some(c) => c,
            None => return Ok(None),
        },
    };
    let transition = item.observe(observation, at, sample, request);
    save(conn, &item)?;
    Ok(transition)
}

pub(in crate::store) fn on_health(
    conn: &Connection,
    server_id: &str,
    sample_id: i64,
    reading: &Reading,
) -> Result<(), String> {
    for observation in incident::observations(&reading.metrics) {
        apply(
            conn,
            server_id,
            &observation,
            reading.at,
            Some(sample_id),
            reading.request_id.as_deref(),
        )?;
    }
    Ok(())
}

impl Store {
    /// 侧栏只读取活动事件的计数，不解密服务登记，也不装载历史报告。
    pub(crate) fn attention_counts(&self) -> Result<Vec<(String, usize)>, String> {
        let db = self.lock()?;
        let mut stmt = db
            .prepare_cached(
                "SELECT server_id, COUNT(*) FROM desk_cases WHERE resolved_ms IS NULL
             AND json_extract(doc,'$.acknowledgedAt') IS NULL GROUP BY server_id",
            )
            .map_err(failed)?;
        let counts = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(failed)?;
        counts.collect::<Result<_, _>>().map_err(failed)
    }

    pub(crate) fn incidents(&self, server_id: &str) -> Result<Vec<Incident>, String> {
        let db = self.lock()?;
        let mut stmt = db
            .prepare_cached(
                "SELECT doc FROM desk_cases WHERE server_id=?1
            ORDER BY resolved_ms IS NULL DESC,last_ms DESC,rowid DESC LIMIT 100",
            )
            .map_err(failed)?;
        let mut items = vec![];
        let mut rows = stmt.query([server_id]).map_err(failed)?;
        while let Some(row) = rows.next().map_err(failed)? {
            let item: Incident = decode(&row.get::<_, String>(0).map_err(failed)?)?;
            if item.server_id != server_id {
                return Err("运维事件归属不符".into());
            }
            items.push(item);
        }
        Ok(items)
    }

    pub(crate) fn annotate_incident(
        &self,
        server_id: &str,
        id: &str,
        lesson: Option<Lesson>,
    ) -> Result<(), String> {
        let mut db = self.lock()?;
        let tx = db.transaction().map_err(failed)?;
        let raw: String = tx
            .query_row(
                "SELECT doc FROM desk_cases WHERE id=?1 AND server_id=?2",
                params![id, server_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(failed)?
            .ok_or("事件已不存在")?;
        let mut item: Incident = decode(&raw)?;
        if item.id != id || item.server_id != server_id {
            return Err("运维事件归属不符".into());
        }
        item.annotate(lesson, shared::unix_ms())?;
        save(&tx, &item)?;
        tx.commit().map_err(failed)
    }
}
