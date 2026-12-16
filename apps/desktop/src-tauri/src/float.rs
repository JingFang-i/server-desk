//! 鹈鹕的托盘、透明桌宠与经典悬浮窗共用一个活动窗口。
//! 主动查看面板时才聚焦，启动和切换桌面形态不会抢走用户输入。
//! macOS 的窗口操作必须在主线程执行。

pub mod panel;
pub mod layout;
#[cfg(target_os = "linux")]
mod linux;
pub mod tray;

use crate::{state::AppState, store::Store};
use std::sync::Arc;
use tauri::menu::{CheckMenuItem, ContextMenu, Menu, MenuBuilder, SubmenuBuilder};
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

pub const LABEL: &str = "activity-float";

/// 托盘由连接池和传输任务直接驱动。主窗口隐藏后不依赖 WebView 的定时器。
pub fn observe_activity(app: &AppHandle) {
    use crate::ssh::ConnStatus;
    use std::collections::HashSet;
    let mut transfers = app.state::<Arc<AppState>>().ssh.transfer_updates();
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let state = app.state::<Arc<AppState>>();
        let mut last = HashSet::<String>::new();
        let mut poll = tokio::time::interval(std::time::Duration::from_secs(3));
        poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                changed = transfers.changed() => {
                    if changed.is_err() { break; }
                    let reading = *transfers.borrow_and_update();
                    tray::set_transfer(&app, reading);
                }
                _ = poll.tick() => {
                    let interrupted: HashSet<_> = state.ssh.status().await.into_iter()
                        .filter(|row| row.status == ConnStatus::Interrupted)
                        .map(|row| row.server_id).collect();
                    if interrupted != last {
                        tray::set_disconnected(&app, interrupted.len() as u32);
                        // 事件只提示刷新，锁定时不向前端广播服务器标识。
                        let _ = app.emit_to(LABEL, "connection-health", ());
                        if !interrupted.is_subset(&last) {
                            crate::notify::connection_interrupted(&app);
                        }
                        last = interrupted;
                    }
                }
            }
        }
    });
}

/// 只有任务、历史面板才需要展开。平时直接缩小原生窗口，减少透明区域拦截的点击。
const SIZE_ORB: (f64, f64) = (216.0, 156.0);
const SIZE_DESK: (f64, f64) = (132., 112.);
const SIZE_REVIEW: (f64, f64) = (372., 298.);

/// 距屏幕右边缘的边距
const MARGIN: f64 = 18.0;
/// 初始底边距，避免悬浮窗遮挡程序坞。
const ANCHOR_BOTTOM: f64 = 96.0;

/// 持久化开关：0 = 关闭悬浮窗（启动不显示），缺省 = 开启
pub const META_ENABLED: &str = "float_window_enabled";
/// 经典窗口位置。Windows 及旧版使用 "x,y"，AppKit / GTK 使用 "logical:x,y"。
pub const META_POS: &str = "float_window_pos";
/// 显示偏好一起读写，避免两个窗口读到只更新了一半的设置。
const META_PREFERENCES: &str = "float_window_preferences";
const OPACITY_PRESETS: [u8; 5] = [100, 85, 65, 45, 25];

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FloatMode {
    Tray,
    Pet,
    Classic,
}

fn default_mode() -> FloatMode { FloatMode::Tray }

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FloatPreferences {
    #[serde(default = "default_mode")]
    mode: FloatMode,
    opacity: u8,
    always_on_top: bool,
    #[serde(default = "default_compact")]
    auto_compact: bool,
}

fn default_compact() -> bool { true }

impl Default for FloatPreferences {
    fn default() -> Self {
        Self {
            mode: default_mode(),
            opacity: 100,
            always_on_top: true,
            auto_compact: default_compact(),
        }
    }
}

impl FloatPreferences {
    fn load(store: &Store) -> Result<Self, String> {
        let Some(raw) = store.get_meta(META_PREFERENCES)? else {
            return Ok(Self::default());
        };
        match serde_json::from_str::<Self>(&raw) {
            Ok(value) if (20..=100).contains(&value.opacity) => Ok(value),
            _ => {
                eprintln!("悬浮窗显示偏好无效，已采用默认值");
                Ok(Self::default())
            }
        }
    }

