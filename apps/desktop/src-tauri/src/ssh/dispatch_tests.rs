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
        tokio::spawn(russh_sftp::server::run(
            stream,
            RevokeDuringRead(self.allowed.clone()),
        ));
        Ok(())
    }

    async fn exec_request(
        &mut self,
        channel: russh::ChannelId,
        _: &[u8],
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        self.executed.fetch_add(1, Ordering::SeqCst);
        session.channel_success(channel)?;
        // 模拟对端已接收命令、在发送退出码前关闭通道。
        session.close(channel)?;
        Ok(())
    }
}

async fn local_session(server: CommandServer) -> (Arc<Store>, Handle<HostKeyVerifier>) {
    let key = russh::keys::ssh_key::private::Ed25519Keypair::from_seed(&[8; 32]);
    let config = server::Config {
        keys: vec![russh::keys::PrivateKey::from(key)],
        auth_rejection_time: Duration::ZERO,
        auth_rejection_time_initial: Some(Duration::ZERO),
        ..Default::default()
    };
    let (local, remote) = tokio::io::duplex(128 * 1024);
    tokio::spawn(async move {
        let running = server::run_stream(Arc::new(config), remote, server)
            .await
            .unwrap();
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
    (store, session)
}

#[tokio::test]
async fn wrong_password_reaches_remote_auth_rejection() {
    let server = CommandServer {
        channel: None,
        revoke_on_open: false,
        allowed: Arc::new(AtomicBool::new(true)),
        executed: Arc::new(AtomicUsize::new(0)),
    };
    let (_, mut session) = local_session(server).await;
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
            revoke_on_open: revoke,
            allowed: allowed.clone(),
            executed: executed.clone(),
        };
        let (store, mut session) = local_session(server).await;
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
        let result = ssh
            .exec(&store, "fixture", &p, "fixture", Duration::from_secs(2))
            .await;
        if revoke {
            assert_eq!(result.unwrap_err().status(false), "rejected");
            assert_eq!(executed.load(Ordering::SeqCst), 0);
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
