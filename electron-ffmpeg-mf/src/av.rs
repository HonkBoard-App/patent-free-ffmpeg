// What the proxy knows about the FFmpeg inside Electron's free ffmpeg.dll: where the fields it touches sit in
// AVCodecContext, AVFrame and AVPacket, and the layout of FFmpeg's internal FFCodec, which is how a decoder is handed
// to libavcodec. They are facts about one exact build, read from its headers at FFmpeg revision FFMPEG_REVISION (the one
// Chromium 152.0.7977.130 pins in DEPS), and they change when Electron moves to another FFmpeg. So nothing here is used
// until `ready()` has checked that ffmpeg_real.dll is that very build and that its structs look the way these offsets
// say; if either check fails, the proxy steps aside and the free DLL works on alone, as if the proxy weren't there.

use crate::log;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::OnceLock;

/// The FFmpeg revision the offsets below were read from. ffmpeg-mf.cjs refuses to build against an Electron whose
/// Chromium pins another one (see the README, "Electron upgrades").
pub const FFMPEG_REVISION: &str = "2b68d2babae73714846961fb0ee47e3b3d2e39a9";

pub const AV_CODEC_ID_H264: i32 = 27;
pub const AV_CODEC_ID_MP3: i32 = 0x15001;
pub const AV_CODEC_ID_AAC: i32 = 0x15002;
pub const AVMEDIA_TYPE_UNKNOWN: i32 = -1;
pub const AVMEDIA_TYPE_VIDEO: i32 = 0;
pub const AVMEDIA_TYPE_AUDIO: i32 = 1;
pub const AV_SAMPLE_FMT_FLT: i32 = 3;
pub const AV_PIX_FMT_YUV420P: i32 = 0;
pub const AV_CHANNEL_ORDER_UNSPEC: i32 = 0;
pub const AV_CHANNEL_ORDER_NATIVE: i32 = 1;
pub const AV_NOPTS_VALUE: i64 = i64::MIN;
pub const AV_PKT_FLAG_KEY: i32 = 1;
pub const AV_PKT_FLAG_DISCARD: i32 = 4;
pub const FF_THREAD_FRAME: i32 = 1;
const FF_THREAD_SLICE: i32 = 2;
pub const AV_FRAME_FLAG_KEY: i32 = 1 << 1;
pub const AV_PICTURE_TYPE_I: i32 = 1;
pub const AV_PICTURE_TYPE_P: i32 = 2;
pub const AVCOL_RANGE_MPEG: i32 = 1;
pub const AVCOL_RANGE_JPEG: i32 = 2;
pub const AV_CODEC_FLAG2_SKIP_MANUAL: i32 = 1 << 29;
pub const AV_PKT_DATA_SKIP_SAMPLES: i32 = 11;
pub const AV_CODEC_CAP_DELAY: i32 = 1 << 5;
pub const AV_CODEC_CAP_CHANNEL_CONF: i32 = 1 << 10;
const AV_PROFILE_UNKNOWN: i32 = -99;

// FFmpeg's error codes as Chromium's build of it returns them (Windows CRT errno values).
pub const AVERROR_EINVAL: i32 = -22;
pub const AVERROR_ENOMEM: i32 = -12;
pub const AVERROR_ENOSYS: i32 = -40;
pub const AVERROR_EXTERNAL: i32 = -0x2054_5845;
pub const AVERROR_INVALIDDATA: i32 = -0x4144_4E49;
pub const AVERROR_PATCHWELCOME: i32 = -0x4557_4150;

