// Windows' Media Foundation, called by hand: COM objects through their vtables, with the handful of GUIDs and flags the
// two decoders need (values from Microsoft's mfapi.h / mftransform.h / mferror.h). No crates, so the DLL stays small and
// is all our own code. Media Foundation starts once per process, and only when it works: a failure is tried again the
// next time a decoder is opened, never remembered.

use crate::av::system_module;
use crate::av::proc;
use crate::log;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::OnceLock;

pub type Hr = i32;

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Guid(pub u32, pub u16, pub u16, pub [u8; 8]);

const fn fourcc(x: u32) -> Guid {
    Guid(x, 0x0000, 0x0010, [0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71])
}

pub const IID_ICLASSFACTORY: Guid = Guid(0x00000001, 0, 0, [0xc0, 0, 0, 0, 0, 0, 0, 0x46]);
pub const IID_IMFTRANSFORM: Guid = Guid(0xbf94c121, 0x5b05, 0x4e6f, [0x80, 0x00, 0xba, 0x59, 0x89, 0x61, 0x41, 0x4d]);
pub const IID_IMF2DBUFFER: Guid = Guid(0x7dc9d5f9, 0x9ed9, 0x44ec, [0x9b, 0xbf, 0x06, 0x00, 0xbb, 0x58, 0x9f, 0xbb]);
pub const CLSID_MSAACDECMFT: Guid = Guid(0x32d186a7, 0x218f, 0x4c75, [0x88, 0x76, 0xdd, 0x77, 0x27, 0x3a, 0x89, 0x99]);
pub const CLSID_MSH264DECODERMFT: Guid = Guid(0x62ce7e72, 0x4c71, 0x4d20, [0xb1, 0x5d, 0x45, 0x28, 0x31, 0xa8, 0x7d, 0x9d]);

pub const MF_MT_MAJOR_TYPE: Guid = Guid(0x48eba18e, 0xf8c9, 0x4687, [0xbf, 0x11, 0x0a, 0x74, 0xc9, 0xf9, 0x6a, 0x8f]);
pub const MF_MT_SUBTYPE: Guid = Guid(0xf7e34c9a, 0x42e8, 0x4714, [0xb7, 0x4b, 0xcb, 0x29, 0xd7, 0x2c, 0x35, 0xe5]);
pub const MF_MT_AUDIO_NUM_CHANNELS: Guid = Guid(0x37e48bf5, 0x645e, 0x4c5b, [0x89, 0xde, 0xad, 0xa9, 0xe2, 0x9b, 0x69, 0x6a]);
pub const MF_MT_AUDIO_SAMPLES_PER_SECOND: Guid = Guid(0x5faeeae7, 0x0290, 0x4c31, [0x9e, 0x8a, 0xc5, 0x34, 0xf6, 0x8d, 0x9d, 0xba]);
pub const MF_MT_AUDIO_BITS_PER_SAMPLE: Guid = Guid(0xf2deb57f, 0x40fa, 0x4764, [0xaa, 0x33, 0xed, 0x4f, 0x2d, 0x1f, 0xf6, 0x69]);
pub const MF_MT_AUDIO_CHANNEL_MASK: Guid = Guid(0x55fb5765, 0x644a, 0x4caf, [0x84, 0x79, 0x93, 0x89, 0x83, 0xbb, 0x15, 0x88]);
pub const MF_MT_FRAME_SIZE: Guid = Guid(0x1652c33d, 0xd6b2, 0x4012, [0xb8, 0x34, 0x72, 0x03, 0x08, 0x49, 0xa3, 0x7d]);
pub const MF_MT_DEFAULT_STRIDE: Guid = Guid(0x644b4e48, 0x1e02, 0x4516, [0xb0, 0xeb, 0xc0, 0x1c, 0xa9, 0xd4, 0x9a, 0xc6]);
pub const MF_MT_MINIMUM_DISPLAY_APERTURE: Guid = Guid(0xd7388766, 0x18fe, 0x48c6, [0xa1, 0x77, 0xee, 0x89, 0x48, 0x67, 0xc8, 0xc4]);
pub const MF_SAMPLE_CLEAN_POINT: Guid = Guid(0x9cdf01d8, 0xa0f0, 0x43ba, [0xb0, 0x77, 0xea, 0xa0, 0x6c, 0xbd, 0x72, 0x8a]);
pub const MF_MEDIA_TYPE_VIDEO: Guid = Guid(0x73646976, 0x0000, 0x0010, [0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71]);
pub const MF_VIDEO_FORMAT_H264: Guid = fourcc(u32::from_le_bytes(*b"H264"));
pub const MF_VIDEO_FORMAT_I420: Guid = fourcc(u32::from_le_bytes(*b"I420"));
pub const MF_VIDEO_FORMAT_IYUV: Guid = fourcc(u32::from_le_bytes(*b"IYUV"));
pub const MF_AUDIO_FORMAT_FLOAT: Guid = fourcc(3);

