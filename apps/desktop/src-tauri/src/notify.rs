//! 审批到达提醒：系统原生通知 + 声音 + 程序坞/任务栏注意力提示。
//!
//! 新审批仍由 `ops` 统一传入脱敏摘要。失败和断线提醒只使用固定文案。
//! 原生端统一播放所选音效，系统通知静音。前端仅更新应用内卡片与角标。
//!
//! ## 为什么 macOS 上自己投递通知（而不是只用 tauri-plugin-notification）
//!
//! 插件底层是 `notify-rust` → `NSUserNotificationCenter`（10.14 起弃用）。那套 API
//! **不会**把应用注册进「系统设置 → 通知」，进程若从未申请过授权，投递会被系统直接丢弃，
//! 于是表现为「通知从来没弹过」，而应用里也查不到任何失败。macOS 上因此改为：
//! 启动时用 `UNUserNotificationCenter` 申请授权（仅未决时），投递走 `UNNotificationRequest`。
//! Windows 安装版使用 WinRT，Linux 使用桌面通知服务，开发版可使用插件预览。

use crate::approvals::PendingApproval;
use crate::text::{summary, SUMMARY_MAX};
use tauri::{AppHandle, Emitter, Manager, UserAttentionType};
#[cfg(not(target_os = "linux"))]
use tauri_plugin_notification::NotificationExt;

pub mod chime;
#[cfg(target_os = "linux")]
pub(crate) mod linux;
#[cfg(windows)]
pub mod windows;

#[derive(Clone, Copy)]
pub enum Destination {
    Health,
    Approvals,
    Settings,
    Tasks,
    Servers,
}

impl Destination {
    fn page(self) -> &'static str {
        match self {
            Self::Health => "health",
            Self::Approvals => "approvals",
            Self::Settings => "settings",
            Self::Tasks => "tasks",
            Self::Servers => "servers",
        }
    }
}

// 冷启动时 WebView 可能还没有订阅事件。订阅后主动取一次，热启动由事件触发领取。
static LANDING: std::sync::Mutex<Option<Destination>> = std::sync::Mutex::new(None);

pub fn remember(dest: Destination) {
    *LANDING.lock().unwrap_or_else(|e| e.into_inner()) = Some(dest);
}

#[tauri::command]
pub fn take_notification_page() -> Option<&'static str> {
    LANDING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
        .map(Destination::page)
}

pub fn open(app: &AppHandle, dest: Destination) {
    remember(dest);
    let _ = app.emit_to("main", "notification-open", ());
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        if let Err(e) = crate::float::show_main_window(handle, None) {
            eprintln!("通知唤起主窗口失败: {e}");
        }
    });
}

/// 上报窗口标题（避免两处硬编码不一致）。
const NOTIFICATION_TITLE: &str = "ServerDesk · AI 操作待审批";
const FAILURE_TITLE: &str = "ServerDesk · 任务执行异常";
const DISCONNECT_TITLE: &str = "ServerDesk · SSH 连接中断";
const HEALTH_TITLE: &str = "ServerDesk · 值守动态";

/// 每轮只投递一条静音汇总。始终不携带机器名、地址或具体指标。
pub(crate) async fn health_changed(app: &AppHandle, changed: usize, recovered: usize) {
    let state = app.state::<std::sync::Arc<crate::state::AppState>>();
    if chime::quiet_now(&state.store).unwrap_or(true) || !state.vault.is_unlocked() {
        return;
    }
    let body = format!("本轮有 {changed} 台需要关注，{recovered} 台已通过复核。打开工作台查看事件。");
    if deliver(app, HEALTH_TITLE, &body, Destination::Health, None).await.is_err() {
        eprintln!("值守动态通知投递失败");
    }
}

#[cfg(any(target_os = "macos", windows))]
fn clicked(title: &str) -> Option<Destination> {
    match title {
        NOTIFICATION_TITLE => Some(Destination::Approvals),
        TEST_TITLE => Some(Destination::Settings),
        FAILURE_TITLE => Some(Destination::Tasks),
        DISCONNECT_TITLE => Some(Destination::Servers),
        HEALTH_TITLE => Some(Destination::Health),
        _ => None,
    }
}

