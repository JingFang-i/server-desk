//! russh SSH 连接池：连接保活、断线自动重连（有限重试 + 指数退避）、
//! 命令执行（超时 + 输出截断）、TOFU 主机密钥校验（known_hosts 指纹比对）。

use crate::store::Store;
use russh_sftp::client::SftpSession;
use russh_sftp::protocol::{FileType, OpenFlags};
use russh::client::Handle;
use russh::Disconnect;
use shared::AuthMethod;
use crate::tool_error::{ToolError, ToolResult};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt as FuturesRead, AsyncWriteExt as FuturesWrite};
use tokio::sync::Mutex as AsyncMutex;

mod progress;
mod transfer;
pub use transfer::Transfer;

const MAX_OUTPUT: usize = 512 * 1024;
const RECONNECT_MAX: usize = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ConnStatus {
    Connected,
    /// 已建立的会话意外关闭。主动断开、没有连接过的资产不会出现在状态列表中。
    Interrupted,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnInfo {
    pub server_id: String,
    pub status: ConnStatus,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecResult {
    pub status: &'static str,
    pub stdout: String,
    pub stderr: String,
    pub exit_code: Option<u32>,
    pub truncated: bool,
    /// 读取输出超时（远端可能仍在执行）：调用方必须能与「正常结束」区分开。
    pub timed_out: bool,
}

/// 连接参数（凭据在调用点解密后构造，不落盘、不常驻）。
#[derive(Clone)]
pub struct ConnParams {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub auth: AuthMethod,
    pub revision: String,
    pub check: Option<Arc<dyn Fn() -> ToolResult<()> + Send + Sync>>,
    pub target: Option<PathBinding>,
}

impl ConnParams {
    pub(crate) fn check_access(&self) -> ToolResult<()> {
        if let Some(check) = &self.check {
            check()?;
        }
        Ok(())
    }
}

/// 保存提交路径和当时验证的远端位置，审批期间任一项变化均需要重新提交。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PathBinding {
    pub requested: String,
    pub canonical: String,
    pub file_type: Option<FileType>,
}

fn validate_canonical(path: String) -> Result<String, String> {
    if !path.starts_with('/')
        || path.chars().any(char::is_control)
        || path.split('/').any(|part| part == "." || part == "..")
    {
        return Err("服务器未返回可信的绝对路径".into());
    }
    Ok(path)
}

impl PathBinding {
    async fn resolve(sftp: &SftpSession, path: &str, allow_create: bool) -> Result<Self, String> {
        use russh_sftp::{client::error::Error, protocol::StatusCode};
        if path.is_empty() || path.chars().any(char::is_control) {
            return Err("路径为空或含控制字符".into());
        }
        let unconfirmed = |_| "无法确认远端路径或访问权限".to_string();
        let (real, file_type) = match sftp.symlink_metadata(path).await {
            Ok(_) => {
                let attrs = sftp.metadata(path).await.map_err(unconfirmed)?;
                (sftp.canonicalize(path).await.map_err(unconfirmed)?, Some(attrs.file_type()))
            }
            Err(Error::Status(error))
                if allow_create && error.status_code == StatusCode::NoSuchFile =>
            {
                let (parent, leaf) = path.rsplit_once('/').unwrap_or((".", path));
                if matches!(leaf, "" | "." | "..") {
                    return Err("无效的新文件名".into());
                }
                let parent = if parent.is_empty() { "/" } else { parent };
                if !sftp.metadata(parent).await.map_err(unconfirmed)?.is_dir() {
                    return Err("无法确认新文件的父目录".into());
                }
                let parent =
                    validate_canonical(sftp.canonicalize(parent).await.map_err(unconfirmed)?)?;
                (format!("{}/{}", parent.trim_end_matches('/'), leaf), None)
            }
            _ => return Err("远端路径不存在或无法验证".into()),
        };
        Ok(Self {
            requested: path.to_string(),
            canonical: validate_canonical(real)?,
            file_type,
        })
    }

    fn verify(&self, current: &Self) -> ToolResult<()> {
        if self != current {
            return Err(ToolError::rejected("远端路径或文件类型已变化，请重新提交"));
        }
        Ok(())
    }
}

async fn check_file_open(p: &ConnParams, sftp: &SftpSession, path: &str) -> ToolResult<()> {
    if let Some(bound) = &p.target {
        if path != bound.canonical {
            return Err(ToolError::rejected("文件目标与审批不一致"));
        }
        bound.verify(&PathBinding::resolve(sftp, &bound.requested, bound.file_type.is_none()).await?)?;
    }
    p.check_access()
}

/// TOFU 主机密钥校验器：首次记录指纹，之后不一致即拒绝。
pub struct HostKeyVerifier {
    pub store: Arc<Store>,
    pub server_id: String,
    generation: Option<Generation>,
    refusal: Arc<std::sync::Mutex<Option<ToolError>>>,
}

impl russh::client::Handler for HostKeyVerifier {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        server_public_key: &russh::keys::PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let fp = match server_public_key {
            russh::keys::PublicKeyOrCertificate::PublicKey { key, .. } => {
                key.fingerprint(russh::keys::HashAlg::Sha256).to_string()
            }
            russh::keys::PublicKeyOrCertificate::Certificate(cert) => {
                cert.public_key()
                    .fingerprint(russh::keys::HashAlg::Sha256)
                    .to_string()
            }
        };
        let ts = chrono::Utc::now().to_rfc3339();
        let verdict = self.generation.as_ref().map_or(Ok(()), Generation::check)
            .and_then(|_| self.store.verify_host_fingerprint(&self.server_id, &fp, &ts));
        let ok = verdict.is_ok();
        *self.refusal.lock().unwrap_or_else(|e| e.into_inner()) = verdict.err();
        Ok(ok)
    }
}