    fn changed(self, opacity: Option<u8>, always_on_top: Option<bool>) -> Result<Self, String> {
        let opacity = opacity.unwrap_or(self.opacity);
        if !(20..=100).contains(&opacity) {
            return Err("悬浮窗不透明度须在 20% 到 100% 之间".into());
        }
        Ok(Self {
            opacity,
            always_on_top: always_on_top.unwrap_or(self.always_on_top),
            ..self
        })
    }

    fn save(self, store: &Store) -> Result<(), String> {
        let data = serde_json::to_string(&self).map_err(|e| e.to_string())?;
        store.set_meta(META_PREFERENCES, &data)
    }
}

#[tauri::command]
pub fn get_float_preferences(
    state: tauri::State<'_, Arc<AppState>>,
) -> Result<FloatPreferences, String> {
    FloatPreferences::load(&state.store)
}

// 设置页和菜单都在主线程合并变更，避免滑块覆盖刚修改的窗口层级。
fn apply_preferences(
    app: &AppHandle,
    opacity: Option<u8>,
    always_on_top: Option<bool>,
    auto_compact: Option<bool>,
    mode: Option<FloatMode>,
) -> Result<FloatPreferences, String> {
    let state = app.state::<Arc<AppState>>();
    let previous = FloatPreferences::load(&state.store)?;
    let mut next = previous.changed(opacity, always_on_top)?;
    next.auto_compact = auto_compact.unwrap_or(previous.auto_compact);
    next.mode = mode.unwrap_or(previous.mode);
    let active = enabled(&state.store)?;
    let switching = active && next.mode != previous.mode;
    let level = active && !switching && next.mode != FloatMode::Tray
        && !panel::float_panel_open(app.clone()) && next.always_on_top != previous.always_on_top;
    let apply = |prefs: FloatPreferences| -> Result<(), String> {
        if switching {
            panel::present(app, prefs, true, false, None)?;
        } else if level {
            let win = app.get_webview_window(LABEL).ok_or("鹈鹕窗口尚未创建")?;
            win.set_always_on_top(prefs.always_on_top).map_err(|e| format!("调整悬浮窗层级失败：{e}"))?;
            // Windows 调整窗口样式会按 Tao 的可见标记隐藏以 SW_SHOWNOACTIVATE 显示的窗口。
            #[cfg(windows)]
            show_float(&win)?;
        }
        Ok(())
    };
    if switching { panel::remember_classic(app, previous); }
    if let Err(error) = apply(next).and_then(|()| next.save(&state.store)) {
        let _ = apply(previous);
        tray::sync(app, previous.mode, active);
        return Err(error);
    }
    if mode.is_some() { tray::sync(app, next.mode, active); }
    app.emit("float-preferences", next)
        .map_err(|e| format!("同步悬浮窗显示偏好失败：{e}"))?;
    Ok(next)
}

// 原生菜单可能长时间处于展开状态。异步等候主线程，不让超时的写入稍后才生效。
async fn on_ui<T: Send + 'static>(
    app: AppHandle,
    f: impl FnOnce(&AppHandle) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let handle = app.clone();
    app.run_on_main_thread(move || { let _ = tx.send(f(&handle)); })
        .map_err(|e| format!("调度鹈鹕窗口失败：{e}"))?;
    rx.await.map_err(|_| "鹈鹕窗口操作已取消".to_string())?
}

#[tauri::command]
pub async fn set_float_preferences(
    app: AppHandle,
    opacity: Option<u8>,
    always_on_top: Option<bool>,
    auto_compact: Option<bool>,
    mode: Option<FloatMode>,
) -> Result<FloatPreferences, String> {
    on_ui(app, move |app| apply_preferences(app, opacity, always_on_top, auto_compact, mode)).await
}