// 同一类异常密集出现时只提醒一次，避免批量操作反复打断用户。审批独立投递。
#[derive(Default)]
pub struct RoutineAlerts {
    failure: std::sync::Mutex<Option<std::time::Instant>>,
    disconnect: std::sync::Mutex<Option<std::time::Instant>>,
}

impl RoutineAlerts {
    fn accept(&self, kind: chime::AlertKind, now: std::time::Instant) -> bool {
        let slot = match kind {
            chime::AlertKind::Failure => &self.failure,
            chime::AlertKind::Disconnect => &self.disconnect,
            chime::AlertKind::Approval => return false,
        };
        let mut last = slot.lock().unwrap_or_else(|e| e.into_inner());
        if last
            .is_some_and(|t| now.saturating_duration_since(t) < std::time::Duration::from_secs(3))
        {
            return false;
        }
        *last = Some(now);
        true
    }
}

// 拒绝、主动取消和未下发都不触发执行失败提醒。批量任务只消费最终回执。
fn needs_failure_alert(status: &str) -> bool {
    matches!(status, "failed" | "partial" | "timeout" | "unknown")
}

pub(crate) fn task_ended(app: &AppHandle, status: &str) {
    if needs_failure_alert(status) {
        routine(app, chime::AlertKind::Failure);
    }
}

pub(crate) fn connection_interrupted(app: &AppHandle) {
    routine(app, chime::AlertKind::Disconnect);
}

fn routine(app: &AppHandle, kind: chime::AlertKind) {
    let (title, body, page) = match kind {
        chime::AlertKind::Failure => (
            FAILURE_TITLE,
            "有任务未正常完成，请在任务中心核对结果。",
            Destination::Tasks,
        ),
        chime::AlertKind::Disconnect => (
            DISCONNECT_TITLE,
            "已有连接意外中断，请在服务器列表中查看连接异常。",
            Destination::Servers,
        ),
        chime::AlertKind::Approval => return,
    };
    if !app
        .state::<RoutineAlerts>()
        .accept(kind, std::time::Instant::now())
    {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        match chime::routine_alert(&app, kind).await {
            Ok(true) => {
                if let Err(error) = deliver(&app, title, body, page, None).await {
                    eprintln!("普通通知投递失败：{error}");
                }
            }
            Ok(false) => {}
            Err(error) => eprintln!("读取普通提醒设置失败：{error}"),
        }
    });
}

#[test]
fn failure_alerts_only_follow_abnormal_execution_receipts() {
    for status in [
        "success",
        "running",
        "rejected",
        "cancelled",
        "not_dispatched",
    ] {
        assert!(!needs_failure_alert(status), "{status}");
    }
    for status in ["failed", "partial", "timeout", "unknown"] {
        assert!(needs_failure_alert(status), "{status}");
    }
}

#[test]
fn rate_limits_are_independent_and_never_include_approvals() {
    use chime::AlertKind::*;
    let alerts = RoutineAlerts::default();
    let now = std::time::Instant::now();
    assert!(alerts.accept(Failure, now));
    assert!(!alerts.accept(Failure, now));
    assert!(alerts.accept(Disconnect, now));
    assert!(!alerts.accept(Approval, now));
    assert!(alerts.accept(Failure, now + std::time::Duration::from_secs(3)));
}

fn plugin_preview() -> bool {
    #[cfg(target_os = "macos")]
    if !macos::has_bundle_identity() {
        return true;
    }
    tauri::is_dev()
}

/// 在应用启动阶段接管通知点击，冷启动的落页等待 WebView 就绪。
#[cfg(any(target_os = "macos", windows))]
pub fn init_clicks(app: &AppHandle) {
    #[cfg(target_os = "macos")]
    if !plugin_preview() {
        macos::install_delegate(app);
    }
    if plugin_preview() {
        let handle = app.clone();
        if let Err(e) = app.notification().on_action(move |action| {
            if action.action_id() == "tap" {
                if let Some(dest) = action
                    .notification()
                    .and_then(|n| n.title())
                    .and_then(clicked)
                {
                    open(&handle, dest);
                }
            }
        }) {
            eprintln!("通知点击回调注册失败: {e}");
        }
    }
}