/// 每个已借出的会话持有同一代的标记，断开或换版本会即时撤销旧标记。
#[derive(Clone, Default)]
struct Generation {
    invalid: Arc<std::sync::atomic::AtomicBool>,
    in_use: Arc<std::sync::atomic::AtomicUsize>,
    interrupted: Arc<std::sync::atomic::AtomicBool>,
}

impl Generation {
    fn invalidate(&mut self) {
        self.invalid.store(true, std::sync::atomic::Ordering::Release);
        *self = Self::default();
    }

    fn check(&self) -> ToolResult<()> {
        if self.invalid.load(std::sync::atomic::Ordering::Acquire) {
            return Err(ToolError::rejected("SSH 连接已断开或配置已变化，请重新提交"));
        }
        Ok(())
    }

    fn busy(&self) -> bool {
        self.in_use.load(std::sync::atomic::Ordering::Acquire) != 0
    }

    fn status(&self, idle: Option<&Lease>) -> Option<ConnStatus> {
        use std::sync::atomic::Ordering;
        if self.busy() {
            return Some(ConnStatus::Connected);
        }
        if let Some(lease) = idle.filter(|lease| lease.generation.check().is_ok()) {
            return Some(if lease.session.is_closed() {
                ConnStatus::Interrupted
            } else {
                ConnStatus::Connected
            });
        }
        self.interrupted.load(Ordering::Acquire).then_some(ConnStatus::Interrupted)
    }
}

#[derive(Default)]
struct Pool {
    sessions: HashMap<String, Lease>,
    generations: HashMap<String, (String, Generation)>,
}

struct Lease {
    session: Handle<HostKeyVerifier>,
    generation: Generation,
}

impl Drop for Lease {
    fn drop(&mut self) {
        // 借出的连接可能因网络中断而无法归还。只记下传输层已关闭的事实，
        // 不能把正常取消、丢弃空闲连接、配置变更误判为网络故障。
        if self.session.is_closed() && self.generation.check().is_ok() {
            self.generation.interrupted.store(true, std::sync::atomic::Ordering::Release);
        }
    }
}

/// 借出的连接不在空闲池里。计数绑定到连接代，任务早退、取消时也会自动释放。
struct InUse(Generation);

impl Drop for InUse {
    fn drop(&mut self) {
        self.0.in_use.fetch_sub(1, std::sync::atomic::Ordering::Release);
    }
}

struct BorrowedLease {
    lease: Lease,
    _usage: InUse,
}

impl Lease {
    fn checkout(self) -> BorrowedLease {
        self.generation.in_use.fetch_add(1, std::sync::atomic::Ordering::Release);
        self.generation.interrupted.store(false, std::sync::atomic::Ordering::Release);
        BorrowedLease { _usage: InUse(self.generation.clone()), lease: self }
    }
}

impl std::ops::Deref for BorrowedLease {
    type Target = Lease;
    fn deref(&self) -> &Lease { &self.lease }
}

impl std::ops::DerefMut for BorrowedLease {
    fn deref_mut(&mut self) -> &mut Lease { &mut self.lease }
}

impl Pool {
    fn invalidate(&mut self, id: &str) {
        self.generations.entry(id.to_owned()).or_default().1.invalidate();
    }

