//! 桌宠按场景临时改变原生窗口大小。扩展出的画布不写入用户的停靠位置。
use super::{
    enabled, fit_axis, on_ui, panel, AppState, FloatMode, FloatPreferences, LABEL, SIZE_DESK,
    SIZE_ORB,
};
use std::sync::{Arc, Mutex};
use tauri::{
    AppHandle, LogicalSize, Manager, PhysicalPosition, PhysicalRect, PhysicalSize, WebviewWindow,
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Layout {
    #[default]
    Home,
    Scene,
    Notice,
    Review,
}

impl Layout {
    fn speaking(self) -> bool {
        matches!(self, Self::Notice | Self::Review)
    }
    fn size(self, pet: bool, panel: bool) -> (f64, f64) {
        match self {
            Self::Notice => (212., 92.),
            Self::Review => super::SIZE_REVIEW,
            Self::Scene if pet => (140., 78.),
            Self::Scene => SIZE_ORB,
            Self::Home if panel => SIZE_ORB,
            Self::Home if pet => panel::PET_SIZE,
            Self::Home => SIZE_DESK,
        }
    }
}

#[derive(Clone, Copy)]
struct Expansion {
    kind: Layout,
    home: PhysicalPosition<i32>,
    placed: PhysicalPosition<i32>,
    scale: f64,
}

impl Expansion {
    fn restore(self, pos: PhysicalPosition<i32>, scale: f64) -> PhysicalPosition<i32> {
        // 拖到另一块屏幕后，鹈鹕与画布原点的距离应按目标屏幕的倍率换算。
        let offset = |home: i32, placed: i32| {
            (f64::from(home.saturating_sub(placed)) * scale / self.scale).round() as i32
        };
        PhysicalPosition::new(
            pos.x.saturating_add(offset(self.home.x, self.placed.x)),
            pos.y.saturating_add(offset(self.home.y, self.placed.y)),
        )
    }
}

#[derive(Default)]
pub struct LayoutState(Mutex<Option<Expansion>>);

fn current(app: &AppHandle) -> Option<Expansion> {
    *app.state::<LayoutState>()
        .0
        .lock()
        .unwrap_or_else(|p| p.into_inner())
}

pub fn reset(app: &AppHandle) {
    *app.state::<LayoutState>()
        .0
        .lock()
        .unwrap_or_else(|p| p.into_inner()) = None;
}

pub fn speaking(app: &AppHandle) -> bool {
    current(app).is_some_and(|frame| frame.kind.speaking())
}

pub fn reviewing(app: &AppHandle) -> bool {
    current(app).is_some_and(|frame| frame.kind == Layout::Review)
}

pub(super) fn home_position(
    app: &AppHandle,
    pos: PhysicalPosition<i32>,
    scale: f64,
) -> PhysicalPosition<i32> {
    current(app).map_or(pos, |frame| frame.restore(pos, scale))
}

pub(super) fn positioned_by_scene(app: &AppHandle, pos: PhysicalPosition<i32>) -> bool {
    current(app).is_some_and(|frame| frame.placed == pos)
}

fn anchored(
    area: PhysicalRect<i32, u32>,
    home: PhysicalPosition<i32>,
    base: PhysicalSize<u32>,
    size: PhysicalSize<u32>,
    panel: bool,
) -> PhysicalPosition<i32> {
    // 托盘面板跟随上下任务栏。桌面以右下角为锚点，气泡向左上方生长。
    let dx = base.width as i32 - size.width as i32;
    let dy = base.height as i32 - size.height as i32;
    let top = panel && home.y < area.position.y + area.size.height as i32 / 2;
    PhysicalPosition::new(
        fit_axis(
            home.x + if panel { dx / 2 } else { dx },
            area.position.x,
            area.size.width,
            size.width,
        ),
        fit_axis(
            home.y + if top { 0 } else { dy },
            area.position.y,
            area.size.height,
            size.height,
        ),
    )
}

/// GTK 的鼠标输入区域和可聚焦状态需要一起恢复。
pub(super) fn click_through(win: &WebviewWindow, ignore: bool) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        use gtk::prelude::*;
        let gtk_win = win.gtk_window().map_err(|e| e.to_string())?;
        let empty = ignore.then(gtk::cairo::Region::create);
        gtk_win.input_shape_combine_region(empty.as_ref());
        gtk_win.set_accept_focus(!ignore);
        Ok(())
    }
    #[cfg(not(target_os = "linux"))]
    win.set_ignore_cursor_events(ignore)
        .map_err(|e| format!("调整鼠标穿透失败：{e}"))
}

