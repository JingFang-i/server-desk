//! 精简桌面可能只有 PulseAudio 客户端库（也支持 pipewire-pulse），没有播放器命令。
//! Simple API 会阻塞到播放结束。放在可中止的子进程里，共用外部播放器的取消和超时。
use libloading::Library;
use std::ffi::{c_char, c_int, c_void};
use std::io::Read;
use std::ptr::{null, null_mut};

pub(super) const WORKER: &str = "--serverdesk-play-stdin";
pub(super) const OUTPUT_ERROR: i32 = 2;
const MAX_WAV: u64 = 44 + 22_050 * 2 * 8;

pub(crate) fn run_audio_worker_if_requested() {
    if std::env::args_os().nth(1).as_deref() != Some(std::ffi::OsStr::new(WORKER)) {
        return;
    }
    let mut wav = Vec::new();
    if std::io::stdin()
        .take(MAX_WAV + 1)
        .read_to_end(&mut wav)
        .is_err()
    {
        std::process::exit(1);
    }
    let Some((rate, pcm)) = samples(&wav) else {
        std::process::exit(1);
    };
    std::process::exit(match play(rate, pcm) {
        Ok(true) => 0,
        Ok(false) => OUTPUT_ERROR,
        Err(_) => 1,
    });
}

// 只接受应用生成的单声道 16 位小端 WAV 及内置音效。自行车铃有额外的 LIST 块。
pub(in crate::notify) fn samples(wav: &[u8]) -> Option<(u32, &[u8])> {
    let number = |bytes: &[u8]| Some(u32::from_le_bytes(bytes.get(..4)?.try_into().ok()?));
    if !(44..=MAX_WAV as usize).contains(&wav.len())
        || wav.get(..4)? != b"RIFF"
        || number(&wav[4..])? as usize != wav.len() - 8
        || wav.get(8..24)? != b"WAVEfmt \x10\0\0\0\x01\0\x01\0"
        || wav.get(32..36)? != b"\x02\0\x10\0"
    {
        return None;
    }
    let rate = number(&wav[24..])?;
    // 自定义提示音、鹈鹕叫声和自行车铃分别使用这三种采样率。
    if !matches!(rate, 22_050 | 24_000 | 44_100) || number(&wav[28..])? != rate * 2 {
        return None;
    }
    let mut chunk = &wav[36..];
    if chunk.starts_with(b"LIST") {
        let size = number(&chunk[4..])? as usize;
        chunk = chunk.get(8usize.checked_add(size)?.checked_add(size % 2)?..)?;
    }
    let data = chunk.get(8..)?;
    (chunk.starts_with(b"data")
        && number(&chunk[4..])? as usize == data.len()
        && !data.is_empty()
        && data.len() % 2 == 0)
        .then_some((rate, data))
}

#[repr(C)]
struct SampleSpec {
    format: c_int,
    rate: u32,
    channels: u8,
}

fn play(rate: u32, pcm: &[u8]) -> Result<bool, libloading::Error> {
    type New = unsafe extern "C" fn(
        *const c_char,
        *const c_char,
        c_int,
        *const c_char,
        *const c_char,
        *const SampleSpec,
        *const c_void,
        *const c_void,
        *mut c_int,
    ) -> *mut c_void;
    type Write = unsafe extern "C" fn(*mut c_void, *const c_void, usize, *mut c_int) -> c_int;
    type Drain = unsafe extern "C" fn(*mut c_void, *mut c_int) -> c_int;
    type Free = unsafe extern "C" fn(*mut c_void);
    const PA_STREAM_PLAYBACK: c_int = 1;
    const PA_SAMPLE_S16LE: c_int = 3;
    let spec = SampleSpec {
        format: PA_SAMPLE_S16LE,
        rate,
        channels: 1,
    };
    // SAFETY: 签名与 pulse/simple.h 对应。先解析全部符号，库、采样参数与 PCM
    // 在同步调用期间始终有效。只释放成功创建的流，写入或排空失败也会释放。
    unsafe {
        let lib = Library::new("libpulse-simple.so.0")?;
        let new = lib.get::<New>(b"pa_simple_new")?;
        let write = lib.get::<Write>(b"pa_simple_write")?;
        let drain = lib.get::<Drain>(b"pa_simple_drain")?;
        let free = lib.get::<Free>(b"pa_simple_free")?;
        let stream = new(
            null(),
            c"ServerDesk".as_ptr(),
            PA_STREAM_PLAYBACK,
            null(),
            c"提示音".as_ptr(),
            &spec,
            null(),
            null(),
            null_mut(),
        );
        if stream.is_null() {
            return Ok(false);
        }
        let ok = write(stream, pcm.as_ptr().cast(), pcm.len(), null_mut()) == 0
            && drain(stream, null_mut()) == 0;
        free(stream);
        Ok(ok)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_builtin_chimes_have_playable_samples() {
        for (name, wav) in crate::notify::chime::CHIMES {
            let (rate, pcm) = samples(wav).unwrap_or_else(|| panic!("{name}"));
            assert_eq!(rate, 44_100);
            assert_eq!(pcm.len(), wav.len() - if *name == "bell" { 78 } else { 44 });
        }
    }

    #[test]
    fn rejects_invalid_or_incomplete_audio() {
        let mut bell = crate::notify::chime::CHIMES[0].1.to_vec();
        for size in 0..80 {
            assert!(samples(&bell[..size]).is_none());
        }
        bell[40..44].fill(255);
        assert!(samples(&bell).is_none());
        assert!(samples(&vec![0; MAX_WAV as usize + 1]).is_none());
    }
}