    fn bind(&mut self, id: &str, revision: &str) -> Generation {
        let (current, generation) = self.generations.entry(id.to_owned()).or_default();
        if current != revision {
            *current = revision.to_owned();
            generation.invalidate();
        }
        generation.clone()
    }
}

/// 手动连接的取消通道：key = server_id，value = (连接代号, 取消发送端)。
/// 代号用于让「结束的连接」只清理自己那条登记，绝不误删后来者的。
type CancelMap = HashMap<String, (u64, tokio::sync::oneshot::Sender<()>)>;

#[derive(Clone, Default)]
pub struct SshPool {
    pool: Arc<AsyncMutex<Pool>>,
    cancels: Arc<AsyncMutex<CancelMap>>,
    transfers: transfer::Registry,
    progress: progress::Progress,
    /// 连接代号发号器（AtomicU64 不便 derive Default，由 new() 初始化）
    seq: Arc<std::sync::atomic::AtomicU64>,
}

/// 用户主动取消连接时的统一错误文案（前端据此区分「失败」与「取消」）。
pub const CONNECT_CANCELLED: &str = "连接已取消";

fn make_config() -> Arc<russh::client::Config> {
    Arc::new(russh::client::Config {
        keepalive_interval: Some(Duration::from_secs(30)),
        keepalive_max: 3,
        ..Default::default()
    })
}

/// 表单连通性测试用的轻量处理器：只完成握手和认证，不写入 TOFU 指纹库。
struct ProbeHandler;

impl russh::client::Handler for ProbeHandler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        _server_public_key: &russh::keys::PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        Ok(true)
    }
}

/// 规范化私钥文本：剥除 Windows 编辑器可能带入的 UTF-8 BOM 并统一 CRLF 为 LF。
fn normalize_private_key(raw: &str) -> String {
    raw.trim_start_matches('\u{feff}').replace("\r\n", "\n")
}

/// 生成 RSA 公钥认证尝试的哈希算法序列：
/// - 服务端通过 `server-sig-algs` 明确告知最优算法时直接使用该算法；
/// - 未收到扩展信息时，按 SHA-512 → SHA-256 → legacy SHA-1 顺序回退尝试。
fn rsa_hash_candidates(
    server_best: Option<Option<russh::keys::HashAlg>>,
) -> Vec<Option<russh::keys::HashAlg>> {
    match server_best {
        Some(alg) => vec![alg],
        None => vec![
            Some(russh::keys::HashAlg::Sha512),
            Some(russh::keys::HashAlg::Sha256),
            None,
        ],
    }
}

/// 在已完成 TCP/SSH 握手的会话上执行凭据认证（密码或公钥）。
async fn authenticate_session<H: russh::client::Handler>(
    session: &mut Handle<H>,
    p: &ConnParams,
) -> Result<(), String> {
    match &p.auth {
        AuthMethod::Password { password } => {
            let auth_res = session
                .authenticate_password(&p.username, password)
                .await
                .map_err(|e| format!("密码认证过程出错：{e}"))?;
            if !auth_res.success() {
                return Err("认证失败：用户名或密码被服务器拒绝".into());
            }
        }
        AuthMethod::Key {
            private_key,
            passphrase,
        } => {
            let normalized = normalize_private_key(private_key);
            let key = russh::keys::decode_secret_key(&normalized, passphrase.as_deref())
                .map_err(|e| format!("解析私钥失败（格式或口令错误）：{e}"))?;
            let key = Arc::new(key);
            let candidates = if key.algorithm().is_rsa() {
                let best = session
                    .best_supported_rsa_hash()
                    .await
                    .map_err(|e| format!("协商 RSA 签名算法失败：{e}"))?;
                rsa_hash_candidates(best)
            } else {
                vec![None]
            };
            for hash_alg in candidates {
                let auth_res = session
                    .authenticate_publickey(
                        &p.username,
                        russh::keys::PrivateKeyWithHashAlg::new(key.clone(), hash_alg),
                    )
                    .await
                    .map_err(|e| format!("密钥认证过程出错：{e}"))?;
                if auth_res.success() {
                    return Ok(());
                }
            }
            return Err("认证失败：私钥被服务器拒绝".into());
        }
    }
    Ok(())
}

impl SshPool {
    pub fn new() -> Self {
        Self {
            pool: Arc::new(AsyncMutex::new(Pool::default())),
            cancels: Arc::new(AsyncMutex::new(CancelMap::new())),
            transfers: Default::default(),
            progress: Default::default(),
            seq: Arc::new(std::sync::atomic::AtomicU64::new(1)),
        }
    }