fn resize(app: &AppHandle, next: Layout, mode: FloatMode, panel: bool) -> Result<(), String> {
    let win = app.get_webview_window(LABEL).ok_or("鹈鹕窗口未就绪")?;
    let state = app.state::<Arc<AppState>>();
    if !enabled(&state.store)?
        || FloatPreferences::load(&state.store)?.mode != mode
        || panel != panel::float_panel_open(app.clone())
        || (!panel && mode == FloatMode::Tray)
    {
        return Err("鹈鹕显示模式已改变".into());
    }
    if next.speaking() && (!state.vault.is_unlocked() || state.approvals.pending_timer().is_none())
    {
        return Err("请解锁并重新核对审批状态".into());
    }
    let previous = current(app).map_or(Layout::Home, |frame| frame.kind);
    if previous == next {
        return Ok(());
    }
    let pet = mode == FloatMode::Pet && !panel;
    let monitor = win
        .current_monitor()
        .map_err(|e| e.to_string())?
        .ok_or("无法确定显示器")?;
    let scale = monitor.scale_factor();
    let pos = win.outer_position().map_err(|e| e.to_string())?;
    let old = win.outer_size().map_err(|e| e.to_string())?;
    let home = home_position(app, pos, scale);
    let pixels =
        |kind: Layout| LogicalSize::<f64>::from(kind.size(pet, panel)).to_physical::<u32>(scale);
    let target = pixels(next);
    let placed = anchored(
        *monitor.work_area(),
        home,
        pixels(Layout::Home),
        target,
        panel,
    );
    let toggle = pet && previous.speaking() != next.speaking();
    let update = || -> Result<(), String> {
        if toggle {
            click_through(&win, !next.speaking())?;
        }
        super::set_frame_size(&win, target).map_err(|e| e.to_string())?;
        if panel::global_pointer() {
            win.set_position(placed).map_err(|e| e.to_string())?;
        }
        // 主动点击后才聚焦；提示到达和骑行都不打断用户在其他应用中的输入。
        if next == Layout::Review {
            win.set_focus().map_err(|e| e.to_string())?;
        }
        Ok(())
    };
    if let Err(error) = update() {
        if toggle {
            let _ = click_through(&win, !previous.speaking());
        }
        if panel::global_pointer() {
            let _ = super::set_frame_size(&win, old);
            let _ = win.set_position(pos);
        } else {
            let _ = super::set_frame_size(&win, pixels(previous));
        }
        return Err(error);
    }
    let expansion = (next != Layout::Home).then_some(Expansion {
        kind: next,
        home,
        placed,
        scale,
    });
    *app.state::<LayoutState>()
        .0
        .lock()
        .unwrap_or_else(|p| p.into_inner()) = expansion;
    Ok(())
}

#[tauri::command]
pub async fn float_layout(
    window: WebviewWindow,
    layout: Layout,
    mode: FloatMode,
    panel: bool,
) -> Result<(), String> {
    if window.label() != LABEL {
        return Err("仅鹈鹕窗口可调整形态".into());
    }
    on_ui(window.app_handle().clone(), move |app| {
        let result = resize(app, layout, mode, panel);
        // 失焦从正文退回提醒也可能失败。先恢复原生尺寸与点击穿透，
        // 避免留下看不见的审批窗口。主动展开失败则保留原提示并转交主窗口。
        if result.is_err() && layout != Layout::Review && current(app).is_some() {
            let state = app.state::<Arc<AppState>>();
            let prefs = FloatPreferences::load(&state.store)?;
            if prefs.mode == mode && panel == panel::float_panel_open(app.clone()) {
                panel::remember_classic(app, prefs);
                panel::present(app, prefs, enabled(&state.store)?, false, None)?;
            }
        }
        result
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scene_drag_preserves_the_pet_anchor_across_displays() {
        let frame = Expansion {
            kind: Layout::Scene,
            home: PhysicalPosition::new(500, 400),
            placed: PhysicalPosition::new(332, 312),
            scale: 2.,
        };
        assert_eq!(frame.restore(frame.placed, 2.), frame.home);
        assert_eq!(
            frame.restore(PhysicalPosition::new(-500, 200), 1.),
            PhysicalPosition::new(-416, 244)
        );
    }

    #[test]
    fn bubble_fits_left_top_and_bottom_edges_at_double_scale() {
        let area = PhysicalRect {
            position: PhysicalPosition::new(-1920, 44),
            size: PhysicalSize::new(1920, 1100),
        };
        let card = PhysicalSize::new(744, 596);
        let base = PhysicalSize::new(264, 224);
        for (x, y, panel, expected) in [
            (-1920, 44, false, (-1920, 44)),
            (-264, 920, false, (-744, 548)),
            (-1000, 50, true, (-1240, 50)),
            (-1000, 900, true, (-1240, 528)),
        ] {
            assert_eq!(
                anchored(area, PhysicalPosition::new(x, y), base, card, panel),
                PhysicalPosition::from(expected)
            );
        }
    }
}
