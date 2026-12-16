//! 提醒偏好只存在本机。每类保留一段原始 PCM，切换内置音色时仍可再次选用。
use super::{lookup, Store, Wav, META_CHIME};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use chrono::{NaiveTime, Timelike};
use serde::{Deserialize, Serialize};

const META_QUIET: &str = "notification_quiet_hours";
const RATE: u32 = 22_050;
const MAX_BYTES: usize = RATE as usize * 2 * 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AlertKind {
    Approval,
    Failure,
    Disconnect,
}

impl AlertKind {
    pub(super) fn routine(self) -> Result<Self, String> {
        match self {
            Self::Approval => Err("审批提醒始终开启".into()),
            _ => Ok(self),
        }
    }

    fn choice_key(self) -> &'static str {
        match self {
            Self::Approval => META_CHIME,
            Self::Failure => "failure_chime",
            Self::Disconnect => "disconnect_chime",
        }
    }

    fn audio_key(self) -> &'static str {
        match self {
            Self::Approval => "approval_chime_pcm",
            Self::Failure => "failure_chime_pcm",
            Self::Disconnect => "disconnect_chime_pcm",
        }
    }

    fn default_id(self) -> &'static str {
        match self {
            Self::Approval => "bell",
            _ => "off",
        }
    }

    pub(super) fn choice(self, store: &Store) -> Result<String, String> {
        Ok(store
            .get_meta(self.choice_key())?
            .unwrap_or_else(|| self.default_id().into()))
    }

    pub(super) fn choose(self, store: &Store, id: &str) -> Result<(), String> {
        if id == "off" {
            self.routine()?;
        } else {
            self.resolve(store, id)?;
        }
        store.set_meta(self.choice_key(), id)
    }

    pub(super) fn resolve(self, store: &Store, id: &str) -> Result<Wav, String> {
        if id != "custom" {
            return lookup(id).map(Into::into);
        }
        let data = store.get_meta(self.audio_key())?.unwrap_or_default();
        let pcm = read_pcm(&data)?;
        Ok(wav(&pcm).into())
    }

    pub(super) fn import(self, store: &Store, pcm: &str) -> Result<(), String> {
        read_pcm(pcm)?;
        store.set_meta_values(&[(self.audio_key(), pcm), (self.choice_key(), "custom")])
    }

    pub(super) fn remove(self, store: &Store) -> Result<(), String> {
        if self.choice(store)? == "custom" {
            store.set_meta_values(&[
                (self.audio_key(), ""),
                (self.choice_key(), self.default_id()),
            ])
        } else {
            store.set_meta(self.audio_key(), "")
        }
    }

    fn has_custom(self, store: &Store) -> Result<bool, String> {
        Ok(store
            .get_meta(self.audio_key())?
            .is_some_and(|data| !data.is_empty()))
    }
}

fn read_pcm(encoded: &str) -> Result<Vec<u8>, String> {
    if encoded.len() > MAX_BYTES.div_ceil(3) * 4 {
        return Err("提示音最长 8 秒".into());
    }
    let data = B64.decode(encoded).map_err(|_| "自定义音频编码无效")?;
    if data.len() > MAX_BYTES
        || data.len() % 2 != 0
        || data.len() < 2
        || data.iter().all(|b| *b == 0)
    {
        return Err("音频无效或无声，请重新导入".into());
    }
    Ok(data)
}