    /// 表单未保存时的完整 SSH 认证探测（不入池、不落盘主机指纹）。
    pub async fn probe(&self, p: &ConnParams, timeout: Duration) -> Result<(), String> {
        let addr = format!("{}:{}", p.host, p.port);
        let run = async {
            let mut session =
                russh::client::connect(make_config(), (p.host.as_str(), p.port), ProbeHandler)
                    .await
                    .map_err(|e| format!("SSH 连接失败：{e}"))?;
            authenticate_session(&mut session, p).await?;
            let _ = session
                .disconnect(Disconnect::ByApplication, "test", "en")
                .await;
            Ok::<(), String>(())
        };
        match tokio::time::timeout(timeout, run).await {
            Ok(res) => res,
            Err(_) => Err(format!("SSH 连接超时（>{}s）：{addr}", timeout.as_secs())),
        }
    }

    /// 建立并认证连接（含 TOFU 校验），成功返回会话句柄。
    pub async fn establish(
        &self,
        store: &Arc<Store>,
        server_id: &str,
        p: &ConnParams,
    ) -> Result<Handle<HostKeyVerifier>, String> {
        self.establish_bound(store, server_id, p, None).await.map_err(Into::into)
    }

    async fn establish_bound(&self, store: &Arc<Store>, server_id: &str, p: &ConnParams,
        generation: Option<Generation>) -> ToolResult<Handle<HostKeyVerifier>> {
        p.check_access()?;
        let refusal = Arc::new(std::sync::Mutex::new(None));
        let verifier = HostKeyVerifier {
            store: store.clone(), server_id: server_id.to_owned(),
            generation: generation.clone(), refusal: refusal.clone(),
        };
        let mut session = russh::client::connect(make_config(), (p.host.as_str(), p.port), verifier)
            .await.map_err(|e| refusal.lock().unwrap_or_else(|e| e.into_inner()).take()
                .unwrap_or_else(|| format!("SSH 连接失败：{e}").into()))?;
        if let Some(generation) = generation { generation.check()?; }
        p.check_access()?;
        authenticate_session(&mut session, p).await?;
        Ok(session)
    }

    /// 连接并纳入连接池管理（保持 30s keepalive）。
    ///
    /// 支持取消：连接进行中调用 [`cancel_connect`] 会立刻中断握手（返回
    /// [`CONNECT_CANCELLED`]）。握手期间**不持有连接池锁**，避免状态轮询被阻塞。
    pub async fn connect(
        &self,
        store: &Arc<Store>,
        server_id: &str,
        p: ConnParams,
    ) -> Result<(), String> {
        // 重建前先丢弃旧会话（短暂持锁，随后释放）
        let generation = {
            let mut pool = self.pool.lock().await;
            pool.sessions.remove(server_id);
            pool.invalidate(server_id);
            pool.bind(server_id, &p.revision)
        };

        // 注册取消通道：同一服务器重复发起连接时，旧连接的取消信号先失效（视为被取消）
        let my_id = self.seq.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        self.cancels
            .lock()
            .await
            .insert(server_id.to_string(), (my_id, tx));

        let result = tokio::select! {
            r = self.establish_bound(store, server_id, &p, Some(generation.clone())) => r,
            _ = rx => Err(CONNECT_CANCELLED.into()),
        };

        // 只清理本连接自己的登记：若已被新一轮连接覆盖（代号不同），保持不动
        {
            let mut cancels = self.cancels.lock().await;
            if cancels.get(server_id).is_some_and(|(id, _)| *id == my_id) {
                cancels.remove(server_id);
            }
        }

        let session = result?;
        let mut pool = self.pool.lock().await;
        generation.check().map_err(|_| CONNECT_CANCELLED.to_string())?;
        pool.sessions.insert(server_id.to_owned(), Lease { session, generation });
        Ok(())
    }

    /// 取消进行中的手动连接；返回是否确有连接在进行（无可取消对象 → false）。
    pub async fn cancel_connect(&self, server_id: &str) -> bool {
        let mut cancels = self.cancels.lock().await;
        match cancels.remove(server_id) {
            Some((_, tx)) => {
                // 接收方已被 drop（连接已结束）时发送会失败，仍视为「取消已发出」
                let _ = tx.send(());
                true
            }
            None => false,
        }
    }

