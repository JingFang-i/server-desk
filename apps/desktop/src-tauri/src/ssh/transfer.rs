//! 手动传输只保留有限缓冲，确认完整后才发布。AI 下载复用本地临时文件逻辑。
use super::{check_file_open, progress::Meter, ConnParams, Generation, PartialDownload, SshPool, Store};
use crate::tool_error::ToolResult;
use russh_sftp::client::{error::Error, RawSftpSession, SftpSession};
use russh_sftp::protocol::{FileAttributes, OpenFlags, Packet, StatusCode};
use std::collections::HashMap;
use std::future::Future;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::watch;

const UPLOAD_CAP: u64 = 512 * 1024 * 1024;
const CANCELLED: &str = "传输已取消";
const POSIX_RENAME: &str = "posix-rename@openssh.com";

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Stage {
    Running,
    Cancelled,
    Publishing,
}

pub(super) type Registry = Arc<Mutex<HashMap<String, watch::Sender<Stage>>>>;
type Reporter = dyn Fn(&str, u64, Option<u64>) + Send + Sync;

pub struct Transfer {
    id: String,
    registry: Registry,
    stage: watch::Sender<Stage>,
    report: Box<Reporter>,
}

impl Drop for Transfer {
    fn drop(&mut self) {
        self.registry.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.id);
    }
}

/// 取消和发布互斥。发布一旦开始，不能再承诺原内容不变。
fn transition(stage: &watch::Sender<Stage>, next: Stage) -> bool {
    stage.send_if_modified(|stage| {
        if *stage != Stage::Running {
            return false;
        }
        *stage = next;
        true
    })
}

impl Transfer {
    pub(crate) fn cancelled(&self) -> bool {
        *self.stage.borrow() == Stage::Cancelled
    }

    fn publish(&self) -> ToolResult<()> {
        if !transition(&self.stage, Stage::Publishing) {
            return Err(CANCELLED.into());
        }
        Ok(())
    }

    async fn cancellable<T>(&self, work: impl Future<Output = ToolResult<T>>) -> ToolResult<T> {
        let mut stage = self.stage.subscribe();
        tokio::select! {
            biased;
            _ = stage.wait_for(|s| *s == Stage::Cancelled) => Err(CANCELLED.into()),
            result = work => result,
        }
    }
}

