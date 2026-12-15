use super::*;
use crate::workbench::{recovery::Receipt, report::Report, Duty};

/// 记录只包含有限枚举、数字和本地模板生成的中文。单台分别保留最近 24 份报告和 48 次修复。
impl Store {
    pub(crate) fn save_run(
        &self,
        revision: &str,
        report: &Report,
        topology: i64,
        duty: Option<&Duty>,
    ) -> Result<(), String> {
        let mut db = self.lock()?;
        let tx = db.transaction().map_err(failed)?;
        let id = &report.server_id;
        confirm(&tx, id, revision)?;
        if let Some(d) = duty {
            if !active(&tx, id, d)? {
                return Err("值守设置已变更".into());
            }
        }
        let inserted = tx
            .execute(
                "INSERT INTO desk_runs(server_id,at_ms,request_id,doc)
            SELECT ?1,?2,?3,?4 WHERE (SELECT version FROM desk_meta WHERE id=1)=?5 AND
            (SELECT MAX(id) FROM health_samples WHERE server_id=?1)=?6",
                params![
                    id,
                    report.at,
                    report.request_id,
                    encode(report)?,
                    topology,
                    report.sample_id
                ],
            )
            .map_err(failed)?;
        if inserted != 1 {
            return Err("样本或拓扑已变化，未采纳过期报告".into());
        }
        tx.execute(
            "DELETE FROM desk_runs WHERE id IN
            (SELECT id FROM desk_runs WHERE server_id=?1 ORDER BY id DESC LIMIT -1 OFFSET 24)",
            [id],
        )
        .map_err(failed)?;
        tx.commit().map_err(failed)
    }

    pub(crate) fn runs(&self, id: &str, limit: usize) -> Result<Vec<Report>, String> {
        let db = self.lock()?;
        let mut stmt = db
            .prepare_cached(
                "SELECT doc FROM desk_runs WHERE server_id=?1 ORDER BY id DESC LIMIT ?2",
            )
            .map_err(failed)?;
        let mut rows = stmt.query(params![id, limit.min(24)]).map_err(failed)?;
        let mut reports = Vec::new();
        while let Some(row) = rows.next().map_err(failed)? {
            let report: Report = decode(&row.get::<_, String>(0).map_err(failed)?)?;
            if report.server_id != id {
                return Err("排查报告归属异常".into());
            }
            reports.push(report);
        }
        Ok(reports)
    }

    pub(crate) fn save_receipt(
        &self,
        revision: &str,
        binding: &str,
        item: &Receipt,
    ) -> Result<(), String> {
        let mut db = self.lock()?;
        let tx = db.transaction().map_err(failed)?;
        confirm(&tx, &item.server_id, revision)?;
        let changed = tx
            .execute(
                "INSERT INTO desk_changes(id,server_id,service_id,at_ms,doc)
            SELECT ?1,?2,?3,?4,?5 WHERE EXISTS
             (SELECT 1 FROM desk_services WHERE id=?3 AND server_id=?2 AND rev=?6)
            ON CONFLICT(id) DO UPDATE SET doc=excluded.doc WHERE
            server_id=excluded.server_id AND service_id=excluded.service_id",
                params![
                    item.id,
                    item.server_id,
                    item.service_id,
                    item.at,
                    encode(item)?,
                    binding
                ],
            )
            .map_err(failed)?;
        if changed != 1 {
            return Err("登记信息已改变，未能保存本次修复记录".into());
        }
        tx.execute("DELETE FROM desk_changes WHERE id IN
            (SELECT id FROM desk_changes WHERE server_id=?1 ORDER BY at_ms DESC,rowid DESC LIMIT -1 OFFSET 48)",
            [&item.server_id]).map_err(failed)?;
        tx.commit().map_err(failed)
    }

    pub(crate) fn receipts(&self, id: &str, limit: usize) -> Result<Vec<Receipt>, String> {
        let db = self.lock()?;
        let mut stmt=db.prepare_cached("SELECT doc FROM desk_changes WHERE server_id=?1 ORDER BY at_ms DESC,rowid DESC LIMIT ?2").map_err(failed)?;
        let mut rows = stmt.query(params![id, limit.min(48)]).map_err(failed)?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().map_err(failed)? {
            let receipt: Receipt = decode(&row.get::<_, String>(0).map_err(failed)?)?;
            if receipt.server_id != id {
                return Err("修复记录归属异常".into());
            }
            out.push(receipt);
        }
        Ok(out)
    }

