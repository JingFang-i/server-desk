//! 审批到达提醒：系统原生通知 + 声音 + 程序坞/任务栏注意力提示。
//!
//! 触发点只有一处：`ops` 里新登记一条待审批操作时调用 [`approval_requested`]。
//! 通知正文只包含服务器名与命令摘要（经脱敏、截断），绝不携带凭据；
//! 前端另外叠加应用内提示音与角标（`ApprovalAlert.vue`），两者互不依赖。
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
use std::sync::atomic::{AtomicBool, Ordering};
use tauri::{AppHandle, Emitter, Manager, UserAttentionType};
#[cfg(not(target_os = "linux"))]
use tauri_plugin_notification::NotificationExt;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
pub mod windows;

#[derive(Clone, Copy)]
pub enum Destination {
    Approvals,
    Settings,
}

impl Destination {
    fn page(self) -> &'static str {
        match self {
            Self::Approvals => "approvals",
            Self::Settings => "settings",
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

/// 前端 Web Audio 是否已能出声。能出声时不再叠加系统提示音，避免双响；
/// 出不了声（自动播放策略 / 页面被挂起）时由 Rust 侧原生发声兜底。
static WEB_AUDIO_READY: AtomicBool = AtomicBool::new(false);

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
                match action.notification().and_then(|n| n.title()) {
                    Some(NOTIFICATION_TITLE) => open(&handle, Destination::Approvals),
                    Some(TEST_TITLE) => open(&handle, Destination::Settings),
                    _ => {}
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

/// 新审批到达：任务栏/程序坞提示 + 系统通知（带声音）。
///
/// 传入的 `command` 必须已经是**脱敏后**的摘要（由 `ops::register_approval` 统一产出）；
/// 这里只做单行折叠与长度预算，不再拼装原始命令。
/// 失败不影响审批流程本身（写 stderr），审批仍可在应用内处理。
pub fn approval_requested(app: &AppHandle, pending: &PendingApproval) {
    let focused = match app.get_webview_window("main") {
        Some(win) => {
            // macOS 程序坞跳动 / Windows 任务栏闪烁；窗口已在前台时系统会自动忽略
            let _ = win.request_user_attention(Some(UserAttentionType::Critical));
            win.is_focused().unwrap_or(false)
        }
        None => false,
    };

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
        let confirmed = matches!(result, Ok(Delivery::Accepted));
        if let Err(error) = result {
            eprintln!("审批通知投递失败: {error}");
        }
        if (focused || !confirmed) && !WEB_AUDIO_READY.load(Ordering::Relaxed) {
            if let Err(e) = play_alert_sound(app).await {
                eprintln!("系统提示音播放失败: {e}");
            }
        }
    });
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Delivery {
    Accepted,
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

/// 原生系统提示音（不依赖 WebView 的音频上下文）。
///
/// 审批到达时如果提示音通道可能失效（窗口前台 / 系统通知没弹 / Web Audio 被挂起），
/// 由 Rust 直接播放系统音：声音走系统音频通道，不受自动播放策略与页面生命周期影响。
#[tauri::command]
pub async fn play_alert_sound(app: AppHandle) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let (tx, rx) = tokio::sync::oneshot::channel();
        app.run_on_main_thread(move || {
            let _ = tx.send(macos::play_sound());
        })
        .map_err(|e| e.to_string())?;
        rx.await.map_err(|_| "系统提示音调度中断".to_string())?
    }
    #[cfg(windows)]
    {
        let _ = app;
        #[link(name = "user32")]
        unsafe extern "system" {
            fn MessageBeep(kind: u32) -> i32;
        }
        if unsafe { MessageBeep(0x40) } == 0 {
            return Err("Windows 未能播放系统提示音".into());
        }
        Ok(())
    }
    #[cfg(target_os = "linux")]
    {
        let _ = app;
        linux::play_sound().await
    }
}

/// 前端上报「Web Audio 是否已能出声」，供 [`approval_requested`] 决定是否原生兜底。
#[tauri::command]
pub fn alert_audio_ready(ready: bool) {
    WEB_AUDIO_READY.store(ready, Ordering::Relaxed);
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
    let result = if status == "denied" {
        Err("系统通知已关闭，请在系统通知设置中允许 ServerDesk".into())
    } else {
        deliver(&app, TEST_TITLE, body, Destination::Settings, delay).await
    };
    let outcome = match &result {
        Ok(Delivery::Accepted) => "accepted",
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
    match result? {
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
        // UserNotifications 的 badge、sound、alert 权限位。
        let options = 0b111usize;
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

/// macOS 原生通知投递与系统音（UserNotifications / AppKit 的极薄封装）。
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
                        if let Some(app) = APP.get() {
                            match title.as_str() {
                                super::NOTIFICATION_TITLE => super::open(app, super::Destination::Approvals),
                                super::TEST_TITLE => super::open(app, super::Destination::Settings),
                                _ => {}
                            }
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
            let ns_title = nsstring(title);
            let ns_body = nsstring(body);
            if ns_title.is_null() || ns_body.is_null() {
                return Err("通知文本转换失败".into());
            }

            let content: Option<Retained<AnyObject>> =
                msg_send![class!(UNMutableNotificationContent), new];
            let content = content.ok_or("UNMutableNotificationContent 创建失败")?;
            let content = &*content;
            let _: () = msg_send![content, setTitle: ns_title];
            let _: () = msg_send![content, setBody: ns_body];
            let sound: *mut AnyObject = msg_send![class!(UNNotificationSound), defaultSound];
            if !sound.is_null() {
                let _: () = msg_send![content, setSound: sound];
            }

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

    /// 播放系统提示音（Glass，即通知音）。必须在主线程调用。
    pub fn play_sound() -> Result<(), String> {
        let name = CString::new("Glass").map_err(|_| "系统音名称非法".to_string())?;
        unsafe {
            let ns_name: *mut AnyObject =
                msg_send![class!(NSString), stringWithUTF8String: name.as_ptr()];
            if ns_name.is_null() {
                return Err("系统音名称转换失败".into());
            }
            let sound: *mut AnyObject = msg_send![class!(NSSound), soundNamed: ns_name];
            if sound.is_null() {
                return Err("系统音 Glass 不存在".into());
            }
            let played: Bool = msg_send![sound, play];
            if !played.as_bool() {
                return Err("系统音播放被拒绝（可能没有输出设备）".into());
            }
        }
        Ok(())
    }
}
