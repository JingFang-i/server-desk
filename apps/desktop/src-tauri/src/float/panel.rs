//! 复用同一个鹈鹕窗口。托盘面板是临时状态，不能覆盖桌面位置或持久设置。
use super::{
    enabled, fit_axis, hide_float, place, position_window, save_pos, show_float, AppState,
    FloatMode, FloatPreferences, LABEL, SIZE_ORB,
};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tauri::{
    AppHandle, Emitter, LogicalSize, Manager, PhysicalPosition, PhysicalRect, PhysicalSize,
    WebviewWindow, WindowEvent,
};

const PET_SIZE: (f64, f64) = (56., 48.);

#[derive(Default)]
pub struct PanelState {
    open: AtomicBool,
    pet_near: AtomicBool,
    // 过期的失焦回调和桌宠避让循环不能改变新模式。
    revision: AtomicUsize,
}

pub fn observe(win: &WebviewWindow) {
    let app = win.app_handle().clone();
    win.on_window_event(move |event| {
        let state = app.state::<PanelState>();
        match event {
            WindowEvent::CloseRequested { api, .. } => {
                api.prevent_close();
                if state.open.load(Ordering::Relaxed) {
                    let _ = dismiss(&app);
                } else {
                    let _ = super::set_enabled(&app, false);
                }
            }
            WindowEvent::Focused(false) if state.open.load(Ordering::Relaxed) => {
                // 允许同一次鼠标点击先交给托盘处理，避免失焦收起后又立即打开。
                let version = state.revision.load(Ordering::Relaxed);
                let handle = app.clone();
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(160)).await;
                    let ui = handle.clone();
                    let _ = handle.run_on_main_thread(move || {
                        if ui.state::<PanelState>().revision.load(Ordering::Relaxed) == version
                            && ui
                                .get_webview_window(LABEL)
                                .is_some_and(|w| !w.is_focused().unwrap_or(true))
                        {
                            let _ = dismiss(&ui);
                        }
                    });
                });
            }
            _ => {}
        }
    });
}

