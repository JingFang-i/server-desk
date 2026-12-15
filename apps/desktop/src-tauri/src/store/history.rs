//! 审计与变更共用数据源。清理以用户看到的筛选及预览时的最大序号为界。
use super::{AuditFilter, Store, FILE_CHANGES};
use rusqlite::{params, params_from_iter, types::Value, Connection, TransactionBehavior};
use sha2::{Digest, Sha256};

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct HistoryScope {
    source: Option<String>,
    session: Option<String>,
    action: Option<String>,
    request_id: Option<String>,
    server_id: Option<String>,
    changes_only: bool,
    start_at: Option<String>,
    end_at: Option<String>,
}

impl HistoryScope {
    pub(crate) fn filter(&self) -> AuditFilter<'_> {
        AuditFilter {
            source: self.source.as_deref(),
            session: self.session.as_deref(),
            action: self.action.as_deref(),
            server_id: self.server_id.as_deref(),
            request_id: self.request_id.as_deref(),
            changes_only: self.changes_only,
            start_at: self.start_at.as_deref(),
            end_at: self.end_at.as_deref(),
        }
    }
}

#[derive(Debug, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct HistoryPreview {
    through_id: i64,
    count: i64,
    changes: i64,
    selection_hash: String,
}

fn selection(filter: AuditFilter<'_>, limit: i64) -> Result<(String, Vec<Value>), String> {
    let (mut clause, mut values) = filter.sql()?;
    clause.push_str(if clause.is_empty() { "WHERE " } else { " AND " });
    // 保留进行中调用的审计链。绝不修改调用去重表、任务或文件备份。
    clause.push_str(
        "a.id <= ? AND NOT EXISTS (
        SELECT 1 FROM mcp_calls c WHERE c.request_id = a.request_id AND c.status = 'running')",
    );
    values.push(limit.into());
    Ok((clause, values))
}

fn preview(conn: &Connection, clause: &str, values: &[Value]) -> Result<HistoryPreview, String> {
    let placeholders = vec!["?"; FILE_CHANGES.len()].join(",");
    let args = FILE_CHANGES
        .iter()
        .map(|s| Value::Text((*s).to_owned()))
        .chain(values.iter().cloned());
    // 进行中的调用结束时，可清理集合可能等量替换。按自增编号顺序逐条核对，
    // 既不把日志正文读入内存，也不把所有编号交给前端。
    let fail = |_: rusqlite::Error| "统计清理范围失败，请重新核对".to_string();
    let mut stmt = conn
        .prepare(&format!(
            "SELECT a.id, a.action IN ({placeholders}) FROM audit_log a {clause} ORDER BY a.id"
        ))
        .map_err(fail)?;
    let mut rows = stmt.query(params_from_iter(args)).map_err(fail)?;
    let (mut through_id, mut count, mut changes) = (0i64, 0, 0);
    let mut digest = Sha256::new();
    while let Some(row) = rows.next().map_err(fail)? {
        through_id = row.get(0).map_err(fail)?;
        digest.update(through_id.to_le_bytes());
        count += 1;
        changes += row.get::<_, i64>(1).map_err(fail)?;
    }
    Ok(HistoryPreview {
        through_id,
        count,
        changes,
        selection_hash: format!("{:x}", digest.finalize()),
    })
}

impl Store {
    pub(crate) fn history_preview(
        &self,
        filter: AuditFilter<'_>,
    ) -> Result<HistoryPreview, String> {
        let (clause, values) = selection(filter, i64::MAX)?;
        let conn = self.lock()?;
        preview(&conn, &clause, &values)
    }