pub const MF_E_TRANSFORM_NEED_MORE_INPUT: Hr = 0xC00D6D72u32 as i32;
pub const MF_E_NOTACCEPTING: Hr = 0xC00D36B5u32 as i32;
pub const MF_E_TRANSFORM_STREAM_CHANGE: Hr = 0xC00D6D61u32 as i32;
pub const MFT_MESSAGE_COMMAND_FLUSH: u32 = 0;
pub const MFT_MESSAGE_COMMAND_DRAIN: u32 = 1;
pub const MFT_MESSAGE_NOTIFY_BEGIN_STREAMING: u32 = 0x1000_0000;
pub const MFT_MESSAGE_NOTIFY_END_STREAMING: u32 = 0x1000_0001;
pub const MFT_MESSAGE_NOTIFY_END_OF_STREAM: u32 = 0x1000_0002;
pub const MFT_MESSAGE_NOTIFY_START_OF_STREAM: u32 = 0x1000_0003;
pub const MFT_OUTPUT_STREAM_PROVIDES_SAMPLES: u32 = 0x100;
pub const MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES: u32 = 0x200;

pub unsafe fn vt(obj: *mut c_void, idx: usize) -> *const c_void {
    let table = *(obj as *const *const *const c_void);
    *table.add(idx)
}

/// Calls method `idx` of a COM object: `com!(obj, idx, (arg types), args...)`.
macro_rules! com {
    ($obj:expr, $idx:expr, ($($t:ty),*) $(, $a:expr)*) => {{
        let f: unsafe extern "system" fn(*mut c_void $(, $t)*) -> Hr = std::mem::transmute($crate::mf::vt($obj, $idx));
        f($obj $(, $a)*)
    }};
}
pub(crate) use com;

pub unsafe fn release(obj: *mut c_void) {
    if !obj.is_null() {
        let f: unsafe extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(vt(obj, 2));
        f(obj);
    }
}

pub const CODECAPI_AVDEC_NUM_WORKER_THREADS: Guid = Guid(0x9561c3e8, 0xea9e, 0x4435, [0x9b, 0x1e, 0xa9, 0x3e, 0x69, 0x18, 0x94, 0xd8]);
pub const MF_LOW_LATENCY: Guid = Guid(0x9c27891a, 0xed7a, 0x40e1, [0x88, 0xe8, 0xb2, 0x27, 0x27, 0xa0, 0x24, 0xee]);

/// Whether only the caller holds `obj` and what's in it: a decoder that keeps pictures it decoded into a caller's sample
/// as reference pictures holds the sample or its buffer, and handing that sample back for a new picture fails.
pub unsafe fn sole(sample: *mut c_void) -> bool {
    // AddRef and Release give the new count; each object's own, from its own vtable.
    let count = |obj: *mut c_void| -> u32 {
        let add: unsafe extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(vt(obj, 1));
        let rel: unsafe extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(vt(obj, 2));
        let n = add(obj);
        rel(obj);
        n - 1
    };
    if count(sample) != 1 {
        return false;
    }
    let mut buf = null_mut();
    if com!(sample, 40, (u32, *mut *mut c_void), 0, &mut buf) < 0 || buf.is_null() {
        return false;
    }
    // The sample's reference, and the one GetBufferByIndex just added.
    let n = count(buf);
    release(buf);
    n == 2
}