/// 先创建隐藏窗口，活动订阅不依赖是否展开。
pub fn create(app: &AppHandle) -> tauri::Result<WebviewWindow> {
    let preferences = get_float_preferences(app.state()).unwrap_or_else(|e| {
        eprintln!("读取悬浮窗显示偏好失败：{e}");
        FloatPreferences::default()
    });
    app.manage(panel::PanelState::default());
    app.manage(layout::LayoutState::default());
    let initial = if panel::global_pointer() { SIZE_ORB } else { SIZE_REVIEW };
    let win = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("index.html".into()))
        .title("ServerDesk · AI 实时活动")
        .inner_size(initial.0, initial.1)
        .decorations(false)
        .transparent(true)
        // macOS 14+ 的 WebKit 默认会暂停隐藏页，托盘仍需接收审批与任务事件。
        .background_throttling(tauri::utils::config::BackgroundThrottlingPolicy::Disabled)
        .always_on_top(preferences.always_on_top)
        .skip_taskbar(true)
        // GTK 会把不可调整的窗口固定在初始尺寸。Linux 通过每种布局的上下限固定尺寸。
        .resizable(cfg!(target_os = "linux"))
        .maximizable(false)
        .minimizable(false)
        .focused(false)
        .visible(false)
        .shadow(false)
        .build()?;
    #[cfg(target_os = "linux")]
    linux::prepare(&win, &win.gtk_window()?);
    // 台前调度 / 多桌面：加入所有 Space，切舞台时不跟着被收走
    let _ = win.set_visible_on_all_workspaces(true);
    panel::observe(&win);
    Ok(win)
}

fn set_frame_size(win: &WebviewWindow, size: impl Into<tauri::Size>) -> tauri::Result<()> {
    let size = size.into();
    #[cfg(target_os = "linux")]
    let size = {
        let logical = linux::frame(win, size.to_logical::<f64>(win.scale_factor()?))?;
        let width = Some(tauri::LogicalUnit::new(logical.width).into());
        let height = Some(tauri::LogicalUnit::new(logical.height).into());
        win.set_size_constraints(tauri::WindowSizeConstraints {
            min_width: width,
            max_width: width,
            min_height: height,
            max_height: height,
        })?;
        tauri::Size::Logical(logical)
    };
    win.set_size(size)
}

/// 贴到主屏右下角。
fn place(app: &AppHandle, win: &WebviewWindow, logical_size: (f64, f64)) {
    let Ok(Some(monitor)) = app.primary_monitor() else {
        return;
    };
    let scale = monitor.scale_factor();
    let (origin, screen) = (&monitor.work_area().position, &monitor.work_area().size);
    // AppKit 的调整大小会异步执行，此处按目标尺寸计算，而非上一帧的窗口尺寸。
    let size = tauri::LogicalSize::<f64>::from(logical_size).to_physical::<u32>(scale);
    let right = origin.x + screen.width as i32 - size.width as i32;
    let bottom = origin.y + screen.height as i32 - size.height as i32;
    let x = fit_axis(right - (MARGIN * scale).round() as i32, origin.x, screen.width, size.width);
    let y = fit_axis(bottom - (ANCHOR_BOTTOM * scale).round() as i32, origin.y, screen.height, size.height);
    move_to(win, tauri::PhysicalPosition::new(x, y), scale);
}

fn move_to(win: &WebviewWindow, point: tauri::PhysicalPosition<i32>, scale: f64) {
    if !panel::global_pointer() {
        return;
    }
    // 跨不同缩放的显示器时，AppKit / GTK 要使用目标屏的逻辑坐标。
    #[cfg(not(windows))]
    let point = point.to_logical::<f64>(scale);
    #[cfg(windows)]
    let _ = scale;
    let _ = win.set_position(point);
}