    /// 该服务器是否正有连接在进行中（供前端/状态展示）。
    #[allow(dead_code)] // 前端已用 connectingId 自管；保留给后续「连接中」状态展示
    pub async fn is_connecting(&self, server_id: &str) -> bool {
        self.cancels.lock().await.contains_key(server_id)
    }
    pub async fn disconnect(&self, server_id: &str) -> bool {
        let mut pool = self.pool.lock().await;
        let busy = pool.generations.get(server_id).is_some_and(|(_, g)| g.busy());
        pool.invalidate(server_id);
        let idle = pool.sessions.remove(server_id);
        drop(pool);
        match idle {
            Some(s) => {
                let _ = s
                    .session
                    .disconnect(Disconnect::ByApplication, "client close", "en")
                    .await;
                true
            }
            None => busy,
        }
    }

    /// 只读现有连接池，不新建会话、不访问服务器。
    pub async fn status(&self) -> Vec<ConnInfo> {
        let pool = self.pool.lock().await;
        pool.generations
            .iter()
            .filter_map(|(id, (_, generation))| {
                let status = generation.status(pool.sessions.get(id))?;
                Some(ConnInfo { server_id: id.clone(), status })
            })
            .collect()
    }

    // ---------- SFTP ----------

    /// 取会话：优先复用连接池，否则新建（一次性，用完归还/丢弃）。
    async fn acquire_session(
        &self,
        store: &Arc<Store>,
        server_id: &str,
        p: &ConnParams,
    ) -> ToolResult<BorrowedLease> {
        p.check_access()?;
        let generation = {
            let mut pool = self.pool.lock().await;
            let generation = pool.bind(server_id, &p.revision);
            if let Some(lease) = pool.sessions.remove(server_id) {
                if lease.generation.check().is_ok() && !lease.session.is_closed() {
                    return Ok(lease.checkout());
                }
            }
            generation
        };
        let session = self.establish_bound(store, server_id, p, Some(generation.clone())).await?;
        generation.check()?;
        Ok(Lease {
            session,
            generation,
        }.checkout())
    }

    async fn release_session(&self, server_id: &str, borrowed: BorrowedLease) {
        let mut pool = self.pool.lock().await;
        let lease = borrowed.lease;
        if lease.generation.check().is_ok() && !lease.session.is_closed() {
            pool.sessions.insert(server_id.to_string(), lease);
        }
    }

    pub async fn resolve_path(
        &self,
        store: &Arc<Store>,
        id: &str,
        p: &ConnParams,
        path: &str,
        allow_create: bool,
    ) -> ToolResult<PathBinding> {
        let mut lease = self.acquire_session(store, id, p).await?;
        let sftp = Self::open_sftp(&mut lease.session).await?;
        p.check_access()?;
        lease.generation.check()?;
        let result = PathBinding::resolve(&sftp, path, allow_create).await;
        self.release_session(id, lease).await;
        Ok(result?)
    }

    async fn sftp_stream(
        session: &mut Handle<HostKeyVerifier>,
    ) -> Result<russh::ChannelStream<russh::client::Msg>, String> {
        let channel = session
            .channel_open_session()
            .await
            .map_err(|e| format!("打开 SFTP 通道失败：{e}"))?;
        channel
            .request_subsystem(true, "sftp")
            .await
            .map_err(|e| format!("请求 sftp 子系统失败：{e}"))?;
        Ok(channel.into_stream())
    }

    async fn open_sftp(session: &mut Handle<HostKeyVerifier>) -> Result<SftpSession, String> {
        SftpSession::new(Self::sftp_stream(session).await?)
            .await
            .map_err(|e| format!("SFTP 初始化失败：{e}"))
    }

    async fn sftp_write_bytes(
        &self,
        session: &mut Lease,
        p: &ConnParams,
        remote_path: &str,
        data: &[u8],
    ) -> ToolResult<u64> {
        let sftp = Self::open_sftp(&mut session.session).await?;
        check_file_open(p, &sftp, remote_path).await?;
        session.generation.check()?;
        let flags = match &p.target {
            Some(target) if target.file_type.is_some() => OpenFlags::WRITE | OpenFlags::TRUNCATE,
            Some(_) => OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE,
            None => OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::TRUNCATE,
        };
        crate::ipc::dispatch_checkpoint()?;
        let mut file = sftp
            .open_with_flags(remote_path, flags)
            .await
            .map_err(|e| format!("创建远程文件失败（路径不存在或无权限）：{e}"))?;
        let meter = self.progress.begin(true, Some(data.len() as u64));
        let mut off = 0usize;
        while off < data.len() {
            let end = (off + 32768).min(data.len());
            FuturesWrite::write_all(&mut file, &data[off..end])
                .await
                .map_err(|e| format!("写入远程文件失败：{e}"))?;
            off = end;
            meter.report(off as u64);
        }
        FuturesWrite::flush(&mut file)
            .await
            .map_err(|e| format!("刷新远程文件失败：{e}"))?;
        file.shutdown()
            .await
            .map_err(|e| format!("确认远程文件关闭失败：{e}"))?;
        Ok(data.len() as u64)
    }