/// 在审计库就绪后记录启动时的通知权限。
pub fn check_startup_permission(app: &AppHandle) {
    // 首次启动直接申请一次系统通知授权。
    //
    // 两个坑（第一版踩过）：
    // 1. 不要先查状态再决定要不要申请——启动瞬间 `run_on_main_thread`/查询容易超时，
    //    状态拿到 unknown 就把申请整个跳过了，表现为「应用从来没进过通知设置列表」；
    // 2. 申请要等事件循环真正跑起来（窗口已创建）之后再发，否则调度会失败。
    //
    // `requestAuthorization` 在已决定过时会立即带着当前状态回调、**不再弹框**，
    // 所以每次启动都调用是安全的，不会骚扰用户（拒绝后也不会反复弹）。
    let app_for_perm = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
        let status = approval_notification_permission(app_for_perm.clone(), true).await;
        eprintln!("系统通知授权状态: {status}");
        // 写一条审计：授权结果是「通知不弹」的第一顺位排查依据，
        // 而它发生在启动阶段、不在任何审批流程里，事后没有别的地方能查到。
        if let Some(state) = app_for_perm.try_state::<std::sync::Arc<crate::state::AppState>>() {
            crate::ops::audit(
                &state,
                "user",
                None,
                "notify_permission",
                &format!("启动时系统通知权限：{status}"),
                "ok",
            );
        }
    });
}

/// 新审批到达时分别触发提示音、任务栏提示和静音通知。
///
/// 传入的 `command` 必须已经是**脱敏后**的摘要（由 `ops::register_approval` 统一产出）；
/// 这里只做单行折叠与长度预算，不再拼装原始命令。
/// 失败不影响审批流程本身（写 stderr），审批仍可在应用内处理。
pub fn approval_requested(app: &AppHandle, pending: &PendingApproval) {
    // 不等待横幅授权或投递回调。后台、锁定、拒绝通知时均使用同一条音频路径。
    chime::arrived(app);
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.request_user_attention(Some(UserAttentionType::Critical));
    }

    let body = format!(
        "「{}」请求执行：{}",
        pending.server_name,
        summary(&pending.command, SUMMARY_MAX)
    );
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let result = deliver(
            &app,
            NOTIFICATION_TITLE,
            &body,
            Destination::Approvals,
            None,
        )
        .await;
        if let Err(error) = result {
            eprintln!("审批通知投递失败: {error}");
        }
    });
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Delivery {
    Accepted,
    #[cfg(not(target_os = "linux"))]
    Submitted,
}

const TEST_TITLE: &str = "ServerDesk · 通知测试";

async fn deliver(
    app: &AppHandle,
    title: &str,
    body: &str,
    dest: Destination,
    delay: Option<f64>,
) -> Result<Delivery, String> {
    #[cfg(target_os = "macos")]
    if !plugin_preview() {
        macos::deliver(title, body, delay).await?;
        return Ok(Delivery::Accepted);
    }
    let _ = (dest, delay);
    #[cfg(windows)]
    if !plugin_preview() {
        windows::deliver(&app.config().identifier, title, body, dest)?;
        return Ok(Delivery::Accepted);
    }
    #[cfg(target_os = "linux")]
    {
        let handle = app.clone();
        linux::deliver(title, body, move || open(&handle, dest)).await?;
        Ok(Delivery::Accepted)
    }
    #[cfg(not(target_os = "linux"))]
    {
        app.notification()
            .builder()
            .title(title)
            .body(body)
            .show()
            .map_err(|e| e.to_string())?;
        Ok(Delivery::Submitted)
    }
}

