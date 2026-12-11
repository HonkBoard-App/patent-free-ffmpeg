// An ffmpeg.dll for Electron on Windows. Electron's own ffmpeg.dll comes in two builds: the one in its npm package and
// app zip carries FFmpeg's AAC and H.264 decoders, whose patents are licensed per copy sold; the "free" build Electron
// publishes with each release leaves them out, and with it alone pages play H.264 video without a sound (AAC is most of
// the web's video sound) and .m4a files don't open. An app ships the free build, renamed ffmpeg_real.dll, with this one
// in front of it: electron.exe loads "ffmpeg.dll", gets this, and every function but six is forwarded straight to the
// real one by the export table itself (ffmpeg-mf.cjs writes the list from the free DLL at build time). The six:
//
// - avcodec_find_decoder: where the free DLL has no decoder for AAC or H.264, hand libavcodec ours, which pass the
//   compressed data to the decoders Windows itself has (Media Foundation), the way Firefox plays them. Microsoft
//   licenses those with Windows; nothing here decodes AAC or H.264 itself.
// - avcodec_parameters_to_context: fills in what libavformat leaves out about an AAC track when it has no AAC decoder.
// - av_log_set_level: Chromium calls it when a process starts its media library, which in a renderer is before the
//   sandbox closes in: the moment to get Media Foundation ready (warm_up).
// - av_read_frame, av_seek_frame, avformat_close_input: note each packet's trims where Chromium reads them from a file,
//   for the HE-AAC decoder, whose frames come out a packet late (trims.rs).
//
// Each one passes its call on to the free DLL's own function first, and each step aside is safe: on a PC without Media
// Foundation, or when ffmpeg_real.dll isn't the build this was made for, everything answers exactly as the free DLL
// would.

#![allow(clippy::missing_safety_doc)]

mod aac;
mod av;
mod bits;
mod h264;
mod log;
mod mf;
mod trims;

use std::ffi::c_void;
use std::ptr::null;
use std::sync::OnceLock;

/// The free DLL's own function of this name, looked up once (and again later if it wasn't found).
macro_rules! real_fn {
    ($name:literal, $ty:ty) => {{
        static F: OnceLock<usize> = OnceLock::new();
        let p = match F.get() {
            Some(&p) => p,
            None => {
                let p = av::real_proc($name) as usize;
                if p != 0 {
                    let _ = F.set(p);
                }
                p
            }
        };
        (p != 0).then(|| std::mem::transmute::<usize, $ty>(p))
    }};
}

/// Whether our AAC decoder is the one libavcodec gets: the free DLL has none, Windows has one, and the free DLL is the
/// build this proxy was made for.
fn aac_ours() -> bool {
    static OURS: OnceLock<bool> = OnceLock::new();
    *OURS.get_or_init(|| av::real().is_some_and(|r| unsafe { (r.find_decoder)(av::AV_CODEC_ID_AAC).is_null() }) && mf::AAC.present() && av::ready())
}

#[no_mangle]
pub unsafe extern "C" fn avcodec_find_decoder(id: i32) -> *const c_void {
    let Some(find) = real_fn!("avcodec_find_decoder", unsafe extern "C" fn(i32) -> *const c_void) else { return null() };
    let found = find(id);
    if !found.is_null() {
        return found;
    }
    let ours = match id {
        av::AV_CODEC_ID_AAC if mf::AAC.present() && av::ready() => &aac::CODEC,
        av::AV_CODEC_ID_H264 if mf::H264.present() && av::ready() => &h264::CODEC,
        _ => return found,
    };
    log::debug!("find_decoder({id:#x}): Windows' decoder");
    ours as *const av::FFCodec as *const c_void
}

#[no_mangle]
pub unsafe extern "C" fn avcodec_parameters_to_context(avctx: *mut c_void, par: *const c_void) -> i32 {
    let Some(to_ctx) = real_fn!("avcodec_parameters_to_context", unsafe extern "C" fn(*mut c_void, *const c_void) -> i32) else {
        return av::AVERROR_EXTERNAL;
    };
    let ret = to_ctx(avctx, par);
    if ret >= 0 && aac_ours() {
        aac::fill_params(avctx);
    }
    ret
}

#[no_mangle]
pub unsafe extern "C" fn av_log_set_level(level: i32) {
    if let Some(set) = real_fn!("av_log_set_level", unsafe extern "C" fn(i32)) {
        set(level);
    }
    warm_up();
}

#[no_mangle]
pub unsafe extern "C" fn av_read_frame(s: *mut c_void, packet: *mut c_void) -> i32 {
    let Some(read) = real_fn!("av_read_frame", unsafe extern "C" fn(*mut c_void, *mut c_void) -> i32) else { return av::AVERROR_EXTERNAL };
    let ret = read(s, packet);
    if ret >= 0 && !packet.is_null() && aac_ours() {
        trims::note_read(s, packet);
    }
    ret
}

#[no_mangle]
pub unsafe extern "C" fn av_seek_frame(s: *mut c_void, stream: i32, timestamp: i64, flags: i32) -> i32 {
    let Some(seek) = real_fn!("av_seek_frame", unsafe extern "C" fn(*mut c_void, i32, i64, i32) -> i32) else { return av::AVERROR_EXTERNAL };
    let ret = seek(s, stream, timestamp, flags);
    if ret >= 0 {
        trims::reset(s);
    }
    ret
}

#[no_mangle]
pub unsafe extern "C" fn avformat_close_input(s: *mut *mut c_void) {
    if !s.is_null() {
        trims::reset(*s);
    }
    if let Some(close) = real_fn!("avformat_close_input", unsafe extern "C" fn(*mut *mut c_void)) {
        close(s);
    }
}

#[link(name = "kernel32")]
extern "system" {
    fn GetCommandLineW() -> *const u16;
}

fn is_renderer() -> bool {
    unsafe {
        let p = GetCommandLineW();
        if p.is_null() {
            return false;
        }
        let mut n = 0;
        while *p.add(n) != 0 {
            n += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(p, n)).contains("--type=renderer")
    }
}

/// Renderers are where pages and the app's own windows decode media, and once Chromium has locked one down it can't
/// open files or start Media Foundation. So, while it still can: the decoders' DLLs loaded, Media Foundation started
/// and both class factories in hand. Making a decoder waits until a page needs one.
fn warm_up() {
    static DONE: OnceLock<()> = OnceLock::new();
    DONE.get_or_init(|| {
        if !is_renderer() {
            return;
        }
        log::debug!("renderer starting its media library");
        let ok = av::ready() && mf::warm();
        log::debug!("warmed up: {ok}");
    });
}