/// AVCodecContext (libavcodec/avcodec.h), byte offsets on x64.
pub mod ctx {
    pub const AV_CLASS: usize = 0;
    pub const CODEC_TYPE: usize = 12;
    pub const CODEC_ID: usize = 24;
    pub const PRIV_DATA: usize = 32;
    pub const BIT_RATE: usize = 56;
    pub const EXTRADATA: usize = 72;
    pub const EXTRADATA_SIZE: usize = 80;
    pub const FLAGS2: usize = 68;
    pub const TIME_BASE: usize = 84;
    pub const PKT_TIMEBASE: usize = 92;
    pub const WIDTH: usize = 112;
    pub const HEIGHT: usize = 116;
    pub const CODED_WIDTH: usize = 120;
    pub const CODED_HEIGHT: usize = 124;
    pub const SAMPLE_ASPECT_RATIO: usize = 128;
    pub const PIX_FMT: usize = 136;
    pub const SW_PIX_FMT: usize = 140;
    /// Then color_trc and colorspace, read and written together with it as three ints.
    pub const COLOR_PRIMARIES: usize = 144;
    pub const COLOR_RANGE: usize = 156;
    pub const REFS: usize = 168;
    pub const GET_FORMAT: usize = 192;
    pub const KEYINT_MIN: usize = 328;
    pub const GOP_SIZE: usize = 332;
    pub const SAMPLE_RATE: usize = 344;
    pub const SAMPLE_FMT: usize = 348;
    pub const CH_ORDER: usize = 352;
    pub const CH_NB: usize = 356;
    pub const CH_MASK: usize = 360;
    pub const FRAME_SIZE: usize = 376;
    pub const GET_BUFFER2: usize = 408;
    pub const QMIN: usize = 436;
    pub const QMAX: usize = 440;
    pub const THREAD_COUNT: usize = 656;
    pub const THREAD_TYPE: usize = 660;
    pub const EXECUTE: usize = 672;
    pub const EXECUTE2: usize = 680;
    pub const PROFILE: usize = 688;
    pub const LEVEL: usize = 692;
    pub const LOWRES: usize = 720;
}

/// AVFrame (libavutil/frame.h).
pub mod frm {
    pub const DATA: usize = 0;
    pub const LINESIZE: usize = 64;
    pub const EXTENDED_DATA: usize = 96;
    pub const WIDTH: usize = 104;
    pub const HEIGHT: usize = 108;
    pub const NB_SAMPLES: usize = 112;
    pub const FORMAT: usize = 116;
    pub const PICT_TYPE: usize = 120;
    pub const SAMPLE_ASPECT_RATIO: usize = 124;
    pub const PTS: usize = 136;
    pub const PKT_DTS: usize = 144;
    pub const TIME_BASE: usize = 152;
    pub const SAMPLE_RATE: usize = 180;
    pub const FLAGS: usize = 276;
    pub const COLOR_RANGE: usize = 280;
    /// Then color_trc and colorspace, as in the context.
    pub const COLOR_PRIMARIES: usize = 284;
    pub const BEST_EFFORT_TIMESTAMP: usize = 304;
    pub const CH_ORDER: usize = 384;
    pub const CH_NB: usize = 388;
    pub const CH_MASK: usize = 392;
}

/// AVPacket (libavcodec/packet.h).
pub mod pkt {
    pub const PTS: usize = 8;
    pub const DTS: usize = 16;
    pub const DATA: usize = 24;
    pub const SIZE: usize = 32;
    pub const STREAM_INDEX: usize = 36;
    pub const FLAGS: usize = 40;
    pub const POS: usize = 72;
    pub const TIME_BASE: usize = 96;
}

pub unsafe fn rd<T: Copy>(base: *mut c_void, off: usize) -> T {
    std::ptr::read_unaligned((base as *const u8).add(off) as *const T)
}
pub unsafe fn wr<T>(base: *mut c_void, off: usize, v: T) {
    std::ptr::write_unaligned((base as *mut u8).add(off) as *mut T, v)
}

/// Extradata as a byte slice (empty when there is none).
pub unsafe fn extradata<'a>(avctx: *mut c_void) -> &'a [u8] {
    let p: *const u8 = rd(avctx, ctx::EXTRADATA);
    let n: i32 = rd(avctx, ctx::EXTRADATA_SIZE);
    if p.is_null() || n <= 0 {
        &[]
    } else {
        std::slice::from_raw_parts(p, n as usize)
    }
}

pub type GetBuffer2 = unsafe extern "C" fn(*mut c_void, *mut c_void, i32) -> i32;