// 不把来自文件、网页或存储的容器头交给系统播放器。仅接受小端单声道 16 位采样。
fn wav(pcm: &[u8]) -> Vec<u8> {
    let size = pcm.len() as u32;
    let mut data = Vec::with_capacity(pcm.len() + 44);
    data.extend_from_slice(b"RIFF");
    data.extend_from_slice(&(size + 36).to_le_bytes());
    data.extend_from_slice(b"WAVEfmt ");
    data.extend_from_slice(&16u32.to_le_bytes());
    data.extend_from_slice(&1u16.to_le_bytes());
    data.extend_from_slice(&1u16.to_le_bytes());
    data.extend_from_slice(&RATE.to_le_bytes());
    data.extend_from_slice(&(RATE * 2).to_le_bytes());
    data.extend_from_slice(&2u16.to_le_bytes());
    data.extend_from_slice(&16u16.to_le_bytes());
    data.extend_from_slice(b"data");
    data.extend_from_slice(&size.to_le_bytes());
    data.extend_from_slice(pcm);
    data
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct QuietHours {
    enabled: bool,
    start: String,
    end: String,
}

impl Default for QuietHours {
    fn default() -> Self {
        Self {
            enabled: false,
            start: "22:00".into(),
            end: "08:00".into(),
        }
    }
}

impl QuietHours {
    pub(super) fn load(store: &Store) -> Result<Self, String> {
        match store.get_meta(META_QUIET)? {
            Some(s) => serde_json::from_str(&s).map_err(|_| "免打扰时段读取失败".into()),
            None => Ok(Self::default()),
        }
    }

    fn range(&self) -> Result<(u32, u32), String> {
        let minute = |s: &str| {
            NaiveTime::parse_from_str(s, "%H:%M")
                .ok()
                .filter(|t| t.format("%H:%M").to_string() == s)
                .map(|t| t.hour() * 60 + t.minute())
                .ok_or("免打扰时间格式应为 HH:MM")
        };
        Ok((minute(&self.start)?, minute(&self.end)?))
    }

    pub(super) fn save(&self, store: &Store) -> Result<(), String> {
        self.range()?;
        let raw = serde_json::to_string(self).map_err(|_| "无法保存免打扰时段")?;
        store.set_meta(META_QUIET, &raw)
    }

    pub(super) fn active(&self, now: NaiveTime) -> Result<bool, String> {
        if !self.enabled {
            return Ok(false);
        }
        let (start, end) = self.range()?;
        let minute = now.hour() * 60 + now.minute();
        // 包含开始分钟，不含结束分钟。开始与结束相同表示全天。
        Ok(if start < end {
            (start..end).contains(&minute)
        } else {
            minute >= start || minute < end
        })
    }
}

#[derive(Serialize)]
struct Custom {
    approval: bool,
    failure: bool,
    disconnect: bool,
}

#[derive(Serialize)]
pub struct AlertPreferences {
    failure: String,
    disconnect: String,
    quiet: QuietHours,
    custom: Custom,
}

impl AlertPreferences {
    pub(super) fn load(store: &Store) -> Result<Self, String> {
        use AlertKind::*;
        Ok(Self {
            failure: Failure.choice(store)?,
            disconnect: Disconnect.choice(store)?,
            quiet: QuietHours::load(store)?,
            custom: Custom {
                approval: Approval.has_custom(store)?,
                failure: Failure.has_custom(store)?,
                disconnect: Disconnect.has_custom(store)?,
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{AlertKind::*, *};
    use std::path::Path;

    #[test]
    fn custom_audio_is_per_kind_and_has_a_known_wav_header() {
        let store = Store::open(Path::new(":memory:")).unwrap();
        let prefs = AlertPreferences::load(&store).unwrap();
        assert_eq!(prefs.failure, "off");
        assert_eq!(prefs.disconnect, "off");
        assert!(!prefs.quiet.enabled);
        assert_eq!(Approval.choice(&store).unwrap(), "bell");
        assert!(Approval.choose(&store, "off").is_err());
        assert!(Approval.routine().is_err());
        let raw = vec![13u8; MAX_BYTES];
        Failure.import(&store, &B64.encode(&raw)).unwrap();
        assert_eq!(Failure.choice(&store).unwrap(), "custom");
        let wav = Failure.resolve(&store, "custom").unwrap();
        assert_eq!(&wav[..4], b"RIFF");
        assert_eq!(
            u32::from_le_bytes(wav[4..8].try_into().unwrap()) as usize + 8,
            wav.len()
        );
        assert_eq!(u32::from_le_bytes(wav[24..28].try_into().unwrap()), RATE);
        assert_eq!(&wav[44..], raw);
        #[cfg(target_os = "linux")]
        assert_eq!(crate::notify::linux::samples(&wav), Some((RATE, raw.as_slice())));
        #[cfg(target_os = "macos")]
        assert!((crate::notify::macos::decoded_duration(&wav) - 8.0).abs() < 0.001);
        assert!(Disconnect.choose(&store, "custom").is_err());
        assert!(AlertPreferences::load(&store).unwrap().custom.failure);
        Failure.choose(&store, "bubble").unwrap();
        Failure.remove(&store).unwrap();
        assert_eq!(Failure.choice(&store).unwrap(), "bubble");
        assert!(Failure.choose(&store, "custom").is_err());
        for kind in [Approval, Failure, Disconnect] {
            kind.import(&store, &B64.encode([2u8; 50])).unwrap();
            kind.remove(&store).unwrap();
            assert_eq!(kind.choice(&store).unwrap(), kind.default_id());
            assert!(!kind.has_custom(&store).unwrap());
        }
    }

    #[test]
    fn invalid_audio_never_replaces_a_working_choice() {
        let store = Store::open(Path::new(":memory:")).unwrap();
        Approval.choose(&store, "coin").unwrap();
        for audio in [
            String::new(),
            "非法编码".to_string(),
            B64.encode([1; 3]),
            B64.encode([0; 16]),
            B64.encode(vec![1; MAX_BYTES + 2]),
        ] {
            assert!(Approval.import(&store, &audio).is_err());
            assert_eq!(Approval.choice(&store).unwrap(), "coin");
        }
    }

    #[test]
    fn quiet_hours_cover_midnight_and_end_on_the_minute() {
        let store = Store::open(Path::new(":memory:")).unwrap();
        let mut q = QuietHours::default();
        let active = |q: &QuietHours, h, m| {
            q.active(NaiveTime::from_hms_opt(h, m, 59).unwrap())
                .unwrap()
        };
        assert!(!active(&q, 23, 5));
        q.enabled = true;
        assert!(active(&q, 22, 0));
        assert!(active(&q, 0, 0));
        assert!(active(&q, 7, 59));
        assert!(!active(&q, 8, 0));
        assert!(!active(&q, 21, 59));
        q.start = "07:00".into();
        assert!(active(&q, 7, 0));
        assert!(!active(&q, 8, 0));
        q.start = "08:00".into();
        assert!(active(&q, 8, 0));
        assert!(active(&q, 19, 45));
        q.save(&store).unwrap();
        assert_eq!(QuietHours::load(&store).unwrap(), q);
        for bad in ["24:00", "7:02", "00:60", " 8:00", ""] {
            q.end = bad.into();
            assert!(q.save(&store).is_err());
        }
        assert_eq!(QuietHours::load(&store).unwrap().end, "08:00");
    }
}