/// A used sample made like new for the next ProcessOutput: no data in its buffer, none of the last picture's attributes.
pub unsafe fn reset(sample: *mut c_void) {
    let mut buf = null_mut();
    if com!(sample, 40, (u32, *mut *mut c_void), 0, &mut buf) >= 0 && !buf.is_null() {
        com!(buf, 6, (u32), 0);
        release(buf);
    }
    com!(sample, 20, ());
    com!(sample, 36, (i64), 0);
    com!(sample, 38, (i64), 0);
}

pub unsafe fn query(obj: *mut c_void, iid: &Guid) -> *mut c_void {
    let mut out = null_mut();
    if com!(obj, 0, (*const Guid, *mut *mut c_void), iid, &mut out) < 0 {
        return null_mut();
    }
    out
}

// IMFAttributes, the base of media types and samples.
pub unsafe fn get_u32(t: *mut c_void, key: &Guid) -> Option<u32> {
    let mut v = 0u32;
    (com!(t, 7, (*const Guid, *mut u32), key, &mut v) >= 0).then_some(v)
}
pub unsafe fn get_u64(t: *mut c_void, key: &Guid) -> Option<u64> {
    let mut v = 0u64;
    (com!(t, 8, (*const Guid, *mut u64), key, &mut v) >= 0).then_some(v)
}
pub unsafe fn get_guid(t: *mut c_void, key: &Guid) -> Option<Guid> {
    let mut v = Guid(0, 0, 0, [0; 8]);
    (com!(t, 10, (*const Guid, *mut Guid), key, &mut v) >= 0).then_some(v)
}
pub unsafe fn get_blob(t: *mut c_void, key: &Guid, out: &mut [u8]) -> Option<usize> {
    let mut n = 0u32;
    (com!(t, 15, (*const Guid, *mut u8, u32, *mut u32), key, out.as_mut_ptr(), out.len() as u32, &mut n) >= 0).then_some(n as usize)
}
pub unsafe fn set_u32(t: *mut c_void, key: &Guid, v: u32) -> Hr {
    com!(t, 21, (*const Guid, u32), key, v)
}
pub unsafe fn set_u64(t: *mut c_void, key: &Guid, v: u64) -> Hr {
    com!(t, 22, (*const Guid, u64), key, v)
}
pub unsafe fn set_guid(t: *mut c_void, key: &Guid, v: &Guid) -> Hr {
    com!(t, 24, (*const Guid, *const Guid), key, v)
}

/// The parts of mfplat.dll the decoders use.
pub struct Platform {
    pub create_media_type: unsafe extern "system" fn(*mut *mut c_void) -> Hr,
    pub create_sample: unsafe extern "system" fn(*mut *mut c_void) -> Hr,
    pub create_memory_buffer: unsafe extern "system" fn(u32, *mut *mut c_void) -> Hr,
    pub init_from_wfx: unsafe extern "system" fn(*mut c_void, *const u8, u32) -> Hr,
}

pub fn platform() -> Option<&'static Platform> {
    static P: OnceLock<Platform> = OnceLock::new();
    if let Some(p) = P.get() {
        return Some(p);
    }
    let made = unsafe {
        let m = system_module("mfplat.dll");
        if m.is_null() {
            log::once(log::ONCE_MF, "Media Foundation isn't on this PC (a Windows N edition without the Media Feature Pack?)");
            return None;
        }
        let names = ["MFStartup", "MFCreateMediaType", "MFCreateSample", "MFCreateMemoryBuffer", "MFInitMediaTypeFromWaveFormatEx"];
        let f: Vec<*mut c_void> = names.iter().map(|n| proc(m, n)).collect();
        if f.iter().any(|p| p.is_null()) {
            log::once(log::ONCE_MF, "mfplat.dll lacks a function the decoders need");
            return None;
        }
        let startup: unsafe extern "system" fn(u32, u32) -> Hr = std::mem::transmute(f[0]);
        // MF_VERSION, MFSTARTUP_LITE (no sockets: nothing here reads from the network).
        let hr = startup(0x0002_0070, 1);
        if hr < 0 {
            log::debug!("MFStartup failed {hr:#x}; will try again");
            return None;
        }
        Platform {
            create_media_type: std::mem::transmute(f[1]),
            create_sample: std::mem::transmute(f[2]),
            create_memory_buffer: std::mem::transmute(f[3]),
            init_from_wfx: std::mem::transmute(f[4]),
        }
    };
    // Another thread may have got there first; its platform and this one are the same functions, and MFStartup only
    // counts up, so the spare start costs nothing.
    let _ = P.set(made);
    P.get()
}

