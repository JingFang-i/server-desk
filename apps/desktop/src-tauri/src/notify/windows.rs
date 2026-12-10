//! 安装包注册固定的通知链接。横幅和通知中心使用同一条系统激活路径。
use super::Destination;
use windows::{
    core::HSTRING,
    Data::Xml::Dom::XmlDocument,
    UI::Notifications::{NotificationSetting, ToastNotification, ToastNotificationManager},
};

pub fn destination(args: &[String]) -> Option<Destination> {
    match args {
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

pub fn deliver(id: &str, title: &str, body: &str, dest: Destination) -> Result<(), String> {
    let send = || -> windows::core::Result<()> {
        let document = XmlDocument::new()?;
        let xml = format!(
            r#"<toast activationType="protocol" launch="serverdesk-notify://{}"><visual><binding template="ToastGeneric"><text/><text/></binding></visual></toast>"#,
            dest.page()
        );
        document.LoadXml(&HSTRING::from(xml))?;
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
