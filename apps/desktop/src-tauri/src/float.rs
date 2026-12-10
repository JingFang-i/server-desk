//! AI 实时活动悬浮窗。
//!
//! 与主窗口**同生共死**的对等窗口：启动时一起出现，主窗口最小化 / 关闭都不影响它；
//! 真正退出只有一条路径——菜单栏托盘图标的「退出」。
//!
//! 骑行与历史共用完整窗口。停到工作区边缘后缩成可点击的车位。
//!
//! macOS 细节：窗口操作必须回主线程（否则 WebKit 判定
//! `crashDueToApplicationCallingMainThreadOnlyWebKitAPIFromBackgroundThread` 直接 SIGKILL）；
//! 显示用 `orderFrontRegardless`，不用 `show()`（后者会激活应用并抢键盘焦点）。

use tauri::menu::{ContextMenu, MenuBuilder};
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

pub const LABEL: &str = "activity-float";

/// 悬浮窗尺寸（无边框；鹈鹕插画与路面文字全部由前端画）
const SIZE_ORB: (f64, f64) = (168.0, 118.0);

/// 距屏幕右边缘的边距
const MARGIN: f64 = 18.0;
/// 收起态底边距：鹈鹕抬到 Dock 上方，同时给下方展开的小窗留出空间。
/// 展开时**顶边不动、窗口向下长**，所以两种形态共用这个顶边锚点。
const ANCHOR_BOTTOM: f64 = 96.0;
/// 启动后多久亮出悬浮窗：等主窗口先出来，避免和首帧、主密码输入抢时序
const SHOW_DELAY_MS: u64 = 900;

/// 持久化开关：0 = 关闭悬浮窗（启动不显示），缺省 = 开启
pub const META_ENABLED: &str = "float_window_enabled";
/// 用户拖动后的窗口位置（物理坐标 "x,y"）；没有记录时贴右下角
pub const META_POS: &str = "float_window_pos";

/// 创建悬浮窗（初始隐藏，[`show_on_start`] 随后亮出）。
pub fn create(app: &AppHandle) -> tauri::Result<WebviewWindow> {
    let win = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("index.html".into()))
        .title("ServerDesk · AI 实时活动")
        .inner_size(SIZE_ORB.0, SIZE_ORB.1)
        .decorations(false)
        .transparent(true)
        .always_on_top(true)
        .skip_taskbar(true)
        .resizable(false)
        .maximizable(false)
        .minimizable(false)
        .focused(false)
        .visible(false)
        .shadow(false)
        .build()?;
    // 台前调度 / 多桌面：加入所有 Space，切舞台时不跟着被收走
    let _ = win.set_visible_on_all_workspaces(true);
    place(app, &win);

    // 右键菜单的选项回到前端处理（前端掌握形态与持久化状态）
    let handle = app.clone();
    win.on_menu_event(move |_window, event| {
        let action = match event.id().as_ref() {
            "float-open-main" => "open-main",
            "float-history" => "history",
            "float-park" => "park",
            "float-hide" => "hide",
            _ => return,
        };
        let _ = handle.emit("float-menu", action);
    });
    Ok(win)
}

/// 贴到主屏右下角。
fn place(app: &AppHandle, win: &WebviewWindow) {
    let Ok(Some(monitor)) = app.primary_monitor() else {
        return;
    };
    let scale = monitor.scale_factor();
    #[cfg(windows)]
    let (origin, screen) = (&monitor.work_area().position, &monitor.work_area().size);
    #[cfg(not(windows))]
    let (origin, screen) = (monitor.position(), monitor.size());
    let size = win.outer_size().unwrap_or_else(|_| {
        tauri::LogicalSize::new(SIZE_ORB.0, SIZE_ORB.1).to_physical(scale)
    });
    let right = origin.x + screen.width as i32 - size.width as i32;
    let bottom = origin.y + screen.height as i32 - size.height as i32;
    let x = fit_axis(right - (MARGIN * scale).round() as i32, origin.x, screen.width, size.width);
    let y = fit_axis(bottom - (ANCHOR_BOTTOM * scale).round() as i32, origin.y, screen.height, size.height);
    let _ = win.set_position(tauri::PhysicalPosition::new(x, y));
}

