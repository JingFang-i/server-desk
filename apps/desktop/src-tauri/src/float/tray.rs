//! 托盘只使用状态、数量和百分比。服务器、命令、路径等详情只在解锁后的面板显示。
use super::{enabled, panel, AppState, FloatMode, FloatPreferences, LABEL};
use crate::pelican_icon;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::{
    menu::{CheckMenuItem, MenuBuilder, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent},
    AppHandle, Emitter, Listener, Manager, WebviewWindow, Wry,
};
use tokio::sync::watch;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mood {
    Idle,
    Locked,
    Connected,
    // 断线由原生连接池判定，WebView 不能上报。
    #[serde(skip)]
    Disconnected,
    Connect,
    Terminal,
    Upload,
    Download,
    Observe,
    Success,
    Failure,
    Approval,
    Urgent,
}

impl Mood {
    fn details(self) -> (&'static str, &'static str) {
        match self {
            Self::Idle => ("idle", "鹈鹕待命"),
            Self::Locked => ("locked", "保险库已锁定"),
            Self::Connected => ("connected", "已连接"),
            Self::Disconnected => ("disconnected", "连接中断"),
            Self::Connect => ("connect", "正在处理 SSH 连接"),
            Self::Terminal => ("terminal", "正在执行命令"),
            Self::Upload => ("upload", "正在上传"),
            Self::Download => ("download", "正在下载"),
            Self::Observe => ("observe", "正在巡查"),
            Self::Success => ("success", "任务完成"),
            Self::Failure => ("failure", "有未读异常"),
            Self::Approval => ("approval", "待审批"),
            Self::Urgent => ("urgent", "审批即将超时"),
        }
    }

    fn caption(self, count: u32) -> String {
        let label = self.details().1;
        match self {
            Self::Connected => format!("{count} 台已连接"),
            Self::Disconnected => format!("{count} 台服务器连接中断"),
            Self::Urgent | Self::Approval => format!("{count} 条{label}"),
            Self::Failure if count > 0 => format!("{count} 条未读异常"),
            _ if count > 1 => format!("{label} · {count} 项"),
            _ => label.into(),
        }
    }

