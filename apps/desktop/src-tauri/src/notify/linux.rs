//! 等待桌面通知服务返回通知 ID，保留会话连接以接收点击。
use notify_rust::{Notification, NotificationResponse};
use std::time::Duration;

pub async fn deliver(
    title: &str,
    body: &str,
    on_click: impl Fn() + Send + Sync + 'static,
) -> Result<(), String> {
    let lifetime = crate::approvals::APPROVAL_TTL;
    let mut notification = Notification::new();
    // 支持标记的通知服务会解析正文；这里始终按纯文本展示。
    let body = body
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    notification
        .appname("ServerDesk")
        .icon("serverdesk")
        .summary(title)
        .body(&body)
        .action("default", "打开 ServerDesk")
        .sound_name("dialog-warning")
        .timeout(lifetime);
    let handle = tokio::time::timeout(Duration::from_secs(5), notification.show_async())
        .await
        .map_err(|_| "桌面通知服务响应超时".to_string())?
        .map_err(|e| e.to_string())?;
    tokio::spawn(async move {
        let action = handle.wait_for_action_async(|response| {
            if matches!(response, NotificationResponse::Default) {
                on_click();
            }
        });
        let _ = tokio::time::timeout(lifetime, action).await;
    });
    Ok(())
}

pub async fn play_sound() -> Result<(), String> {
    // 首选桌面主题音；缺少声音主题时使用随应用分发的车铃录音。
    for (cmd, args, bundled) in [
        ("canberra-gtk-play", &["-i", "dialog-warning"][..], false),
        ("paplay", &["--file-format=wav"][..], true),
        ("aplay", &["-q", "-t", "wav"][..], true),
    ] {
        let play = async {
            use std::process::Stdio;
            use tokio::io::AsyncWriteExt;
            let mut child = tokio::process::Command::new(cmd)
                .args(args)
                .stdin(if bundled {
                    Stdio::piped()
                } else {
                    Stdio::null()
                })
                .kill_on_drop(true)
                .spawn()?;
            if let Some(mut input) = child.stdin.take() {
                input
                    .write_all(include_bytes!("../../../src/assets/bicycle-bell.wav"))
                    .await?;
            }
            child.wait().await
        };
        if matches!(tokio::time::timeout(Duration::from_secs(5), play).await, Ok(Ok(status)) if status.success())
        {
            return Ok(());
        }
    }
    Err("系统提示音播放失败，请检查播放器及音频输出设备".into())
}