/// FFmpeg's FFCodec (libavcodec/codec_internal.h): the public AVCodec, then the internal part libavcodec calls.
#[repr(C)]
pub struct FFCodec {
    pub name: *const u8,
    pub long_name: *const u8,
    pub kind: i32,
    pub id: i32,
    pub capabilities: i32,
    pub max_lowres: u8,
    pub pad: [u8; 3],
    pub priv_class: *const c_void,
    pub profiles: *const c_void,
    pub wrapper_name: *const u8,
    /// caps_internal:24, is_decoder:1, color_ranges:2, alpha_modes:2, cb_type:3 (FF_CODEC_CB_TYPE_DECODE is 0).
    pub bits: u32,
    pub priv_data_size: i32,
    pub update_thread_context: usize,
    pub update_thread_context_for_user: usize,
    pub defaults: usize,
    pub init: unsafe extern "C" fn(*mut c_void) -> i32,
    pub decode: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut i32, *mut c_void) -> i32,
    pub close: unsafe extern "C" fn(*mut c_void) -> i32,
    pub flush: unsafe extern "C" fn(*mut c_void),
    pub bsfs: usize,
    pub hw_configs: usize,
    pub codec_tags: usize,
    pub get_supported_config: usize,
    pub tail: [usize; 3],
}
unsafe impl Sync for FFCodec {}

const _: () = {
    assert!(std::mem::offset_of!(FFCodec, kind) == 16);
    assert!(std::mem::offset_of!(FFCodec, capabilities) == 24);
    assert!(std::mem::offset_of!(FFCodec, priv_class) == 32);
    assert!(std::mem::offset_of!(FFCodec, wrapper_name) == 48);
    assert!(std::mem::offset_of!(FFCodec, bits) == 56);
    assert!(std::mem::offset_of!(FFCodec, priv_data_size) == 60);
    assert!(std::mem::offset_of!(FFCodec, init) == 88);
    assert!(std::mem::offset_of!(FFCodec, decode) == 96);
    assert!(std::mem::offset_of!(FFCodec, flush) == 112);
    assert!(std::mem::offset_of!(FFCodec, get_supported_config) == 144);
    assert!(std::mem::size_of::<FFCodec>() == 176);
};

/// FF_CODEC_CAP_INIT_CLEANUP (close is called after a failed init, so it can free what init made) and is_decoder.
pub const DECODER_BITS: u32 = (1 << 1) | (1 << 24);

/// The free ffmpeg.dll, as loaded next to this one.
pub struct Real {
    pub base: usize,
    pub size: usize,
    pub find_decoder: unsafe extern "C" fn(i32) -> *const c_void,
    alloc_context3: unsafe extern "C" fn(*const c_void) -> *mut c_void,
    free_context: unsafe extern "C" fn(*mut *mut c_void),
    frame_alloc: unsafe extern "C" fn() -> *mut c_void,
    frame_free: unsafe extern "C" fn(*mut *mut c_void),
    frame_unref: unsafe extern "C" fn(*mut c_void),
    packet_side_data: unsafe extern "C" fn(*const c_void, i32, *mut usize) -> *const u8,
    packet_alloc: unsafe extern "C" fn() -> *mut c_void,
    packet_free: unsafe extern "C" fn(*mut *mut c_void),
}

#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryW(name: *const u16) -> *mut c_void;
    fn GetProcAddress(m: *mut c_void, name: *const u8) -> *mut c_void;
    fn GetModuleHandleExW(flags: u32, addr: *const u16, out: *mut *mut c_void) -> i32;
    fn GetModuleFileNameW(m: *mut c_void, buf: *mut u16, len: u32) -> u32;
    fn GetSystemDirectoryW(buf: *mut u16, len: u32) -> u32;
    fn GetModuleHandleW(name: *const u16) -> *mut c_void;
}

pub unsafe fn proc(m: *mut c_void, name: &str) -> *mut c_void {
    let mut n = name.as_bytes().to_vec();
    n.push(0);
    GetProcAddress(m, n.as_ptr())
}