    /// 从内存写入远程文件（AI write_file 用）。
    pub async fn sftp_write_file(
        &self,
        store: &Arc<Store>,
        server_id: &str,
        p: &ConnParams,
        remote_path: &str,
        content: &[u8],
    ) -> ToolResult<u64> {
        let mut session = self.acquire_session(store, server_id, p).await?;
        match self.sftp_write_bytes(&mut session, p, remote_path, content).await {
            Ok(n) => {
                self.release_session(server_id, session).await;
                Ok(n)
            }
            Err(e) => Err(e),
        }
    }

    /// 追加前仅读取末字节，处理大日志时也能准确判断是否需要换行。
    pub async fn sftp_last_byte(
        &self,
        store: &Arc<Store>,
        id: &str,
        p: &ConnParams,
        path: &str,
    ) -> ToolResult<Option<u8>> {
        use tokio::io::AsyncSeekExt;
        let mut lease = self.acquire_session(store, id, p).await?;
        let sftp = Self::open_sftp(&mut lease.session).await?;
        check_file_open(p, &sftp, path).await?;
        lease.generation.check()?;
        let mut file = sftp.open(path).await.map_err(|_| "无法读取追加目标")?;
        let size = file
            .metadata()
            .await
            .map_err(|_| "无法确认文件大小")?
            .size
            .ok_or("远端未提供文件大小")?;
        let byte = if size == 0 {
            None
        } else {
            file.seek(std::io::SeekFrom::Start(size - 1))
                .await
                .map_err(|_| "定位文件尾失败")?;
            Some(file.read_u8().await.map_err(|_| "读取文件尾失败")?)
        };
        self.release_session(id, lease).await;
        Ok(byte)
    }

    /// 真正的追加语义：以 APPEND 打开（不 truncate、不创建），审批期间别人写入的内容不会被覆盖。
    pub async fn sftp_append_file(
        &self,
        store: &Arc<Store>,
        server_id: &str,
        p: &ConnParams,
        remote_path: &str,
        content: &[u8],
    ) -> ToolResult<u64> {
        let mut session = self.acquire_session(store, server_id, p).await?;
        match Self::sftp_append_bytes(&mut session, p, remote_path, content).await {
            Ok(n) => {
                self.release_session(server_id, session).await;
                Ok(n)
            }
            Err(e) => Err(e),
        }
    }

    async fn sftp_append_bytes(
        session: &mut Lease,
        p: &ConnParams,
        remote_path: &str,
        data: &[u8],
    ) -> ToolResult<u64> {
        let sftp = Self::open_sftp(&mut session.session).await?;
        check_file_open(p, &sftp, remote_path).await?;
        session.generation.check()?;
        crate::ipc::dispatch_checkpoint()?;
        // 不带 CREATE：文件不存在直接报错（append 只对已有文件；新建走 write_file）
        let mut file = sftp
            .open_with_flags(
                remote_path,
                OpenFlags::WRITE | OpenFlags::APPEND,
            )
            .await
            .map_err(|e| format!("远程文件不存在或不可写：{e}"))?;
        let mut off = 0usize;
        while off < data.len() {
            let end = (off + 32768).min(data.len());
            FuturesWrite::write_all(&mut file, &data[off..end])
                .await
                .map_err(|e| format!("追加远程文件失败：{e}"))?;
            off = end;
        }
        FuturesWrite::flush(&mut file)
            .await
            .map_err(|e| format!("刷新远程文件失败：{e}"))?;
        file.shutdown()
            .await
            .map_err(|e| format!("确认远程文件关闭失败：{e}"))?;
        Ok(data.len() as u64)
    }

