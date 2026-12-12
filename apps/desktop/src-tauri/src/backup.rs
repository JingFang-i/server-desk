//! 服务器资产加密备份。
//!
//! 两种形态：
//! - 手动导出（.sdbackup）：v2 使用备份口令重新加密凭据，v1 只能在原保险库恢复
//! - 自动备份（data_dir/backups/*.sdbackup）：用当前 DEK 加密（防误删/损坏），恢复需保险库解锁
//!
//! 文件格式：MAGIC("SDBK") | ver(1B) | salt(16B) | nonce(12B) | ciphertext(JSON payload)

use crate::crypto;
use crate::store::{ServerRow, Store};
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use rand::{rngs::OsRng, RngCore};
use serde::{Deserialize, Serialize};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use zeroize::{Zeroize, Zeroizing};

const MAGIC: &[u8; 4] = b"SDBK";
const LOCAL_VER: u8 = 1;
const PORTABLE_VER: u8 = 2;
const SALT_LEN: usize = 16;
type Key = [u8; crypto::KEY_LEN];

#[derive(Serialize, Deserialize)]
struct BackupPayload {
    version: u8,
    exported_at: String,
    servers: Vec<BackupServer>,
}

#[derive(Serialize, Deserialize)]
struct BackupServer {
    id: String,
    name: String,
    host: String,
    port: u16,
    username: String,
    auth_type: String,
    secret_blob: String, // base64(密文)
    group_name: Option<String>,
    tags: String,
    notes: Option<String>,
    allow_ai: bool,
    created_at: String,
    updated_at: String,
    /// 分组内排序位置。旧备份文件没有该字段 → 默认 0（保持原来的时间倒序观感）。
    #[serde(default)]
    sort_order: i64,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportResult {
    pub count: usize,
    pub path: String,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoreResult {
    pub imported: usize,
    pub mode: String,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupFileMeta {
    pub name: String,
    pub size_bytes: u64,
    pub created_at: String,
}

fn payload_from_store(
    store: &Store,
    dek: &Key,
    backup_key: Option<&Key>,
) -> Result<BackupPayload, String> {
    let mut rows = store.list()?;
    // 自动备份同样先校验，避免用不可恢复的新文件挤掉历史备份。
    check_credentials(&mut rows, dek, backup_key)?;
    let servers = rows
        .iter()
        .map(|r| BackupServer {
            id: r.id.clone(),
            name: r.name.clone(),
            host: r.host.clone(),
            port: r.port,
            username: r.username.clone(),
            auth_type: r.auth_type.clone(),
            secret_blob: B64.encode(&r.secret_blob),
            group_name: r.group_name.clone(),
            tags: r.tags.clone(),
            notes: r.notes.clone(),
            allow_ai: r.allow_ai,
            created_at: r.created_at.clone(),
            updated_at: r.updated_at.clone(),
            sort_order: r.sort_order,
        })
        .collect();
    Ok(BackupPayload {
        version: if backup_key.is_some() {
            PORTABLE_VER
        } else {
            LOCAL_VER
        },
        exported_at: chrono::Utc::now().to_rfc3339(),
        servers,
    })
}

fn rows_from_payload(payload: &BackupPayload) -> Result<Vec<ServerRow>, String> {
    payload
        .servers
        .iter()
        .map(|s| {
            Ok(ServerRow {
                id: s.id.clone(),
                name: s.name.clone(),
                host: s.host.clone(),
                port: s.port,
                username: s.username.clone(),
                auth_type: s.auth_type.clone(),
                secret_blob: B64
                    .decode(&s.secret_blob)
                    .map_err(|_| "备份中的凭据密文损坏")?,
                group_name: s.group_name.clone(),
                tags: s.tags.clone(),
                notes: s.notes.clone(),
                allow_ai: s.allow_ai,
                created_at: s.created_at.clone(),
                updated_at: s.updated_at.clone(),
                sort_order: s.sort_order,
            })
        })
        .collect()
}

/// 逐条校验，按需换钥。只保留当前这一条凭据的明文，出错时不输出原始数据。
fn check_credentials(
    rows: &mut [ServerRow],
    source: &Key,
    destination: Option<&Key>,
) -> Result<(), String> {
    let mut ids = std::collections::HashSet::new();
    for r in rows {
        if r.id.is_empty()
            || !ids.insert(&r.id)
            || r.name.trim().is_empty()
            || r.host.trim().is_empty()
            || r.username.trim().is_empty()
            || r.port == 0
        {
            return Err("服务器信息不完整或标识重复，操作已取消".into());
        }
        let plain = Zeroizing::new(crypto::decrypt(source, &r.secret_blob).map_err(|_| {
            if destination.is_none() {
                "无法用当前保险库解密。旧版备份只能在原保险库恢复，请在原设备重新导出新版备份"
            } else {
                "凭据无法解密，操作已取消"
            }
        })?);
        let auth: shared::AuthMethod =
            serde_json::from_slice(&plain).map_err(|_| "凭据格式异常，操作已取消")?;
        let matches_kind = auth.kind() == r.auth_type;
        let nonempty = match auth {
            shared::AuthMethod::Password { mut password } => {
                let valid = !password.is_empty();
                password.zeroize();
                valid
            }
            shared::AuthMethod::Key {
                mut private_key,
                mut passphrase,
            } => {
                let valid = !private_key.trim().is_empty();
                private_key.zeroize();
                passphrase.zeroize();
                valid
            }
        };
        if !matches_kind || !nonempty {
            return Err("凭据类型不匹配或内容为空，操作已取消".into());
        }
        if let Some(next) = destination {
            r.secret_blob = crypto::encrypt(next, &plain)?;
        }
    }
    Ok(())
}

/// 在同一目录完整写入并同步后再替换，避免中断时截断已有的备份或索引。
pub(crate) fn atomic_write(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_file_name(format!(".serverdesk-{}.tmp", uuid::Uuid::new_v4()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&tmp)?;
    let written = file.write_all(data).and_then(|_| file.sync_all());
    drop(file);
    let result = written.and_then(|_| std::fs::rename(&tmp, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// v2 只将凭据转为本次备份口令下的新密文，不包含源保险库的数据密钥。
pub fn export_encrypted(
    store: &Store,
    path: &Path,
    password: &str,
    dek: &Key,
) -> Result<ExportResult, String> {
    if password.chars().count() < 8 {
        return Err("备份口令至少 8 位".into());
    }
    let mut salt = [0u8; SALT_LEN];
    OsRng.fill_bytes(&mut salt);
    let kek = Zeroizing::new(crypto::argon2_kek(password, &salt)?);
    let payload = payload_from_store(store, dek, Some(&kek))?;
    let json = Zeroizing::new(serde_json::to_vec(&payload).map_err(|e| e.to_string())?);
    let ct = crypto::encrypt(&kek, &json)?; // 输出 = nonce(12B) || ciphertext

    let mut out = Vec::with_capacity(MAGIC.len() + 1 + SALT_LEN + ct.len());
    out.extend_from_slice(MAGIC);
    out.push(PORTABLE_VER);
    out.extend_from_slice(&salt);
    out.extend_from_slice(&ct);

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建目录失败: {e}"))?;
    }
    atomic_write(path, &out).map_err(|e| format!("写入备份文件失败: {e}"))?;
    Ok(ExportResult {
        count: payload.servers.len(),
        path: path.display().to_string(),
    })
}

/// 手动恢复时同时核对文件头和加密载荷内的版本，拒绝误用旧格式。
pub fn restore_encrypted(
    store: &Store,
    path: &Path,
    password: &str,
    mode: &str,
    dek: &Key,
) -> Result<RestoreResult, String> {
    let raw = std::fs::read(path).map_err(|e| format!("读取备份文件失败: {e}"))?;
    if raw.len() < MAGIC.len() + 1 + SALT_LEN + 12 {
        return Err("备份文件格式错误".into());
    }
    if &raw[0..4] != MAGIC {
        return Err("不是 ServerDesk 备份文件".into());
    }
    let ver = raw[4];
    if !matches!(ver, LOCAL_VER | PORTABLE_VER) {
        return Err(format!("不支持的备份格式版本: {ver}"));
    }
    let salt: [u8; SALT_LEN] = raw[5..5 + SALT_LEN]
        .try_into()
        .map_err(|_| "备份文件格式错误".to_string())?;
    let ct = &raw[5 + SALT_LEN..];
    let kek = Zeroizing::new(crypto::argon2_kek(password, &salt)?);
    let json = Zeroizing::new(crypto::decrypt(&kek, ct).map_err(|_| "备份口令错误或文件已损坏")?);
    let payload: BackupPayload = serde_json::from_slice(&json).map_err(|_| "备份内容解析失败")?;
    if payload.version != ver {
        return Err("备份文件头和内容版本不一致".into());
    }
    restore_payload(
        store,
        &payload,
        mode,
        dek,
        (ver == PORTABLE_VER).then_some(&*kek),
    )
}

/// 事务开始前完成全部校验。旧手动备份与自动备份只能使用当前保险库的密钥。
fn restore_payload(
    store: &Store,
    payload: &BackupPayload,
    mode: &str,
    dek: &Key,
    backup_key: Option<&Key>,
) -> Result<RestoreResult, String> {
    let mut rows = rows_from_payload(payload)?;
    match (payload.version, backup_key) {
        (LOCAL_VER, None) => check_credentials(&mut rows, dek, None)?,
        (PORTABLE_VER, Some(source)) => check_credentials(&mut rows, source, Some(dek))?,
        _ => return Err("备份版本与恢复方式不匹配".into()),
    }
    let overwrite = match mode {
        "overwrite" => true,
        "merge" => false,
        other => return Err(format!("未知恢复模式: {other}")),
    };
    store.restore_servers(&rows, overwrite)?;
    Ok(RestoreResult {
        imported: rows.len(),
        mode: mode.to_string(),
    })
}

// ---------- 自动备份（DEK 加密，存 data_dir/backups） ----------

pub fn auto_backup_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("backups")
}

/// 用当前 DEK 执行一次自动备份并裁剪旧文件。
pub fn run_auto_backup(
    store: &Store,
    vault: &crate::vault::Vault,
    data_dir: &Path,
    keep: usize,
) -> Result<PathBuf, String> {
    // 后台备份不延长保险库的空闲时间。
    let dek = vault
        .dek_for_display()
        .map_err(|_| "保险库已锁定，本次自动备份跳过".to_string())?;
    let payload = payload_from_store(store, &dek, None)?;
    let json = Zeroizing::new(serde_json::to_vec(&payload).map_err(|e| e.to_string())?);
    let blob = crypto::encrypt(&dek, &json)?;

    let dir = auto_backup_dir(data_dir);
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建备份目录失败: {e}"))?;
    let now = chrono::Local::now();
    let ts = now.format("%Y%m%d-%H%M%S%.9f");
    let path = dir.join(format!("auto-{ts}.sdbackup"));
    atomic_write(&path, &blob).map_err(|e| format!("写入自动备份失败: {e}"))?;

    prune_old(data_dir, keep)?;
    Ok(path)
}

/// 自动备份恢复：当前 DEK 解密（需已解锁）。
pub fn restore_auto_backup(
    store: &Store,
    vault: &crate::vault::Vault,
    data_dir: &Path,
    name: &str,
    mode: &str,
) -> Result<RestoreResult, String> {
    // 名称安全：仅允许 auto-*.sdbackup 白名单形式
    if auto_timestamp(name).is_none() {
        return Err("非法的备份文件名".into());
    }
    let dek = vault.dek().map_err(|e| e.to_string())?;
    let path = auto_backup_dir(data_dir).join(name);
    let raw = std::fs::read(&path).map_err(|e| format!("读取备份失败: {e}"))?;
    let json = Zeroizing::new(
        crypto::decrypt(&dek, &raw).map_err(|_| "自动备份解密失败（密钥不匹配或文件损坏）")?,
    );
    let payload: BackupPayload = serde_json::from_slice(&json).map_err(|_| "备份内容解析失败")?;
    restore_payload(store, &payload, mode, &dek, None)
}

// 仅管理本程序生成的文件名，兼容旧版的秒级时间戳。
fn auto_timestamp(name: &str) -> Option<&str> {
    let ts = name.strip_prefix("auto-")?.strip_suffix(".sdbackup")?;
    chrono::NaiveDateTime::parse_from_str(ts, "%Y%m%d-%H%M%S%.f").ok()?;
    Some(ts)
}

pub fn list_auto_backups(data_dir: &Path) -> Result<Vec<BackupFileMeta>, String> {
    let dir = auto_backup_dir(data_dir);
    let mut out = Vec::new();
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(out),
        Err(e) => return Err(format!("读取备份目录失败: {e}")),
    };
    for e in entries {
        let e = e.map_err(|e| format!("读取备份目录项失败: {e}"))?;
        let name = e.file_name().to_string_lossy().to_string();
        let Some(ts) = auto_timestamp(&name) else {
            continue;
        };
        let meta = e
            .metadata()
            .map_err(|e| format!("读取自动备份信息失败: {e}"))?;
        if !meta.is_file() {
            continue;
        }
        out.push(BackupFileMeta {
            created_at: ts.to_string(),
            size_bytes: meta.len(),
            name,
        });
    }
    out.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    Ok(out)
}

pub fn delete_auto_backup(data_dir: &Path, name: &str) -> Result<(), String> {
    if auto_timestamp(name).is_none() {
        return Err("非法的备份文件名".into());
    }
    std::fs::remove_file(auto_backup_dir(data_dir).join(name)).map_err(|e| format!("删除失败: {e}"))
}

fn prune_old(data_dir: &Path, keep: usize) -> Result<(), String> {
    if keep == 0 {
        return Ok(()); // 0 = 不裁剪
    }
    for f in list_auto_backups(data_dir)?.into_iter().skip(keep) {
        delete_auto_backup(data_dir, &f.name)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_DEK: [u8; crypto::KEY_LEN] = [7u8; crypto::KEY_LEN];

    fn sample_rows() -> Vec<ServerRow> {
        vec![ServerRow {
            id: "id-1".into(),
            name: "test-01".into(),
            host: "10.0.0.1".into(),
            port: 22,
            username: "root".into(),
            auth_type: "password".into(),
            secret_blob: crypto::encrypt(&TEST_DEK, br#"{"type":"password","password":"p"}"#)
                .expect("encrypt"),
            group_name: Some("prod".into()),
            tags: r#"["web"]"#.into(),
            notes: None,
            allow_ai: true,
            created_at: "2026-01-01T00:00:00Z".into(),
            updated_at: "2026-01-01T00:00:00Z".into(),
            sort_order: 0,
        }]
    }

    fn populated_store() -> Store {
        let store = Store::open(Path::new(":memory:")).unwrap();
        let row = sample_rows().pop().unwrap();
        store.insert(&row).unwrap();
        let mut key = row;
        key.id = "id-2".into();
        key.name = "test-02".into();
        key.auth_type = "key".into();
        key.allow_ai = false;
        key.secret_blob = crypto::encrypt(
            &TEST_DEK,
            br#"{"type":"key","privateKey":"demo-key","passphrase":"demo-code"}"#,
        )
        .unwrap();
        store.insert(&key).unwrap();
        store
    }

    #[test]
    fn export_roundtrip_and_wrong_password() {
        let source = populated_store();
        let target = Store::open(Path::new(":memory:")).unwrap();
        let target_dek = [9; crypto::KEY_LEN];
        let path = std::env::temp_dir().join(format!("sd-bk-{}.sdbackup", uuid::Uuid::new_v4()));
        let password = "test-passphrase";
        let res = export_encrypted(&source, &path, password, &TEST_DEK).unwrap();
        assert_eq!(res.count, 2);
        let raw = std::fs::read(&path).unwrap();
        assert_eq!(&raw[..5], b"SDBK\x02");
        assert!(!String::from_utf8_lossy(&raw).contains("10.0.0.1"));
        let key = crypto::argon2_kek(password, &raw[5..21]).unwrap();
        let json = crypto::decrypt(&key, &raw[21..]).unwrap();
        assert!(!String::from_utf8_lossy(&json).contains("demo-key"));
        assert!(!String::from_utf8_lossy(&json).contains(&B64.encode(TEST_DEK)));
        let payload: BackupPayload = serde_json::from_slice(&json).unwrap();
        for row in rows_from_payload(&payload).unwrap() {
            assert!(crypto::decrypt(&TEST_DEK, &row.secret_blob).is_err());
        }

        let res = restore_encrypted(&target, &path, password, "merge", &target_dek).unwrap();
        assert_eq!(res.imported, 2);
        for item in target.list().unwrap() {
            let original = source.get(&item.id).unwrap().unwrap();
            assert_eq!(item.allow_ai, original.allow_ai);
            assert!(crypto::decrypt(&TEST_DEK, &item.secret_blob).is_err());
            let restored = crypto::decrypt(&target_dek, &item.secret_blob).unwrap();
            assert!(restored == crypto::decrypt(&TEST_DEK, &original.secret_blob).unwrap());
        }

        // 口令、文件版本或密文错误时，覆盖恢复不得改动目标库。
        let before = target.get("id-1").unwrap().unwrap().secret_blob;
        assert!(restore_encrypted(&target, &path, "incorrect", "overwrite", &target_dek).is_err());
        let mut changed = raw.clone();
        changed[4] = LOCAL_VER;
        std::fs::write(&path, &changed).unwrap();
        assert!(restore_encrypted(&target, &path, password, "overwrite", &target_dek).is_err());
        std::fs::write(&path, &raw[..raw.len() - 1]).unwrap();
        assert!(restore_encrypted(&target, &path, password, "overwrite", &target_dek).is_err());
        assert_eq!(target.get("id-1").unwrap().unwrap().secret_blob, before);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn legacy_backup_restores_only_in_original_vault() {
        let store = populated_store();
        let path = std::env::temp_dir().join(format!("sd-bk-{}.sdbackup", uuid::Uuid::new_v4()));
        let password = "legacy-passphrase";
        // 按 v1 写出，模拟没有分组排序字段的早期文件。
        let mut payload =
            serde_json::to_value(payload_from_store(&store, &TEST_DEK, None).unwrap()).unwrap();
        payload["servers"][0]
            .as_object_mut()
            .unwrap()
            .remove("sort_order");
        let salt = [42; SALT_LEN];
        let key = crypto::argon2_kek(password, &salt).unwrap();
        let mut bytes = b"SDBK\x01".to_vec();
        bytes.extend_from_slice(&salt);
        bytes.extend(crypto::encrypt(&key, &serde_json::to_vec(&payload).unwrap()).unwrap());
        std::fs::write(&path, bytes).unwrap();
        let target = Store::open(Path::new(":memory:")).unwrap();
        restore_encrypted(&target, &path, password, "overwrite", &TEST_DEK).unwrap();
        assert_eq!(target.list().unwrap().len(), 2);
        let other = [8; crypto::KEY_LEN];
        let err = restore_encrypted(&target, &path, password, "overwrite", &other).unwrap_err();
        assert!(err.contains("原保险库"));
        assert_eq!(target.list().unwrap().len(), 2);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn malformed_second_credential_aborts_overwrite_before_transaction() {
        let source = populated_store();
        let transfer = [3; crypto::KEY_LEN];
        let mut payload = payload_from_store(&source, &TEST_DEK, Some(&transfer)).unwrap();
        payload.servers[1].secret_blob = B64.encode(crypto::encrypt(&transfer, b"bad").unwrap());
        let target = Store::open(Path::new(":memory:")).unwrap();
        let mut marker = sample_rows().pop().unwrap();
        marker.id = "preserve-me".into();
        target.insert(&marker).unwrap();
        assert!(
            restore_payload(&target, &payload, "overwrite", &TEST_DEK, Some(&transfer)).is_err()
        );
        assert_eq!(target.list().unwrap().len(), 1);
        assert!(target.get("preserve-me").unwrap().is_some());
    }

    #[test]
    fn retention_keeps_latest_local_files_and_preserves_unrelated_files() {
        let root = std::env::temp_dir().join(format!("sd-auto-{}", uuid::Uuid::new_v4()));
        let dir = auto_backup_dir(&root);
        std::fs::create_dir_all(&dir).unwrap();
        for name in [
            "auto-20200101-001000.sdbackup",
            "auto-20200102-001000.sdbackup",
            "auto-manual.sdbackup",
            "pre-reset-snapshot.db",
        ] {
            std::fs::write(dir.join(name), b"fixture").unwrap();
        }
        let vault = crate::vault::Vault::unlocked_for_test(TEST_DEK);
        let store = populated_store();
        let path = run_auto_backup(&store, &vault, &root, 2).unwrap();
        assert_eq!(list_auto_backups(&root).unwrap().len(), 2);
        assert!(!dir.join("auto-20200101-001000.sdbackup").exists());
        assert!(dir.join("auto-20200102-001000.sdbackup").exists());
        assert!(dir.join("auto-manual.sdbackup").exists());
        assert!(dir.join("pre-reset-snapshot.db").exists());
        let target = Store::open(Path::new(":memory:")).unwrap();
        let name = path.file_name().unwrap().to_str().unwrap();
        let res = restore_auto_backup(&target, &vault, &root, name, "merge").unwrap();
        assert_eq!(res.imported, 2);
        let wrong_vault = crate::vault::Vault::unlocked_for_test([8; crypto::KEY_LEN]);
        assert!(run_auto_backup(&store, &wrong_vault, &root, 1).is_err());
        assert_eq!(list_auto_backups(&root).unwrap().len(), 2);
        vault.lock();
        assert!(run_auto_backup(&store, &vault, &root, 1).is_err());
        assert_eq!(list_auto_backups(&root).unwrap().len(), 2);
        let _ = std::fs::remove_dir_all(root);
    }
}