    pub(crate) fn clear_history<G>(
        &self,
        filter: AuditFilter<'_>,
        expected: HistoryPreview,
        authorize_commit: impl FnOnce() -> Result<G, String>,
    ) -> Result<usize, String> {
        if expected.through_id <= 0 || expected.count <= 0 {
            return Err("没有可清理的记录".into());
        }
        let (clause, values) = selection(filter, expected.through_id)?;
        let mut conn = self.lock()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| "暂时无法清理，请稍后再试".to_string())?;
        if preview(&tx, &clause, &values)? != expected {
            return Err("记录已变化，请重新确认清理范围".into());
        }
        let count = tx
            .execute(
                &format!("DELETE FROM audit_log AS a {clause}"),
                params_from_iter(&values),
            )
            .map_err(|e| format!("清理记录失败：{e}"))?;
        if count as i64 != expected.count {
            return Err("清理数量与预览不符，已取消".into());
        }
        // 同一事务中留下最少的操作凭据，不保留被清理的内容和筛选值。
        let label = if filter.changes_only {
            "变更记录"
        } else {
            "审计日志"
        };
        tx.execute(
            "INSERT INTO audit_log(ts,source,action,detail,outcome,session,request_id)
                    VALUES (?1,'user','history_cleanup',?2,'ok','','')",
            params![
                chrono::Utc::now().to_rfc3339(),
                format!("手动清理{label} {count} 条")
            ],
        )
        .map_err(|_| "写入清理记录失败，已取消".to_string())?;
        // 扫描或删除期间若已锁定，删除与清理回执一起回滚。仅在最终提交时持有会话锁。
        let _guard = authorize_commit()?;
        tx.commit().map_err(|_| "无法保存清理结果".to_string())?;
        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn preview_matches_filtered_pages_and_excludes_late_arrivals() {
        let db = Store::open(Path::new(":memory:")).unwrap();
        let insert = |id: &str, action: &str| {
            db.insert_audit(
                "2026-12-12T01:00:00+00:00",
                "s",
                "manual",
                Some(id),
                "样例",
                action,
                "",
                "ok",
            )
            .unwrap();
        };
        for _ in 0..13 {
            insert("srv1", "sftp_write");
        }
        insert("srv1", "sftp_download");
        insert("srv2", "sftp_upload");
        let scope = AuditFilter {
            server_id: Some("srv1"),
            changes_only: true,
            start_at: Some("2026-12-12T00:00:00+08:00"),
            end_at: Some("2026-12-13T00:00:00+08:00"),
            ..Default::default()
        };
        let plan = db.history_preview(scope).unwrap();
        assert_eq!(plan.count, db.audit_page(2, 10, scope).unwrap().total);
        assert_eq!(plan.changes, 13);
        insert("srv1", "sftp_write");
        assert_eq!(db.clear_history(scope, plan, || Ok(())).unwrap(), 13);
        assert_eq!(db.history_preview(scope).unwrap().count, 1);
        let remaining = db.history_preview(Default::default()).unwrap();
        assert_eq!((remaining.count, remaining.changes), (4, 2));
        assert!(db
            .history_preview(AuditFilter {
                start_at: Some("invalid"),
                ..scope
            })
            .is_err());
        assert!(
            serde_json::from_str::<HistoryScope>(r#"{"changesOnly":true,"severId":"1"}"#).is_err()
        );
    }

    #[test]
    fn cleanup_rejects_changed_rows_even_if_totals_and_last_id_match() {
        let db = Store::open(Path::new(":memory:")).unwrap();
        db.lock()
            .unwrap()
            .execute_batch(
                "
            INSERT INTO mcp_calls VALUES ('busy','test','s','running',1,2);
            INSERT INTO audit_log(ts,source,action,detail,outcome,request_id) VALUES
              ('t','ai','ssh_test','','ok','busy'), ('t','user','ssh_test','','ok',''),
              ('t','user','ssh_test','','ok','');",
            )
            .unwrap();
        let scope = AuditFilter::default();
        let plan = db.history_preview(scope).unwrap();
        assert_eq!((plan.count, plan.through_id), (2, 3));
        // 另一窗口移除第 2 条，同时第 1 条调用结束。仅凭数量、末尾编号无法发现替换。
        db.lock()
            .unwrap()
            .execute_batch(
                "
            DELETE FROM audit_log WHERE id=2;
            UPDATE mcp_calls SET status='ok';",
            )
            .unwrap();
        assert!(db.clear_history(scope, plan, || Ok(())).is_err());
        assert_eq!(db.history_preview(scope).unwrap().count, 2);
    }

    #[test]
    fn locking_before_commit_rolls_back_deletion_and_receipt() {
        let db = Store::open(Path::new(":memory:")).unwrap();
        let vault = crate::vault::Vault::unlocked_for_test([7; crate::crypto::KEY_LEN]);
        let epoch = vault.unlocked_epoch().unwrap();
        let scope = AuditFilter::default();
        db.insert_audit("t", "s", "manual", None, "", "sftp_write", "", "ok")
            .unwrap();
        let plan = db.history_preview(scope).unwrap();
        assert!(db
            .clear_history(scope, plan, || {
                vault.lock();
                vault.hold_unlocked_epoch(epoch)
            })
            .is_err());
        let page = db.audit_page(1, 10, scope).unwrap();
        assert_eq!(page.total, 1);
        assert_eq!(page.entries[0].action, "sftp_write");
    }

    #[test]
    fn protects_running_calls_rechecks_scope_and_rolls_back_if_receipt_fails() {
        let db = Store::open(Path::new(":memory:")).unwrap();
        db.lock()
            .unwrap()
            .execute_batch(
                "
            INSERT INTO mcp_calls VALUES ('active','test','s','running',1,2);
            INSERT INTO audit_log(ts,source,action,detail,outcome,request_id) VALUES
              ('t','ai','mcp_write_file','','ok','active'), ('t','user','ssh_test','','ok','');",
            )
            .unwrap();
        let all = AuditFilter::default();
        let plan = db.history_preview(all).unwrap();
        assert_eq!(plan.count, 1);
        db.lock()
            .unwrap()
            .execute_batch("UPDATE mcp_calls SET status='ok'")
            .unwrap();
        assert!(db.clear_history(all, plan, || Ok(())).is_err());
        db.lock()
            .unwrap()
            .execute_batch(
                "CREATE TRIGGER fail_receipt BEFORE INSERT ON audit_log
            BEGIN SELECT RAISE(ABORT, '模拟写入失败'); END;",
            )
            .unwrap();
        assert!(db
            .clear_history(all, db.history_preview(all).unwrap(), || Ok(()))
            .is_err());
        assert_eq!(db.history_preview(all).unwrap().count, 2);
        db.lock()
            .unwrap()
            .execute_batch("DROP TRIGGER fail_receipt")
            .unwrap();
        assert_eq!(
            db.clear_history(all, db.history_preview(all).unwrap(), || Ok(()))
                .unwrap(),
            2
        );
        let rows = db.audit_page(1, 10, all).unwrap();
        assert_eq!(rows.total, 1);
        assert_eq!(rows.entries[0].action, "history_cleanup");
        assert_eq!(
            db.lock()
                .unwrap()
                .query_row("SELECT COUNT(*) FROM mcp_calls", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            1
        );
    }
}