    // 只用低帧率的小动作。静止、锁定或未读异常时不唤醒线程。
    fn delay(self, frame: u8) -> Option<Duration> {
        let ms = match self {
            Self::Locked | Self::Failure | Self::Connected | Self::Disconnected => return None,
            Self::Idle => {
                if frame == 0 {
                    8400
                } else {
                    150
                }
            }
            Self::Approval => [1750, 190, 190, 190][frame as usize],
            Self::Urgent => [650, 170, 170, 170][frame as usize],
            Self::Success => 280,
            _ => 420,
        };
        Some(Duration::from_millis(ms))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Transfer {
    upload: bool,
    percent: Option<u8>,
}

impl Transfer {
    fn new((upload, percent): (bool, Option<u8>)) -> Self {
        Self {
            upload,
            percent: percent.map(|p| p.min(100)),
        }
    }

    fn mood(self) -> Mood {
        if self.upload {
            Mood::Upload
        } else {
            Mood::Download
        }
    }

    // AppIndicator 每次设图都写一次 PNG。Linux 每跨 5% 更新进度环一次，文字仍显示实际进度。
    fn same_icon(self, other: Self, linux: bool) -> bool {
        let bucket = |t: Self| t.percent.map(|p| if linux { p / 5 } else { p });
        self.upload == other.upload && bucket(self) == bucket(other)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Status {
    active: bool,
    mood: Mood,
    count: u32,
    success_until: Option<Instant>,
    transfer: Option<Transfer>,
    disconnected: u32,
}

struct TrayState {
    status: watch::Sender<Status>,
    toggle: MenuItem<Wry>,
    modes: [(FloatMode, CheckMenuItem<Wry>); 3],
}

pub(super) fn sync(app: &AppHandle, mode: FloatMode, active: bool) {
    let Some(state) = app.try_state::<TrayState>() else {
        return;
    };
    let _ = state.toggle.set_text(if active {
        "停用鹈鹕"
    } else {
        "启用鹈鹕"
    });
    for (target, item) in &state.modes {
        let _ = item.set_checked(*target == mode);
    }
    state.status.send_if_modified(|status| {
        if status.active == active {
            return false;
        }
        status.active = active;
        status.locked();
        true
    });
}

// 即使暂停显示也要接收完成和恢复事件。重新启用时只呈现当前仍有效的状态。
pub(crate) fn set_transfer(app: &AppHandle, transfer: Option<(bool, Option<u8>)>) {
    if let Some(state) = app.try_state::<TrayState>() {
        state
            .status
            .send_if_modified(|s| s.update_transfer(transfer));
    }
}

pub(crate) fn set_disconnected(app: &AppHandle, count: u32) {
    if let Some(state) = app.try_state::<TrayState>() {
        state.status.send_if_modified(|s| {
            let changed = s.disconnected != count;
            s.disconnected = count;
            changed && s.active
        });
    }
}

#[tauri::command]
pub fn set_pelican_status(window: WebviewWindow, mood: Mood, count: u32) -> Result<(), String> {
    if window.label() != LABEL {
        return Err("仅允许鹈鹕窗口更新状态".into());
    }
    let Some(state) = window.try_state::<TrayState>() else {
        return Ok(());
    };
    let locked = !window.state::<Arc<AppState>>().vault.is_unlocked();
    let (mood, count) = if locked && !matches!(mood, Mood::Approval | Mood::Urgent) {
        (Mood::Locked, 0)
    } else {
        (mood, count)
    };
    state.status.send_if_modified(|s| {
        if !s.active || (s.mood, s.count) == (mood, count) {
            return false;
        }
        s.mood = mood;
        s.count = count;
        // 成功只庆祝五秒。隐藏页挂起时也不能一直显示成功或循环播放动画。
        s.success_until = (mood == Mood::Success).then(|| Instant::now() + Duration::from_secs(5));
        true
    });
    Ok(())
}

impl Status {
    fn initial(active: bool) -> Self {
        Self {
            active,
            mood: Mood::Locked,
            count: 0,
            success_until: None,
            transfer: None,
            disconnected: 0,
        }
    }

    fn locked(&mut self) {
        // 清除 WebView 缓存。原生进度和断线数仍会随后台任务变化，解锁后才能显示。
        self.mood = Mood::Locked;
        self.count = 0;
        self.success_until = None;
    }

    fn update_transfer(&mut self, next: Option<(bool, Option<u8>)>) -> bool {
        let next = next.map(Transfer::new);
        if self.transfer == next {
            return false;
        }
        // 窗口可能挂起，不能等前端上报结束才撤下传输图标。
        if next.is_none() && matches!(self.mood, Mood::Upload | Mood::Download) {
            self.mood = Mood::Idle;
            self.count = 0;
        }
        self.transfer = next;
        self.active
    }

    fn caption(self) -> String {
        if !self.active {
            return "鹈鹕已停用".into();
        }
        let caption = self.mood.caption(self.count);
        match self.transfer.and_then(|transfer| transfer.percent) {
            Some(percent) => format!("{caption} · {percent}%"),
            None => caption,
        }
    }

    // WebView 休眠时也不能沿用解锁时的连接数或过期的审批角标。
    fn display(mut self, unlocked: bool, pending: Option<(u32, Instant)>) -> Self {
        if !self.active {
            return Self::initial(false);
        }
        // 只保留当前可见状态。审批或锁定时，进度变化既不暴露信息，也不重置动画。
        let transfer = self.transfer.take();
        let disconnected = std::mem::take(&mut self.disconnected);
        if let Some((count, deadline)) = pending {
            self.mood =
                if deadline.saturating_duration_since(Instant::now()) <= Duration::from_secs(20) {
                    Mood::Urgent
                } else {
                    Mood::Approval
                };
            self.count = count;
        } else if !unlocked {
            self.locked();
        } else if let Some(task) = transfer {
            self.transfer = Some(task);
            self.mood = task.mood();
            self.count = 0;
        } else if disconnected > 0
            && !matches!(
                self.mood,
                Mood::Connect | Mood::Terminal | Mood::Observe | Mood::Upload | Mood::Download
            )
        {
            self.mood = Mood::Disconnected;
            self.count = disconnected;
        } else if matches!(self.mood, Mood::Locked | Mood::Approval | Mood::Urgent)
            || self.success_until.is_some_and(|end| end <= Instant::now())
        {
            self.mood = Mood::Idle;
            self.count = 0;
        }
        if self.mood != Mood::Success {
            self.success_until = None;
        }
        self
    }
}

fn retry_delay(failures: u32) -> Duration {
    Duration::from_secs((1u64 << failures.min(5)).min(30))
}

async fn animate(
    tray: TrayIcon<Wry>,
    current: MenuItem<Wry>,
    mut changes: watch::Receiver<Status>,
) {
    let app = tray.app_handle();
    let state = app.state::<Arc<AppState>>();
    let mut previous: Option<Status> = None;
    let mut frame = 0;
    let mut next_frame = None;
    let mut failures = 0u32;
    loop {
        let raw = *changes.borrow_and_update();
        let status = if raw.active {
            raw.display(state.vault.is_unlocked(), state.approvals.pending_timer())
        } else {
            Status::initial(false)
        };
        let changed = previous != Some(status);
        let animate = next_frame.is_some_and(|at| tokio::time::Instant::now() >= at);
        let transfers = previous.and_then(|s| s.transfer).zip(status.transfer);
        // 连续字节回报不能重置动画时钟，否则大文件传输中鹈鹕会一直停在第一帧。
        let reset = changed && transfers.is_none_or(|(old, new)| old.upload != new.upload);
        let redraw = changed
            && !transfers.is_some_and(|(old, new)| old.same_icon(new, cfg!(target_os = "linux")));
        let mut failed = false;
        if reset {
            frame = 0;
        } else if animate {
            frame = (frame + 1) % if status.mood == Mood::Idle { 2 } else { 4 };
        }
        if changed {
            let caption = status.caption();
            failed |= current.set_text(&caption).is_err();
            failed |= tray
                .set_tooltip(Some(format!("ServerDesk · {caption}")))
                .is_err();
        }
        if redraw || animate {
            let icon = if let Some(task) = status.transfer {
                Some(pelican_icon::transfer(task.upload, task.percent, frame))
            } else if status.active {
                Some(pelican_icon::render(
                    status.mood.details().0,
                    status.count,
                    frame,
                ))
            } else {
                app.default_window_icon().cloned()
            };
            if icon.is_some() {
                failed |= tray.set_icon(icon).is_err();
            }
        }
        if reset || animate {
            // Linux 的 AppIndicator 每次换图都要写 PNG，只在状态变化时更新。
            next_frame = status
                .mood
                .delay(frame)
                .filter(|_| status.active && !cfg!(target_os = "linux"))
                .map(|delay| tokio::time::Instant::now() + delay);
        }
        let wake = if failed {
            // Windows 资源管理器重启期间，托盘写入可能短暂失败。新状态可立即打断等待。
            previous = None;
            let backoff = retry_delay(failures);
            failures = failures.saturating_add(1);
            Some(tokio::time::Instant::now() + backoff)
        } else {
            previous = Some(status);
            failures = 0;
            if status.active && matches!(status.mood, Mood::Approval | Mood::Urgent) {
                // 等待端也可能主动取消而没有发出决定事件。仅在审批期间复核，静帧不重复绘制。
                let check = tokio::time::Instant::now() + Duration::from_secs(1);
                Some(next_frame.map_or(check, |frame| check.min(frame)))
            } else if let Some(end) = status.success_until {
                // Linux 不播放动画，也需要在期限到达时撤下成功图标。
                let end = tokio::time::Instant::from_std(end);
                Some(next_frame.map_or(end, |frame| end.min(frame)))
            } else {
                next_frame
            }
        };
        if let Some(at) = wake {
            if matches!(
                tokio::time::timeout_at(at, changes.changed()).await,
                Ok(Err(_))
            ) {
                return;
            }
        } else if changes.changed().await.is_err() {
            return;
        }
    }
}

fn handle_menu(app: &AppHandle, id: &str) -> Result<(), String> {
    match id {
        "tray-main" => super::show_main_window(app.clone(), None),
        "tray-approvals" => super::show_main_window(app.clone(), Some("approvals".into())),
        "tray-desk" => super::show_main_window(app.clone(), Some("desk".into())),
        "tray-incidents" => super::show_main_window(app.clone(), Some("desk-incidents".into())),
        "tray-panel" => panel::toggle(app, None),
        "tray-toggle" => super::set_enabled(app, !enabled(&app.state::<Arc<AppState>>().store)?),
        "tray-quit" => {
            app.exit(0);
            Ok(())
        }
        _ => Ok(()),
    }
}

pub fn report(app: &AppHandle, result: Result<(), String>) {
    if let Err(error) = result {
        eprintln!("鹈鹕托盘操作失败：{error}");
        let _ = super::show_main_window(app.clone(), None);
        let _ = app.emit_to("main", "pelican-menu-error", ());
    }
}

// libappindicator-sys 0.9 初始化时若找不到动态库会 panic，无法通过 build 的错误分支降级。
// 与它的 backcompat 搜索顺序一致，持有句柄直至托盘构建结束。
#[cfg(target_os = "linux")]
fn load_indicator() -> Result<libloading::Library, String> {
    [
        "libayatana-appindicator3.so.1",
        "libappindicator3.so.1",
        "libayatana-appindicator3.so",
        "libappindicator3.so",
    ]
    .into_iter()
    // SAFETY: 只加载托盘依赖本身需要的系统库，遵循其名称与动态加载器搜索路径。
    .find_map(|name| unsafe { libloading::Library::new(name).ok() })
    .ok_or_else(|| "系统未提供 AppIndicator，已保留主窗口入口".into())
}

pub fn install(app: &AppHandle) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    let _indicator = load_indicator()?;
    let store = &app.state::<Arc<AppState>>().store;
    let prefs = FloatPreferences::load(store)?;
    let active = enabled(store)?;
    let initial = Status::initial(active);
    let (status, receiver) = watch::channel(initial);
    let current = MenuItem::with_id(app, "tray-caption", "鹈鹕待命", false, None::<&str>)
        .map_err(|e| e.to_string())?;
    let toggle = MenuItem::with_id(app, "tray-toggle", "启用鹈鹕", true, None::<&str>)
        .map_err(|e| e.to_string())?;
    let check = |mode, id: &str, title: &str| {
        CheckMenuItem::with_id(app, id, title, true, mode == prefs.mode, None::<&str>)
            .map(|item| (mode, item))
            .map_err(|e| e.to_string())
    };
    let modes = [
        check(FloatMode::Tray, "float-mode-tray", "系统托盘")?,
        check(FloatMode::Pet, "float-mode-pet", "透明桌宠")?,
        check(FloatMode::Classic, "float-mode-classic", "经典悬浮窗")?,
    ];
    let menu = MenuBuilder::new(app)
        .item(&current)
        .text("tray-panel", "查看鹈鹕动态")
        .text("tray-approvals", "审批中心")
        .text("tray-incidents", "运维事件")
        .text("tray-desk", "AI 工作台")
        .text("tray-main", "打开主界面")
        .separator()
        .item(&modes[0].1)
        .item(&modes[1].1)
        .item(&modes[2].1)
        .item(&toggle)
        .separator()
        .text("tray-quit", "退出 ServerDesk")
        .build()
        .map_err(|e| e.to_string())?;
    let initial_icon = if active {
        pelican_icon::render("locked", 0, 0)
    } else {
        app.default_window_icon()
            .cloned()
            .unwrap_or_else(|| pelican_icon::render("idle", 0, 0))
    };
    // Linux 的图标文件名由托盘 ID 决定，避免不同实例互相覆盖或删除。
    #[cfg(target_os = "linux")]
    let id = format!("serverdesk-{}", std::process::id());
    #[cfg(not(target_os = "linux"))]
    let id = "serverdesk";
    let tray = TrayIconBuilder::with_id(id)
        .icon(initial_icon)
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                position,
                ..
            } = event
            {
                let app = tray.app_handle();
                report(app, panel::toggle(app, Some(position)));
            }
        })
        .on_menu_event(|app, event| {
            // float-mode-* 交给应用级菜单监听器，避免重复切换。
            if event.id().as_ref().starts_with("tray-") {
                report(app, handle_menu(app, event.id().as_ref()));
            }
        })
        .build(app)
        .map_err(|e| e.to_string())?;
    // 直接监听后端广播。即便隐藏的活动窗口暂停了 JavaScript，锁定与审批仍会更新。
    let on_lock = status.clone();
    app.listen("vault-locked", move |_| on_lock.send_modify(Status::locked));
    // 解锁提示定向发往活动窗口。这里只唤醒重算，解锁结果仍由原生保险库决定。
    for event in ["approvals-updated", "vault-unlocked"] {
        let wake = status.clone();
        app.listen_any(event, move |_| {
            wake.send_if_modified(|s| s.active);
        });
    }
    app.manage(TrayState {
        status,
        toggle,
        modes,
    });
    sync(app, prefs.mode, active);
    tauri::async_runtime::spawn(animate(tray, current, receiver));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_lock_and_deadline_override_a_stale_window() {
        let mut state = Status {
            mood: Mood::Connected,
            count: 7,
            ..Status::initial(true)
        };
        let locked = state.display(false, None);
        assert_eq!((locked.mood, locked.count), (Mood::Locked, 0));
        let deadline = std::time::Instant::now() + Duration::from_secs(40);
        let waiting = state.display(false, Some((2, deadline)));
        assert_eq!((waiting.mood, waiting.count), (Mood::Approval, 2));
        let urgent = waiting.display(
            true,
            Some((1, std::time::Instant::now() + Duration::from_secs(3))),
        );
        assert_eq!((urgent.mood, urgent.count), (Mood::Urgent, 1));
        assert_eq!(urgent.display(false, None).mood, Mood::Locked);
        assert_eq!(urgent.display(true, None).mood, Mood::Idle);
        state.locked();
        assert_eq!(state.display(true, None).mood, Mood::Idle);
        assert_eq!(state.display(true, None).count, 0);
    }

