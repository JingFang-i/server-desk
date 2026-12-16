//! GTK 的透明窗口由应用负责清空。X11 没有合成器时用圆角底板代替黑色矩形。
use gtk::cairo::{Operator, RectangleInt, Region};
use gtk::prelude::*;
use gtk::ApplicationWindow;
use tauri::Manager;

// Wayland 只允许合成器放置顶层窗口。若从屏幕边角向右下扩窗，审批按钮会落到
// 屏幕外。首次显示即按最大布局申请透明窗口，各场景只改变右下角的内容和输入区域。
pub(super) fn frame(
    win: &tauri::WebviewWindow,
    size: tauri::LogicalSize<f64>,
) -> tauri::Result<tauri::LogicalSize<f64>> {
    if super::panel::global_pointer() {
        return Ok(size);
    }
    let canvas = tauri::LogicalSize::<f64>::from(super::SIZE_REVIEW);
    let window = win.gtk_window()?;
    let content = win.default_vbox()?;
    let x = (canvas.width - size.width).round().max(0.) as i32;
    let y = (canvas.height - size.height).round().max(0.) as i32;
    content.set_margin_start(x);
    content.set_margin_top(y);
    // 桌宠待机与骑行时 layout 已禁用焦点并设置全穿透，不能重新启用命中区域。
    if window.accepts_focus() {
        let bounds = RectangleInt::new(x, y, size.width.round() as i32, size.height.round() as i32);
        window.input_shape_combine_region(Some(&Region::create_rectangle(&bounds)));
    }
    Ok(canvas)
}

fn composited(window: &impl IsA<gtk::Widget>) -> bool {
    WidgetExt::screen(window).is_none_or(|screen| screen.is_composited())
}

fn rounded(width: i32, height: i32) -> Region {
    let radius = 16.min(width / 2).min(height / 2);
    let region = Region::create();
    for y in 0..radius {
        let offset = f64::from(radius - y) - 0.5;
        let inset = radius
            - (f64::from(radius * radius) - offset * offset)
                .sqrt()
                .round() as i32;
        for row in [y, height - y - 1] {
            let _ = region.union_rectangle(&RectangleInt::new(inset, row, width - 2 * inset, 1));
        }
    }
    let _ = region.union_rectangle(&RectangleInt::new(0, radius, width, height - 2 * radius));
    region
}

pub(super) fn shape(window: &ApplicationWindow, near: bool) {
    if !window.display().supports_shapes() || composited(window) {
        return;
    }
    // 鼠标靠近时连同不透明底板一起让开，原来的输入穿透区域由 layout 管理。
    let region = if near {
        Region::create()
    } else {
        rounded(window.allocated_width(), window.allocated_height())
    };
    window.shape_combine_region(Some(&region));
}

fn background(win: &tauri::WebviewWindow, transparent: bool) {
    use tauri::window::Color;
    let color = if transparent {
        Color(0, 0, 0, 0)
    } else {
        Color(18, 33, 51, 255)
    };
    let _ = win.set_background_color(Some(color));
}

fn clear_before_draw(widget: &gtk::Widget) {
    widget.connect_draw(|window, cr| {
        // 必须替换上一帧的像素。用透明色叠加会保留扩窗前的自行车。
        if cr.save().is_ok() {
            cr.set_operator(Operator::Source);
            if composited(window) {
                cr.set_source_rgba(0., 0., 0., 0.);
            } else {
                cr.set_source_rgb(0.07, 0.13, 0.2);
            }
            let _ = cr.paint();
            let _ = cr.restore();
        }
        gtk::glib::Propagation::Proceed
    });
}

pub(super) fn prepare(win: &tauri::WebviewWindow, window: &ApplicationWindow) {
    // WebKitGTK 可能使用自己的绘图表面。仅清空外层窗口仍会留下上一帧的角标。
    clear_before_draw(window.upcast_ref());
    if let Err(error) = win.with_webview(|view| clear_before_draw(view.inner().upcast_ref())) {
        eprintln!("鹈鹕窗口无法设置 WebKit 重绘：{error}");
    }
    let app = win.app_handle().clone();
    window.connect_size_allocate(move |window, _| {
        if !composited(window) {
            shape(window, super::panel::float_pet_near(app.clone()));
        }
    });
    if let Some(screen) = WidgetExt::screen(window) {
        if !screen.is_composited() {
            background(win, false);
        }
        let win = win.clone();
        let weak = window.downgrade();
        let id = screen.connect_composited_changed(move |screen| {
            if let Some(window) = weak.upgrade() {
                background(&win, screen.is_composited());
                if screen.is_composited() {
                    window.shape_combine_region(None);
                } else {
                    shape(
                        &window,
                        super::panel::float_pet_near(win.app_handle().clone()),
                    );
                }
                window.queue_draw();
            }
        });
        let id = std::cell::Cell::new(Some(id));
        window.connect_destroy(move |_| {
            if let Some(id) = id.take() {
                screen.disconnect(id);
            }
        });
    }
}

#[test]
fn opaque_fallback_keeps_the_center_and_clips_corners() {
    for (w, h) in [(72, 64), (140, 78), (212, 92), (372, 298)] {
        let mask = rounded(w, h);
        assert!(mask.contains_point(w / 2, h / 2));
        assert!(mask.contains_point(w / 2, h - 1));
        assert!(!mask.contains_point(0, 0));
        assert!(!mask.contains_point(w - 1, h - 1));
    }
}