impl SshPool {
    pub fn begin_transfer(
        &self,
        id: String,
        report: impl Fn(&str, u64, Option<u64>) + Send + Sync + 'static,
    ) -> Result<Transfer, String> {
        if id.is_empty() || id.len() > 128
            || !id.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_')) {
            return Err("传输编号无效".into());
        }
        let mut active = self.transfers.lock().unwrap_or_else(|e| e.into_inner());
        if active.contains_key(&id) {
            return Err("该传输任务已在进行".into());
        }
        let (stage, _) = watch::channel(Stage::Running);
        active.insert(id.clone(), stage.clone());
        Ok(Transfer { id, registry: self.transfers.clone(), stage, report: Box::new(report) })
    }

    pub fn cancel_transfer(&self, id: &str) -> bool {
        self.transfers.lock().unwrap_or_else(|e| e.into_inner()).get(id)
            .is_some_and(|stage| transition(stage, Stage::Cancelled))
    }

    pub async fn sftp_upload(
        &self,
        store: &Arc<Store>,
        server_id: &str,
        p: &ConnParams,
        local_path: &str,
        remote_path: &str,
        transfer: &Transfer,
    ) -> ToolResult<u64> {
        let (mut source, total, lease, sftp, previous, rename) = transfer.cancellable(async {
            if remote_path.is_empty() || remote_path.ends_with('/') || remote_path.chars().any(char::is_control) {
                return Err("请输入有效的远端文件路径".into());
            }
            if !tokio::fs::metadata(local_path).await.map_err(|_| "无法读取本地文件")?.is_file() {
                return Err("只能上传普通文件".into());
            }
            let source = tokio::fs::File::open(local_path).await.map_err(|_| "无法打开本地文件")?;
            let meta = source.metadata().await.map_err(|_| "无法读取本地文件大小")?;
            if !meta.is_file() || meta.len() > UPLOAD_CAP {
                return Err("上传仅支持 512MB 以内的普通文件".into());
            }
            let mut lease = self.acquire_session(store, server_id, p).await?;
            let sftp = Self::open_sftp(&mut lease.session).await?;
            let previous = existing_file(&sftp, remote_path).await?;
            // 高层接口没有公开 OpenSSH 原子覆盖扩展。仅在覆盖时另开同连接的子通道。
            let rename = if previous.is_some() {
                let raw = RawSftpSession::new(Self::sftp_stream(&mut lease.session).await?);
                let version = raw.init().await.map_err(|_| "无法检查服务器的安全覆盖能力")?;
                if !version.extensions.get(POSIX_RENAME).is_some_and(|v| v == "1") {
                    return Err("服务器不支持原子覆盖，请更换文件名上传".into());
                }
                Some(raw)
            } else { None };
            lease.generation.check()?;
            p.check_access()?;
            Ok((source, meta.len(), lease, sftp, previous, rename))
        }).await?;

        let parent = remote_path.rsplit_once('/').map_or("", |(dir, _)| &remote_path[..=dir.len()]);
        let temp = format!("{parent}.{}.part", uuid::Uuid::new_v4());
        // 独占创建期间不丢弃响应，只有确认创建成功的临时文件才归本任务清理。
        let mut file = sftp.open_with_flags_and_attributes(
            temp.as_str(), OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE,
            FileAttributes { permissions: Some(0o600), ..Default::default() },
        ).await.map_err(|_| "无法在目标目录创建上传临时文件")?;
        let result = transfer.cancellable(async {
            let meter = self.progress.begin(true, Some(total));
            let bytes = copy_verified(&mut source, &mut file, &meter, UPLOAD_CAP, Some(transfer), &lease.generation).await?;
            let written = file.metadata().await.map_err(|_| "无法核对远端文件大小")?;
            if written.size != Some(bytes) {
                return Err("远端文件大小与本地不一致，已停止发布".into());
            }
            if let Some(old) = &previous {
                let change_owner = (old.uid, old.gid) != (written.uid, written.gid);
                file.set_metadata(FileAttributes {
                    uid: if change_owner { old.uid } else { None },
                    gid: if change_owner { old.gid } else { None },
                    permissions: old.permissions.map(|v| v & 0o777),
                    ..Default::default()
                }).await.map_err(|_| "无法保留原文件权限，已停止覆盖")?;
            }
            file.close().await.map_err(|_| "确认远端文件关闭失败")?;
            let current = existing_file(&sftp, remote_path).await?;
            if previous.as_ref().map(identity) != current.as_ref().map(identity) {
                return Err("目标文件在传输期间已变化，请重新提交".into());
            }
            lease.generation.check()?;
            p.check_access()?;
            transfer.publish()?;
            crate::ipc::dispatch_checkpoint()?;
            match rename {
                Some(raw) => replace_remote(&raw, &temp, remote_path).await?,
                None => sftp.rename(temp.as_str(), remote_path).await
                    .map_err(|_| "无法确认上传结果，请检查远端文件")?,
            }
            Ok(bytes)
        }).await;
        if result.is_err() {
            let _ = sftp.remove_file(temp).await;
        } else {
            self.release_session(server_id, lease).await;
        }
        result
    }

    pub async fn sftp_download(
        &self,
        store: &Arc<Store>,
        server_id: &str,
        p: &ConnParams,
        remote_path: &str,
        save_path: &str,
        max: u64,
        transfer: Option<&Transfer>,
    ) -> ToolResult<u64> {
        let download = async {
            let mut lease = self.acquire_session(store, server_id, p).await?;
            let sftp = Self::open_sftp(&mut lease.session).await?;
            check_file_open(p, &sftp, remote_path).await?;
            lease.generation.check()?;
            let mut remote = sftp.open(remote_path).await.map_err(|_| "远程文件不存在或无法读取")?;
            let total = remote.metadata().await.ok().and_then(|meta| meta.size);
            let meter = self.progress.begin(false, total);
            let bytes = save_download(&mut remote, Path::new(save_path), meter, max, transfer, &lease.generation, p).await?;
            self.release_session(server_id, lease).await;
            Ok(bytes)
        };
        match transfer {
            Some(task) => task.cancellable(download).await,
            None => download.await,
        }
    }
}

