//! 桌面和 MCP 的传输共用字节计量。只向托盘发送方向和百分比，不携带路径或资产信息。
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use tokio::sync::watch;

type Reading = (bool, Option<u8>);

#[derive(Clone)]
pub(super) struct Progress {
    active: Arc<Mutex<BTreeMap<u64, Reading>>>,
    updates: watch::Sender<Option<Reading>>,
}

impl Default for Progress {
    fn default() -> Self {
        Self {
            active: Default::default(),
            updates: watch::channel(None).0,
        }
    }
}

impl Progress {
    pub(super) fn begin(&self, upload: bool, total: Option<u64>) -> Meter {
        let mut active = self.active.lock().unwrap_or_else(|e| e.into_inner());
        let id = active.last_key_value().map_or(0, |(key, _)| key + 1);
        active.insert(id, (upload, percentage(0, total)));
        self.publish(&active);
        Meter {
            progress: self.clone(),
            id,
            total,
        }
    }

    fn publish(&self, active: &BTreeMap<u64, Reading>) {
        // 多项并行时显示最近开始的一项，结束后自动恢复上一项的最新进度。
        let latest = active.last_key_value().map(|(_, reading)| *reading);
        self.updates.send_if_modified(|current| {
            if *current == latest {
                return false;
            }
            *current = latest;
            true
        });
    }
}

fn percentage(bytes: u64, total: Option<u64>) -> Option<u8> {
    let size = total.filter(|&n| n != 0)?;
    Some(((bytes.min(size) as u128 * 100) / size as u128) as u8)
}

pub(super) struct Meter {
    progress: Progress,
    id: u64,
    pub(super) total: Option<u64>,
}

impl Meter {
    pub(super) fn report(&self, bytes: u64) {
        let mut active = self
            .progress
            .active
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some((_, percent)) = active.get_mut(&self.id) {
            let next = percentage(bytes, self.total);
            if *percent != next {
                *percent = next;
                self.progress.publish(&active);
            }
        }
    }
}

impl Drop for Meter {
    fn drop(&mut self) {
        // 取消、错误、Future 被超时机制丢弃时同样撤下进度环。
        let mut active = self
            .progress
            .active
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        active.remove(&self.id);
        self.progress.publish(&active);
    }
}

impl super::SshPool {
    pub(crate) fn transfer_updates(&self) -> watch::Receiver<Option<Reading>> {
        self.progress.updates.subscribe()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newest_transfer_wins_and_drop_restores_previous_reading() {
        let progress = Progress::default();
        let rx = progress.updates.subscribe();
        let upload = progress.begin(true, Some(123));
        upload.report(31);
        assert_eq!(*rx.borrow(), Some((true, Some(25))));
        let download = progress.begin(false, None);
        download.report(750);
        upload.report(90);
        assert_eq!(*rx.borrow(), Some((false, None)));
        drop(download);
        assert_eq!(*rx.borrow(), Some((true, Some(73))));
        drop(upload);
        assert_eq!(*rx.borrow(), None);
        assert_eq!(percentage(0, Some(0)), None);
        assert_eq!(percentage(u64::MAX, Some(u64::MAX)), Some(100));
    }
}
