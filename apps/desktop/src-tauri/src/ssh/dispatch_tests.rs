//! 以进程内的 SSH/SFTP 对端控制审批与下发之间的时序，无需真实口令。
use super::*;
use russh::server;
use russh_sftp::protocol::{
    Attrs, Data, File, FileAttributes, Handle as FileHandle, Name, StatusCode,
};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;

struct Files {
    alias: Arc<Mutex<String>>,
}

impl russh_sftp::server::Handler for Files {
    type Error = StatusCode;

    fn unimplemented(&self) -> StatusCode {
        StatusCode::OpUnsupported
    }

    async fn lstat(&mut self, id: u32, path: String) -> Result<Attrs, StatusCode> {
        match path.as_str() {
            "/denied" => Err(StatusCode::PermissionDenied),
            "/dangling" => Ok(Attrs {
                id,
                attrs: FileAttributes::default(),
            }),
            _ => self.stat(id, path).await,
        }
    }

    async fn stat(&mut self, id: u32, path: String) -> Result<Attrs, StatusCode> {
        let mut attrs = FileAttributes::default();
        match path.as_str() {
            "/alias" | "/unknown" | "/plain" => attrs.set_regular(true),
            "/dir" => attrs.set_dir(true),
            "/pipe" => attrs.set_fifo(true),
            _ => return Err(StatusCode::NoSuchFile),
        }
        Ok(Attrs { id, attrs })
    }

    async fn realpath(&mut self, id: u32, path: String) -> Result<Name, StatusCode> {
        let path = match path.as_str() {
            "/alias" => self.alias.lock().unwrap().clone(),
            "/dir" => "/verified".to_owned(),
            "/pipe" => path,
            _ => return Err(StatusCode::OpUnsupported),
        };
        Ok(Name {
            id,
            files: vec![File::dummy(path)],
        })
    }
}

#[tokio::test]
async fn path_recheck_requires_same_target_and_existing_parent() {
    let alias = Arc::new(Mutex::new("/first".to_owned()));
    let (client, server) = tokio::io::duplex(8192);
    tokio::spawn(russh_sftp::server::run(
        server,
        Files {
            alias: alias.clone(),
        },
    ));
    let sftp = SftpSession::new(client).await.unwrap();
    let approved = PathBinding::resolve(&sftp, "/alias", false).await.unwrap();
    assert_eq!(approved.canonical, "/first");
    assert_eq!(approved.file_type, Some(FileType::File));
    let pipe = PathBinding::resolve(&sftp, "/pipe", false).await.unwrap();
    assert_eq!(pipe.file_type, Some(FileType::Other));
    *alias.lock().unwrap() = "/second".into();
    assert!(approved
        .verify(&PathBinding::resolve(&sftp, "/alias", false).await.unwrap())
        .is_err());

    let new_file = PathBinding::resolve(&sftp, "/dir/new-file", true)
        .await
        .unwrap();
    assert!(new_file.file_type.is_none());
    assert_eq!(new_file.canonical, "/verified/new-file");
    for path in [
        "/unknown",
        "/denied",
        "/dangling",
        "/missing/new",
        "/plain/new",
    ] {
        assert!(
            PathBinding::resolve(&sftp, path, true).await.is_err(),
            "{path}"
        );
    }
    assert!(PathBinding::resolve(&sftp, "/dir/new-file", false)
        .await
        .is_err());
}

struct RevokeDuringRead(Arc<AtomicBool>);

impl russh_sftp::server::Handler for RevokeDuringRead {
    type Error = StatusCode;

    fn unimplemented(&self) -> StatusCode {
        StatusCode::OpUnsupported
    }

    async fn open(
        &mut self,
        id: u32,
        path: String,
        _: OpenFlags,
        _: FileAttributes,
    ) -> Result<FileHandle, StatusCode> {
        Ok(FileHandle { id, handle: path })
    }

    async fn read(&mut self, id: u32, _: String, offset: u64, _: u32) -> Result<Data, StatusCode> {
        if offset != 0 {
            return Err(StatusCode::Eof);
        }
        self.0.store(false, Ordering::SeqCst);
        Ok(Data {
            id,
            data: b"fixture".to_vec(),
        })
    }
}

struct CommandServer {
    channel: Option<russh::Channel<server::Msg>>,
    files: Option<TransferFiles>,
    revoke_on_open: bool,
    allowed: Arc<AtomicBool>,
    executed: Arc<AtomicUsize>,
}

impl server::Handler for CommandServer {
    type Error = russh::Error;

