//! 单实例插件负责在同一 D-Bus 会话里唤醒窗口。会话总线不可用或用户
//! 同时登录多个桌面时，仍须在打开数据库和写入 MCP 连接信息前互斥。
use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use tauri::{AppHandle, Manager, Resource};

struct InstanceLock {
    _file: File,
}

impl Resource for InstanceLock {}

fn acquire(dir: &Path) -> io::Result<Option<InstanceLock>> {
    // 锁由内核随文件描述符释放，不能删除锁文件，否则新进程可能锁住另一个 inode。
    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(dir.join("instance.lock"))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(InstanceLock { _file: file })),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(error)) => Err(error),
    }
}

pub fn protect_data_dir(app: &AppHandle, dir: &Path) -> io::Result<()> {
    let Some(lock) = acquire(dir)? else {
        eprintln!("ServerDesk 已在使用此数据目录，请切回已启动的实例。");
        app.cleanup_before_exit();
        std::process::exit(0);
    };
    // 与单实例插件一起由 Tauri 在退出或更新重启前释放。
    app.resources_table().add(lock);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_owner_per_directory_and_restart_reuses_lock_file() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let other = dir.join("other");
        assert!(acquire(&dir).is_err());
        std::fs::create_dir_all(&other).unwrap();
        let first = acquire(&dir).unwrap().unwrap();
        assert!(acquire(&dir).unwrap().is_none());
        assert!(acquire(&other).unwrap().is_some());
        drop(first);
        assert!(acquire(&dir).unwrap().is_some());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