/// 设置页「发送测试通知」：走正式投递路径，当场验证系统通知通不通。
///
/// 为什么需要它：系统通知失败是**静默**的（没授权 / 请求被拒 → 直接丢弃），
/// 等到某次审批才发现没弹就太晚了。这里：
/// - 把系统的真实报错取回来（`UNNotificationRequest` 的完成回调），不再猜；
/// - 窗口在前台时**延迟 5 秒投递**——macOS 不给前台应用显示横幅（除非实现
///   `UNUserNotificationCenterDelegate`），延迟给用户切到别的应用的时间；
/// - 结果写审计（`notify_test`），事后可查，不依赖界面 toast。
#[tauri::command]
pub async fn approval_notification_test(app: AppHandle) -> Result<String, String> {
    let status = approval_notification_permission(app.clone(), false).await;
    let status = if status == "prompt" {
        approval_notification_permission(app.clone(), true).await
    } else {
        status
    };

    let focused = app
        .get_webview_window("main")
        .and_then(|win| win.is_focused().ok())
        .unwrap_or(false);
    let delay = (focused && cfg!(target_os = "macos") && !plugin_preview()).then_some(5.0);
    let body = "如果你看到这条通知，说明系统通知通道正常——AI 请求审批时也会这样提醒";
    #[cfg(not(target_os = "linux"))]
    let play_at =
        tokio::time::Instant::now() + std::time::Duration::from_secs_f64(delay.unwrap_or_default());
    let result = if status == "denied" {
        Err("系统通知已关闭，请在系统通知设置中允许 ServerDesk".into())
    } else {
        deliver(&app, TEST_TITLE, body, Destination::Settings, delay).await
    };
    #[cfg(not(target_os = "linux"))]
    if result.is_ok() {
        // 与 macOS 测试横幅使用同一延迟。到点再读取偏好，避免播放切换前的旧音色。
        let handle = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep_until(play_at).await;
            if let Err(e) = chime::play_alert_sound(handle).await {
                eprintln!("测试通知提示音播放失败：{e}");
            }
        });
    }
    let outcome = match &result {
        Ok(Delivery::Accepted) => "accepted",
        #[cfg(not(target_os = "linux"))]
        Ok(Delivery::Submitted) => "submitted",
        Err(_) => "failed",
    };
    let detail = format!(
        "auth={status} focused={focused} delay={delay:?} delivery={outcome} error={}",
        result.as_ref().err().map(String::as_str).unwrap_or("none")
    );
    if let Some(state) = app.try_state::<std::sync::Arc<crate::state::AppState>>() {
        crate::ops::audit(&state, "user", None, "notify_test", &detail, outcome);
    }
    // Linux 的通知服务与音频服务相互独立。测试按钮应能区分横幅受理和播放失败。
    #[cfg(target_os = "linux")]
    if result.is_ok() {
        chime::play_alert_sound(app)
            .await
            .map_err(|e| format!("通知已受理，但{e}"))?;
    }
    match result? {
        #[cfg(not(target_os = "linux"))]
        Delivery::Submitted => {
            Ok("已向开发模式通知通道提交测试请求，请以安装版验证系统是否受理。".into())
        }
        Delivery::Accepted if delay.is_some() => {
            Ok("系统已受理，将在 5 秒后投递。请切到其他应用查看横幅。".into())
        }
        Delivery::Accepted => Ok("系统通知服务已受理，请查看横幅或通知中心。".into()),
    }
}

/// 查询或申请系统权限。没有可用平台查询时保留「未知」状态。
///
/// 返回：granted / denied / prompt（未申请）/ dev（开发模式无法查询）/ unknown。
#[tauri::command]
pub async fn approval_notification_permission(app: AppHandle, request: bool) -> &'static str {
    #[cfg(target_os = "macos")]
    {
        // 开发模式（pnpm tauri dev）没有 .app 包身份，UNUserNotificationCenter
        // 查询必然失败——返回专门状态让界面如实提示，而不是笼统的「无法确认」
        if plugin_preview() {
            return "dev";
        }
        let (tx, rx) = tokio::sync::oneshot::channel();
        if let Err(e) = app.run_on_main_thread(move || macos_permission(request, tx)) {
            eprintln!("通知权限查询调度失败: {e}");
            return "unknown";
        }
        match tokio::time::timeout(
            std::time::Duration::from_secs(if request { 120 } else { 5 }),
            rx,
        )
        .await
        {
            Ok(Ok(status)) => return status,
            Ok(Err(_)) => eprintln!("通知权限查询通道中断"),
            Err(_) => eprintln!(
                "通知权限查询超时（{}）",
                if request { "申请" } else { "查询" }
            ),
        }
    }
    #[cfg(windows)]
    {
        let _ = request;
        if plugin_preview() {
            return "dev";
        }
        return match windows::permission(&app.config().identifier) {
            Ok(true) => "granted",
            Ok(false) => "denied",
            Err(_) => "unknown",
        };
    }
    #[cfg(target_os = "linux")]
    let _ = (app, request);
    #[cfg(not(windows))]
    {
        "unknown"
    }
}

