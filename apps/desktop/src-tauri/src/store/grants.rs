//! 只保存已确认的完整命令。按服务器、资产快照和命令精确匹配，不使用展示摘要或通配符。
use super::{map_row, Store, COLS};
use crate::{crypto, ops::asset_revision};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use zeroize::Zeroizing;

pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS command_grants (
  id TEXT PRIMARY KEY,
  server_id TEXT NOT NULL,
  digest BLOB NOT NULL,
  sealed BLOB NOT NULL,
  created_at TEXT NOT NULL,
  UNIQUE(server_id, digest)
);
CREATE TRIGGER IF NOT EXISTS command_grants_delete AFTER DELETE ON servers
BEGIN DELETE FROM command_grants WHERE server_id = OLD.id; END;
CREATE TRIGGER IF NOT EXISTS command_grants_update AFTER UPDATE OF
  id, name, host, port, username, auth_type, secret_blob, allow_ai, created_at, updated_at ON servers
BEGIN DELETE FROM command_grants WHERE server_id = OLD.id; END;
CREATE TRIGGER IF NOT EXISTS command_grants_move AFTER UPDATE OF group_name ON servers
WHEN NEW.group_name IS NOT OLD.group_name
BEGIN DELETE FROM command_grants WHERE server_id = OLD.id; END;
";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Target {
    pub id: String,
    pub revision: String,
}

impl Target {
    // 索引只用于定位候选，不能单凭散列判定授权。
    fn digest(&self, command: &str) -> Vec<u8> {
        Sha256::new()
            .chain_update(self.revision.as_bytes())
            .chain_update(command.as_bytes())
            .finalize()
            .to_vec()
    }
}

/// 把授权编号、目标和策略也认证到密文中，避免密文被错误关联到其他服务器。
#[derive(Serialize, Deserialize)]
struct Binding {
    id: String,
    target: Target,
    command: String,
    policy: [u8; 32],
}

fn unseal(dek: &[u8; 32], sealed: &[u8]) -> Option<Binding> {
    let plain = Zeroizing::new(crypto::decrypt(dek, sealed).ok()?);
    serde_json::from_slice(&plain).ok()
}

fn bound_command(dek: &[u8; 32], sealed: &[u8], id: &str, server: &str) -> Option<String> {
    unseal(dek, sealed)
        .filter(|b| b.id == id && b.target.id == server)
        .map(|b| b.command)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GrantView {
    pub id: String,
    pub server_name: String,
    pub server_group: String,
    pub server_address: String,
    pub command: String,
    pub created_at: String,
}

const READ_ERROR: &str = "读取命令授权失败";
const SAVE_ERROR: &str = "保存命令授权失败，本次未执行";
pub(crate) const STALE_GRANT: &str = "长期授权已撤销或变更，请重新提交";

fn grant_active(conn: &Connection, server: &str, id: &str) -> Result<bool, String> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM command_grants WHERE server_id=?1 AND id=?2)",
        params![server, id],
        |r| r.get(0),
    )
    .map_err(|_| READ_ERROR.into())
}

impl Store {
    /// 整批原子写入。只接受发起审批时的目标，不从前端接收服务器或命令。
    pub(crate) fn save_grants<T>(
        &self,
        dek: &[u8; 32],
        targets: &[Target],
        existing: &HashMap<String, String>,
        command: &str,
        policy: [u8; 32],
        before_commit: impl FnOnce() -> Result<T, String>,
    ) -> Result<HashMap<String, String>, String> {
        if targets.is_empty() || command.is_empty() {
            return Err(SAVE_ERROR.into());
        }
        let mut conn = self.lock()?;
        let tx = conn.transaction().map_err(|_| SAVE_ERROR)?;
        // 等待批量审批时，已授权的目标也可能被撤销、换授权或编辑。
        // 与新增记录共用一个事务，避免仅为剩余目标永久授权。
        for (server, id) in existing {
            if !grant_active(&tx, server, id)? {
                return Err(STALE_GRANT.into());
            }
        }
        let now = chrono::Utc::now().to_rfc3339();
        let mut ids = Self::matching_in(&tx, dek, targets, command, policy)?;
        for target in targets {
            let row = tx
                .query_row(
                    &format!("SELECT {COLS} FROM servers WHERE id=?1"),
                    [&target.id],
                    map_row,
                )
                .optional()
                .map_err(|_| SAVE_ERROR)?;
            if !row.is_some_and(|r| r.allow_ai && asset_revision(&r) == target.revision) {
                return Err("目标服务器或访问权限已变更，请重新提交".into());
            }
            // 两个待审批项可以先后确认同一授权。保留原编号，使正在建连的请求和撤销按钮仍有效。
            if ids.contains_key(&target.id) {
                continue;
            }
            let id = uuid::Uuid::new_v4().to_string();
            let raw = Zeroizing::new(
                serde_json::to_vec(&Binding {
                    id: id.clone(),
                    target: target.clone(),
                    command: command.into(),
                    policy,
                })
                .map_err(|_| SAVE_ERROR)?,
            );
            let sealed = crypto::encrypt(dek, &raw).map_err(|_| SAVE_ERROR)?;
            tx.execute(
                "INSERT INTO command_grants(id,server_id,digest,sealed,created_at)
                VALUES (?1,?2,?3,?4,?5) ON CONFLICT(server_id,digest) DO UPDATE SET
                id=excluded.id,sealed=excluded.sealed,created_at=excluded.created_at",
                params![id, target.id, target.digest(command), sealed, now],
            )
            .map_err(|_| SAVE_ERROR)?;
            ids.insert(target.id.clone(), id);
        }
        let _unlocked = before_commit()?;
        tx.commit().map_err(|_| SAVE_ERROR)?;
        Ok(ids)
    }

