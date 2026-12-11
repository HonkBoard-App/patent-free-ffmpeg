// The proxy runs inside Chromium's processes, mostly sandboxed renderers, where it can't open files. What it has to say
// goes to stderr (Electron's --enable-logging shows it) and to the debugger stream (DebugView, or a debugger attached).
// Anything that would repeat on every packet is said once per process; the rest only with FFMPEG_MF_LOG set.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;

#[link(name = "kernel32")]
extern "system" {
    fn OutputDebugStringW(text: *const u16);
}

// Chromium starts sandboxed renderers without the browser's environment variables, so a diagnostic build can have the
// log switched on, and its file named, when it's compiled (ffmpeg-mf.cjs build --debug-log <file>).
const BUILT_LOG: Option<&str> = option_env!("FFMPEG_MF_DEBUG_LOGFILE");

pub fn verbose() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| BUILT_LOG.is_some() || std::env::var_os("FFMPEG_MF_LOG").is_some())
}

/// Lines appended to a file too (FFMPEG_MF_LOGFILE, or the diagnostic build's). Opened at the first line, which in
/// a renderer is the warm-up, before the sandbox closes in; the handle goes on working after.
fn file() -> Option<&'static std::sync::Mutex<std::fs::File>> {
    static F: OnceLock<Option<std::sync::Mutex<std::fs::File>>> = OnceLock::new();
    F.get_or_init(|| {
        let p = std::env::var_os("FFMPEG_MF_LOGFILE").or_else(|| BUILT_LOG.map(Into::into))?;
        std::fs::OpenOptions::new().create(true).append(true).open(p).ok().map(std::sync::Mutex::new)
    })
    .as_ref()
}

pub fn line(msg: &str) {
    use std::io::Write;
    let text = format!("[ffmpeg-mf {}] {}\n", std::process::id(), msg);
    if let Some(f) = file() {
        if let Ok(mut f) = f.lock() {
            let _ = f.write_all(text.as_bytes());
        }
    }
    // A sandboxed renderer may have no stderr; writing to it then fails quietly, and that's fine.
    let _ = std::io::stderr().write_all(text.as_bytes());
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe { OutputDebugStringW(wide.as_ptr()) }
}

/// One line per process for each kind of problem (`bit` names it), however often it happens.
pub fn once(bit: u32, msg: &str) {
    static SAID: AtomicU64 = AtomicU64::new(0);
    let mask = 1u64 << (bit & 63);
    if SAID.fetch_or(mask, Ordering::Relaxed) & mask == 0 {
        line(msg);
    }
}

macro_rules! debug {
    ($($a:tt)*) => { if $crate::log::verbose() { $crate::log::line(&format!($($a)*)); } };
}
pub(crate) use debug;

// Which `once` line is which.
pub const ONCE_LAYOUT: u32 = 0;
pub const ONCE_REAL: u32 = 1;
pub const ONCE_MF: u32 = 2;
pub const ONCE_AAC_LIMIT: u32 = 3;
pub const ONCE_AAC_FAIL: u32 = 4;
pub const ONCE_H264_FAIL: u32 = 5;
pub const ONCE_H264_FORMAT: u32 = 6;
pub const ONCE_ADTS_BLOCKS: u32 = 7;
pub const ONCE_AAC_PCM16: u32 = 8;
pub const ONCE_H264_QUEUE: u32 = 9;