#[cfg(target_os = "macos")]
fn macos_permission(request: bool, tx: tokio::sync::oneshot::Sender<&'static str>) {
    use block2::RcBlock;
    use objc2::{
        msg_send,
        runtime::{AnyObject, Bool},
    };
    use std::sync::Mutex;

    let center: *mut AnyObject = macos::notification_center();
    if center.is_null() {
        let _ = tx.send("unknown");
        return;
    }
    let tx = Mutex::new(Some(tx));
    let send = move |status| {
        if let Some(tx) = tx.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = tx.send(status);
        }
    };
    if request {
        let callback = RcBlock::new(move |granted: Bool, error: *mut AnyObject| {
            send(if !error.is_null() {
                "unknown"
            } else if granted.as_bool() {
                "granted"
            } else {
                "denied"
            });
        });
        // 仅请求角标和横幅，声音由应用自身播放。
        let options = 0b101usize;
        let _: () = unsafe {
            msg_send![center, requestAuthorizationWithOptions: options, completionHandler: &*callback]
        };
    } else {
        let callback = RcBlock::new(move |settings: *mut AnyObject| {
            if settings.is_null() {
                send("unknown");
                return;
            }
            let status: isize = unsafe { msg_send![settings, authorizationStatus] };
            send(match status {
                0 => "prompt",
                1 => "denied",
                2 | 3 => "granted",
                _ => "unknown",
            });
        });
        let _: () =
            unsafe { msg_send![center, getNotificationSettingsWithCompletionHandler: &*callback] };
    }
}

/// macOS 静音通知投递与内置 WAV 播放。
#[cfg(target_os = "macos")]
mod macos {
    use objc2::{
        class, msg_send,
        rc::{autoreleasepool, Retained},
        runtime::{AnyObject, Bool},
    };
    use std::ffi::CString;
    use std::sync::Mutex;
    use std::time::Duration;
    use tokio::sync::oneshot;

    #[link(name = "UserNotifications", kind = "framework")]
    unsafe extern "C" {}
    #[link(name = "AppKit", kind = "framework")]
    unsafe extern "C" {}

    // 通知中心弱引用委托，主线程在整个应用生命周期内持有它。
    static APP: std::sync::OnceLock<tauri::AppHandle> = std::sync::OnceLock::new();
    thread_local! {
        static DELEGATE: std::cell::OnceCell<Retained<NotificationDelegate>> = const { std::cell::OnceCell::new() };
    }

    use objc2::runtime::NSObjectProtocol;
    objc2::extern_protocol!(
        /// # Safety
        /// 实现类必须遵循系统通知委托的 Objective-C 方法签名，每次回调只调用一次完成块。
        unsafe trait UNUserNotificationCenterDelegate: NSObjectProtocol {}
    );

    objc2::define_class!(
        #[unsafe(super = objc2::runtime::NSObject)]
        #[name = "ServerDeskNotificationDelegate"]
        struct NotificationDelegate;

        unsafe impl NSObjectProtocol for NotificationDelegate {}
        unsafe impl UNUserNotificationCenterDelegate for NotificationDelegate {}

        impl NotificationDelegate {
            // 前台提醒由应用内卡片和铃声负责。
            #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
            fn foreground(&self, _center: &AnyObject, _notification: &AnyObject, done: &block2::DynBlock<dyn Fn(usize)>) {
                done.call((0,));
            }

            #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
            fn respond(&self, _center: &AnyObject, response: &AnyObject, done: &block2::DynBlock<dyn Fn()>) {
                unsafe {
                    unsafe extern "C" { static UNNotificationDefaultActionIdentifier: *mut AnyObject; }
                    let action: *mut AnyObject = msg_send![response, actionIdentifier];
                    let clicked: Bool = msg_send![action, isEqualToString: UNNotificationDefaultActionIdentifier];
                    if clicked.as_bool() {
                        let notification: *mut AnyObject = msg_send![response, notification];
                        let request: *mut AnyObject = msg_send![notification, request];
                        let content: *mut AnyObject = msg_send![request, content];
                        let title = ns_to_string(msg_send![content, title]);
                        if let (Some(app), Some(dest)) = (APP.get(), super::clicked(&title)) {
                            super::open(app, dest);
                        }
                    }
                    done.call(());
                }
            }
        }
    );

