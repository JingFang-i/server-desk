//! 主密码保险库。
//!
//! 安全模型：随机 32 字节 DEK 加密一切凭据；DEK 由「主密码 Argon2id 派生的 KEK」
//! AES-GCM 包裹后落盘；DEK 仅在解锁期间存在于内存（Zeroizing，释放即清零）。
//! 空闲自动锁；可选 OS Keychain（macOS Keychain / Windows DPAPI Credential Manager）
//! 镜像 DEK 以支持启动自动解锁（默认关闭）。

use crate::crypto::{self, KEY_LEN};
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use rand::{rngs::OsRng, RngCore};
use rusqlite::Connection;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::Instant;
use zeroize::Zeroizing;

const KEYCHAIN_SERVICE: &str = "com.qsmx.serverdesk";
const KEYCHAIN_USER: &str = "vault-dek";
/// 默认不自动锁：由用户手动锁定（侧栏「锁定保险库」/设置页「立即锁定」）。
/// 2026-11-24 产品决策：日常本机使用以手动锁为准；需要定时锁在设置页调 5/10/30/60 分钟。
/// （此前曾按 M2 文档把默认改回 10 分钟，与实际使用习惯不符，现改回 0。）
const DEFAULT_AUTOLOCK_MINUTES: u64 = 0;
const MIN_PASSWORD_LEN: usize = 8;

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VaultStatus {
    pub initialized: bool,
    pub unlocked: bool,
    pub auto_lock_minutes: u64,
    pub keychain_auto_unlock: bool,
}

#[derive(Debug)]
pub enum VaultError {
    NotInitialized,
    AlreadyInitialized,
    WeakPassword(String),
    WrongPassword,
    Locked,
    Keychain(String),
    Io(String),
}

impl fmt::Display for VaultError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            VaultError::NotInitialized => write!(f, "保险库尚未初始化"),
            VaultError::AlreadyInitialized => write!(f, "保险库已初始化，不可重复设置"),
            VaultError::WeakPassword(m) => write!(f, "{m}"),
            VaultError::WrongPassword => write!(f, "主密码错误"),
            VaultError::Locked => write!(f, "保险库已锁定"),
            VaultError::Keychain(m) => write!(f, "系统钥匙串操作失败: {m}"),
            VaultError::Io(m) => write!(f, "{m}"),
        }
    }
}

/// 旧数据迁移结果（M1 过渡密钥 → 保险库 DEK）。
#[derive(Debug)]
pub struct MigrationOutcome {
    pub migrated: usize,
    pub failed: Vec<String>,
}

impl MigrationOutcome {
    pub fn summary(&self) -> Option<String> {
        if self.migrated == 0 && self.failed.is_empty() {
            return None;
        }
        if self.failed.is_empty() {
            Some(format!("已将 {0} 条 M1 旧凭据迁移进主密码保险库", self.migrated))
        } else {
            Some(format!(
                "迁移完成 {0} 条，失败 {1} 条（{2}），旧密钥文件已保留以便重试",
                self.migrated,
                self.failed.len(),
                self.failed.join(", ")
            ))
        }
    }
}

struct Inner {
    dek: Option<Zeroizing<[u8; KEY_LEN]>>,
    // 即使锁定后很快又解锁，锁定前启动的密码派生也不能再提交。
    lock_epoch: u64,
    last_activity: Instant,
    salt_hex: String,
    wrapped_dek: Option<Vec<u8>>,
    auto_lock_minutes: u64, // 0 = 永不自动锁
    keychain_auto_unlock: bool,
}

pub struct Vault {
    dir: PathBuf,
    conn: Mutex<Connection>,
    inner: Mutex<Inner>,
    on_expired: std::sync::OnceLock<Box<dyn Fn() + Send + Sync>>,
}

fn to_hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn from_hex(s: &str) -> Result<Vec<u8>, String> {
    let s = s.trim();
    if !s.is_ascii() || !s.len().is_multiple_of(2) {
        return Err("保险库盐值格式异常".into());
    }
    (0..s.len() / 2)
        .map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).map_err(|_| "hex 解码失败".to_string()))
        .collect()
}