unsafe fn system_path(name: &str) -> Option<Vec<u16>> {
    let mut dir = [0u16; 260];
    let n = GetSystemDirectoryW(dir.as_mut_ptr(), dir.len() as u32) as usize;
    if n == 0 || n >= dir.len() {
        return None;
    }
    let mut path: Vec<u16> = dir[..n].to_vec();
    path.extend(format!("\\{name}").encode_utf16());
    path.push(0);
    Some(path)
}

/// A System32 DLL, by full path, so nothing next to the app or on PATH can stand in for it.
pub unsafe fn load_system(name: &str) -> *mut c_void {
    match system_path(name) {
        Some(p) => LoadLibraryW(p.as_ptr()),
        None => null_mut(),
    }
}

/// A System32 DLL this process has already loaded, or loads now if it may. A sandboxed renderer can't open files once
/// Chromium has locked it down (not even to look at them), so the decoders' DLLs are loaded early (lib.rs, warm_up) and
/// found here by name; in a process that isn't locked down they load on first use.
pub unsafe fn system_module(name: &str) -> *mut c_void {
    let w: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    let m = GetModuleHandleW(w.as_ptr());
    if !m.is_null() {
        return m;
    }
    load_system(name)
}

/// A packet's side data of one kind (av_packet_get_side_data).
pub unsafe fn packet_side_data<'a>(packet: *mut c_void, kind: i32) -> Option<&'a [u8]> {
    let r = real()?;
    let mut n = 0usize;
    let p = (r.packet_side_data)(packet, kind, &mut n);
    (!p.is_null()).then(|| std::slice::from_raw_parts(p, n))
}

/// The real av_frame_unref: a frame we got a buffer for but couldn't fill must go back empty, or libavcodec's next
/// receive would find it still holding one.
pub unsafe fn frame_unref(frame: *mut c_void) {
    if let Some(r) = real() {
        (r.frame_unref)(frame);
    }
}

/// ffmpeg_real.dll's full path: the folder this DLL was loaded from, however long its path.
unsafe fn real_path() -> Option<Vec<u16>> {
    static ANCHOR: u8 = 0;
    let mut me = null_mut();
    // GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT
    if GetModuleHandleExW(0x4 | 0x2, &ANCHOR as *const u8 as *const u16, &mut me) == 0 {
        return None;
    }
    // A path that doesn't fit comes back cut short, filling the buffer: try again with a bigger one (Windows' longest
    // path is 32,767 characters).
    let mut len = 512;
    let mut buf = loop {
        let mut buf = vec![0u16; len];
        let n = GetModuleFileNameW(me, buf.as_mut_ptr(), len as u32) as usize;
        if n == 0 {
            return None;
        }
        if n < len {
            buf.truncate(n);
            break buf;
        }
        if len >= 32768 {
            return None;
        }
        len *= 2;
    };
    let cut = buf.iter().rposition(|&c| c == b'\\' as u16 || c == b'/' as u16)? + 1;
    buf.truncate(cut);
    buf.extend("ffmpeg_real.dll".encode_utf16());
    buf.push(0);
    Some(buf)
}

/// ffmpeg_real.dll: the copy Windows' loader already brought in for the exports forwarded to it (always there by the
/// time anything is called here), else the one beside this DLL.
fn real_module() -> Option<*mut c_void> {
    static M: OnceLock<usize> = OnceLock::new();
    if let Some(&m) = M.get() {
        return Some(m as *mut c_void);
    }
    unsafe {
        let name: Vec<u16> = "ffmpeg_real.dll".encode_utf16().chain(std::iter::once(0)).collect();
        let mut m = GetModuleHandleW(name.as_ptr());
        if m.is_null() {
            if let Some(path) = real_path() {
                m = LoadLibraryW(path.as_ptr());
            }
        }
        if m.is_null() {
            log::once(log::ONCE_REAL, "ffmpeg_real.dll could not be found");
            return None;
        }
        let _ = M.set(m as usize);
        Some(m)
    }
}