    /// 读远程文件到内存，cap 为大小上限；返回 (数据, 完整大小, 是否截断)。
    async fn sftp_read_bytes(
        session: &mut Lease,
        p: &ConnParams,
        remote_path: &str,
        cap: u64,
        backup: bool,
    ) -> ToolResult<(Vec<u8>, u64, bool)> {
        let sftp = Self::open_sftp(&mut session.session).await?;
        check_file_open(p, &sftp, remote_path).await?;
        session.generation.check()?;
        let mut file = sftp
            .open(remote_path)
            .await
            .map_err(|_| "远程文件不存在或无法读取".to_string())?;
        let before = file.metadata().await.ok();
        let reported = before.as_ref().and_then(|meta| meta.size);
        if backup && reported.is_none() {
            return Err(ToolError::rejected("无法确认原文件大小，已停止覆盖"));
        }
        let mut buf = Vec::new();
        (&mut file)
            .take(cap.saturating_add(1))
            .read_to_end(&mut buf)
            .await
            .map_err(|e| format!("读取远程文件失败：{e}"))?;
        let truncated = buf.len() as u64 > cap;
        if backup && !truncated {
            let after = file.metadata().await
                .map_err(|_| ToolError::rejected("无法复核原文件大小，已停止覆盖"))?;
            if reported != Some(buf.len() as u64) || after.size != reported
                || after.mtime != before.and_then(|meta| meta.mtime)
            {
                return Err(ToolError::rejected("原文件读取不完整或已变化，已停止覆盖"));
            }
        }
        let full = if truncated {
            reported.unwrap_or_default().max(buf.len() as u64)
        } else {
            buf.len() as u64
        };
        buf.truncate(cap.min(usize::MAX as u64) as usize);
        Ok((buf, full, truncated))
    }

    /// 覆盖前必须能核实原文的完整性，普通预览允许截断，备份不允许。
    pub async fn sftp_read_backup(
        &self,
        store: &Arc<Store>,
        server_id: &str,
        p: &ConnParams,
        remote_path: &str,
        cap: u64,
    ) -> ToolResult<Vec<u8>> {
        let mut session = self.acquire_session(store, server_id, p).await?;
        let (data, _, clipped) = Self::sftp_read_bytes(&mut session, p, remote_path, cap, true).await?;
        session.generation.check()?;
        self.release_session(server_id, session).await;
        p.check_access()?;
        if clipped {
            return Err(ToolError::rejected(format!(
                "原文件超过 {}MB 备份上限，已停止覆盖", cap / 1024 / 1024
            )));
        }
        Ok(data)
    }

    /// AI read_file：读取远程文件内容（cap 截断）。
    pub async fn sftp_read_file(
        &self,
        store: &Arc<Store>,
        server_id: &str,
        p: &ConnParams,
        remote_path: &str,
        cap: u64,
    ) -> ToolResult<(Vec<u8>, u64, bool)> {
        let mut session = self.acquire_session(store, server_id, p).await?;
        let res = Self::sftp_read_bytes(&mut session, p, remote_path, cap, false).await;
        match res {
            Ok(v) => {
                self.release_session(server_id, session).await;
                p.check_access()?;
                Ok(v)
            }
            Err(e) => Err(e),
        }
    }

    /// 在已连接（必要时自动重连）的会话上执行命令。
    pub async fn exec(
        &self,
        store: &Arc<Store>,
        server_id: &str,
        p: &ConnParams,
        command: &str,
        timeout: Duration,
    ) -> ToolResult<ExecResult> {
        let mut last_err = ToolError::from("SSH 连接失败");
        for attempt in 0..=RECONNECT_MAX {
            if attempt > 0 {
                tokio::time::sleep(Duration::from_millis(500 * attempt as u64)).await;
            }
            p.check_access()?;
            let lease = match self.acquire_session(store, server_id, p).await {
                Ok(lease) => lease,
                Err(error @ ToolError::Rejected(_)) => return Err(error),
                Err(error) => {
                    last_err = error;
                    continue;
                }
            };
            let mut channel = match lease.session.channel_open_session().await {
                Ok(channel) => channel,
                Err(error) => {
                    last_err = format!("打开通道失败：{error}").into();
                    continue;
                }
            };
            p.check_access()?;
            lease.generation.check()?;
            crate::ipc::dispatch_checkpoint()?;
            // 发送后连接异常时，远端可能已经执行。直接报告未知，禁止自动重放。
            if channel.exec(true, command).await.is_err() {
                return Ok(ExecResult {
                    status: shared::CommandOutcome::Unknown.as_str(),
                    stdout: String::new(),
                    stderr: "无法确认远端是否收到命令".into(),
                    exit_code: None,
                    truncated: false,
                    timed_out: false,
                });
            }
            let result = Self::read_channel(&mut channel, timeout).await;
            self.release_session(server_id, lease).await;
            return Ok(result);
        }
        Err(last_err)
    }