    pub(crate) fn duty(&self) -> Result<Option<Duty>, String> {
        let db = self.lock()?;
        db.query_row(
            "SELECT ticket,version,model,provider FROM desk_duty
            WHERE EXISTS(SELECT 1 FROM health_watch w WHERE w.ticket=desk_duty.ticket) LIMIT 1",
            [],
            |r| {
                Ok(Duty {
                    ticket: r.get(0)?,
                    version: r.get(1)?,
                    model: r.get(2)?,
                    provider: r.get(3)?,
                })
            },
        )
        .optional()
        .map_err(failed)
    }

    /// 每次用户重新选择值守范围，旧凭证立即作废。增强值守必须另行明确启用。
    pub(crate) fn set_duty(
        &self,
        ticket: Option<&str>,
        provider: Option<&str>,
    ) -> Result<(), String> {
        let mut db = self.lock()?;
        let tx = db.transaction().map_err(failed)?;
        tx.execute("DELETE FROM desk_duty", []).map_err(failed)?;
        if let Some(ticket) = ticket {
            let n = tx
                .execute(
                    "INSERT INTO desk_duty(ticket,version,model,provider)
                SELECT ?1,?2,?3,?4 WHERE EXISTS(SELECT 1 FROM health_watch WHERE ticket=?1)",
                    params![
                        ticket,
                        uuid::Uuid::new_v4().to_string(),
                        provider.is_some(),
                        provider
                    ],
                )
                .map_err(failed)?;
            if n != 1 {
                return Err("值守主机清单已变化，请刷新确认".into());
            }
        }
        tx.commit().map_err(failed)
    }

    pub(crate) fn duty_active(&self, id: &str, rule: &Duty) -> Result<bool, String> {
        let db = self.lock()?;
        active(&db, id, rule)
    }

    /// 即使调用失败也扣除预算，应用重启不能清零。时钟回拨时保持原有额度。
    pub(crate) fn reserve_diagnosis(
        &self,
        rule: &Duty,
        id: &str,
        now: u64,
    ) -> Result<bool, String> {
        let db = self.lock()?;
        let n=db.execute("UPDATE desk_duty SET used_at=CASE WHEN used_at IS NULL OR used_at+3600000<=?1 THEN ?1 ELSE used_at END,
            used=CASE WHEN used_at IS NULL OR used_at+3600000<=?1 THEN 1 ELSE used+1 END
            WHERE ticket=?2 AND version=?3 AND model=1 AND provider=?4
            AND EXISTS(SELECT 1 FROM health_watch WHERE ticket=?2 AND server_id=?5)
            AND (used_at IS NULL OR used_at+3600000<=?1 OR used<6)",
            params![now,rule.ticket,rule.version,rule.provider,id]).map_err(failed)?;
        Ok(n == 1)
    }
}

fn active(conn: &Connection, id: &str, duty: &Duty) -> Result<bool, String> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM desk_duty d JOIN health_watch w ON w.ticket=d.ticket
        WHERE w.server_id=?1 AND d.ticket=?2 AND d.version=?3 AND d.model=?4 AND d.provider IS ?5)",
        params![id, duty.ticket, duty.version, duty.model, duty.provider],
        |r| r.get(0),
    )
    .map_err(failed)
}

#[cfg(test)]
mod tests {
    use crate::{health::tests::fixture, ops};

    #[test]
    fn quota_and_consent_cannot_survive_a_watch_change() {
        let (db, row, _) = fixture();
        let selected = [(row.id.clone(), ops::asset_revision(&row))];
        db.save_watches(&selected, 5).unwrap();
        let ticket = db.watches().unwrap().remove(0).ticket;
        assert!(db.duty().unwrap().is_none());
        db.set_duty(Some(&ticket), Some("fixture-digest")).unwrap();
        let rule = db.duty().unwrap().unwrap();
        assert!(!db.reserve_diagnosis(&rule, "other", 1).unwrap());
        for _ in 0..6 {
            assert!(db.reserve_diagnosis(&rule, &row.id, 1000).unwrap());
        }
        for t in [0, 1000, 3600999] {
            assert!(!db.reserve_diagnosis(&rule, &row.id, t).unwrap());
        }
        assert!(db.reserve_diagnosis(&rule, &row.id, 3601000).unwrap());
        db.save_watches(&selected, 30).unwrap();
        assert!(db.duty().unwrap().is_none());
        assert!(!db.duty_active(&row.id, &rule).unwrap());
        assert!(db.set_duty(Some(&ticket), None).is_err());
    }
}
