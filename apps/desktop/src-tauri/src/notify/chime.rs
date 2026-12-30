//! 审批、执行失败和意外断线分别选音。试听、首次提醒与重复提醒共用原生播放器。
mod preferences;
use crate::{approvals::Approvals, state::AppState, store::Store};
pub use preferences::AlertKind;
use preferences::{AlertPreferences, QuietHours};
use std::{sync::Arc, time::Duration};
use tauri::{AppHandle, Manager, State};
use tokio::{sync::Notify, time::Instant};

const META_CHIME: &str = "approval_chime";
const REMIND_AFTER: Duration = Duration::from_secs(30);
type Wav = std::borrow::Cow<'static, [u8]>;
const BELL: &[u8] = include_bytes!("../../../src/assets/bicycle-bell.wav");
#[cfg(target_os = "linux")]
const PELICAN_CALL: &[u8] = include_bytes!("../../../src/assets/pelican-call.wav");
pub(super) const CHIMES: &[(&str, &[u8])] = &[
    ("bell", BELL),
    (
        "dingdong",
        include_bytes!("../../assets/chimes/dingdong.wav"),
    ),
    ("coin", include_bytes!("../../assets/chimes/coin.wav")),
    ("scifi", include_bytes!("../../assets/chimes/scifi.wav")),
    ("bubble", include_bytes!("../../assets/chimes/bubble.wav")),
    ("tada", include_bytes!("../../assets/chimes/tada.wav")),
];

fn lookup(id: &str) -> Result<&'static [u8], String> {
    CHIMES
        .iter()
        .find(|(key, _)| *key == id)
        .map(|(_, wav)| *wav)
        .ok_or_else(|| "无法识别提示音，请重新选择".into())
}

fn save(store: &Store, id: &str) -> Result<(), String> {
    AlertKind::Approval.choose(store, id)
}

#[tauri::command]
pub fn get_alert_chime(state: State<'_, Arc<AppState>>) -> Result<Option<String>, String> {
    // 配置损坏时允许主窗口重新迁移。数据库读取失败则保留原值，等待重试。
    Ok(state
        .store
        .get_meta(META_CHIME)?
        .filter(|id| id == "custom" || lookup(id).is_ok()))
}

#[tauri::command]
pub fn set_alert_chime(app: AppHandle, chime: String) -> Result<(), String> {
    save(&app.state::<Arc<AppState>>().store, &chime)?;
    app.state::<Reminders>().configured.notify_one();
    Ok(())
}

// 旧版审批音色初始化会在锁屏时进行。新增的配置操作只对已解锁的主窗口开放。
fn require_settings(window: &tauri::WebviewWindow, state: &AppState) -> Result<(), String> {
    if window.label() != "main" || !state.vault.is_unlocked() {
        return Err("请先解锁主窗口再配置提醒".into());
    }
    Ok(())
}

#[tauri::command]
pub fn get_alert_preferences(
    window: tauri::WebviewWindow,
    state: State<'_, Arc<AppState>>,
) -> Result<AlertPreferences, String> {
    require_settings(&window, &state)?;
    AlertPreferences::load(&state.store)
}

#[tauri::command]
pub fn set_quiet_hours(
    window: tauri::WebviewWindow,
    state: State<'_, Arc<AppState>>,
    quiet: QuietHours,
) -> Result<(), String> {
    require_settings(&window, &state)?;
    quiet.save(&state.store)
}

#[tauri::command]
pub fn set_routine_chime(
    window: tauri::WebviewWindow,
    state: State<'_, Arc<AppState>>,
    kind: AlertKind,
    chime: String,
) -> Result<(), String> {
    require_settings(&window, &state)?;
    kind.routine()?.choose(&state.store, &chime)
}

#[tauri::command]
pub fn import_alert_chime(
    window: tauri::WebviewWindow,
    state: State<'_, Arc<AppState>>,
    kind: AlertKind,
    pcm: String,
) -> Result<(), String> {
    require_settings(&window, &state)?;
    kind.import(&state.store, &pcm)
}