/// 记住用户拖动后的位置（物理坐标，换缩放不用换算）。
fn save_pos(app: &AppHandle, win: &WebviewWindow) {
    let Ok(pos) = win.outer_position() else {
        return;
    };
    if let Some(state) = app.try_state::<std::sync::Arc<crate::state::AppState>>() {
        let _ = state
            .store
            .set_meta(META_POS, &format!("{},{}", pos.x, pos.y));
    }
}

/// 读取记住的位置；落在任何一块屏幕之外（换显示器/分辨率）就当没用过。
fn saved_pos(app: &AppHandle) -> Option<tauri::PhysicalPosition<i32>> {
    let state = app.try_state::<std::sync::Arc<crate::state::AppState>>()?;
    let raw = state.store.get_meta(META_POS).ok().flatten()?;
    let (x, y) = raw.split_once(',')?;
    let (x, y) = (x.trim().parse::<i32>().ok()?, y.trim().parse::<i32>().ok()?);
    let point = tauri::PhysicalPosition::new(x, y);
    // 至少要落在某块屏幕里，否则会把窗口放到看不见的地方
    let monitor = app.available_monitors().ok()?.into_iter().find(|m| {
        let origin = m.position();
        let size = m.size();
        point.x >= origin.x && point.y >= origin.y
            && point.x < origin.x + size.width as i32 && point.y < origin.y + size.height as i32
    })?;
    let area = monitor.work_area();
    let size = app.get_webview_window(LABEL)?.outer_size().ok()?;
    Some(tauri::PhysicalPosition::new(
        fit_axis(x, area.position.x, area.size.width, size.width),
        fit_axis(y, area.position.y, area.size.height, size.height),
    ))
}

/// 显示前定位：优先用用户拖动后的位置，没有就贴右下角。
fn position_window(app: &AppHandle, win: &WebviewWindow) {
    match saved_pos(app) {
        Some(pos) => {
            let _ = win.set_position(pos);
        }
        None => place(app, win),
    }
}

/// 在主线程序列化执行。AppKit / WebKit 的窗口操作只能碰主线程。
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
                return;
            }
        }
    }
    let _ = win.hide();
}

/// 读取持久化开关（缺省开启）。
pub fn enabled(store: &crate::store::Store) -> bool {
    store
        .get_meta(META_ENABLED)
        .ok()
        .flatten()
        .map(|v| v != "0")
        .unwrap_or(true)
}

/// 启动后亮出悬浮窗（主窗口与它同时启动，各自独立显示）。
pub fn show_on_start(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(SHOW_DELAY_MS)).await;
        let app_for_main = app.clone();
        let result = on_main(&app, move || {
            let Some(float) = app_for_main.get_webview_window(LABEL) else {
                return Err("悬浮窗不存在".to_string());
            };
            // 启动时优先回到用户拖动后的位置
            position_window(&app_for_main, &float);
            show_float(&float)
        })
        .unwrap_or_else(|e| Err(e));
        if let Err(e) = &result {
            eprintln!("悬浮窗显示失败: {e}");
        }
        // 显示结果落审计：打包版看不到 stderr，「悬浮窗没出现」时这是唯一可查的证据
        if let Some(state) = app.try_state::<std::sync::Arc<crate::state::AppState>>() {
            let (detail, outcome) = match &result {
                Ok(()) => ("AI 实时活动悬浮窗已显示".to_string(), "ok"),
                Err(e) => (format!("AI 实时活动悬浮窗显示失败：{e}"), "failed"),
            };
            crate::ops::audit(&state, "user", None, "float_window", &detail, outcome);
        }
    });
}

fn fit_axis(value: i32, origin: i32, span: u32, length: u32) -> i32 {
    value.clamp(origin, origin.saturating_add(span.saturating_sub(length) as i32))
}