    async fn auth_password(
        &mut self,
        _: &str,
        password: &str,
    ) -> Result<server::Auth, Self::Error> {
        Ok(if password == "fixture" {
            server::Auth::Accept
        } else {
            server::Auth::reject()
        })
    }

    async fn channel_open_session(
        &mut self,
        channel: russh::Channel<server::Msg>,
        reply: server::ChannelOpenHandle,
        _: &mut server::Session,
    ) -> Result<(), Self::Error> {
        if self.revoke_on_open {
            self.allowed.store(false, Ordering::SeqCst);
        }
        self.channel = Some(channel);
        reply.accept().await;
        Ok(())
    }

    async fn subsystem_request(
        &mut self,
        id: russh::ChannelId,
        name: &str,
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        assert_eq!(name, "sftp");
        session.channel_success(id)?;
        let stream = self.channel.take().unwrap().into_stream();
        if let Some(files) = self.files.clone() {
            tokio::spawn(russh_sftp::server::run(stream, files));
            return Ok(());
        }
        tokio::spawn(russh_sftp::server::run(
            stream,
            RevokeDuringRead(self.allowed.clone()),
        ));
        Ok(())
    }

    async fn exec_request(
        &mut self,
        channel: russh::ChannelId,
        command: &[u8],
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        self.executed.fetch_add(1, Ordering::SeqCst);
        session.channel_success(channel)?;
        if command == crate::health::COMMAND.as_bytes() {
            // 仅匹配完整固定模板，测试对端永不调用系统 Shell。
            session.data(
                channel,
                b"SDH1\nload=43\nmemory=58\ndisk=97\ninodes=49\nfailed=0\nswap=0\nSDH-END\n"
                    .to_vec(),
            )?;
            session.exit_status_request(channel, 0)?;
            session.eof(channel)?;
        }
        // 其他命令模拟已接收后在发送退出码前关闭通道。
        session.close(channel)?;
        Ok(())
    }
}

async fn local_session(
    server: CommandServer,
) -> (Arc<Store>, Handle<HostKeyVerifier>, server::Handle) {
    let key = russh::keys::ssh_key::private::Ed25519Keypair::from_seed(&[8; 32]);
    let config = server::Config {
        keys: vec![russh::keys::PrivateKey::from(key)],
        auth_rejection_time: Duration::ZERO,
        auth_rejection_time_initial: Some(Duration::ZERO),
        ..Default::default()
    };
    let (local, remote) = tokio::io::duplex(128 * 1024);
    let (tx, rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let running = server::run_stream(Arc::new(config), remote, server)
            .await
            .unwrap();
        let _ = tx.send(running.handle());
        let _ = running.await;
    });
    let store = Arc::new(Store::open(std::path::Path::new(":memory:")).unwrap());
    let handler = HostKeyVerifier {
        store: store.clone(),
        server_id: "fixture".into(),
        generation: None,
        refusal: Arc::new(Mutex::new(None)),
    };
    let session = russh::client::connect_stream(make_config(), local, handler)
        .await
        .unwrap();
    (store, session, rx.await.unwrap())
}