#[tauri::command]
pub fn float_panel_open(app: AppHandle) -> bool {
    app.state::<PanelState>().open.load(Ordering::Relaxed)
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PelicanApproval {
    id: String,
    server_name: String,
    command: String,
    expires_at: String,
}

impl From<crate::approvals::PendingApproval> for PelicanApproval {
    fn from(pending: crate::approvals::PendingApproval) -> Self {
        let item = pending.notification_summary();
        Self {
            id: item.id,
            server_name: item.server_name,
            command: item.command,
            expires_at: item.expires_at,
        }
    }
}

/// 仅在用户查看时提供与通知相同的脱敏摘要。后台计数仍走 approvals_pending。
#[tauri::command]
pub fn pelican_approvals(window: WebviewWindow) -> Result<Vec<PelicanApproval>, String> {
    let state = window.state::<Arc<AppState>>();
    let visible = || {
        window.label() == LABEL
            && window.is_visible().unwrap_or(false)
            && window.is_focused().unwrap_or(false)
            && state.vault.is_unlocked()
    };
    if !visible()
        || !enabled(&state.store)?
        || !(window.state::<PanelState>().open.load(Ordering::Relaxed)
            || FloatPreferences::load(&state.store)?.mode == FloatMode::Classic)
    {
        return Err("请在解锁后打开鹈鹕面板".into());
    }
    let items = state
        .approvals
        .pending()
        .into_iter()
        .map(Into::into)
        .collect();
    if !visible() {
        return Err("审批摘要已收起".into());
    }
    Ok(items)
}

/// 首次靠近可能发生在前端挂载之前。订阅后读快照即可补齐这次变化。
#[tauri::command]
pub fn float_pet_near(app: AppHandle) -> bool {
    app.state::<PanelState>().pet_near.load(Ordering::Relaxed)
}

// Windows 可能将任务栏放在任意一边。使用图标所在显示器的物理工作区，在屏幕内选择一侧。
fn anchor(
    area: PhysicalRect<i32, u32>,
    anchor: PhysicalPosition<i32>,
    size: PhysicalSize<u32>,
    gap: i32,
) -> PhysicalPosition<i32> {
    let x = anchor.x - size.width as i32 / 2;
    let y = if anchor.y < area.position.y + area.size.height as i32 / 2 {
        anchor.y.max(area.position.y) + gap
    } else {
        anchor.y.min(area.position.y + area.size.height as i32) - size.height as i32 - gap
    };
    PhysicalPosition::new(
        fit_axis(x, area.position.x, area.size.width, size.width),
        fit_axis(y, area.position.y, area.size.height, size.height),
    )
}

fn global_pointer() -> bool {
    #[cfg(target_os = "linux")]
    {
        use gtk::prelude::*;
        // Wayland 没有跨应用的绝对坐标，Tao 此时会返回假原点。
        return gtk::gdk::Display::default().is_some_and(|d| !d.type_().name().contains("Wayland"));
    }
    #[cfg(not(target_os = "linux"))]
    true
}

fn position_panel(app: &AppHandle, win: &WebviewWindow, click: Option<PhysicalPosition<f64>>) {
    if !global_pointer() {
        return;
    }
    #[cfg(windows)]
    let point = click.or_else(|| app.cursor_position().ok());
    // AppKit / GTK 查询屏幕使用逻辑坐标。鼠标位置按主屏缩放返回，托盘事件却按所在屏缩放。
    #[cfg(not(windows))]
    let point = {
        let _ = click;
        let primary = app
            .primary_monitor()
            .ok()
            .flatten()
            .map_or(1., |m| m.scale_factor());
        app.cursor_position()
            .ok()
            .map(|p| p.to_logical::<f64>(primary))
    };
    let Some(point) = point else {
        return place(app, win, SIZE_ORB);
    };
    let Some(monitor) = app.monitor_from_point(point.x, point.y).ok().flatten() else {
        return place(app, win, SIZE_ORB);
    };
    let scale = monitor.scale_factor();
    #[cfg(not(windows))]
    let point = point.to_physical::<f64>(scale);
    let pos = anchor(
        *monitor.work_area(),
        point.cast(),
        LogicalSize::<f64>::from(SIZE_ORB).to_physical(scale),
        (7. * scale).round() as i32,
    );
    super::move_to(win, pos, scale);
}

fn nearby(dx: f64, dy: f64, near: bool) -> bool {
    let radius: f64 = if near { 110. } else { 84. };
    dx * dx + dy * dy <= radius * radius
}

fn pet_distance(win: &WebviewWindow) -> Option<(f64, f64)> {
    let mouse = win.cursor_position().ok()?;
    let scale = win.scale_factor().ok()?;
    let pos = win.outer_position().ok()?.to_logical::<f64>(scale);
    #[cfg(windows)]
    let mouse = mouse.to_logical::<f64>(scale);
    #[cfg(not(windows))]
    let mouse = mouse.to_logical::<f64>(win.primary_monitor().ok()??.scale_factor());
    Some((
        mouse.x - pos.x - PET_SIZE.0 / 2.,
        mouse.y - pos.y - PET_SIZE.1 / 2.,
    ))
}

fn watch_pet(win: &WebviewWindow, version: usize) {
    if !global_pointer() {
        return;
    }
    let app = win.app_handle().clone();
    tauri::async_runtime::spawn(async move {
        let mut delay = Duration::from_millis(90);
        loop {
            tokio::time::sleep(delay).await;
            // 读坐标和发布都与切换模式串行，避免旧循环在切回桌宠时误发淡出。
            let sample = super::on_ui(app.clone(), move |app| {
                let state = app.state::<PanelState>();
                if state.revision.load(Ordering::Relaxed) != version {
                    return Ok(None);
                }
                let Some(win) = app.get_webview_window(LABEL) else {
                    return Ok(None);
                };
                let near = state.pet_near.load(Ordering::Relaxed);
                let distance = pet_distance(&win);
                // 拔插显示器等操作会短暂读不到坐标，先恢复可见，再降低重试频率。
                let next = distance.is_some_and(|(x, y)| nearby(x, y, near));
                if near != next && win.emit_to(LABEL, "float-pet-near", next).is_ok() {
                    state.pet_near.store(next, Ordering::Relaxed);
                }
                Ok(Some(distance.is_some()))
            })
            .await;
            delay = match sample {
                Ok(Some(true)) => Duration::from_millis(90),
                Ok(Some(false)) => Duration::from_secs(1),
                _ => return,
            };
        }
    });
}

/// 必须由主线程调用。每次改变形态先隐藏，再调整穿透与层级，避免产生不可见的点击区域。
pub fn present(
    app: &AppHandle,
    prefs: FloatPreferences,
    active: bool,
    open: bool,
    point: Option<PhysicalPosition<f64>>,
) -> Result<(), String> {
    let win = app.get_webview_window(LABEL).ok_or("鹈鹕窗口尚未创建")?;
    let state = app.state::<PanelState>();
    let version = state.revision.fetch_add(1, Ordering::Relaxed) + 1;
    let open = active && open && prefs.mode != FloatMode::Classic;
    let pet = active && !open && prefs.mode == FloatMode::Pet;
    state.open.store(false, Ordering::Relaxed);
    state.pet_near.store(false, Ordering::Relaxed);
    hide_float(&win);
    let _ = win.emit_to(LABEL, "float-pet-near", false);
    win.emit_to(LABEL, "float-panel", open)
        .map_err(|e| e.to_string())?;
    if !active || (!open && prefs.mode == FloatMode::Tray) {
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    {
        use gtk::prelude::*;
        // 首次显示前 GdkWindow 可能尚未创建。直接让 GTK 保存空输入区域，显示后也生效。
        let gtk_win = win.gtk_window().map_err(|e| e.to_string())?;
        let empty = pet.then(gtk::cairo::Region::create);
        gtk_win.input_shape_combine_region(empty.as_ref());
        gtk_win.set_accept_focus(!pet);
        gtk_win.set_focus_on_map(open);
    }
    #[cfg(not(target_os = "linux"))]
    win.set_ignore_cursor_events(pet)
        .map_err(|e| format!("调整鼠标穿透失败：{e}"))?;
    win.set_always_on_top(open || prefs.always_on_top)
        .map_err(|e| format!("调整置顶失败：{e}"))?;
    win.set_size(LogicalSize::<f64>::from(if pet {
        PET_SIZE
    } else {
        SIZE_ORB
    }))
    .map_err(|e| format!("调整鹈鹕窗口尺寸失败：{e}"))?;
    if open {
        position_panel(app, &win, point);
        win.show()
            .and_then(|_| win.set_focus())
            .map_err(|e| e.to_string())?;
        state.open.store(true, Ordering::Relaxed);
    } else {
        if pet {
            place(app, &win, PET_SIZE);
        } else {
            position_window(app, &win);
        }
        show_float(&win)?;
        if pet {
            watch_pet(&win, version);
        }
    }
    Ok(())
}

pub fn remember_classic(app: &AppHandle, prefs: FloatPreferences) {
    if prefs.mode != FloatMode::Classic {
        return;
    }
    if let Some(win) = app.get_webview_window(LABEL) {
        save_pos(app, &win);
    }
}

pub fn dismiss(app: &AppHandle) -> Result<(), String> {
    if !app.state::<PanelState>().open.load(Ordering::Relaxed) {
        return Ok(());
    }
    let store = &app.state::<Arc<AppState>>().store;
    present(
        app,
        FloatPreferences::load(store)?,
        enabled(store)?,
        false,
        None,
    )
}

pub fn toggle(app: &AppHandle, point: Option<PhysicalPosition<f64>>) -> Result<(), String> {
    let store = &app.state::<Arc<AppState>>().store;
    if !enabled(store)? {
        return super::show_main_window(app.clone(), None);
    }
    if app.state::<PanelState>().open.load(Ordering::Relaxed) {
        return dismiss(app);
    }
    let prefs = FloatPreferences::load(store)?;
    if prefs.mode == FloatMode::Classic {
        let win = app.get_webview_window(LABEL).ok_or("鹈鹕窗口尚未创建")?;
        win.emit_to(LABEL, "float-menu", "restore")
            .map_err(|e| e.to_string())?;
        return win
            .show()
            .and_then(|_| win.set_focus())
            .map_err(|e| e.to_string());
    }
    if let Err(error) = present(app, prefs, true, true, point) {
        let _ = present(app, prefs, true, false, None);
        return Err(error);
    }
    Ok(())
}

#[tauri::command]
pub async fn toggle_float_panel(app: AppHandle) -> Result<(), String> {
    super::on_ui(app, |app| toggle(app, None)).await
}

#[tauri::command]
pub async fn dismiss_float_panel(app: AppHandle) -> Result<(), String> {
    super::on_ui(app, dismiss).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approval_card_exposes_only_a_bounded_notification_summary() {
        let queue = crate::approvals::Approvals::default();
        let (tx, _rx) = tokio::sync::oneshot::channel();
        let pending = queue.create_with_preview(
            "internal",
            "测试",
            &"已脱敏示例\n".repeat(100),
            None,
            tx,
            crate::approvals::ApprovalPreview {
                targets: vec!["仅在主界面显示".into()],
                changes: Some("不可见".into()),
                ..Default::default()
            },
        );
        let item = serde_json::to_value(PelicanApproval::from(pending)).unwrap();
        assert_eq!(item.as_object().unwrap().len(), 4);
        let command = item["command"].as_str().unwrap();
        assert_eq!(command.chars().count(), crate::text::SUMMARY_MAX);
        assert!(!command.contains('\n'));
        assert!(item.get("preview").is_none() && item.get("serverId").is_none());
    }

    #[test]
    fn panel_respects_work_area_and_negative_origins() {
        let area = PhysicalRect {
            position: PhysicalPosition::new(-1920, 48),
            size: PhysicalSize::new(1920, 1000),
        };
        let card = PhysicalSize::new(432, 312);
        assert_eq!(
            anchor(area, PhysicalPosition::new(-20, 28), card, 14),
            PhysicalPosition::new(-432, 62)
        );
        assert_eq!(
            anchor(area, PhysicalPosition::new(-1920, 1070), card, 14),
            PhysicalPosition::new(-1920, 722)
        );
    }

    #[test]
    fn pet_has_a_dead_band_to_avoid_flicker() {
        assert!(nearby(50., 50., false));
        assert!(!nearby(90., 0., false));
        assert!(nearby(90., 0., true));
        assert!(!nearby(111., 0., true));
    }
}