    #[cfg(test)]
    #[test]
    fn foreground_notification_completes_without_a_second_banner() {
        use objc2::ClassType;
        use std::cell::Cell;
        let options = Cell::new(None);
        let callback = block2::RcBlock::new(|value: usize| options.set(Some(value)));
        unsafe {
            let delegate: Retained<NotificationDelegate> =
                msg_send![NotificationDelegate::class(), new];
            let payload: Retained<AnyObject> = msg_send![class!(NSObject), new];
            let _: () = msg_send![&*delegate, userNotificationCenter: &*payload,
                willPresentNotification: &*payload, withCompletionHandler: &*callback];
        }
        assert_eq!(options.get(), Some(0));
    }

    pub fn install_delegate(app: &tauri::AppHandle) {
        use objc2::ClassType;
        let _ = APP.set(app.clone());
        DELEGATE.with(|cell| {
            let delegate =
                cell.get_or_init(|| unsafe { msg_send![NotificationDelegate::class(), new] });
            unsafe {
                let _: () = msg_send![notification_center(), setDelegate: &**delegate];
            }
        });
    }

    pub fn has_bundle_identity() -> bool {
        unsafe {
            let bundle: *mut AnyObject = msg_send![class!(NSBundle), mainBundle];
            let identifier: *mut AnyObject = msg_send![bundle, bundleIdentifier];
            !identifier.is_null()
        }
    }

    pub fn notification_center() -> *mut AnyObject {
        unsafe { msg_send![class!(UNUserNotificationCenter), currentNotificationCenter] }
    }

    fn nsstring(value: &str) -> *mut AnyObject {
        let Ok(text) = CString::new(value) else {
            return std::ptr::null_mut();
        };
        unsafe { msg_send![class!(NSString), stringWithUTF8String: text.as_ptr()] }
    }

    /// NSString → Rust 字符串（用于取系统的错误描述）。
    unsafe fn ns_to_string(value: *mut AnyObject) -> String {
        if value.is_null() {
            return String::new();
        }
        let utf8: *const std::os::raw::c_char = unsafe { msg_send![value, UTF8String] };
        if utf8.is_null() {
            return String::new();
        }
        unsafe { std::ffi::CStr::from_ptr(utf8) }
            .to_string_lossy()
            .into_owned()
    }