/// One of the free DLL's own functions, for the exports this DLL makes itself: each needs only its own counterpart, so
/// whatever else may be missing, they pass their calls on and the free DLL works as it would alone.
pub fn real_proc(name: &str) -> *mut c_void {
    match real_module() {
        Some(m) => unsafe { proc(m, name) },
        None => null_mut(),
    }
}

pub fn real() -> Option<&'static Real> {
    static R: OnceLock<Option<Real>> = OnceLock::new();
    R.get_or_init(|| unsafe {
        let m = real_module()?;
        let f = |n: &str| proc(m, n);
        let need = [
            f("avcodec_find_decoder"),
            f("avcodec_alloc_context3"),
            f("avcodec_free_context"),
            f("av_frame_alloc"),
            f("av_frame_free"),
            f("av_packet_alloc"),
            f("av_packet_free"),
            f("av_frame_unref"),
            f("av_packet_get_side_data"),
        ];
        if need.iter().any(|p| p.is_null()) {
            log::once(log::ONCE_REAL, "ffmpeg_real.dll lacks a function the proxy needs");
            return None;
        }
        let base = m as usize;
        let lfanew = rd::<u32>(m, 0x3c) as usize;
        let size = rd::<u32>(m, lfanew + 24 + 56) as usize;
        Some(Real {
            base,
            size,
            find_decoder: std::mem::transmute(need[0]),
            alloc_context3: std::mem::transmute(need[1]),
            free_context: std::mem::transmute(need[2]),
            frame_alloc: std::mem::transmute(need[3]),
            frame_free: std::mem::transmute(need[4]),
            packet_alloc: std::mem::transmute(need[5]),
            packet_free: std::mem::transmute(need[6]),
            frame_unref: std::mem::transmute(need[7]),
            packet_side_data: std::mem::transmute(need[8]),
        })
    })
    .as_ref()
}

impl Real {
    pub fn owns(&self, p: usize) -> bool {
        p >= self.base && p < self.base + self.size
    }
}

/// What identifies the free ffmpeg.dll this proxy was built against (written by ffmpeg-mf.cjs).
const REAL_STAMP: &str = env!("FFMPEG_MF_REAL_STAMP");
const REAL_IMAGE_SIZE: &str = env!("FFMPEG_MF_REAL_IMAGE_SIZE");

/// What `ffmpeg-mf.cjs check` reads out of the built DLL to tell that it is the proxy, and which free DLL it was made for.
#[used]
pub static ELECTRON_FFMPEG_MF: [u8; 200] = marker();

const fn marker() -> [u8; 200] {
    let parts: [&[u8]; 7] = [
        b"ELECTRON-FFMPEG-MF electron=",
        env!("FFMPEG_MF_ELECTRON").as_bytes(),
        b" real-sha256=",
        env!("FFMPEG_MF_REAL_SHA256").as_bytes(),
        b" ffmpeg=",
        FFMPEG_REVISION.as_bytes(),
        // A diagnostic build (logging compiled in) says so, and `ffmpeg-mf.cjs check` refuses it.
        match option_env!("FFMPEG_MF_DEBUG_LOGFILE") {
            Some(_) => b" debug-log",
            None => b"",
        },
    ];
    let mut out = [0u8; 200];
    let mut at = 0;
    let mut i = 0;
    while i < parts.len() {
        let p = parts[i];
        let mut j = 0;
        while j < p.len() && at < out.len() - 1 {
            out[at] = p[j];
            at += 1;
            j += 1;
        }
        i += 1;
    }
    out
}

/// True once ffmpeg_real.dll has been found to be the exact build the offsets above belong to, with the struct layout
/// they describe. Worked out once per process: neither can change while it runs.
pub fn ready() -> bool {
    static OK: OnceLock<bool> = OnceLock::new();
    *OK.get_or_init(|| unsafe {
        let Some(r) = real() else { return false };
        if let Err(why) = check(r) {
            log::once(log::ONCE_LAYOUT, &format!("staying out of the way: {why}"));
            return false;
        }
        log::debug!("ffmpeg_real.dll checked: the build and struct layout this proxy was made for");
        true
    })
}