    pub(crate) fn matching_grants(
        &self,
        dek: &[u8; 32],
        targets: &[Target],
        command: &str,
        policy: [u8; 32],
    ) -> Result<HashMap<String, String>, String> {
        let conn = self.lock()?;
        Self::matching_in(&conn, dek, targets, command, policy)
    }

    fn matching_in(
        conn: &Connection,
        dek: &[u8; 32],
        targets: &[Target],
        command: &str,
        policy: [u8; 32],
    ) -> Result<HashMap<String, String>, String> {
        let mut query = conn
            .prepare("SELECT id,sealed FROM command_grants WHERE server_id=?1 AND digest=?2")
            .map_err(|_| READ_ERROR)?;
        let mut ids = HashMap::new();
        for target in targets {
            let row = query
                .query_row(params![target.id, target.digest(command)], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))
                })
                .optional()
                .map_err(|_| READ_ERROR)?;
            if let Some((id, sealed)) = row {
                if unseal(dek, &sealed).is_some_and(|b| {
                    b.id == id && &b.target == target && b.command == command && b.policy == policy
                }) {
                    ids.insert(target.id.clone(), id);
                }
            }
        }
        Ok(ids)
    }

    /// 复核撤销或重新授权，旧请求不能借用刚创建的新授权。
    pub(crate) fn grant_active(&self, server: &str, id: &str) -> Result<bool, String> {
        let conn = self.lock()?;
        grant_active(&conn, server, id)
    }

    pub(crate) fn list_grants(&self, dek: &[u8; 32]) -> Result<Vec<GrantView>, String> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT g.id, g.server_id, s.name, g.sealed, g.created_at, s.host, s.port,
                    s.username, s.group_name FROM command_grants g
            JOIN servers s ON s.id=g.server_id ORDER BY g.created_at DESC,s.name,g.id",
            )
            .map_err(|_| READ_ERROR)?;
        let rows = stmt
            .query_map([], |r| {
                let id: String = r.get(0)?;
                let server_id: String = r.get(1)?;
                let sealed: Vec<u8> = r.get(3)?;
                let command = bound_command(dek, &sealed, &id, &server_id)
                    .unwrap_or_else(|| "授权无法读取，请撤销".to_owned());
                Ok(GrantView {
                    id,
                    server_name: r.get(2)?,
                    server_group: r
                        .get::<_, Option<String>>(8)?
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| "未分组".into()),
                    server_address: format!(
                        "{}@{}:{}",
                        r.get::<_, String>(7)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, i64>(6)?
                    ),
                    command,
                    created_at: r.get(4)?,
                })
            })
            .map_err(|_| READ_ERROR)?;
        rows.collect::<Result<_, _>>()
            .map_err(|_| READ_ERROR.into())
    }

    /// 撤销和读取审计所需的原目标在同一事务完成。损坏的密文仍可删除。
    pub(crate) fn revoke_grant(
        &self,
        id: &str,
        dek: &[u8; 32],
    ) -> Result<(String, Option<String>), String> {
        let mut conn = self.lock()?;
        let tx = conn.transaction().map_err(|_| "撤销授权失败")?;
        let (server_id, sealed) = tx
            .query_row(
                "SELECT server_id, sealed FROM command_grants WHERE id=?1",
                [id],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?)),
            )
            .optional()
            .map_err(|_| READ_ERROR)?
            .ok_or("授权记录已变化，请刷新列表后重新核对")?;
        tx.execute("DELETE FROM command_grants WHERE id=?1", [id])
            .map_err(|_| "撤销授权失败")?;
        tx.commit().map_err(|_| "撤销授权失败")?;
        let command = bound_command(dek, &sealed, id, &server_id);
        Ok((server_id, command))
    }
}