    async fn read_channel(
        channel: &mut russh::Channel<russh::client::Msg>,
        timeout: Duration,
    ) -> ExecResult {
        // 用字节缓冲累积，边收边限长：不会先把整段输出读进内存再截断。
        let mut stdout: Vec<u8> = Vec::new();
        let mut stderr: Vec<u8> = Vec::new();
        let mut code: Option<u32> = None;
        let mut truncated = false;

        let deadline = tokio::time::Instant::now() + timeout;
        let timed_out = {
            let read = async {
                loop {
                    match channel.wait().await {
                        Some(russh::ChannelMsg::Data { data }) => {
                            push_capped(&mut stdout, data.as_ref(), &mut truncated);
                        }
                        Some(russh::ChannelMsg::ExtendedData { data, .. }) => {
                            push_capped(&mut stderr, data.as_ref(), &mut truncated);
                        }
                        Some(russh::ChannelMsg::ExitStatus { exit_status }) => {
                            code = Some(exit_status);
                        }
                        Some(russh::ChannelMsg::Eof) => {}
                        Some(russh::ChannelMsg::Close) | None => break,
                        _ => {}
                    }
                }
            };
            tokio::time::timeout_at(deadline, read).await.is_err()
        };

        ExecResult {
            status: shared::CommandOutcome::from_exit(code, timed_out).as_str(),
            stdout: bytes_to_string(stdout),
            stderr: bytes_to_string(stderr),
            exit_code: code,
            truncated,
            timed_out,
        }
    }
}

struct PartialDownload(std::path::PathBuf);

impl Drop for PartialDownload {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// 追加一段输出，超过上限即标记截断（不再继续累积）。
fn push_capped(buf: &mut Vec<u8>, chunk: &[u8], truncated: &mut bool) {
    let room = MAX_OUTPUT.saturating_sub(buf.len());
    if room == 0 {
        *truncated = true;
        return;
    }
    if chunk.len() > room {
        buf.extend_from_slice(&chunk[..room]);
        *truncated = true;
    } else {
        buf.extend_from_slice(chunk);
    }
}

/// 字节 → 字符串：按 lossy 解码，截断处即使切断多字节字符也不会 panic。
fn bytes_to_string(buf: Vec<u8>) -> String {
    String::from_utf8_lossy(&buf).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_private_key_strips_bom_and_crlf() {
        let raw = "\u{feff}-----BEGIN OPENSSH PRIVATE KEY-----\r\nabc\r\ndef\r\n-----END OPENSSH PRIVATE KEY-----\r\n";
        let normalized = normalize_private_key(raw);
        assert_eq!(
            normalized,
            "-----BEGIN OPENSSH PRIVATE KEY-----\nabc\ndef\n-----END OPENSSH PRIVATE KEY-----\n"
        );
    }

    #[test]
    fn normalize_private_key_decodes_openssh_ed25519_with_bom_and_crlf() {
        let kp = russh::keys::ssh_key::private::Ed25519Keypair::from_seed(&[7u8; 32]);
        let sk = russh::keys::PrivateKey::from(kp);
        let pem = sk
            .to_openssh(russh::keys::ssh_key::LineEnding::CRLF)
            .expect("导出 OpenSSH 私钥失败");
        let with_bom = format!("\u{feff}{}", pem.as_str());
        let normalized = normalize_private_key(&with_bom);
        let decoded = russh::keys::decode_secret_key(&normalized, None)
            .expect("规范化后的私钥应可被 russh 正常解码");
        assert_eq!(decoded.algorithm(), russh::keys::Algorithm::Ed25519);
    }

    #[test]
    fn rsa_hash_candidates_prefers_server_negotiated_and_falls_back() {
        assert_eq!(
            rsa_hash_candidates(Some(Some(russh::keys::HashAlg::Sha512))),
            vec![Some(russh::keys::HashAlg::Sha512)]
        );
        assert_eq!(
            rsa_hash_candidates(Some(Some(russh::keys::HashAlg::Sha256))),
            vec![Some(russh::keys::HashAlg::Sha256)]
        );
        assert_eq!(rsa_hash_candidates(Some(None)), vec![None]);
        assert_eq!(
            rsa_hash_candidates(None),
            vec![
                Some(russh::keys::HashAlg::Sha512),
                Some(russh::keys::HashAlg::Sha256),
                None,
            ]
        );
    }
}

#[cfg(test)]
mod dispatch_tests;