#[tauri::command]
pub fn remove_alert_chime(
    window: tauri::WebviewWindow,
    state: State<'_, Arc<AppState>>,
    kind: AlertKind,
) -> Result<(), String> {
    require_settings(&window, &state)?;
    kind.remove(&state.store)
}

#[derive(Default)]
struct Reminders {
    arrived: Notify,
    interrupt: Notify,
    configured: Notify,
    playback: tokio::sync::Mutex<()>,
}

impl Reminders {
    // 只有首次从旧版升级时，主窗口才需要把已有选择从 localStorage 迁入。
    // 启动期间收到审批就短暂等待，后续播放与窗口生命周期无关。
    async fn selected(&self, store: &Store) -> Result<Wav, String> {
        if let Some(id) = store.get_meta(META_CHIME)? {
            return AlertKind::Approval.resolve(store, &id);
        }
        let _ = tokio::time::timeout(Duration::from_secs(2), self.configured.notified()).await;
        AlertKind::Approval.resolve(store, &AlertKind::Approval.choice(store)?)
    }

    // 所有待审批项共用一个定时器。新审批会立即唤醒等待并重算下次提醒时间。
    async fn wait(&self, queue: &Approvals, repeat: Option<Instant>) {
        let mut next = repeat;
        loop {
            if let Some(at) = next.take() {
                let _ = tokio::time::timeout_at(at, self.arrived.notified()).await;
            } else {
                self.arrived.notified().await;
            }
            if queue.pending_timer().is_some() {
                return;
            }
        }
    }
}

pub fn install(app: &AppHandle) {
    app.manage(Reminders::default());
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let reminders = app.state::<Reminders>();
        let state = app.state::<Arc<AppState>>();
        let mut repeat = None;
        loop {
            reminders.wait(&state.approvals, repeat).await;
            repeat = Some(Instant::now() + REMIND_AFTER);
            if let Err(error) = play_current(&app, Some(&state.approvals)).await {
                eprintln!("审批提示音播放失败：{error}");
            }
        }
    });
}

pub(super) fn arrived(app: &AppHandle) {
    let reminders = app.state::<Reminders>();
    reminders.interrupt.notify_waiters();
    reminders.arrived.notify_one();
}

/// 试听与测试通知也只读取已保存的选择。设备不可用时返回错误，不改用其他音效。
#[tauri::command]
pub async fn play_alert_sound(app: AppHandle) -> Result<(), String> {
    play_current(&app, None).await
}

#[cfg(target_os = "linux")]
#[derive(serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PelicanSound {
    Bell,
    Call,
}

/// AppImage 的 WebKitGTK 可能无法加载宿主机的 GStreamer 插件。
/// 互动音效仅接受鹈鹕窗口选择的两段内置音，不读取或更改用户的通知设置。
#[cfg(target_os = "linux")]
#[tauri::command]
pub async fn play_pelican_sound(
    window: tauri::WebviewWindow,
    sound: PelicanSound,
) -> Result<(), String> {
    if window.label() != crate::float::LABEL || !window.is_visible().unwrap_or(false) {
        return Err("请在鹈鹕窗口中播放互动音效".into());
    }
    let app = window.app_handle();
    let reminders = app.state::<Reminders>();
    // 点击不排队，审批到达时立即让出播放器。
    let Ok(_player) = reminders.playback.try_lock() else {
        return Ok(());
    };
    let interrupt = reminders.interrupt.notified();
    if app
        .state::<Arc<AppState>>()
        .approvals
        .pending_timer()
        .is_some()
    {
        return Ok(());
    }
    let wav = match sound {
        PelicanSound::Bell => BELL,
        PelicanSound::Call => PELICAN_CALL,
    };
    tokio::select! {
        _ = interrupt => Ok(()),
        result = play(app, Wav::Borrowed(wav)) => result,
    }
}