fn identity(meta: &FileAttributes) -> (Option<u64>, Option<u32>, Option<u32>, Option<u32>, Option<u32>) {
    (meta.size, meta.mtime, meta.permissions, meta.uid, meta.gid)
}

async fn existing_file(sftp: &SftpSession, path: &str) -> ToolResult<Option<FileAttributes>> {
    match sftp.symlink_metadata(path).await {
        Ok(meta) if meta.file_type().is_file() => Ok(Some(meta)),
        Ok(_) => Err("只能覆盖普通文件，请检查路径是否为目录或符号链接".into()),
        Err(Error::Status(s)) if s.status_code == StatusCode::NoSuchFile => Ok(None),
        Err(_) => Err("无法确认远端文件状态，已停止上传".into()),
    }
}

async fn replace_remote(raw: &RawSftpSession, temp: &str, target: &str) -> ToolResult<()> {
    // OpenSSH 扩展参数为两个 SSH string，长度为大端字节数。
    let mut data = Vec::new();
    for path in [temp, target] {
        data.extend_from_slice(&(path.len() as u32).to_be_bytes());
        data.extend_from_slice(path.as_bytes());
    }
    match raw.extended(POSIX_RENAME, data).await {
        Ok(Packet::Status(s)) if s.status_code == StatusCode::Ok => Ok(()),
        Ok(Packet::Status(_)) => Err("服务器拒绝原子覆盖，原文件已保留".into()),
        _ => Err("无法确认上传结果，请检查远端文件".into()),
    }
}