/// AppKit / GTK 按各屏自身倍率返回物理坐标。不同屏幕的物理范围可能重叠，
/// 因此用全局逻辑点保存位置。Windows 的虚拟桌面以物理像素定位。
fn record_position(
    store: &Store,
    point: tauri::PhysicalPosition<i32>,
    size: tauri::PhysicalSize<u32>,
    scale: f64,
) {
    // 切换模式和停车可能紧邻发生，不能把小窗坐标当成用户拖动后的位置。
    if size.to_logical::<f64>(scale).width < SIZE_DESK.0 - 2. {
        return;
    }
    let raw = if cfg!(windows) {
        format!("{},{}", point.x, point.y)
    } else {
        let logical = point.to_logical::<f64>(scale);
        format!("logical:{},{}", logical.x, logical.y)
    };
    if store.get_meta(META_POS).ok().flatten().as_deref() != Some(raw.as_str()) {
        let _ = store.set_meta(META_POS, &raw);
    }
}

fn save_pos(app: &AppHandle, win: &WebviewWindow) {
    if !panel::global_pointer() {
        return;
    }
    let (Ok(pos), Ok(size), Ok(scale)) = (win.outer_position(), win.outer_size(), win.scale_factor()) else {
        return;
    };
    if let Some(state) = app.try_state::<Arc<AppState>>() {
        record_position(&state.store, layout::home_position(app, pos, scale), size, scale);
    }
}

fn parse_position(raw: &str) -> Option<tauri::Position> {
    if let Some(raw) = raw.strip_prefix("logical:") {
        let (x, y) = raw.split_once(',')?;
        let (x, y) = (x.trim().parse::<f64>().ok()?, y.trim().parse::<f64>().ok()?);
        return (x.is_finite() && y.is_finite()).then_some(tauri::Position::Logical(
            tauri::LogicalPosition::new(x, y),
        ));
    }
    let (x, y) = raw.split_once(',')?;
    Some(tauri::Position::Physical(tauri::PhysicalPosition::new(
        x.trim().parse().ok()?, y.trim().parse().ok()?,
    )))
}

/// 读取记住的位置；落在任何一块屏幕之外（换显示器/分辨率）就当没用过。
fn saved_pos(app: &AppHandle) -> Option<(tauri::PhysicalPosition<i32>, f64)> {
    let state = app.try_state::<std::sync::Arc<crate::state::AppState>>()?;
    let raw = state.store.get_meta(META_POS).ok().flatten()?;
    let saved = parse_position(&raw)?;
    let monitor = app.available_monitors().ok()?.into_iter().find(|m| {
        let point = saved.to_physical::<i32>(m.scale_factor());
        let origin = m.position();
        let size = m.size();
        point.x >= origin.x && point.y >= origin.y
            && point.x < origin.x + size.width as i32 && point.y < origin.y + size.height as i32
    })?;
    let area = monitor.work_area();
    let scale = monitor.scale_factor();
    let point = saved.to_physical::<i32>(scale);
    let size = tauri::LogicalSize::<f64>::from(SIZE_DESK).to_physical::<u32>(scale);
    Some((tauri::PhysicalPosition::new(
        fit_axis(point.x, area.position.x, area.size.width, size.width),
        fit_axis(point.y, area.position.y, area.size.height, size.height),
    ), scale))
}

/// 显示前定位：优先用用户拖动后的位置，没有就贴右下角。
fn position_window(app: &AppHandle, win: &WebviewWindow) {
    match saved_pos(app) {
        Some((pos, scale)) => move_to(win, pos, scale),
        None => place(app, win, SIZE_DESK),
    }
}

/// 在主线程序列化执行。AppKit / WebKit 的窗口操作只能碰主线程。
#[cfg(target_os = "linux")]
fn on_main<T: Send + 'static>(
    app: &AppHandle,
    f: impl FnOnce() -> T + Send + 'static,
) -> Result<T, String> {
    let (tx, rx) = std::sync::mpsc::channel();
    app.run_on_main_thread(move || {
        let _ = tx.send(f());
    })
    .map_err(|e| format!("调度主线程失败: {e}"))?;
    rx.recv_timeout(std::time::Duration::from_secs(3))
        .map_err(|e| format!("等待主线程超时: {e}"))
}