/// A Windows decoder, made through its DLL's class factory directly (not CoCreateInstance: a sandboxed renderer has no
/// registry or COM apartment to go through, and this way it can only ever be Microsoft's own DLL in System32).
pub struct Kind {
    pub dll: &'static str,
    pub clsid: Guid,
    factory: OnceLock<usize>,
}

pub static AAC: Kind = Kind { dll: "msauddecmft.dll", clsid: CLSID_MSAACDECMFT, factory: OnceLock::new() };
pub static H264: Kind = Kind { dll: "msmpeg2vdec.dll", clsid: CLSID_MSH264DECODERMFT, factory: OnceLock::new() };

impl Kind {
    fn factory(&self) -> Option<*mut c_void> {
        if let Some(f) = self.factory.get() {
            return Some(*f as *mut c_void);
        }
        unsafe {
            let m = system_module(self.dll);
            if m.is_null() {
                log::once(log::ONCE_MF, &format!("{} isn't on this PC", self.dll));
                return None;
            }
            let gco = proc(m, "DllGetClassObject");
            if gco.is_null() {
                return None;
            }
            let gco: unsafe extern "system" fn(*const Guid, *const Guid, *mut *mut c_void) -> Hr = std::mem::transmute(gco);
            let mut f = null_mut();
            let hr = gco(&self.clsid, &IID_ICLASSFACTORY, &mut f);
            if hr < 0 || f.is_null() {
                log::debug!("{}: DllGetClassObject failed {hr:#x}; will try again", self.dll);
                return None;
            }
            if self.factory.set(f as usize).is_err() {
                release(f);
            }
        }
        self.factory.get().map(|f| *f as *mut c_void)
    }

    /// Whether this decoder can be had in this process: it and Media Foundation are loaded, or load now (a Windows N
    /// edition has neither until the Media Feature Pack is added).
    pub fn present(&self) -> bool {
        unsafe { !system_module("mfplat.dll").is_null() && !system_module(self.dll).is_null() }
    }

    /// A new decoder (an IMFTransform), or None if Media Foundation or this decoder can't be had right now.
    pub fn create(&self) -> Option<*mut c_void> {
        platform()?;
        let f = self.factory()?;
        unsafe {
            let mut t = null_mut();
            let hr = com!(f, 3, (*mut c_void, *const Guid, *mut *mut c_void), null_mut(), &IID_IMFTRANSFORM, &mut t);
            if hr < 0 || t.is_null() {
                log::debug!("{}: CreateInstance failed {hr:#x}", self.dll);
                return None;
            }
            Some(t)
        }
    }
}

/// Everything a decoder needs that a locked-down renderer couldn't get later (lib.rs, warm_up).
pub fn warm() -> bool {
    let p = platform().is_some();
    let a = AAC.factory().is_some();
    let h = H264.factory().is_some();
    p && a && h
}

/// MFT_OUTPUT_DATA_BUFFER.
#[repr(C)]
pub struct OutputBuffer {
    pub stream_id: u32,
    pub sample: *mut c_void,
    pub status: u32,
    pub events: *mut c_void,
}

/// MFT_OUTPUT_STREAM_INFO.
#[repr(C)]
#[derive(Default)]
pub struct OutputInfo {
    pub flags: u32,
    pub size: u32,
    pub alignment: u32,
}

pub unsafe fn output_info(mft: *mut c_void) -> OutputInfo {
    let mut info = OutputInfo::default();
    com!(mft, 7, (u32, *mut OutputInfo), 0, &mut info);
    info
}

pub unsafe fn message(mft: *mut c_void, msg: u32) -> Hr {
    com!(mft, 23, (u32, usize), msg, 0)
}

