use super::*;
use crate::workbench::{
    incident::Transition,
    topology::{Binding, Check, Definition, Graph, Service, MAX_SERVICES},
};
use zeroize::Zeroizing;

fn version(conn: &Connection) -> Result<i64, String> {
    conn.query_row("SELECT version FROM desk_meta WHERE id=1", [], |r| r.get(0))
        .map_err(failed)
}

fn load(conn: &Connection, dek: &[u8; 32]) -> Result<Vec<Service>, String> {
    let mut stmt = conn
        .prepare("SELECT id,server_id,rev,body,latest FROM desk_services ORDER BY rowid LIMIT ?1")
        .map_err(failed)?;
    let mut services = Vec::new();
    let mut rows = stmt.query([MAX_SERVICES + 1]).map_err(failed)?;
    while let Some(row) = rows.next().map_err(failed)? {
        if services.len() >= MAX_SERVICES {
            return Err("服务登记数量异常".into());
        }
        let (id, owner, rev, body): (String, String, String, Vec<u8>) = (
            row.get(0).map_err(failed)?,
            row.get(1).map_err(failed)?,
            row.get(2).map_err(failed)?,
            row.get(3).map_err(failed)?,
        );
        let bytes =
            Zeroizing::new(crate::crypto::decrypt(dek, &body).map_err(|_| "服务配置无法解密")?);
        let binding: Binding = serde_json::from_slice(&bytes).map_err(|_| "服务配置损坏")?;
        if binding.id != id || binding.revision != rev || binding.config.server_id != owner {
            return Err("服务配置与资产不匹配".into());
        }
        binding.config.validate()?;
        let raw: Option<String> = row.get(4).map_err(failed)?;
        services.push(Service {
            binding,
            latest: raw.as_deref().map(decode).transpose()?,
        });
    }
    Ok(services)
}

impl Store {
    pub(crate) fn topology_version(&self) -> Result<i64, String> {
        let db = self.lock()?;
        version(&db)
    }

    pub(crate) fn services(&self, dek: &[u8; 32]) -> Result<(i64, Vec<Service>), String> {
        let db = self.lock()?;
        let tx = db.unchecked_transaction().map_err(failed)?;
        let out = (version(&tx)?, load(&tx, dek)?);
        tx.commit().map_err(failed)?;
        Ok(out)
    }

    /// 基于打开编辑框时的拓扑版本做比较更新，避免保留过期的服务操作授权。
    pub(crate) fn save_service(
        &self,
        dek: &[u8; 32],
        expected: i64,
        revision: &str,
        id: Option<String>,
        config: Definition,
    ) -> Result<String, String> {
        let mut db = self.lock()?;
        let tx = db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(failed)?;
        if version(&tx)? != expected {
            return Err("服务拓扑已更新，请刷新后再编辑".into());
        }
        confirm(&tx, &config.server_id, revision)?;
        let nodes = load(&tx, dek)?;
        let id = match id {
            Some(id) => {
                let old = nodes.iter().find(|s| s.id() == id).ok_or("服务已移除")?;
                if old.owner() != config.server_id {
                    return Err("服务不能直接改绑主机".into());
                }
                if old.config() == &config {
                    return Ok(id);
                }
                id
            }
            None => uuid::Uuid::new_v4().to_string(),
        };
        Graph::new(&nodes).validate_change(&id, &config)?;
        let binding = Binding {
            id: id.clone(),
            revision: uuid::Uuid::new_v4().to_string(),
            config,
        };
        let plain = Zeroizing::new(serde_json::to_vec(&binding).map_err(|_| "服务配置序列化失败")?);
        let body = crate::crypto::encrypt(dek, &plain).map_err(|_| "无法加密服务配置")?;
        // 改变监测目标时不能把已登记的旧服务当成同一个故障。
        let rebind = nodes.iter().find(|s| s.id() == id).is_some_and(|s| {
            s.config().unit != binding.config.unit || s.config().port != binding.config.port
        });
        if rebind {
            tx.execute("DELETE FROM desk_cases WHERE service_id=?1", [&id])
                .map_err(failed)?;
            tx.execute("DELETE FROM desk_changes WHERE service_id=?1", [&id])
                .map_err(failed)?;
        }
        tx.execute("INSERT INTO desk_services(id,server_id,rev,body) VALUES(?1,?2,?3,?4)
            ON CONFLICT(id) DO UPDATE SET rev=excluded.rev,body=excluded.body,
            at_ms=CASE WHEN ?5 THEN NULL ELSE at_ms END, latest=CASE WHEN ?5 THEN NULL ELSE latest END",
            params![id,binding.config.server_id,binding.revision,body,rebind]).map_err(failed)?;
        tx.execute("UPDATE desk_meta SET version=version+1 WHERE id=1", [])
            .map_err(failed)?;
        tx.commit().map_err(failed)?;
        Ok(id)
    }

    pub(crate) fn remove_service(
        &self,
        id: &str,
        owner: &str,
        expected: i64,
    ) -> Result<(), String> {
        let db = self.lock()?;
        let n = db
            .execute(
                "DELETE FROM desk_services WHERE id=?1 AND server_id=?2 AND
            (SELECT version FROM desk_meta WHERE id=1)=?3",
                params![id, owner, expected],
            )
            .map_err(failed)?;
        if n != 1 {
            return Err("服务或拓扑已变化，请刷新后重试".into());
        }
        Ok(())
    }

    pub(crate) fn record_service_check(
        &self,
        revision: &str,
        binding: &Binding,
        check: &Check,
        request: Option<&str>,
    ) -> Result<Option<Transition>, String> {
        let mut db = self.lock()?;
        let tx = db.transaction().map_err(failed)?;
        let id = &binding.config.server_id;
        confirm(&tx, id, revision)?;
        let count = tx
            .execute(
                "UPDATE desk_services SET latest=?1,at_ms=?2
            WHERE server_id=?3 AND id=?4 AND rev=?5 AND (at_ms IS NULL OR at_ms<=?2)",
                params![encode(check)?, check.at, id, binding.id, binding.revision],
            )
            .map_err(failed)?;
        if count != 1 {
            return Err("探针已变更或已取得更新的状态".into());
        }
        let event = cases::apply(
            &tx,
            id,
            &check.observation(&binding.id),
            check.at,
            None,
            request,
        )?;
        tx.commit().map_err(failed)?;
        Ok(event)
    }
}