fn argon2_kek(password: &str, salt: &[u8]) -> Result<Zeroizing<[u8; KEY_LEN]>, VaultError> {
    let kek = Zeroizing::new(crate::crypto::argon2_kek(password, salt).map_err(VaultError::Io)?);
    Ok(kek)
}

fn wrap_dek(kek: &[u8; KEY_LEN], dek: &[u8; KEY_LEN]) -> Result<Vec<u8>, VaultError> {
    crypto::encrypt(kek, dek).map_err(VaultError::Io)
}

fn unwrap_dek(kek: &[u8; KEY_LEN], blob: &[u8]) -> Result<Zeroizing<[u8; KEY_LEN]>, VaultError> {
    let pt = Zeroizing::new(crypto::decrypt(kek, blob).map_err(|_| VaultError::WrongPassword)?);
    if pt.len() != KEY_LEN {
        return Err(VaultError::Io("DEK 长度异常".into()));
    }
    let mut dek = Zeroizing::new([0u8; KEY_LEN]);
    dek.copy_from_slice(&pt);
    Ok(dek)
}

impl Vault {
    pub fn open(dir: &Path, db_path: &Path) -> Result<Self, String> {
        let conn = Connection::open(db_path).map_err(|e| format!("打开保险库存储失败: {e}"))?;
        conn.execute_batch("PRAGMA journal_mode=WAL;")
            .map_err(|e| format!("设置 WAL 失败: {e}"))?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);",
        )
        .map_err(|e| format!("初始化 meta 表失败: {e}"))?;

        let get = |k: &str| -> Option<String> {
            conn.query_row("SELECT value FROM meta WHERE key=?1", [k], |r| r.get(0))
                .ok()
        };
        let (salt_hex, wrapped) = Self::read_wrapper(&conn).map_err(|e| e.to_string())?;
        // 未设置过时默认不自动锁。
        let auto_lock_minutes = get("auto_lock_minutes")
            .and_then(|s| s.parse().ok())
            .unwrap_or(DEFAULT_AUTOLOCK_MINUTES);
        let keychain_auto_unlock = get("keychain_auto_unlock").is_some_and(|s| s == "1");

        Ok(Self {
            dir: dir.to_path_buf(),
            conn: Mutex::new(conn),
            on_expired: Default::default(),
            inner: Mutex::new(Inner {
                dek: None,
                lock_epoch: 0,
                last_activity: Instant::now(),
                salt_hex,
                wrapped_dek: wrapped,
                auto_lock_minutes,
                keychain_auto_unlock,
            }),
        })
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn conn(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn set_meta(conn: &Connection, key: &str, value: &str) -> Result<(), VaultError> {
        conn.execute(
            "INSERT INTO meta(key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [key, value],
        )
        .map_err(|e| VaultError::Io(format!("写入 meta 失败: {e}")))?;
        Ok(())
    }

    /// 一条查询读取同一版盐与密文。读取失败或密文损坏时，不得当成首次初始化。
    fn read_wrapper(conn: &Connection) -> Result<(String, Option<Vec<u8>>), VaultError> {
        let (salt, blob): (Option<String>, Option<String>) = conn.query_row(
            "SELECT (SELECT value FROM meta WHERE key='vault_salt'),
                    (SELECT value FROM meta WHERE key='vault_wrapped_dek')",
            [], |r| Ok((r.get(0)?, r.get(1)?)),
        ).map_err(|_| VaultError::Io("无法读取保险库状态".into()))?;
        let wrapped = blob.map(|s| B64.decode(s.as_bytes())).transpose()
            .map_err(|_| VaultError::Io("保险库密钥密文格式异常".into()))?;
        Ok((salt.unwrap_or_default(), wrapped))
    }

    /// 调用方持有 inner。盐与密文必须成对提交，且不能覆盖另一实例刚写入的密码。
    fn save_wrapper(&self, previous: &Inner, salt: &str, wrapped: &[u8]) -> Result<(), VaultError> {
        let mut conn = self.conn();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|_| VaultError::Io("无法锁定保险库存储，请稍后重试".into()))?;
        let (old_salt, old_blob) = Self::read_wrapper(&tx)?;
        if old_salt != previous.salt_hex || old_blob != previous.wrapped_dek {
            return Err(VaultError::Io("保险库已发生变化，请重启应用后重试".into()));
        }
        Self::set_meta(&tx, "vault_salt", salt)?;
        Self::set_meta(&tx, "vault_wrapped_dek", &B64.encode(wrapped))?;
        if previous.dek.is_some() && Self::expired(previous) {
            return Err(VaultError::Locked);
        }
        tx.commit().map_err(|_| VaultError::Io("保存保险库失败".into()))
    }

    pub fn status(&self) -> VaultStatus {
        let g = self.inner();
        VaultStatus {
            initialized: g.wrapped_dek.is_some() && !g.salt_hex.is_empty(),
            unlocked: g.dek.is_some() && !Self::expired(&g),
            auto_lock_minutes: g.auto_lock_minutes,
            keychain_auto_unlock: g.keychain_auto_unlock,
        }
    }

    /// 首次初始化：生成 salt 与 DEK，用主密码包裹后落盘并解锁。
    pub fn setup(&self, password: &str) -> Result<(), VaultError> {
        if password.chars().count() < MIN_PASSWORD_LEN {
            return Err(VaultError::WeakPassword(format!(
                "主密码至少 {MIN_PASSWORD_LEN} 位"
            )));
        }
        let mut g = self.inner();
        if g.wrapped_dek.is_some() {
            return Err(VaultError::AlreadyInitialized);
        }
        let mut salt = [0u8; 16];
        OsRng.fill_bytes(&mut salt);
        let kek = argon2_kek(password, &salt)?;
        let mut dek = Zeroizing::new([0u8; KEY_LEN]);
        OsRng.fill_bytes(&mut *dek);
        let wrapped = wrap_dek(&kek, &dek)?;

        let salt_hex = to_hex(&salt);
        self.save_wrapper(&g, &salt_hex, &wrapped)?;
        g.salt_hex = salt_hex;
        g.wrapped_dek = Some(wrapped);
        g.dek = Some(dek);
        g.last_activity = Instant::now();
        drop(g);
        self.keychain_sync()?;
        Ok(())
    }

    /// 即使由钥匙串解锁，也必须用当前主密码解出同一把 DEK。
    /// 仅更新外层包裹，凭据、文件备份与系统钥匙串中的数据密钥均保持不变。
    pub fn change_password(&self, current: &str, new: &str) -> Result<(), VaultError> {
        let (salt_hex, wrapped, epoch) = {
            let g = self.inner();
            let wrapped = g.wrapped_dek.clone().ok_or(VaultError::NotInitialized)?;
            if g.dek.is_none() || Self::expired(&g) {
                return Err(VaultError::Locked);
            }
            (g.salt_hex.clone(), wrapped, g.lock_epoch)
        };
        if new.chars().count() < MIN_PASSWORD_LEN {
            return Err(VaultError::WeakPassword(format!("新主密码至少 {MIN_PASSWORD_LEN} 位")));
        }
        if current == new {
            return Err(VaultError::WeakPassword("新主密码不能与当前主密码相同".into()));
        }
        // 派生时不占用保险库的锁，允许手动锁定和到期巡检即时生效。
        let salt = from_hex(&salt_hex).map_err(VaultError::Io)?;
        let old_key = argon2_kek(current, &salt)?;
        let dek = unwrap_dek(&old_key, &wrapped)?;
        let mut new_salt = [0u8; 16];
        OsRng.fill_bytes(&mut new_salt);
        let key = argon2_kek(new, &new_salt)?;
        let new_wrapped = wrap_dek(&key, &dek)?;
        let new_hex = to_hex(&new_salt);

        let mut g = self.inner();
        if g.lock_epoch != epoch || g.dek.is_none() || Self::expired(&g) {
            return Err(VaultError::Locked);
        }
        if g.salt_hex != salt_hex || g.wrapped_dek.as_ref() != Some(&wrapped)
            || g.dek.as_deref() != Some(&*dek)
        {
            return Err(VaultError::Io("保险库已发生变化，请重新解锁".into()));
        }
        self.save_wrapper(&g, &new_hex, &new_wrapped)?;
        g.salt_hex = new_hex;
        g.wrapped_dek = Some(new_wrapped);
        g.last_activity = Instant::now();
        Ok(())
    }

    /// 解锁：主密码派生 KEK 解包 DEK。
    pub fn unlock(&self, password: &str) -> Result<(), VaultError> {
        let epoch = self.inner().lock_epoch;
        // 其他实例可能已改密。手动解锁不能用进程启动时缓存的旧包裹。
        let (salt_hex, wrapped) = Self::read_wrapper(&self.conn())?;
        let wrapped = wrapped.ok_or(VaultError::NotInitialized)?;
        let salt = from_hex(&salt_hex).map_err(VaultError::Io)?;
        let kek = argon2_kek(password, &salt)?;
        let dek = unwrap_dek(&kek, &wrapped)?;
        let mut g = self.inner();
        if g.lock_epoch != epoch {
            return Err(VaultError::Locked);
        }
        let (latest_salt, latest_blob) = Self::read_wrapper(&self.conn())?;
        if latest_salt != salt_hex || latest_blob.as_ref() != Some(&wrapped) {
            return Err(VaultError::Io("解锁期间保险库已更新，请重新输入主密码".into()));
        }
        g.salt_hex = salt_hex;
        g.wrapped_dek = Some(wrapped);
        g.dek = Some(dek);
        g.last_activity = Instant::now();
        // 「系统钥匙串自动解锁」开启时，解锁成功即写入条目，
        // 保证下次启动能自动解锁（此前只有「保存设置」这一条写入路径）。
        // 注意：必须先释放 g 再调 keychain_sync——它内部会再取同一把
        // std::sync::Mutex（不可重入），同时持有会永久死锁（界面假死）。
        let need_keychain_sync = g.keychain_auto_unlock;
        drop(g);
        if need_keychain_sync {
            if let Err(e) = self.keychain_sync() {
                eprintln!("保险库：Keychain 条目写入失败，下次启动需手动解锁（{e}）");
            }
        }
        Ok(())
    }

    pub(crate) fn on_expired(&self, notify: impl Fn() + Send + Sync + 'static) {
        let _ = self.on_expired.set(Box::new(notify));
    }

    pub fn lock(&self) {
        let mut g = self.inner();
        g.lock_epoch = g.lock_epoch.wrapping_add(1);
        g.dek = None;
    }

    pub fn is_unlocked(&self) -> bool {
        self.unlocked_epoch().is_some()
    }

    pub(crate) fn unlocked_epoch(&self) -> Option<u64> {
        let g = self.inner();
        (g.dek.is_some() && !Self::expired(&g)).then_some(g.lock_epoch)
    }

    /// 清理事务提交前才短暂持锁。数据库已经持有写锁，不能反向等待保险库锁。
    pub(crate) fn hold_unlocked_epoch(&self, epoch: u64) -> Result<impl Drop + '_, String> {
        let g = self.inner.try_lock().map_err(|_| "保险库忙，请重新确认".to_string())?;
        if g.lock_epoch != epoch || g.dek.is_none() || Self::expired(&g) {
            return Err("保险库已锁定，请重新确认".into());
        }
        Ok(g)
    }

    /// 取 DEK（同时刷新活动时间）；若已越过空闲阈值则先自动锁定。
    pub fn dek(&self) -> Result<Zeroizing<[u8; KEY_LEN]>, VaultError> {
        let mut g = self.inner();
        if self.auto_lock_if_expired(&mut g) {
            drop(g);
            if let Some(notify) = self.on_expired.get() { notify(); }
            return Err(VaultError::Locked);
        }
        if g.dek.is_some() {
            g.last_activity = Instant::now();
            Ok(g.dek.clone().unwrap())
        } else {
            Err(VaultError::Locked)
        }
    }

    /// 后台脱敏只在保险库仍有效时临时借用 DEK，不延长解锁时间。
    pub(crate) fn dek_for_display(&self) -> Result<Zeroizing<[u8; KEY_LEN]>, VaultError> {
        let g = self.inner();
        if Self::expired(&g) {
            return Err(VaultError::Locked);
        }
        g.dek.clone().ok_or(VaultError::Locked)
    }

    #[cfg(test)]
    pub(crate) fn unlocked_for_test(dek: [u8; KEY_LEN]) -> Self {
        // 仅内存夹具，避免测试读写系统钥匙串。
        let vault = Self::open(Path::new("."), Path::new(":memory:")).unwrap();
        vault.inner().dek = Some(Zeroizing::new(dek));
        vault
    }

    fn expired(g: &Inner) -> bool {
        g.auto_lock_minutes > 0 && g.last_activity.elapsed().as_secs() >= g.auto_lock_minutes.saturating_mul(60)
    }

    fn auto_lock_if_expired(&self, g: &mut Inner) -> bool {
        if g.dek.is_none() || !Self::expired(g) {
            return false;
        }
        g.lock_epoch = g.lock_epoch.wrapping_add(1);
        g.dek = None;
        true
    }

    /// 定时巡检与实际取密钥共享锁定通知，先释放互斥锁再通知窗口。
    pub fn check_auto_lock(&self) -> bool {
        let locked = self.auto_lock_if_expired(&mut self.inner());
        if locked {
            if let Some(notify) = self.on_expired.get() { notify(); }
        }
        locked
    }

    pub fn set_settings(
        &self,
        auto_lock_minutes: u64,
        keychain_auto_unlock: bool,
    ) -> Result<(), VaultError> {
        let mut g = self.inner();
        if g.dek.is_none() || Self::expired(&g) {
            return Err(VaultError::Locked);
        }
        {
            let mut conn = self.conn();
            let tx = conn.transaction().map_err(|_| VaultError::Io("无法更新安全设置".into()))?;
            Self::set_meta(&tx, "auto_lock_minutes", &auto_lock_minutes.to_string())?;
            Self::set_meta(
                &tx,
                "keychain_auto_unlock",
                if keychain_auto_unlock { "1" } else { "0" },
            )?;
            // 等待写锁期间到期时，不能通过改为「永不自动锁」恢复旧会话。
            if Self::expired(&g) {
                return Err(VaultError::Locked);
            }
            tx.commit().map_err(|_| VaultError::Io("保存安全设置失败".into()))?;
        }
        g.auto_lock_minutes = auto_lock_minutes;
        g.keychain_auto_unlock = keychain_auto_unlock;
        drop(g);
        self.keychain_sync()?;
        Ok(())
    }

    /// 依据开关同步 Keychain 内容（开启且已解锁时写入；关闭时删除）。
    fn keychain_sync(&self) -> Result<(), VaultError> {
        let g = self.inner();
        let enabled = g.keychain_auto_unlock;
        let dek = g.dek.clone();
        drop(g);
        let entry =
            keyring::Entry::new(KEYCHAIN_SERVICE, KEYCHAIN_USER).map_err(|e| {
                VaultError::Keychain(format!("创建条目失败: {e}"))
            })?;
        if enabled {
            match dek {
                Some(d) => {
                    entry
                        .set_password(&B64.encode(d.as_slice()))
                        .map_err(|e| VaultError::Keychain(format!("写入失败: {e}")))?;
                    // 写入后读回校验：macOS 钥匙串偶发静默失败，读不回来等于白写
                    let back = entry.get_password().map_err(|e| {
                        VaultError::Keychain(format!("写入后读取校验失败: {e}"))
                    })?;
                    if back != B64.encode(d.as_slice()) {
                        return Err(VaultError::Keychain("写入后读取校验不一致".into()));
                    }
                }
                None => return Err(VaultError::Locked),
            }
        } else {
            let _ = entry.delete_credential(); // 不存在不算错误
        }
        Ok(())
    }

    /// 启动时尝试用 Keychain 自动解锁（仅在开关开启时有效）。
    pub fn try_keychain_auto_unlock(&self) -> Result<bool, VaultError> {
        let enabled = self.inner().keychain_auto_unlock;
        if !enabled {
            return Ok(false);
        }
        let entry = keyring::Entry::new(KEYCHAIN_SERVICE, KEYCHAIN_USER)
            .map_err(|e| VaultError::Keychain(format!("创建条目失败: {e}")))?;
        let b64 = match entry.get_password() {
            Ok(v) => v,
            // 条目不存在 = 自动解锁已开启但从未成功写入：给出明确指引
            Err(keyring::Error::NoEntry) => {
                eprintln!("保险库：钥匙串自动解锁已开启但条目不存在（解锁一次后会自动写入），本次需要手动解锁");
                return Ok(false);
            }
            Err(e) => {
                eprintln!("保险库：钥匙串自动解锁条目读取失败（{e}）");
                return Ok(false);
            }
        };
        let raw = B64.decode(b64.as_bytes())
            .map_err(|_| VaultError::Keychain("Keychain 内容损坏".into()))?;
        if raw.len() != KEY_LEN {
            return Err(VaultError::Keychain("Keychain 内容长度异常".into()));
        }
        let mut dek = Zeroizing::new([0u8; KEY_LEN]);
        dek.copy_from_slice(&raw);
        let mut g = self.inner();
        if g.wrapped_dek.is_none() {
            return Ok(false);
        }
        g.dek = Some(dek);
        g.last_activity = Instant::now();
        Ok(true)
    }

    /// 迁移 M1 过渡密钥加密的旧凭据到当前 DEK。需已解锁。
    pub fn migrate_legacy_if_needed(&self, store: &crate::store::Store) -> Result<MigrationOutcome, VaultError> {
        let legacy_raw = match crypto::load_legacy_key(&self.dir) {
            Some(k) => k,
            None => return Ok(MigrationOutcome { migrated: 0, failed: Vec::new() }),
        };
        let mut legacy = Zeroizing::new([0u8; KEY_LEN]);
        legacy.copy_from_slice(&legacy_raw);
        let dek = self.dek()?;
        let mut out = MigrationOutcome { migrated: 0, failed: Vec::new() };
        for row in store.list().map_err(VaultError::Io)? {
            match crypto::decrypt(&legacy, &row.secret_blob) {
                Ok(plain) => match crypto::encrypt(&dek, &plain) {
                    Ok(blob) => match store.update_secret_blob(&row.id, &blob) {
                        Ok(true) => out.migrated += 1,
                        Ok(false) => out.failed.push(row.name),
                        Err(e) => out.failed.push(format!("{}（{e}）", row.name)),
                    },
                    Err(e) => out.failed.push(format!("{}（{e}）", row.name)),
                },
                Err(e) => out.failed.push(format!("{}（{e}）", row.name)),
            }
        }
        if out.failed.is_empty() && out.migrated > 0 {
            crypto::remove_legacy_key(&self.dir);
        }
        Ok(out)
    }

    /// 危险操作：清除保险库（忘记主密码时的最后手段）。数据需另行清理。
    pub fn reset(&self) -> Result<(), VaultError> {
        let mut g = self.inner();
        self.conn().execute("DELETE FROM meta WHERE key IN ('vault_salt','vault_wrapped_dek')", [])
            .map_err(|e| VaultError::Io(e.to_string()))?;
        g.salt_hex.clear();
        g.wrapped_dek = None;
        g.lock_epoch = g.lock_epoch.wrapping_add(1);
        g.dek = None;
        drop(g);
        if let Ok(entry) = keyring::Entry::new(KEYCHAIN_SERVICE, KEYCHAIN_USER) {
            let _ = entry.delete_credential();
        }
        crypto::remove_legacy_key(&self.dir);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CURRENT: &str = "原来的密码测试一";
    const NEW: &str = "更换以后密码测试二";

    // 直接写入测试包裹，避免首次初始化触碰用户的钥匙串。
    fn fixture(path: &Path) -> Vault {
        let vault = Vault::open(Path::new("."), path).unwrap();
        let salt = [1; 16];
        let key = argon2_kek(CURRENT, &salt).unwrap();
        let dek = Zeroizing::new([7; KEY_LEN]);
        let wrapped = wrap_dek(&key, &dek).unwrap();
        let mut g = vault.inner();
        vault.save_wrapper(&g, &to_hex(&salt), &wrapped).unwrap();
        g.salt_hex = to_hex(&salt);
        g.wrapped_dek = Some(wrapped);
        g.dek = Some(dek);
        drop(g);
        vault
    }

    #[test]
    fn password_change_preserves_credentials_and_existing_backups_on_reopen() {
        use crate::{backup, fbackups, store::{ServerRow, Store}};
        let dir = std::env::temp_dir().join(format!("sd-rewrap-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("vault.db");
        let vault = fixture(&path);
        let store = Store::open(Path::new(":memory:")).unwrap();
        let secret = br#"{"type":"password","password":"fixture"}"#;
        let blob = crypto::encrypt(&vault.dek().unwrap(), secret).unwrap();
        store.insert(&ServerRow {
            id: "srv".into(), name: "示例资产".into(), host: "example.invalid".into(),
            port: 22, username: "demo".into(), auth_type: "password".into(), secret_blob: blob.clone(),
            group_name: None, tags: "[]".into(), notes: None, allow_ai: false,
            created_at: "2026-01-01".into(), updated_at: "2026-01-01".into(), sort_order: 0,
        }).unwrap();
        let file = fbackups::save_encrypted(&dir, &vault.dek().unwrap(), "srv", "/demo", b"old content").unwrap();
        let old = backup::run_auto_backup(&store, &vault, &dir, 1).unwrap();
        let export = dir.join("test.sdbackup");
        backup::export_encrypted(&store, &export, "export-demo", &vault.dek().unwrap()).unwrap();
        let other = Vault::open(&dir, &path).unwrap();
        other.unlock(CURRENT).unwrap();
        vault.change_password(CURRENT, NEW).unwrap();
        assert!(vault.is_unlocked());
        assert_ne!(vault.inner().salt_hex, to_hex(&[1; 16]));
        assert!(other.change_password(CURRENT, "另一个实例的密码").is_err());
        let old_epoch = other.unlocked_epoch().unwrap();
        other.lock();
        assert!(matches!(other.unlock(CURRENT), Err(VaultError::WrongPassword)));
        assert!(!other.is_unlocked());
        other.unlock(NEW).unwrap();
        assert!(other.hold_unlocked_epoch(old_epoch).is_err());
        assert!(other.hold_unlocked_epoch(other.unlocked_epoch().unwrap()).is_ok());
        drop(other);
        drop(vault);
        let reopened = Vault::open(&dir, &path).unwrap();
        assert!(matches!(reopened.unlock(CURRENT), Err(VaultError::WrongPassword)));
        reopened.unlock(NEW).unwrap();
        let dek = reopened.dek().unwrap();
        let check = |db: &Store| {
            let rows = db.list().unwrap();
            assert_eq!(rows.len(), 1);
            assert!(!rows[0].allow_ai);
            assert!(crypto::decrypt(&dek, &rows[0].secret_blob).unwrap() == secret);
        };
        check(&store);
        assert_eq!(store.list().unwrap()[0].secret_blob, blob);
        let target = Store::open(Path::new(":memory:")).unwrap();
        let name = old.file_name().unwrap().to_str().unwrap();
        backup::restore_auto_backup(&target, &reopened, &dir, name, "merge").unwrap();
        check(&target);
        backup::restore_encrypted(&target, &export, "export-demo", "overwrite", &dek).unwrap();
        check(&target);
        assert_eq!(fbackups::load_encrypted(&dir, &dek, &file.id).unwrap().1, b"old content");
        drop(reopened);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn password_change_fails_closed_and_rolls_back_partial_write() {
        let vault = fixture(Path::new(":memory:"));
        assert!(matches!(vault.change_password("wrong", NEW), Err(VaultError::WrongPassword)));
        assert!(matches!(vault.change_password(CURRENT, "不足八位"), Err(VaultError::WeakPassword(_))));
        assert!(matches!(vault.change_password(CURRENT, CURRENT), Err(VaultError::WeakPassword(_))));
        vault.conn().execute_batch("CREATE TRIGGER fail_wrap BEFORE UPDATE ON meta
            WHEN NEW.key = 'vault_wrapped_dek' BEGIN SELECT RAISE(ABORT, '模拟写入失败'); END").unwrap();
        assert!(vault.change_password(CURRENT, NEW).is_err());
        let salt: String = vault.conn().query_row("SELECT value FROM meta WHERE key='vault_salt'", [], |r| r.get(0)).unwrap();
        assert_eq!(salt, to_hex(&[1; 16]));
        vault.lock();
        assert!(matches!(vault.change_password(CURRENT, NEW), Err(VaultError::Locked)));
        vault.unlock(CURRENT).unwrap();
        vault.inner().auto_lock_minutes = 1;
        vault.inner().last_activity -= std::time::Duration::from_secs(61);
        assert!(matches!(vault.change_password(CURRENT, NEW), Err(VaultError::Locked)));
    }

    #[test]
    fn corrupted_wrapper_does_not_fall_back_to_the_cached_password() {
        let vault = fixture(Path::new(":memory:"));
        vault.lock();
        Vault::set_meta(&vault.conn(), "vault_salt", "损坏").unwrap();
        assert!(matches!(vault.unlock(CURRENT), Err(VaultError::Io(_))));
        Vault::set_meta(&vault.conn(), "vault_salt", &to_hex(&[1; 16])).unwrap();
        Vault::set_meta(&vault.conn(), "vault_wrapped_dek", "无效密文").unwrap();
        assert!(matches!(vault.unlock(CURRENT), Err(VaultError::Io(_))));
        assert!(!vault.is_unlocked());
    }

    #[test]
    fn safety_preferences_are_atomic_and_cannot_reopen_an_expired_vault() {
        let vault = Vault::unlocked_for_test([7; KEY_LEN]);
        // 故意阻止第二项写入，测试不会接触系统钥匙串。
        vault.conn().execute_batch("CREATE TRIGGER no_keychain BEFORE INSERT ON meta
            WHEN NEW.key = 'keychain_auto_unlock' BEGIN SELECT RAISE(ABORT, '模拟写入失败'); END").unwrap();
        assert!(vault.set_settings(30, true).is_err());
        let rows: usize = vault.conn().query_row("SELECT COUNT(*) FROM meta", [], |r| r.get(0)).unwrap();
        assert_eq!(rows, 0, "钥匙串偏好写入失败必须同时回滚自动锁定时长");
        vault.inner().auto_lock_minutes = 1;
        vault.inner().last_activity -= std::time::Duration::from_secs(61);
        assert!(matches!(vault.set_settings(0, false), Err(VaultError::Locked)));
        assert!(!vault.is_unlocked());
        assert_eq!(vault.status().auto_lock_minutes, 1);
    }

    #[test]
    fn expired_read_notifies_both_windows_once() {
        let vault = Vault::unlocked_for_test([7; KEY_LEN]);
        let (tx, rx) = std::sync::mpsc::channel();
        vault.on_expired(move || tx.send(()).unwrap());
        {
            let mut inner = vault.inner();
            inner.auto_lock_minutes = 1;
            inner.last_activity -= std::time::Duration::from_secs(61);
        }
        assert!(vault.dek().is_err());
        assert!(rx.try_recv().is_ok());
        assert!(!vault.check_auto_lock());
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn display_reads_respect_idle_deadline_without_refreshing_it() {
        let vault = Vault::unlocked_for_test([7; KEY_LEN]);
        let before = vault.inner().last_activity;
        assert!(vault.dek_for_display().is_ok());
        assert_eq!(vault.inner().last_activity, before);
        {
            let mut inner = vault.inner();
            inner.auto_lock_minutes = 1;
            inner.last_activity = before - std::time::Duration::from_secs(61);
        }
        assert!(vault.dek_for_display().is_err());
        assert!(!vault.is_unlocked());
        assert!(!vault.status().unlocked);
        assert!(vault.check_auto_lock(), "后台仍能发出自动锁定事件");
    }
}