/// A sample holding a copy of `data`, at time `time` (100 ns units in MF; here whatever the caller passes, handed back
/// untouched on the output), or none when `time` is None.
pub unsafe fn input_sample(p: &Platform, data: &[u8], time: Option<i64>) -> Result<*mut c_void, Hr> {
    let mut buf = null_mut();
    let hr = (p.create_memory_buffer)(data.len() as u32, &mut buf);
    if hr < 0 {
        return Err(hr);
    }
    let mut ptr: *mut u8 = null_mut();
    let mut max = 0u32;
    let mut cur = 0u32;
    let hr = com!(buf, 3, (*mut *mut u8, *mut u32, *mut u32), &mut ptr, &mut max, &mut cur);
    if hr < 0 || ptr.is_null() || (max as usize) < data.len() {
        release(buf);
        return Err(if hr < 0 { hr } else { -1 });
    }
    std::ptr::copy_nonoverlapping(data.as_ptr(), ptr, data.len());
    com!(buf, 4, ());
    com!(buf, 6, (u32), data.len() as u32);
    let mut s = null_mut();
    let hr = (p.create_sample)(&mut s);
    if hr < 0 {
        release(buf);
        return Err(hr);
    }
    com!(s, 42, (*mut c_void), buf);
    release(buf);
    if let Some(t) = time {
        com!(s, 36, (i64), t);
    }
    Ok(s)
}

/// An empty sample with a buffer of `size` bytes, for a decoder that wants its output written into ours.
pub unsafe fn output_sample(p: &Platform, size: u32) -> Result<*mut c_void, Hr> {
    let mut buf = null_mut();
    let hr = (p.create_memory_buffer)(size, &mut buf);
    if hr < 0 {
        return Err(hr);
    }
    let mut s = null_mut();
    let hr = (p.create_sample)(&mut s);
    if hr < 0 {
        release(buf);
        return Err(hr);
    }
    com!(s, 42, (*mut c_void), buf);
    release(buf);
    Ok(s)
}

pub unsafe fn sample_time(s: *mut c_void) -> Option<i64> {
    let mut t = 0i64;
    (com!(s, 35, (*mut i64), &mut t) >= 0).then_some(t)
}

/// Reads a sample's bytes: `f` gets the data, how many bytes may be read from there, and when the buffer is a 2-D one,
/// its row pitch (negative for a picture stored bottom up, which the caller refuses).
pub unsafe fn with_bytes<R>(s: *mut c_void, f: impl FnOnce(*const u8, usize, Option<i32>) -> R) -> Option<R> {
    let mut buf = null_mut();
    if com!(s, 41, (*mut *mut c_void), &mut buf) < 0 || buf.is_null() {
        return None;
    }
    let two_d = query(buf, &IID_IMF2DBUFFER);
    let mut locked: Option<(*const u8, usize, Option<i32>)> = None;
    if !two_d.is_null() {
        let mut scan0: *mut u8 = null_mut();
        let mut pitch = 0i32;
        if com!(two_d, 3, (*mut *mut u8, *mut i32), &mut scan0, &mut pitch) >= 0 {
            // Rows padded to the pitch can run past the buffer's current length (its tightly packed size), not past
            // what was allocated.
            let mut len = 0u32;
            com!(buf, 7, (*mut u32), &mut len);
            locked = Some((scan0, len as usize, Some(pitch)));
        }
    }
    if locked.is_none() {
        let mut ptr: *mut u8 = null_mut();
        let mut max = 0u32;
        let mut cur = 0u32;
        if com!(buf, 3, (*mut *mut u8, *mut u32, *mut u32), &mut ptr, &mut max, &mut cur) >= 0 {
            locked = Some((ptr, cur as usize, None));
        }
    }
    let out = locked.map(|(p, n, pitch)| f(p, n, pitch));
    match locked {
        Some((_, _, Some(_))) => {
            com!(two_d, 4, ());
        }
        Some((_, _, None)) => {
            com!(buf, 4, ());
        }
        None => {}
    }
    release(two_d);
    release(buf);
    out
}
