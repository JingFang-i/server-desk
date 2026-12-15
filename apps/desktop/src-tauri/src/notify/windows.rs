//! 安装包注册固定的通知链接。横幅和通知中心使用同一条系统激活路径。
use super::Destination;
use windows::{
    core::HSTRING,
    Data::Xml::Dom::XmlDocument,
    UI::Notifications::{NotificationSetting, ToastNotification, ToastNotificationManager},
};

pub fn destination(args: &[String]) -> Option<Destination> {
    match args {
        [_, url] if matches!(url.as_str(), "serverdesk-notify://health" | "serverdesk-notify://health/") => {
            Some(Destination::Health)
        }
        [_, url]
            if url == "serverdesk-notify://approvals"
                || url == "serverdesk-notify://approvals/" =>
        {
            Some(Destination::Approvals)
        }
        [_, url]
            if url == "serverdesk-notify://settings" || url == "serverdesk-notify://settings/" =>
        {
            Some(Destination::Settings)
        }
        [_, url]
            if matches!(
                url.as_str(),
                "serverdesk-notify://tasks" | "serverdesk-notify://tasks/"
            ) =>
        {
            Some(Destination::Tasks)
        }
        [_, url]
            if matches!(
                url.as_str(),
                "serverdesk-notify://servers" | "serverdesk-notify://servers/"
            ) =>
        {
            Some(Destination::Servers)
        }
        _ => None,
    }
}

pub fn permission(id: &str) -> Result<bool, String> {
    let notifier = ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(id))
        .map_err(|e| e.to_string())?;
    notifier
        .Setting()
        .map(|value| value == NotificationSetting::Enabled)
        .map_err(|e| e.to_string())
}

fn silent_toast(dest: Destination) -> String {
    format!(
        r#"<toast activationType="protocol" launch="serverdesk-notify://{}"><visual><binding template="ToastGeneric"><text/><text/></binding></visual><audio silent="true"/></toast>"#,
        dest.page()
    )
}

pub fn deliver(id: &str, title: &str, body: &str, dest: Destination) -> Result<(), String> {
    let send = || -> windows::core::Result<()> {
        let document = XmlDocument::new()?;
        document.LoadXml(&HSTRING::from(silent_toast(dest)))?;
        let fields = document.GetElementsByTagName(&HSTRING::from("text"))?;
        fields.Item(0)?.SetInnerText(&HSTRING::from(title))?;
        fields.Item(1)?.SetInnerText(&HSTRING::from(body))?;
        let toast = ToastNotification::CreateToastNotification(&document)?;
        ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(id))?.Show(&toast)
    };
    if !permission(id)? {
        return Err("Windows 已关闭 ServerDesk 通知，请检查系统通知设置或组策略".into());
    }
    send().map_err(|e| e.to_string())
}

/// 在阻塞线程里播放内存中的 WAV。失败时禁止 Windows 改播系统默认音。
pub async fn play_sound(wav: std::borrow::Cow<'static, [u8]>) -> Result<(), String> {
    const SND_MEMORY: u32 = 0x0004;
    const SND_NODEFAULT: u32 = 0x0002;
    #[link(name = "winmm")]
    extern "system" {
        fn PlaySoundW(sound: *const u16, module: *mut std::ffi::c_void, flags: u32) -> i32;
    }
    tokio::task::spawn_blocking(move || {
        // SAFETY: SND_MEMORY 将首参数解释为完整的 WAV 数据。只使用内置 WAV 或本地规范化的音频，
        // 未指定 SND_ASYNC，返回时播放已结束。
        let played = unsafe {
            PlaySoundW(
                wav.as_ptr().cast(),
                std::ptr::null_mut(),
                SND_MEMORY | SND_NODEFAULT,
            )
        };
        if played == 0 {
            return Err("提示音播放失败，请检查音频输出设备".to_string());
        }
        Ok(())
    })
    .await
    .map_err(|_| "提示音播放任务中断".to_string())?
}

#[test]
fn approvals_and_tests_keep_silent_clickable_toasts() {
    for dest in [
        Destination::Approvals,
        Destination::Settings,
        Destination::Tasks,
        Destination::Servers,
        Destination::Health,
    ] {
        let args = [
            "serverdesk".into(),
            format!("serverdesk-notify://{}", dest.page()),
        ];
        assert_eq!(destination(&args).unwrap().page(), dest.page());
        let xml = silent_toast(dest);
        assert!(xml.contains(r#"<audio silent="true"/>"#));
        assert!(xml.contains(&format!(r#"launch="serverdesk-notify://{}""#, dest.page())));
    }
}