async fn play_current(app: &AppHandle, queue: Option<&Approvals>) -> Result<(), String> {
    let reminders = app.state::<Reminders>();
    let _player = reminders.playback.lock().await;
    let state = app.state::<Arc<AppState>>();
    let wav = reminders.selected(&state.store).await?;
    // 在等待试听结束、设置迁移或读取配置期间，用户可能已经处理了审批。
    if queue.is_some_and(|queue| queue.pending_timer().is_none()) {
        return Ok(());
    }

    if queue.is_some() {
        play(app, wav).await
    } else {
        tokio::select! {
            _ = reminders.interrupt.notified() => Ok(()),
            result = play(app, wav) => result,
        }
    }
}

#[tauri::command]
pub async fn play_routine_sound(
    app: AppHandle,
    window: tauri::WebviewWindow,
    kind: AlertKind,
) -> Result<(), String> {
    let reminders = app.state::<Reminders>();
    let _player = reminders.playback.lock().await;
    let state = app.state::<Arc<AppState>>();
    require_settings(&window, &state)?;
    let id = kind.routine()?.choice(&state.store)?;
    let wav = kind.resolve(&state.store, &id)?;
    tokio::select! {
        _ = reminders.interrupt.notified() => Ok(()),
        result = play(&app, wav) => result,
    }
}

fn routine_choice(
    store: &Store,
    kind: AlertKind,
    now: chrono::NaiveTime,
) -> Result<Option<String>, String> {
    let id = kind.routine()?.choice(store)?;
    if id == "off" || QuietHours::load(store)?.active(now)? {
        return Ok(None);
    }
    Ok(Some(id))
}

pub(super) fn quiet_now(store: &Store) -> Result<bool, String> {
    QuietHours::load(store)?.active(chrono::Local::now().time())
}

/// 返回是否应发送静音横幅。审批到达与显式试听独立于这里的免打扰策略。
pub(crate) async fn routine_alert(app: &AppHandle, kind: AlertKind) -> Result<bool, String> {
    let state = app.state::<Arc<AppState>>();
    if routine_choice(&state.store, kind, chrono::Local::now().time())?.is_none() {
        return Ok(false);
    }
    // 部分平台会等到整段音频播完才返回。横幅立即投递，声音独立播放。
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Err(error) = play_routine(&handle, kind).await {
            eprintln!("普通提醒播放失败：{error}");
        }
    });
    Ok(true)
}

async fn play_routine(app: &AppHandle, kind: AlertKind) -> Result<(), String> {
    let reminders = app.state::<Reminders>();
    // 播放器忙时不积压提醒。新审批到达可打断长音频。
    let Ok(_player) = reminders.playback.try_lock() else {
        return Ok(());
    };
    let interrupt = reminders.interrupt.notified();
    let state = app.state::<Arc<AppState>>();
    if state.approvals.pending_timer().is_some() {
        return Ok(());
    }
    let Some(id) = routine_choice(&state.store, kind, chrono::Local::now().time())? else {
        return Ok(());
    };
    let wav = kind.resolve(&state.store, &id)?;
    tokio::select! {
        _ = interrupt => Ok(()),
        result = play(app, wav) => result,
    }
}