    #[test]
    fn locking_and_pending_approvals_hide_native_progress_and_disconnects() {
        let mut status = Status {
            mood: Mood::Connected,
            count: 8,
            disconnected: 2,
            ..Status::initial(true)
        };
        assert_eq!(status.display(true, None).caption(), "2 台服务器连接中断");
        assert!(status.update_transfer(Some((true, Some(57)))));
        assert!(!status.update_transfer(Some((true, Some(57)))));
        assert_eq!(status.display(true, None).caption(), "正在上传 · 57%");
        let pending = Some((1, Instant::now() + Duration::from_secs(60)));
        for unlocked in [false, true] {
            let waiting = status.display(unlocked, pending);
            assert_eq!(waiting.caption(), "1 条待审批");
            assert!(waiting.transfer.is_none());
        }
        status.locked();
        assert_eq!(status.display(false, None).caption(), "保险库已锁定");
        assert!(status.display(false, None).transfer.is_none());
        assert_eq!(status.display(true, None).caption(), "正在上传 · 57%");
        status.active = false;
        assert!(!status.update_transfer(Some((false, None))));
        assert_eq!(status.display(true, pending).caption(), "鹈鹕已停用");
        assert!(status.display(true, pending).transfer.is_none());
        status.active = true;
        assert_eq!(status.display(true, None).caption(), "正在下载");
        status.mood = Mood::Download;
        assert!(status.update_transfer(None));
        assert_eq!(status.display(true, None).mood, Mood::Disconnected);
        status.disconnected = 0;
        assert_eq!(status.display(true, None).mood, Mood::Idle);
    }