/// 显示悬浮窗：**不抢焦点**。
fn show_float(win: &WebviewWindow) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        use objc2::{msg_send, runtime::AnyObject};
        let raw = win.ns_window().map_err(|e| e.to_string())?;
        if raw.is_null() {
            return Err("取不到 NSWindow".into());
        }
        let ns_window = raw as *mut AnyObject;
        unsafe {
            let _: () = msg_send![ns_window, orderFrontRegardless];
        }
        Ok(())
    }
    #[cfg(target_os = "windows")]
    {
        // SW_SHOWNOACTIVATE：显示窗口但不激活，避免启动或开关悬浮窗时抢走主窗口焦点
        const SW_SHOWNOACTIVATE: i32 = 4;
        #[link(name = "user32")]
        extern "system" {
            fn ShowWindow(hwnd: *mut core::ffi::c_void, cmd_show: i32) -> i32;
        }
        let hwnd = win.hwnd().map_err(|e| e.to_string())?;
        if hwnd.0.is_null() {
            return Err("取不到 HWND".into());
        }
        unsafe {
            ShowWindow(hwnd.0, SW_SHOWNOACTIVATE);
        }
        Ok(())
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        win.show().map_err(|e| e.to_string())
    }
}

/// 隐藏悬浮窗（Windows 上与 `SW_SHOWNOACTIVATE` 配对，避免被底层可见性缓存忽略）。
fn hide_float(win: &WebviewWindow) {
    // 先同步 Tao 的可见标记，否则从系统托盘第二次打开时 show 会被跳过。
    let _ = win.hide();
    #[cfg(target_os = "windows")]
    {
        const SW_HIDE: i32 = 0;
        #[link(name = "user32")]
        extern "system" {
            fn ShowWindow(hwnd: *mut core::ffi::c_void, cmd_show: i32) -> i32;
        }
        if let Ok(hwnd) = win.hwnd() {
            if !hwnd.0.is_null() {
                unsafe {
                    ShowWindow(hwnd.0, SW_HIDE);
                }
            }
        }
    }
}

/// 缺省开启。读取失败不能当成用户已开启，否则可能擅自恢复已停用的窗口。
fn enabled(store: &Store) -> Result<bool, String> {
    Ok(store.get_meta(META_ENABLED)?.as_deref() != Some("0"))
}

/// 托盘模式默认不显示窗口，原有的显式关闭设置仍然优先。
pub fn show_on_start(app: &AppHandle) -> Result<(), String> {
    let store = &app.state::<Arc<AppState>>().store;
    let prefs = FloatPreferences::load(store)?;
    if enabled(store)? && prefs.mode != FloatMode::Tray {
        panel::present(app, prefs, true, false, None)?;
    }
    Ok(())
}

fn fit_axis(value: i32, origin: i32, span: u32, length: u32) -> i32 {
    value.clamp(origin, origin.saturating_add(span.saturating_sub(length) as i32))
}