    /// 等待系统确认受理，超时或回调丢失也作为投递失败。
    pub async fn deliver(title: &str, body: &str, delay_secs: Option<f64>) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        autoreleasepool(|_| submit(title, body, delay_secs, tx))?;
        tokio::time::timeout(Duration::from_secs(5), rx)
            .await
            .map_err(|_| "等待系统通知投递回调超时".to_string())?
            .map_err(|_| "系统通知投递未返回结果".to_string())?
    }

    fn submit(
        title: &str,
        body: &str,
        delay_secs: Option<f64>,
        tx: oneshot::Sender<Result<(), String>>,
    ) -> Result<(), String> {
        unsafe {
            let center = notification_center();
            if center.is_null() {
                return Err("通知中心不可用".into());
            }
            let content = notification_content(title, body)?;
            let content = &*content;

            let delay_secs = delay_secs.filter(|secs| *secs > 0.0);
            let trigger: *mut AnyObject = match delay_secs {
                Some(secs) => msg_send![
                    class!(UNTimeIntervalNotificationTrigger),
                    triggerWithTimeInterval: secs,
                    repeats: Bool::NO
                ],
                None => std::ptr::null_mut(),
            };
            if delay_secs.is_some() && trigger.is_null() {
                return Err("延迟触发器创建失败".into());
            }

            let uuid: *mut AnyObject = msg_send![class!(NSUUID), UUID];
            if uuid.is_null() {
                return Err("通知标识创建失败".into());
            }
            let identifier: *mut AnyObject = msg_send![uuid, UUIDString];
            if identifier.is_null() {
                return Err("通知标识创建失败".into());
            }
            let request: *mut AnyObject = msg_send![
                class!(UNNotificationRequest),
                requestWithIdentifier: identifier,
                content: content,
                trigger: trigger
            ];
            if request.is_null() {
                return Err("UNNotificationRequest 创建失败".into());
            }

            let tx = Mutex::new(Some(tx));
            let block = block2::RcBlock::new(move |error: *mut AnyObject| {
                let result = if error.is_null() {
                    Ok(())
                } else {
                    Err(ns_to_string(msg_send![error, localizedDescription]))
                };
                if let Some(tx) = tx.lock().unwrap_or_else(|e| e.into_inner()).take() {
                    let _ = tx.send(result);
                }
            });
            let _: () = msg_send![
                center,
                addNotificationRequest: request,
                withCompletionHandler: &*block
            ];
        }
        Ok(())
    }

    fn notification_content(title: &str, body: &str) -> Result<Retained<AnyObject>, String> {
        let ns_title = nsstring(title);
        let ns_body = nsstring(body);
        if ns_title.is_null() || ns_body.is_null() {
            return Err("通知文本转换失败".into());
        }
        unsafe {
            let content: Option<Retained<AnyObject>> =
                msg_send![class!(UNMutableNotificationContent), new];
            let content = content.ok_or("UNMutableNotificationContent 创建失败")?;
            let _: () = msg_send![&*content, setTitle: ns_title];
            let _: () = msg_send![&*content, setBody: ns_body];
            // 新建通知的 sound 为空，横幅和通知中心都不附带第二种声音。
            Ok(content)
        }
    }

    // NSSound 异步播放。由主线程持有播放器，避免局部对象提前释放。
    thread_local! {
        static PLAYER: std::cell::RefCell<Option<Retained<AnyObject>>> = const { std::cell::RefCell::new(None) };
    }

    fn decode_sound(wav: &[u8]) -> Result<Retained<AnyObject>, String> {
        unsafe {
            let data: *mut AnyObject = msg_send![class!(NSData),
                dataWithBytes: wav.as_ptr().cast::<std::ffi::c_void>(), length: wav.len()];
            if data.is_null() {
                return Err("提示音数据不可用".into());
            }
            let sound: objc2::rc::Allocated<AnyObject> = msg_send![class!(NSSound), alloc];
            let sound: Option<Retained<AnyObject>> = msg_send![sound, initWithData: data];
            sound.ok_or_else(|| "无法解码所选提示音".to_string())
        }
    }

    pub fn play_sound(wav: &[u8]) -> Result<(), String> {
        let sound = decode_sound(wav)?;
        PLAYER.with(|slot| unsafe {
            if let Some(previous) = slot.take() {
                let _: Bool = msg_send![&*previous, stop];
            }
            let played: Bool = msg_send![&*sound, play];
            if !played.as_bool() {
                return Err("无法播放所选提示音，请检查音频输出设备".into());
            }
            slot.replace(Some(sound));
            Ok(())
        })
    }

    #[test]
    fn every_banner_is_silent_and_routes_to_its_own_page() {
        autoreleasepool(|_| {
            for (title, page) in [
                (super::NOTIFICATION_TITLE, "approvals"),
                (super::TEST_TITLE, "settings"),
                (super::FAILURE_TITLE, "tasks"),
                (super::DISCONNECT_TITLE, "servers"),
                (super::HEALTH_TITLE, "health"),
            ] {
                let content = notification_content(title, "测试").unwrap();
                let sound: *mut AnyObject = unsafe { msg_send![&*content, sound] };
                assert!(sound.is_null());
                assert_eq!(super::clicked(title).unwrap().page(), page);
            }
            assert!(super::clicked("其他通知").is_none());
        });
    }

    #[cfg(test)]
    pub(super) fn decoded_duration(wav: &[u8]) -> f64 {
        autoreleasepool(|_| {
            let sound = decode_sound(wav).unwrap();
            unsafe { msg_send![&*sound, duration] }
        })
    }

    #[test]
    fn appkit_can_decode_each_bundled_chime() {
        for (name, wav) in super::chime::CHIMES {
            assert!(
                (0.1..2.0).contains(&decoded_duration(wav)),
                "{name} 音频时长异常"
            );
        }
    }
}