unsafe fn check(r: &Real) -> Result<(), String> {
    let m = r.base as *mut c_void;
    let lfanew = rd::<u32>(m, 0x3c) as usize;
    let stamp = rd::<u32>(m, lfanew + 8);
    if stamp.to_string() != REAL_STAMP || r.size.to_string() != REAL_IMAGE_SIZE {
        return Err(format!("ffmpeg_real.dll is not the build this proxy was made for (stamp {stamp}, size {})", r.size));
    }
    // Fresh structs from the real DLL carry FFmpeg's defaults (libavcodec/options_table.h, libavutil/frame.c): each
    // offset used here must hold what FFmpeg puts there, pointers must point into the DLL.
    let c = (r.alloc_context3)(std::ptr::null());
    if c.is_null() {
        return Err("avcodec_alloc_context3 failed".into());
    }
    let ptr_in = |off: usize| r.owns(rd::<usize>(c, off));
    let ctx_ok = ptr_in(ctx::AV_CLASS)
        && rd::<i32>(c, ctx::CODEC_TYPE) == AVMEDIA_TYPE_UNKNOWN
        && rd::<i32>(c, ctx::CODEC_ID) == 0
        // "b" (200000) then "ab" (128000) both set bit_rate; with no codec given, the later one stays.
        && rd::<i64>(c, ctx::BIT_RATE) == 128_000
        && rd::<[i32; 2]>(c, ctx::TIME_BASE) == [0, 1]
        && rd::<[i32; 2]>(c, ctx::SAMPLE_ASPECT_RATIO) == [0, 1]
        && rd::<i32>(c, ctx::PIX_FMT) == -1
        && rd::<i32>(c, ctx::SW_PIX_FMT) == -1
        && rd::<[i32; 3]>(c, ctx::COLOR_PRIMARIES) == [2, 2, 2]
        && rd::<i32>(c, ctx::REFS) == 1
        && ptr_in(ctx::GET_FORMAT)
        && rd::<i32>(c, ctx::KEYINT_MIN) == 25
        && rd::<i32>(c, ctx::GOP_SIZE) == 12
        && rd::<i32>(c, ctx::SAMPLE_FMT) == -1
        && ptr_in(ctx::GET_BUFFER2)
        && rd::<i32>(c, ctx::QMIN) == 2
        && rd::<i32>(c, ctx::QMAX) == 31
        && rd::<i32>(c, ctx::THREAD_COUNT) == 1
        && rd::<i32>(c, ctx::THREAD_TYPE) == FF_THREAD_FRAME | FF_THREAD_SLICE
        && ptr_in(ctx::EXECUTE)
        && ptr_in(ctx::EXECUTE2)
        && rd::<i32>(c, ctx::PROFILE) == AV_PROFILE_UNKNOWN
        && rd::<i32>(c, ctx::LEVEL) == AV_PROFILE_UNKNOWN
        && rd::<i32>(c, ctx::LOWRES) == 0;
    let default_gb = rd::<usize>(c, ctx::GET_BUFFER2);
    let mut cc = c;
    (r.free_context)(&mut cc);
    if !ctx_ok {
        return Err("AVCodecContext doesn't have the layout this proxy expects".into());
    }
    let f = (r.frame_alloc)();
    if f.is_null() {
        return Err("av_frame_alloc failed".into());
    }
    let frame_ok = rd::<usize>(f, frm::EXTENDED_DATA) == f as usize + frm::DATA
        && rd::<i32>(f, frm::FORMAT) == -1
        && rd::<[i32; 2]>(f, frm::SAMPLE_ASPECT_RATIO) == [0, 1]
        && rd::<i64>(f, frm::PTS) == AV_NOPTS_VALUE
        && rd::<i64>(f, frm::PKT_DTS) == AV_NOPTS_VALUE
        && rd::<[i32; 2]>(f, frm::TIME_BASE) == [0, 1]
        && rd::<[i32; 3]>(f, frm::COLOR_PRIMARIES) == [2, 2, 2]
        && rd::<i64>(f, frm::BEST_EFFORT_TIMESTAMP) == AV_NOPTS_VALUE;
    let mut ff = f;
    (r.frame_free)(&mut ff);
    if !frame_ok {
        return Err("AVFrame doesn't have the layout this proxy expects".into());
    }
    let p = (r.packet_alloc)();
    if p.is_null() {
        return Err("av_packet_alloc failed".into());
    }
    let packet_ok = rd::<i64>(p, pkt::PTS) == AV_NOPTS_VALUE
        && rd::<i64>(p, pkt::DTS) == AV_NOPTS_VALUE
        && rd::<i64>(p, pkt::POS) == -1
        && rd::<[i32; 2]>(p, pkt::TIME_BASE) == [0, 1];
    let mut pp = p;
    (r.packet_free)(&mut pp);
    if !packet_ok {
        return Err("AVPacket doesn't have the layout this proxy expects".into());
    }
    // FFCodec as the free DLL itself lays it out, on one of its own decoders (MP3's): a decoder with the decode
    // callback (is_decoder set, cb_type FF_CODEC_CB_TYPE_DECODE), its name, type and id where AVCodec has them, and its
    // init, decode, close and flush (close and flush may be absent) pointing into the DLL.
    let mp3 = (r.find_decoder)(AV_CODEC_ID_MP3) as *mut c_void;
    if mp3.is_null() || !r.owns(mp3 as usize) {
        return Err("the free DLL's MP3 decoder isn't where it should be".into());
    }
    let code_in = |off: usize| r.owns(rd::<usize>(mp3, off));
    let maybe_in = |off: usize| rd::<usize>(mp3, off) == 0 || code_in(off);
    let name = rd::<*const u8>(mp3, 0);
    let named_mp3 = r.owns(name as usize) && std::slice::from_raw_parts(name, 3) == b"mp3";
    let bits: u32 = rd(mp3, std::mem::offset_of!(FFCodec, bits));
    let codec_ok = named_mp3
        && rd::<i32>(mp3, std::mem::offset_of!(FFCodec, kind)) == AVMEDIA_TYPE_AUDIO
        && rd::<i32>(mp3, std::mem::offset_of!(FFCodec, id)) == AV_CODEC_ID_MP3
        && (bits >> 24) & 1 == 1
        && bits >> 29 == 0
        && code_in(std::mem::offset_of!(FFCodec, init))
        && code_in(std::mem::offset_of!(FFCodec, decode))
        && maybe_in(std::mem::offset_of!(FFCodec, close))
        && maybe_in(std::mem::offset_of!(FFCodec, flush));
    if !codec_ok {
        return Err(format!("the free DLL's FFCodec doesn't have the layout this proxy expects (bits {bits:#x})"));
    }
    // Our own decoders, as libavcodec reads them: a context made for one takes its type and id, and private data of
    // the size it asks for (so FFCodec's public part and priv_data_size sit where this file says).
    for codec in [&crate::aac::CODEC, &crate::h264::CODEC] {
        let c = (r.alloc_context3)(codec as *const FFCodec as *const c_void);
        if c.is_null() {
            return Err("avcodec_alloc_context3 failed for our decoder".into());
        }
        let ok = rd::<i32>(c, ctx::CODEC_TYPE) == codec.kind && rd::<i32>(c, ctx::CODEC_ID) == codec.id && !rd::<*mut c_void>(c, ctx::PRIV_DATA).is_null();
        let mut cc = c;
        (r.free_context)(&mut cc);
        if !ok {
            return Err("FFCodec doesn't have the layout this proxy expects".into());
        }
    }
    DEFAULT_GET_BUFFER2.get_or_init(|| default_gb);
    Ok(())
}

/// FFmpeg's own frame allocator, the one a context starts with. A decoder opened with it is libavformat looking into a
/// file (avformat_find_stream_info), not a player: see h264.rs.
pub static DEFAULT_GET_BUFFER2: OnceLock<usize> = OnceLock::new();