/// 在当前显示器的工作区贴边，按实际缩放换算；恢复时留出边距，避免再次触发吸附。
#[tauri::command]
pub async fn float_parking(app: AppHandle, mode: String) -> Result<bool, String> {
    let win = app.get_webview_window(LABEL).ok_or("悬浮窗不存在")?;
    on_main(&app, move || -> Result<bool, String> {
        let monitor = win.current_monitor().map_err(|e| e.to_string())?.ok_or("无法确定显示器")?;
        let area = monitor.work_area();
        let scale = monitor.scale_factor();
        let pos = win.outer_position().map_err(|e| e.to_string())?;
        let old = win.outer_size().map_err(|e| e.to_string())?;
        let left = pos.x - area.position.x;
        let right = area.position.x + area.size.width as i32 - pos.x - old.width as i32;
        let park = match mode.as_str() {
            "auto" if left.min(right) > (8.0 * scale) as i32 => return Ok(false),
            "auto" | "park" => true,
            "restore" => false,
            _ => return Err("未知的停车操作".into()),
        };
        let (w, h) = if park { (48.0, 52.0) } else { SIZE_ORB };
        let target = tauri::LogicalSize::new(w, h).to_physical::<u32>(scale);
        let inset = if park { 0 } else { (MARGIN * scale).round() as i32 };
        let x = if left < right { area.position.x + inset } else {
            area.position.x + area.size.width as i32 - target.width as i32 - inset
        };
        let point = tauri::PhysicalPosition::new(
            fit_axis(x, area.position.x, area.size.width, target.width),
            fit_axis(pos.y, area.position.y, area.size.height, target.height),
        );
        win.set_size(target).map_err(|e| e.to_string())?;
        if let Err(e) = win.set_position(point) {
            let _ = win.set_size(old);
            let _ = win.set_position(pos);
            return Err(e.to_string());
        }
        Ok(park)
    })?
}

/// 右键菜单：在悬浮窗上弹出原生菜单（选项通过 `float-menu` 事件回到前端）。
#[tauri::command]
pub fn float_context_menu(app: AppHandle) -> Result<(), String> {
    let menu = MenuBuilder::new(&app)
        .text("float-open-main", "打开主界面")
        .text("float-history", "调用记录")
        .text("float-park", "靠边停车")
        .separator()
        .text("float-hide", "隐藏")
        .build()
        .map_err(|e| format!("构建菜单失败：{e}"))?;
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
) -> bool {
    enabled(&state.store)
}

/// 开关悬浮窗并持久化（设置页开关 / 托盘菜单共用）：关掉后下次启动不再自动出现。
pub fn set_enabled(app: &AppHandle, enabled: bool) -> Result<(), String> {
    let state = app
        .try_state::<std::sync::Arc<crate::state::AppState>>()
        .ok_or_else(|| "应用状态未就绪".to_string())?;
    state
        .store
        .set_meta(META_ENABLED, if enabled { "1" } else { "0" })?;
    if enabled {
        let app_for_main = app.clone();
        on_main(app, move || {
            let float = app_for_main
                .get_webview_window(LABEL)
                .ok_or_else(|| "悬浮窗尚未创建".to_string())?;
            position_window(&app_for_main, &float);
            show_float(&float)
        })??
    } else {
        if let Some(float) = app.get_webview_window(LABEL) {
            save_pos(app, &float); // 隐藏前记住拖动后的位置
            hide_float(&float);
        }
    }
    // 广播开关状态：主界面侧栏按钮与设置页开关据此同步
    // （隐藏动作可能发生在悬浮窗自己身上，主窗口不会自然知道）
    let _ = app.emit("float-enabled", enabled);
    Ok(())
}

#[tauri::command]
pub fn set_float_enabled(
    app: AppHandle,
    state: tauri::State<'_, std::sync::Arc<crate::state::AppState>>,
    enabled: bool,
) -> Result<(), String> {
    let _ = &state; // AppState 在 set_enabled 内部取用
    set_enabled(&app, enabled)
}

/// 显示悬浮窗（托盘菜单 / 设置页）。
#[tauri::command]
pub fn show_float_window(app: AppHandle) -> Result<(), String> {
    let app_for_main = app.clone();
    on_main(&app, move || {
        let float = app_for_main
            .get_webview_window(LABEL)
            .ok_or_else(|| "悬浮窗尚未创建（检查启动时的审计记录 float_window）".to_string())?;
        position_window(&app_for_main, &float);
        show_float(&float)
    })?
}

/// 隐藏悬浮窗。
#[tauri::command]
pub fn hide_float_window(app: AppHandle) {
    if let Some(float) = app.get_webview_window(LABEL) {
        save_pos(&app, &float); // 记住拖动后的位置
        hide_float(&float);
    }
}

/// 唤起主窗口（悬浮窗或托盘「打开主界面」），可指定落地页。
#[tauri::command]
pub fn show_main_window(app: AppHandle, page: Option<String>) -> Result<(), String> {
    let main = app
        .get_webview_window("main")
        .ok_or_else(|| "主窗口不存在".to_string())?;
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
