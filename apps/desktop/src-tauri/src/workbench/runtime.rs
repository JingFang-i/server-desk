//! 同一台主机不能同时进行两次工作台操作。执行中的授权与锁定周期绑定。
//! 任务只在内存里登记，未来被取消、超时或断开时由 Drop 回收。
use crate::{health::Source, ipc, state::AppState, store::ServerRow};
use serde::Serialize;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use tauri::Emitter;

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Kind {
    Investigate,
    Watch,
    Preview,
    Repair,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Active {
    id: String,
    kind: Kind,
    started_at: u64,
    pub(super) servers: Vec<String>,
    stage: String,
    cancellable: bool,
    #[serde(skip)]
    stop: Arc<AtomicBool>,
}

#[derive(Default)]
pub(crate) struct Runtime {
    active: Mutex<Vec<Active>>,
    pub(super) plans: super::recovery::Plans,
}

impl Runtime {
    pub(crate) fn active(&self) -> Vec<Active> {
        self.active
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }
    pub(crate) fn busy(&self, id: &str) -> bool {
        self.active
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .any(|job| job.servers.iter().any(|s| s == id))
    }

    pub(crate) fn invalidate(&self) {
        for job in self.active() {
            job.stop.store(true, Ordering::Release);
        }
        self.plans.clear();
    }

    pub(super) fn cancel(&self, id: &str) -> Result<(), String> {
        let mut list = self.active.lock().map_err(|_| "无法取消任务")?;
        let job = list.iter_mut().find(|v| v.id == id).ok_or("任务已结束")?;
        if !job.cancellable {
            return Err("执行中的变更须等待安全核验结束".into());
        }
        job.stop.store(true, Ordering::Release);
        job.stage = "停止后续步骤，等待本次读取结束".into();
        job.cancellable = false;
        Ok(())
    }

    fn insert(&self, entry: Active) -> Result<(), String> {
        let mut list = self.active.lock().map_err(|_| "无法登记任务")?;
        if list.len() >= 4
            || list.iter().any(|item| {
                item.id == entry.id || entry.servers.iter().any(|id| item.servers.contains(id))
            })
        {
            return Err("目标主机已有任务或已达到并发上限，请稍后重试".into());
        }
        list.push(entry);
        Ok(())
    }
}

tokio::task_local! { static STOP: Arc<AtomicBool>; }

pub(crate) fn cancelled() -> bool {
    STOP.try_with(|s| s.load(Ordering::Acquire))
        .unwrap_or(false)
}

pub(super) struct Job<'a> {
    state: &'a AppState,
    id: String,
    flag: Arc<AtomicBool>,
}

pub(crate) fn signal(state: &AppState) {
    let _ = state.handle.emit("workbench-updated", ());
}

impl<'a> Job<'a> {
    pub(super) fn start(
        state: &'a AppState,
        rows: &[ServerRow],
        kind: Kind,
    ) -> Result<Self, String> {
        let id = uuid::Uuid::new_v4().to_string();
        let flag = Arc::new(AtomicBool::new(false));
        state.workbench.insert(Active {
            id: id.clone(),
            kind,
            started_at: shared::unix_ms(),
            servers: rows.iter().map(|r| r.id.clone()).collect(),
            stage: "检查授权和采集范围".into(),
            cancellable: kind != Kind::Repair,
            stop: flag.clone(),
        })?;
        signal(state);
        Ok(Self { state, id, flag })
    }
    pub(super) fn stage(&self, label: &str) {
        if self.flag.load(Ordering::Acquire) {
            return;
        }
        if let Ok(mut list) = self.state.workbench.active.lock() {
            if let Some(item) = list.iter_mut().find(|v| v.id == self.id) {
                item.stage = label.into();
            }
        }
        signal(self.state);
    }
    pub(super) async fn run<F: std::future::Future>(&self, source: Source, future: F) -> F::Output {
        let id = (source != Source::Mcp && ipc::request_id().is_none())
            .then(|| format!("desktop-ops-{}", self.id));
        ipc::with_desktop_task(id, STOP.scope(self.flag.clone(), future)).await
    }
}

impl Drop for Job<'_> {
    fn drop(&mut self) {
        self.flag.store(true, Ordering::Release);
        self.state
            .workbench
            .active
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .retain(|v| v.id != self.id);
        signal(self.state);
    }
}