async fn save_download(
    source: &mut (impl AsyncRead + Unpin),
    target: &Path,
    meter: Meter,
    max: u64,
    transfer: Option<&Transfer>,
    generation: &Generation,
    p: &ConnParams,
) -> ToolResult<u64> {
    if target.file_name().is_none() {
        return Err("请选择有效的下载文件名".into());
    }
    let temp = target.with_file_name(format!(".{}.part", uuid::Uuid::new_v4()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let output = options.open(&temp).map_err(|e| format!("创建下载临时文件失败：{e}"))?;
    let partial = PartialDownload(temp);
    let mut file = tokio::fs::File::from_std(output);
    let bytes = copy_verified(source, &mut file, &meter, max, transfer, generation).await?;
    file.sync_all().await.map_err(|_| "无法同步下载文件")?;
    drop(file);
    p.check_access()?;
    generation.check()?;
    if let Some(task) = transfer {
        task.publish()?;
    }
    crate::ipc::dispatch_checkpoint()?;
    std::fs::rename(&partial.0, target).map_err(|e| format!("发布下载文件失败：{e}"))?;
    Ok(bytes)
}

async fn copy_verified(
    source: &mut (impl AsyncRead + Unpin),
    destination: &mut (impl AsyncWrite + Unpin),
    meter: &Meter,
    max: u64,
    transfer: Option<&Transfer>,
    generation: &Generation,
) -> ToolResult<u64> {
    let total = meter.total;
    let too_big = || format!("文件超过 {}MB 上限", max / 1024 / 1024);
    if total.is_some_and(|size| size > max) {
        return Err(too_big().into());
    }
    let report = |bytes| {
        meter.report(bytes);
        if let Some(task) = transfer {
            (task.report)(&task.id, bytes, total);
        }
    };
    let mut last = Instant::now();
    let mut bytes = 0u64;
    let mut buffer = vec![0; 64 * 1024];
    report(0);
    loop {
        generation.check()?;
        let n = source.read(&mut buffer).await.map_err(|_| "读取源文件失败")?;
        if n == 0 { break; }
        bytes += n as u64;
        if bytes > max { return Err(too_big().into()); }
        if total.is_some_and(|expected| bytes > expected) {
            return Err("传输期间源文件变大，已停止发布".into());
        }
        destination.write_all(&buffer[..n]).await.map_err(|_| "写入临时文件失败")?;
        if last.elapsed() >= Duration::from_millis(100) {
            report(bytes);
            last = Instant::now();
        }
    }
    if total.is_some_and(|expected| expected != bytes) {
        return Err("源文件读取不完整，已停止发布".into());
    }
    destination.flush().await.map_err(|_| "刷新临时文件失败")?;
    report(bytes);
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params() -> ConnParams {
        ConnParams {
            host: String::new(),
            port: 0,
            username: String::new(),
            auth: shared::AuthMethod::Password { password: String::new() },
            revision: String::new(),
            check: None,
            target: None,
        }
    }

    #[tokio::test]
    async fn download_publishes_only_complete_data_and_reports_bytes() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir(&dir).unwrap();
        let target = dir.join("file");
        std::fs::write(&target, b"original").unwrap();
        let generation = Generation::default();
        let p = params();
        let pool = SshPool::new();
        let tray = pool.transfer_updates();
        // 提前结束、超出声明大小、未知长度实际越限。
        for (total, max) in [(Some(4), 5), (Some(2), 5), (None, 2)] {
            let meter = pool.progress.begin(false, total);
            let result = save_download(&mut &b"new"[..], &target, meter, max, None, &generation, &p).await;
            assert!(result.is_err());
            assert!(tray.borrow().is_none());
            assert_eq!(std::fs::read(&target).unwrap(), b"original");
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        }
        let progress = Arc::new(Mutex::new(Vec::new()));
        let events = progress.clone();
        let readings = tray.clone();
        let task = pool.begin_transfer("t1".into(), move |id, bytes, total| {
            assert_eq!(id, "t1");
            assert_eq!(*readings.borrow(), Some((false, Some((100 * bytes / total.unwrap()) as u8))));
            events.lock().unwrap().push((bytes, total));
        }).unwrap();
        let data = vec![8u8; 160_000];
        let meter = pool.progress.begin(false, Some(160_000));
        let n = save_download(&mut &data[..], &target, meter, 200_000, Some(&task), &generation, &p).await.unwrap();
        assert!(tray.borrow().is_none());
        assert_eq!(n, 160_000);
        assert_eq!(std::fs::read(&target).unwrap(), data);
        assert!(!pool.cancel_transfer("t1"));
        assert_eq!(progress.lock().unwrap().first(), Some(&(0, Some(n))));
        assert_eq!(progress.lock().unwrap().last(), Some(&(n, Some(n))));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn cancellation_interrupts_blocked_io_cleans_part_and_refuses_publish() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir(&dir).unwrap();
        let target = dir.join("file");
        std::fs::write(&target, b"original").unwrap();
        let pool = SshPool::new();
        let cancel = pool.clone();
        let task = pool.begin_transfer("t2".into(), move |id, _, _| {
            assert!(cancel.cancel_transfer(id));
        }).unwrap();
        assert!(pool.begin_transfer("t2".into(), |_, _, _| {}).is_err());
        let (mut source, _blocked) = tokio::io::duplex(1);
        let result = tokio::time::timeout(Duration::from_secs(2), task.cancellable(save_download(
            &mut source, &target, pool.progress.begin(false, None), 16, Some(&task), &Generation::default(), &params(),
        ))).await.unwrap();
        assert!(pool.transfer_updates().borrow().is_none());
        assert_eq!(result.unwrap_err().message(), CANCELLED);
        assert!(task.publish().is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"original");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        drop(task);
        assert!(pool.begin_transfer("t2".into(), |_, _, _| {}).is_ok());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