#[tokio::test]
async fn health_probe_roundtrip_uses_only_fixed_template_and_rechecks_access() {
    let allowed = Arc::new(AtomicBool::new(true));
    let executed = Arc::new(AtomicUsize::new(0));
    let (store, mut session, _handle) = local_session(CommandServer {
        channel: None,
        files: None,
        revoke_on_open: false,
        allowed: allowed.clone(),
        executed: executed.clone(),
    })
    .await;
    let gate = allowed.clone();
    let params = ConnParams {
        host: "127.0.0.1".into(),
        port: 0,
        username: "fixture".into(),
        auth: AuthMethod::Password {
            password: "fixture".into(),
        },
        revision: "health".into(),
        target: None,
        check: Some(Arc::new(move || {
            gate.load(Ordering::SeqCst)
                .then_some(())
                .ok_or_else(|| ToolError::rejected("测试中撤销授权"))
        })),
    };
    authenticate_session(&mut session, &params).await.unwrap();
    let ssh = SshPool::new();
    {
        let mut pool = ssh.pool.lock().await;
        let generation = pool.bind("fixture", &params.revision);
        pool.sessions.insert(
            "fixture".into(),
            Lease {
                session,
                generation,
            },
        );
    }
    let call = || {
        ssh.exec(
            &store,
            "fixture",
            &params,
            crate::health::COMMAND,
            Duration::from_secs(2),
        )
    };
    let output = call().await.unwrap();
    assert_eq!(output.exit_code, Some(0));
    assert!(!output.truncated && !output.timed_out);
    let guard = crate::guard::Guard::load(&store);
    let metrics = crate::health::parse_probe(&guard.sanitize(&output.stdout)).unwrap();
    let signals = crate::health::signals(&metrics, None);
    assert_eq!(signals.len(), 1);
    assert_eq!(signals[0].key, "disk");
    assert_eq!(signals[0].level, "critical");
    allowed.store(false, Ordering::SeqCst);
    assert_eq!(call().await.unwrap_err().status(false), "rejected");
    assert_eq!(executed.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn wrong_password_reaches_remote_auth_rejection() {
    let server = CommandServer {
        channel: None,
        files: None,
        revoke_on_open: false,
        allowed: Arc::new(AtomicBool::new(true)),
        executed: Arc::new(AtomicUsize::new(0)),
    };
    let (_, mut session, _) = local_session(server).await;
    let p = ConnParams {
        host: String::new(),
        port: 0,
        username: "fixture".into(),
        auth: AuthMethod::Password {
            password: "other".into(),
        },
        revision: String::new(),
        target: None,
        check: None,
    };
    let error = authenticate_session(&mut session, &p).await.unwrap_err();
    assert!(error.contains("认证失败"));
}

#[tokio::test]
async fn ssh_checks_revocation_after_open_and_reports_missing_exit_once() {
    for revoke in [true, false] {
        let allowed = Arc::new(AtomicBool::new(true));
        let executed = Arc::new(AtomicUsize::new(0));
        let server = CommandServer {
            channel: None,
            files: None,
            revoke_on_open: revoke,
            allowed: allowed.clone(),
            executed: executed.clone(),
        };
        let (store, mut session, _) = local_session(server).await;
        let p = ConnParams {
            host: "127.0.0.1".into(),
            port: 0,
            username: "fixture".into(),
            auth: AuthMethod::Password {
                password: "fixture".into(),
            },
            revision: "v1".into(),
            target: None,
            check: Some(Arc::new(move || {
                allowed
                    .load(Ordering::SeqCst)
                    .then_some(())
                    .ok_or_else(|| ToolError::rejected("测试中撤销授权"))
            })),
        };
        authenticate_session(&mut session, &p).await.unwrap();
        let ssh = SshPool::new();
        {
            let mut pool = ssh.pool.lock().await;
            let generation = pool.bind("fixture", &p.revision);
            pool.sessions.insert(
                "fixture".into(),
                Lease {
                    session,
                    generation,
                },
            );
        }
        // 借出期间空闲池为空，界面仍应保持在线。
        let borrowed = ssh.acquire_session(&store, "fixture", &p).await.unwrap();
        assert!(ssh.pool.lock().await.sessions.is_empty());
        assert_eq!(ssh.status().await[0].server_id, "fixture");
        ssh.release_session("fixture", borrowed).await;
        assert_eq!(ssh.status().await.len(), 1);
        let result = ssh
            .exec(&store, "fixture", &p, "fixture", Duration::from_secs(2))
            .await;
        if revoke {
            assert_eq!(result.unwrap_err().status(false), "rejected");
            assert_eq!(executed.load(Ordering::SeqCst), 0);
            assert!(ssh.status().await.is_empty());
        } else {
            assert_eq!(
                result.unwrap().status,
                shared::CommandOutcome::Unknown.as_str()
            );
            assert_eq!(executed.load(Ordering::SeqCst), 1);
            let read = ssh
                .sftp_read_file(&store, "fixture", &p, "/fixture", 64)
                .await;
            assert_eq!(read.unwrap_err().status(false), "rejected");
        }
    }
}

#[test]
fn changed_or_disconnected_pool_generation_retires_inflight_leases() {
    let mut pool = Pool::default();
    let first = pool.bind("fixture", "v1");
    pool.bind("fixture", "v1");
    first.check().unwrap();
    let second = pool.bind("fixture", "v2");
    assert!(first.check().is_err());
    second.check().unwrap();
    pool.invalidate("fixture");
    assert!(second.check().is_err());
}

#[test]
fn incomplete_download_is_removed_on_drop() {
    let path = std::env::temp_dir().join(format!("{}.part", uuid::Uuid::new_v4()));
    std::fs::write(&path, b"fixture").unwrap();
    drop(PartialDownload(path.clone()));
    assert!(!path.exists());
}

/// 进程内 SFTP 对端，专门验证覆盖上传在发布前不会触碰目标。
#[derive(Clone, Default)]
struct TransferFiles(Arc<Mutex<HashMap<String, Vec<u8>>>>);

use russh_sftp::protocol::{Packet, Status, Version};

impl russh_sftp::server::Handler for TransferFiles {
    type Error = StatusCode;

    fn unimplemented(&self) -> StatusCode {
        StatusCode::OpUnsupported
    }

    async fn init(&mut self, _: u32, _: HashMap<String, String>) -> Result<Version, StatusCode> {
        let mut version = Version::new();
        version.extensions.insert("posix-rename@openssh.com".into(), "1".into());
        Ok(version)
    }

    async fn lstat(&mut self, id: u32, path: String) -> Result<Attrs, StatusCode> {
        let files = self.0.lock().unwrap();
        let data = files.get(&path).ok_or(StatusCode::NoSuchFile)?;
        let mut attrs = FileAttributes::default();
        attrs.set_regular(true);
        attrs.size = Some(data.len() as u64 + u64::from(path == "/short"));
        Ok(Attrs { id, attrs })
    }

    async fn fstat(&mut self, id: u32, path: String) -> Result<Attrs, StatusCode> {
        self.lstat(id, path).await
    }

    async fn open(&mut self, id: u32, path: String, flags: OpenFlags, attrs: FileAttributes)
        -> Result<FileHandle, StatusCode>
    {
        if flags.contains(OpenFlags::WRITE) {
            assert!(path.ends_with(".part") && flags.contains(OpenFlags::EXCLUDE));
            assert_eq!(attrs.permissions, Some(0o600));
            assert!(self.0.lock().unwrap().insert(path.clone(), vec![]).is_none());
        }
        Ok(FileHandle { id, handle: path })
    }

    async fn write(&mut self, _: u32, path: String, offset: u64, data: Vec<u8>) -> Result<Status, StatusCode> {
        let mut files = self.0.lock().unwrap();
        let bytes = files.get_mut(&path).unwrap();
        assert_eq!(offset, bytes.len() as u64);
        bytes.extend(data);
        Err(StatusCode::Ok)
    }

    async fn read(&mut self, id: u32, path: String, offset: u64, len: u32) -> Result<Data, StatusCode> {
        let files = self.0.lock().unwrap();
        let bytes = &files[&path][offset as usize..];
        if bytes.is_empty() { return Err(StatusCode::Eof); }
        Ok(Data { id, data: bytes[..bytes.len().min(len as usize)].to_vec() })
    }

    async fn fsetstat(&mut self, _: u32, _: String, _: FileAttributes) -> Result<Status, StatusCode> {
        Err(StatusCode::Ok)
    }

    async fn close(&mut self, _: u32, _: String) -> Result<Status, StatusCode> {
        Err(StatusCode::Ok)
    }

    async fn remove(&mut self, _: u32, path: String) -> Result<Status, StatusCode> {
        assert!(path.ends_with(".part"));
        self.0.lock().unwrap().remove(&path);
        Err(StatusCode::Ok)
    }

    async fn extended(&mut self, _: u32, request: String, data: Vec<u8>) -> Result<Packet, StatusCode> {
        assert_eq!(request, "posix-rename@openssh.com");
        let mut files = self.0.lock().unwrap();
        let temp = files.keys().find(|s| s.ends_with(".part")).unwrap().clone();
        let mut payload = data.as_slice();
        for path in [temp.as_str(), "/目标"] {
            assert_eq!(&payload[..4], &(path.len() as u32).to_be_bytes());
            assert_eq!(&payload[4..4 + path.len()], path.as_bytes());
            payload = &payload[4 + path.len()..];
        }
        assert!(payload.is_empty());
        let data = files.remove(&temp).unwrap();
        assert_eq!(files.insert("/目标".into(), data).unwrap(), b"old");
        Err(StatusCode::Ok)
    }
}

async fn transfer_fixture(
    ssh: &SshPool,
    files: &TransferFiles,
) -> (Arc<Store>, ConnParams, server::Handle) {
    let (store, mut session, peer) = local_session(CommandServer {
        channel: None,
        files: Some(files.clone()),
        revoke_on_open: false,
        allowed: Arc::new(AtomicBool::new(true)),
        executed: Arc::new(AtomicUsize::new(0)),
    }).await;
    let p = ConnParams {
        host: String::new(),
        port: 0,
        username: "fixture".into(),
        auth: AuthMethod::Password { password: "fixture".into() },
        revision: "v1".into(),
        target: None,
        check: None,
    };
    authenticate_session(&mut session, &p).await.unwrap();
    let generation = ssh.pool.lock().await.bind("fixture", &p.revision);
    ssh.pool.lock().await.sessions.insert("fixture".into(), Lease { session, generation });
    (store, p, peer)
}

#[tokio::test]
async fn server_disconnect_marks_idle_and_returned_sessions_until_reconnected() {
    for busy in [false, true] {
        let ssh = SshPool::new();
        let files = TransferFiles::default();
        let (store, p, peer) = transfer_fixture(&ssh, &files).await;
        let borrowed = if busy {
            Some(ssh.acquire_session(&store, "fixture", &p).await.unwrap())
        } else {
            None
        };
        assert_eq!(ssh.status().await[0].status, ConnStatus::Connected);
        peer.disconnect(Disconnect::ByApplication, "测试对端关闭".into(), "zh".into())
            .await
            .unwrap();
        // 等待 SSH 收到断开消息，再归还借出的会话，避免依赖机器速度。
        tokio::time::timeout(Duration::from_secs(3), async {
            if let Some(lease) = borrowed {
                while !lease.session.is_closed() {
                    tokio::task::yield_now().await;
                }
                ssh.release_session("fixture", lease).await;
            } else {
                while ssh.status().await[0].status == ConnStatus::Connected {
                    tokio::task::yield_now().await;
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(ssh.status().await[0].status, ConnStatus::Interrupted);

        // 同一资产重新建立会话后恢复在线，主动断开不应留下异常标记。
        transfer_fixture(&ssh, &files).await;
        assert_eq!(ssh.status().await[0].status, ConnStatus::Connected);
        assert!(ssh.disconnect("fixture").await);
        assert!(ssh.status().await.is_empty());
    }
}

#[tokio::test]
async fn upload_replaces_only_after_confirmation_and_cleans_cancelled_temp() {
    let source = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    let bytes = vec![42u8; 160_000];
    std::fs::write(&source, &bytes).unwrap();
    for cancel in [true, false] {
        let files = TransferFiles::default();
        files.0.lock().unwrap().insert("/目标".into(), b"old".to_vec());
        let ssh = SshPool::new();
        let (store, p, _) = transfer_fixture(&ssh, &files).await;
        let pool = ssh.clone();
        let tray = ssh.transfer_updates();
        let readings = tray.clone();
        let task = ssh.begin_transfer("upload".into(), move |id, n, total| {
            let percent = (100 * n / total.unwrap()) as u8;
            assert_eq!(*readings.borrow(), Some((true, Some(percent))));
            if cancel && n == 0 { assert!(pool.cancel_transfer(id)); }
        }).unwrap();
        let result = ssh.sftp_upload(&store, "fixture", &p, source.to_str().unwrap(), "/目标", &task).await;
        assert!(tray.has_changed().unwrap());
        assert!(tray.borrow().is_none());
        let files = files.0.lock().unwrap();
        assert_eq!(files.len(), 1);
        if cancel {
            assert_eq!(result.unwrap_err().message(), "传输已取消");
            assert_eq!(files["/目标"], b"old");
        } else {
            assert_eq!(result.unwrap(), bytes.len() as u64);
            assert_eq!(files["/目标"], bytes);
        }
    }
    std::fs::remove_file(source).unwrap();
}

#[tokio::test]
async fn download_without_desktop_callback_clears_progress_on_finish_or_error() {
    for path in ["/normal", "/short"] {
        let files = TransferFiles::default();
        files.0.lock().unwrap().insert(path.into(), b"data".to_vec());
        let ssh = SshPool::new();
        let (store, p, _) = transfer_fixture(&ssh, &files).await;
        let tray = ssh.transfer_updates();
        let target = PartialDownload(std::env::temp_dir().join(uuid::Uuid::new_v4().to_string()));
        // MCP 下载没有桌面传输回调，也应上报进度，并在数据不足时撤下进度环。
        let result = ssh
            .sftp_download(&store, "fixture", &p, path, target.0.to_str().unwrap(), 32, None)
            .await;
        assert!(tray.has_changed().unwrap());
        assert!(tray.borrow().is_none());
        if path == "/short" {
            assert!(result.is_err());
            assert!(!target.0.exists());
        } else {
            assert_eq!(result.unwrap(), 4);
            assert_eq!(std::fs::read(&target.0).unwrap(), b"data");
        }
    }
}

#[tokio::test]
async fn backup_refuses_short_or_clipped_reads() {
    for (path, cap) in [("/short", 16), ("/normal", 2), ("/normal", 3)] {
        let files = TransferFiles::default();
        files.0.lock().unwrap().insert(path.into(), b"old".to_vec());
        let ssh = SshPool::new();
        let (store, p, _) = transfer_fixture(&ssh, &files).await;
        let result = ssh.sftp_read_backup(&store, "fixture", &p, path, cap).await;
        if cap == 3 {
            assert_eq!(result.unwrap(), b"old");
        } else {
            assert!(result.is_err());
        }
    }
}