    #[test]
    fn progress_updates_are_bounded_for_linux_icons() {
        let upload = |percent| Transfer::new((true, Some(percent)));
        assert!(upload(50).same_icon(upload(54), true));
        assert!(!upload(50).same_icon(upload(54), false));
        assert!(!upload(50).same_icon(upload(55), true));
        assert!(!upload(99).same_icon(upload(100), true));
        assert_eq!(upload(101).percent, Some(100));
        assert!(!upload(0).same_icon(Transfer::new((true, None)), true));
        assert!(!upload(20).same_icon(Transfer::new((false, Some(20))), true));
        assert!(serde_json::from_str::<Mood>(r#""disconnected""#).is_err());
    }

    #[test]
    fn success_has_a_native_deadline_even_when_the_webview_sleeps() {
        let mut state = Status {
            mood: Mood::Success,
            success_until: Some(Instant::now() + Duration::from_secs(5)),
            ..Status::initial(true)
        };
        assert_eq!(state.display(true, None).mood, Mood::Success);
        state.success_until = Some(Instant::now());
        assert_eq!(state.display(true, None).mood, Mood::Idle);
        assert_eq!(state.display(false, None).mood, Mood::Locked);
    }

    #[test]
    fn failed_tray_updates_back_off_without_overflow() {
        let delays = [0, 1, 2, 3, 4, 5, u32::MAX].map(|n| retry_delay(n).as_secs());
        assert_eq!(delays, [1, 2, 4, 8, 16, 30, 30]);
    }

    #[test]
    fn labels_use_only_public_status_and_numbers() {
        assert_eq!(Mood::Approval.caption(3), "3 条待审批");
        assert_eq!(Mood::Failure.caption(2), "2 条未读异常");
        assert_eq!(Mood::Locked.caption(0), "保险库已锁定");
        assert!(serde_json::from_str::<Mood>(r#""服务器名称""#).is_err());
        for mood in [
            Mood::Locked,
            Mood::Connected,
            Mood::Disconnected,
            Mood::Failure,
        ] {
            assert!(mood.delay(0).is_none());
        }
    }
}