/// 在当前显示器的工作区贴边，按实际缩放换算；恢复时留出边距，避免再次触发吸附。
#[tauri::command]
pub async fn float_parking(app: AppHandle, mode: String) -> Result<bool, String> {
    let win = app.get_webview_window(LABEL).ok_or("悬浮窗不存在")?;
    on_ui(app, move |app| {
        let store = &app.state::<Arc<AppState>>().store;
        if !enabled(store)? || FloatPreferences::load(store)?.mode != FloatMode::Classic
            || layout::speaking(app) {
            return Ok(false);
        }
        // Wayland 不提供绝对坐标，不能把假原点当成已拖到屏幕左边。
        let can_move = panel::global_pointer();
        if !can_move && mode == "auto" {
            return Ok(false);
        }
        let monitor = win.current_monitor().map_err(|e| e.to_string())?.ok_or("无法确定显示器")?;
        let area = monitor.work_area();
        let scale = monitor.scale_factor();
        let pos = win.outer_position().map_err(|e| e.to_string())?;
        // 自动展开在屏幕边缘也会产生移动事件，只有用户拖动才触发靠边停车。
        if mode == "auto" && layout::positioned_by_scene(app, pos) {
            return Ok(false);
        }
        let old = win.outer_size().map_err(|e| e.to_string())?;
        let left = pos.x - area.position.x;
        let right = area.position.x + area.size.width as i32 - pos.x - old.width as i32;
        // 前端在拖动结束 350ms 后发来 auto；立即停车或空闲缩略前也保存一次。
        // 自动贴边时保留上次稳定位置，避免下次切回经典刚展开就再次吸附。
        let at_edge = left.min(right) <= (8.0 * scale) as i32;
        if can_move && (matches!(mode.as_str(), "compact" | "park") || (mode == "auto" && !at_edge)) {
            record_position(store, layout::home_position(app, pos, scale), old, scale);
        }
        // 空闲收起保留左上角，实际缩小原生窗口，防止透明区域拦截下层点击。
        let in_place = matches!(mode.as_str(), "compact" | "expand");
        let park = match mode.as_str() {
            "auto" if !at_edge => return Ok(false),
            "auto" | "park" | "compact" => true,
            "restore" | "expand" => false,
            _ => return Err("未知的停车操作".into()),
        };
        let (w, h) = if park { (48.0, 52.0) } else { SIZE_DESK };
        let target = tauri::LogicalSize::new(w, h).to_physical::<u32>(scale);
        let inset = if park { 0 } else { (MARGIN * scale).round() as i32 };
        let x = if in_place { pos.x } else if left < right { area.position.x + inset } else {
            area.position.x + area.size.width as i32 - target.width as i32 - inset
        };
        let point = tauri::PhysicalPosition::new(
            fit_axis(x, area.position.x, area.size.width, target.width),
            fit_axis(pos.y, area.position.y, area.size.height, target.height),
        );
        set_frame_size(&win, target).map_err(|e| e.to_string())?;
        if can_move {
            if let Err(e) = win.set_position(point) {
                let _ = set_frame_size(&win, old);
                let _ = win.set_position(pos);
                return Err(e.to_string());
            }
        }
        layout::reset(app);
        Ok(park)
    }).await
}

fn context_menu(app: &AppHandle, prefs: FloatPreferences) -> tauri::Result<Menu<tauri::Wry>> {
    if prefs.mode != FloatMode::Classic {
        return MenuBuilder::new(app)
            .text("float-open-main", "打开主界面")
            .text("float-history", "调用记录")
            .separator()
            .text("float-mode-classic", "切换到经典悬浮窗")
            .text("float-dismiss", "收起面板")
            .build();
    }
    let mut levels = OPACITY_PRESETS.to_vec();
    if !levels.contains(&prefs.opacity) {
        levels.push(prefs.opacity);
        levels.sort_unstable_by(|a, b| b.cmp(a));
    }
    let mut opacity = SubmenuBuilder::new(app, "不透明度");
    for level in levels {
        let item = CheckMenuItem::with_id(
            app,
            format!("float-opacity-{level}"),
            format!("{level}%"),
            true,
            prefs.opacity == level,
            None::<&str>,
        )?;
        opacity = opacity.item(&item);
    }
    // 菜单项记录绝对目标。即使设置页在菜单弹出期间改动层级，也与用户看到的勾选一致。
    let pin = CheckMenuItem::with_id(
        app,
        if prefs.always_on_top { "float-unpin" } else { "float-pin" },
        "保持置顶",
        true,
        prefs.always_on_top,
        None::<&str>,
    )?;
    let compact = CheckMenuItem::with_id(
        app, if prefs.auto_compact { "float-compact-off" } else { "float-compact-on" },
        "空闲 30 秒后收起背景", true, prefs.auto_compact, None::<&str>,
    )?;
    MenuBuilder::new(app)
        .text("float-open-main", "打开主界面")
        .text("float-history", "调用记录")
        .text("float-park", "靠边停车")
        .separator()
        .item(&opacity.build()?)
        .item(&pin)
        .item(&compact)
        .separator()
        .text("float-mode-tray", "切换到系统托盘")
        .text("float-mode-pet", "切换到透明桌宠")
        .text("float-hide", "停用鹈鹕")
        .build()
}