async fn play(_app: &AppHandle, wav: Wav) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let (tx, rx) = tokio::sync::oneshot::channel();
        _app.run_on_main_thread(move || {
            let _ = tx.send(super::macos::play_sound(&wav));
        })
        .map_err(|e| e.to_string())?;
        rx.await.map_err(|_| "提示音播放调度中断".to_string())?
    }
    #[cfg(windows)]
    {
        super::windows::play_sound(wav).await
    }
    #[cfg(target_os = "linux")]
    {
        super::linux::play_sound(wav).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use tokio::sync::oneshot;

    #[cfg(target_os = "linux")]
    #[test]
    fn pelican_sounds_work_without_external_players() {
        for (wav, rate) in [(BELL, 44_100), (PELICAN_CALL, 24_000)] {
            let (actual, pcm) = crate::notify::linux::samples(wav).unwrap();
            assert_eq!(actual, rate);
            assert!(!pcm.is_empty());
        }
        assert!(serde_json::from_str::<PelicanSound>(r#""custom""#).is_err());
    }

    #[tokio::test]
    async fn builtin_sounds_survive_preference_round_trip() {
        let store = Store::open(Path::new(":memory:")).unwrap();
        let reminders = Reminders::default();
        assert_eq!(store.get_meta(META_CHIME).unwrap(), None);
        for (id, wav) in CHIMES {
            save(&store, id).unwrap();
            assert_eq!(store.get_meta(META_CHIME).unwrap().as_deref(), Some(*id));
            assert!(reminders.selected(&store).await.unwrap() == *wav);
            assert_eq!(&wav[..4], b"RIFF");
            let size = u32::from_le_bytes(wav[4..8].try_into().unwrap());
            assert_eq!(size as usize + 8, wav.len());
            assert_eq!(&wav[8..12], b"WAVE");
        }
        for invalid in ["", "Glass", "../coin.wav", "default"] {
            assert!(save(&store, invalid).is_err());
        }
        assert_eq!(store.get_meta(META_CHIME).unwrap().as_deref(), Some("tada"));
    }

    #[tokio::test]
    async fn quiet_hours_suppress_optional_alerts_but_not_approval_chimes() {
        use AlertKind::*;
        let store = Store::open(Path::new(":memory:")).unwrap();
        let time = chrono::NaiveTime::from_hms_opt(23, 0, 0).unwrap();
        let quiet: QuietHours =
            serde_json::from_str(r#"{"enabled":true,"start":"22:00","end":"08:00"}"#).unwrap();
        save(&store, "coin").unwrap();
        assert!(routine_choice(&store, Approval, time).is_err());
        assert!(routine_choice(&store, Failure, time).unwrap().is_none());
        Failure.choose(&store, "tada").unwrap();
        Disconnect.choose(&store, "scifi").unwrap();
        assert_eq!(
            routine_choice(&store, Failure, time).unwrap().as_deref(),
            Some("tada")
        );
        assert_eq!(
            routine_choice(&store, Disconnect, time).unwrap().as_deref(),
            Some("scifi")
        );
        quiet.save(&store).unwrap();
        assert!(routine_choice(&store, Failure, time).unwrap().is_none());
        assert!(routine_choice(&store, Disconnect, time).unwrap().is_none());
        assert!(Reminders::default().selected(&store).await.unwrap() == lookup("coin").unwrap());
        Approval
            .import(
                &store,
                &base64::Engine::encode(&base64::engine::general_purpose::STANDARD, [10u8; 80]),
            )
            .unwrap();
        assert_eq!(
            Reminders::default().selected(&store).await.unwrap()[44..],
            [10u8; 80]
        );
    }

    #[tokio::test]
    async fn early_approval_waits_for_migration_and_repeats_use_latest_choice() {
        let store = Store::open(Path::new(":memory:")).unwrap();
        let reminders = Reminders::default();
        let (first, _) = tokio::join!(reminders.selected(&store), async {
            tokio::task::yield_now().await;
            save(&store, "coin").unwrap();
            reminders.configured.notify_one();
        });
        assert!(first.unwrap() == lookup("coin").unwrap());
        save(&store, "bubble").unwrap();
        assert!(reminders.selected(&store).await.unwrap() == lookup("bubble").unwrap());
    }

    #[tokio::test]
    async fn reminders_stop_when_decided_or_cancelled_and_resume_on_arrival() {
        let queue = Approvals::default();
        let reminders = Reminders::default();
        let request = || {
            let (tx, rx) = oneshot::channel();
            let p = queue.create_with_preview("id", "测试", "测试", None, tx, Default::default());
            reminders.arrived.notify_one();
            (p.id, rx)
        };
        let wait =
            |at| tokio::time::timeout(Duration::from_millis(100), reminders.wait(&queue, at));
        let (id, _rx) = request();
        wait(None).await.unwrap();
        wait(Some(Instant::now())).await.unwrap();
        assert!(queue.decide(&id, false, 0).is_ok());
        assert!(wait(Some(Instant::now())).await.is_err());
        let (_, cancelled) = request();
        drop(cancelled);
        assert!(wait(None).await.is_err());
        let (_, _live) = request();
        wait(Some(Instant::now() + REMIND_AFTER)).await.unwrap();
    }
}
