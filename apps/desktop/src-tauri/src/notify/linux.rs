//! 等待桌面通知服务返回通知 ID，保留会话连接以接收点击。
use notify_rust::{Hint, Notification, NotificationResponse};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncWriteExt;

fn silent_notification(title: &str, body: &str) -> Notification {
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
        .hint(Hint::SuppressSound(true))
        .timeout(crate::approvals::APPROVAL_TTL);
    notification
}

pub async fn deliver(
    title: &str,
    body: &str,
    on_click: impl Fn() + Send + Sync + 'static,
) -> Result<(), String> {
    let lifetime = crate::approvals::APPROVAL_TTL;
    let notification = silent_notification(title, body);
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

pub async fn play_sound(wav: std::borrow::Cow<'static, [u8]>) -> Result<(), String> {
    // 所有播放器共用同一份音频和超时预算。pw-play 的「-」接收裸 PCM，
    // 通过 /dev/stdin 打开才能让它按 WAV 头识别采样率和声道。
    let deadline = tokio::time::Instant::now() + Duration::from_secs(11);
    for (cmd, args) in [
        ("paplay", &[][..]),
        ("pw-play", &["/dev/stdin"][..]),
        ("aplay", &["-q", "-t", "wav"][..]),
    ] {
        let play = async {
            let mut child = tokio::process::Command::new(cmd)
                .args(args)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .spawn()?;
            if let Some(mut input) = child.stdin.take() {
                input.write_all(&wav).await?;
            }
            child.wait().await
        };
        match tokio::time::timeout_at(deadline, play).await {
            Ok(Ok(status)) if status.success() => return Ok(()),
            Err(_) => return Err("提示音播放超时".into()),
            _ => continue,
        }
    }
    Err("提示音播放失败，请检查 paplay、pw-play 或 aplay 及音频输出设备".into())
}

#[test]
fn notification_suppresses_desktop_sound_and_keeps_click_action() {
    let notification = silent_notification("测试", "<节点> & 路径");
    assert!(notification.hints.contains(&Hint::SuppressSound(true)));
    assert!(!notification
        .hints
        .iter()
        .any(|hint| matches!(hint, Hint::SoundName(_) | Hint::SoundFile(_))));
    assert_eq!(notification.body, "&lt;节点&gt; &amp; 路径");
    assert_eq!(notification.actions, ["default", "打开 ServerDesk"]);
}