/// 只在应用级分发一次，避免窗口监听器和应用监听器重复处理同一个菜单事件。
pub fn handle_menu_event(app: &AppHandle, id: &str) -> Result<(), String> {
    let action = match id {
        "float-dismiss" => return panel::dismiss(app),
        "float-mode-tray" | "float-mode-pet" | "float-mode-classic" => {
            let mode = match id {
                "float-mode-pet" => FloatMode::Pet,
                "float-mode-classic" => FloatMode::Classic,
                _ => FloatMode::Tray,
            };
            return apply_preferences(app, None, None, None, Some(mode)).map(|_| ());
        }
        "float-open-main" => "open-main",
        "float-history" => "history",
        "float-park" => "park",
        "float-hide" => "hide",
        "float-compact-on" | "float-compact-off" => {
            return apply_preferences(app, None, None, Some(id == "float-compact-on"), None).map(|_| ());
        }
        "float-pin" | "float-unpin" => {
            return apply_preferences(app, None, Some(id == "float-pin"), None, None).map(|_| ());
        }
        _ => {
            if let Some(level) = id.strip_prefix("float-opacity-") {
                let value = level.parse::<u8>().map_err(|_| "无效的悬浮窗不透明度")?;
                apply_preferences(app, Some(value), None, None, None)?;
            }
            return Ok(());
        }
    };
    app.emit_to(LABEL, "float-menu", action).map_err(|e| e.to_string())
}

/// 右键菜单每次打开时读取最新显示偏好。
#[tauri::command]
pub fn float_context_menu(app: AppHandle) -> Result<(), String> {
    let prefs = get_float_preferences(app.state())?;
    let menu = context_menu(&app, prefs).map_err(|e| format!("构建菜单失败：{e}"))?;
    let win = app
        .get_window(LABEL)
        .ok_or_else(|| "悬浮窗不存在".to_string())?;
    // popup 在 macOS 上是模态的（阻塞到用户选择/关闭），menu 在这期间一直存活
    menu.popup(win).map_err(|e| format!("弹出菜单失败：{e}"))
}

/// 读取悬浮窗开关状态（设置页用）。
#[tauri::command]
pub fn get_float_enabled(
    state: tauri::State<'_, std::sync::Arc<crate::state::AppState>>,
) -> Result<bool, String> {
    enabled(&state.store)
}

/// 开关悬浮窗并持久化（设置页开关 / 托盘菜单共用）：关掉后下次启动不再自动出现。
pub fn set_enabled(app: &AppHandle, active: bool) -> Result<(), String> {
    let store = &app.state::<Arc<AppState>>().store;
    let prefs = FloatPreferences::load(store)?;
    let previous = enabled(store)?;
    if previous == active { return Ok(()); }
    if previous { panel::remember_classic(app, prefs); }
    let change = panel::present(app, prefs, active, false, None)
        .and_then(|_| store.set_meta(META_ENABLED, if active { "1" } else { "0" }));
    if let Err(error) = change {
        let _ = panel::present(app, prefs, previous, false, None);
        return Err(error);
    }
    tray::sync(app, prefs.mode, active);
    app.emit("float-enabled", active).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn set_float_enabled(app: AppHandle, enabled: bool) -> Result<(), String> {
    on_ui(app, move |app| set_enabled(app, enabled)).await
}

/// 唤起主窗口（悬浮窗或托盘「打开主界面」），可指定落地页。
#[tauri::command]
pub fn show_main_window(app: AppHandle, page: Option<String>) -> Result<(), String> {
    let main = app
        .get_webview_window("main")
        .ok_or_else(|| "主窗口不存在".to_string())?;
    // 直接从鹈鹕跳到审批或任务时，系统可能并未把键盘焦点交给面板。
    // 主动收起详情，避免等不到失焦事件。经典悬浮窗不受影响。
    if app.try_state::<panel::PanelState>().is_some() && panel::float_panel_open(app.clone()) {
        let handle = app.clone();
        let _ = app.run_on_main_thread(move || { let _ = panel::dismiss(&handle); });
    }
    #[cfg(target_os = "linux")]
    {
        use gtk::prelude::GtkWindowExt;

        let window = main.clone();
        on_main(&app, move || {
            // GTK 的显示和取消最小化是异步的，连续调用 set_focus 可能错过。
            window.gtk_window().map_err(|e| e.to_string())?.present();
            Ok::<_, String>(())
        })??;
    }
    #[cfg(not(target_os = "linux"))]
    {
        // macOS 必须先还原最小化的窗口，再显示和聚焦。
        main.unminimize().map_err(|e| e.to_string())?;
        main.show().map_err(|e| e.to_string())?;
        main.set_focus().map_err(|e| e.to_string())?;
    }
    if let Some(page) = page.filter(|p| !p.is_empty()) {
        app.emit_to(main.label(), "navigate", page)
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classic_position_survives_parking_and_mixed_scaling() {
        let store = Store::open(std::path::Path::new(":memory:")).unwrap();
        let full = tauri::PhysicalPosition::new(1700, 500);
        record_position(&store, full, tauri::PhysicalSize::new(216, 156), 1.);
        record_position(&store, tauri::PhysicalPosition::new(0, 120), tauri::PhysicalSize::new(96, 104), 2.);
        let raw = store.get_meta(META_POS).unwrap().unwrap();
        let saved = parse_position(&raw).unwrap();
        assert_eq!(saved.to_physical::<i32>(1.), full);
        // 主屏逻辑宽度 1440、倍率 2。外屏的横坐标 1700 不能被主屏误认成 850。
        let expected_x = if cfg!(windows) { 1700 } else { 3400 };
        assert_eq!(saved.to_physical::<i32>(2.).x, expected_x);
    }

    #[test]
    fn legacy_position_remains_physical() {
        let saved = parse_position("-840, 500").unwrap();
        assert_eq!(saved.to_physical::<i32>(2.), tauri::PhysicalPosition::new(-840, 500));
        assert!(parse_position("logical:NaN,0").is_none());
        assert!(parse_position("bad").is_none());
    }

    #[test]
    fn preferences_preserve_partial_changes_across_loads() {
        let store = Store::open(std::path::Path::new(":memory:")).unwrap();
        let initial = FloatPreferences::load(&store).unwrap();
        assert_eq!(
            serde_json::to_value(initial).unwrap(),
            serde_json::json!({"mode":"tray","opacity": 100, "alwaysOnTop": true, "autoCompact": true})
        );
        store.set_meta(META_PREFERENCES, r#"{"opacity":65,"alwaysOnTop":false}"#).unwrap();
        let legacy = FloatPreferences::load(&store).unwrap();
        assert_eq!(legacy.opacity, 65);
        assert_eq!(legacy.mode, FloatMode::Tray);
        for mode in [FloatMode::Pet, FloatMode::Classic, FloatMode::Tray] {
            let chosen = FloatPreferences { mode, ..legacy };
            chosen.save(&store).unwrap();
            assert_eq!(FloatPreferences::load(&store).unwrap(), chosen);
            assert_eq!(chosen.changed(Some(30), None).unwrap().mode, mode);
        }
        assert!(legacy.auto_compact && !legacy.always_on_top);
        initial.changed(None, Some(false)).unwrap().save(&store).unwrap();
        let previous = FloatPreferences::load(&store).unwrap();
        previous.changed(Some(38), None).unwrap().save(&store).unwrap();
        let updated = FloatPreferences::load(&store).unwrap();
        assert_eq!(updated.opacity, 38);
        assert!(!updated.always_on_top);
        assert_eq!(updated.changed(None, Some(true)).unwrap().opacity, 38);
    }

    #[test]
    fn opacity_cannot_hide_the_controls() {
        let initial = FloatPreferences::default();
        for value in [0, 19, 101, 255] {
            assert!(initial.changed(Some(value), None).is_err());
        }
        for value in [20, 100] {
            assert_eq!(initial.changed(Some(value), None).unwrap().opacity, value);
        }
        let store = Store::open(std::path::Path::new(":memory:")).unwrap();
        store.set_meta(META_PREFERENCES, r#"{"opacity":0,"alwaysOnTop":false}"#).unwrap();
        assert_eq!(FloatPreferences::load(&store).unwrap(), initial);
    }
}
