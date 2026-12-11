// AAC through Windows' own decoder (Microsoft's AAC decoder MFT, msauddecmft.dll), handed to libavcodec as its "aac"
// decoder, so every way Chromium decodes AAC reaches it: <audio> and <video>, MSE, WebCodecs and decodeAudioData. It
// gives 32-bit float, interleaved, which is what Chromium asks for, at the stream's own rate and channel count: nothing is
// resampled, mixed down or rounded on the way.
//
// What Windows' decoder takes: AAC-LC and HE-AAC v1/v2, mono to 5.1, 8 to 48 kHz. Past that (7.1, 96 kHz, AAC Main or
// LTP) it refuses to open, the page's media element gets its decode error and the site moves on to another format, as it
// does in any browser without that codec.
//
// One packet in, its own frame out, as with FFmpeg's decoder. Windows' decoder hands each frame over only when the next
// packet arrives; Chromium cuts the container's trims (the encoder's priming at the start, its padding at the end) off
// whatever frame comes out with the packet that carries them, and a frame that comes out one packet late gets its
// neighbour's trim, which cuts sound out of the middle near the end and leaves the padding in. So each AAC-LC packet
// goes in twice, and the frame that comes out after the second copy is that packet's own. For AAC-LC the only thing
// carried from one frame to the next is that frame's own overlap half, which decoding it again leaves exactly as it
// was, so the next frame decodes as it would in an unbroken stream (checked sample for sample against FFmpeg's
// decoder). HE-AAC can't go in twice; its frames come out a packet late and are cut here (trims.rs).

use crate::av::{self, ctx, frm, pkt, rd, wr, FFCodec};
use crate::bits;
use crate::log;
use crate::mf::{self, com, Hr};
use crate::trims::{self, Trim};
use std::ffi::c_void;
use std::ptr::{null, null_mut};

/// A packet's trims, kept with its frame until the frame comes out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Cut {
    #[default]
    None,
    /// From the packet's own side data (a caller that reads files itself): cut here as libavcodec cuts, since nothing
    /// else will.
    Side { side: Option<(u32, u32)>, discard: bool },
    /// Noted where Chromium read the packet (trims.rs): Chromium cuts whatever comes out with the packet by this.
    Chromium(Trim),
}

struct Dec {
    mft: *mut c_void,
    rate: u32,
    channels: u32,
    mask: u64,
    provides: bool,
    out_size: u32,
    /// What the decoder handed over: 32-bit float, interleaved.
    pcm: Vec<u8>,
    /// Samples still to drop from the start: FAAC's priming, and the container's for callers that give the packets'
    /// side data (libavcodec's avci->skip_samples).
    skip: u32,
    /// Packets since opening or a flush: a packet's place in the stream, for trims::take.
    ordinal: u64,
    /// HE-AAC, frames a packet late: the trims of the packet whose frame the decoder holds.
    held_cut: Cut,
    /// Chromium's carried front trim, as it would stand had every frame come out with its own packet.
    carry: usize,
    /// Late frames, cut, waiting for a call whose output Chromium keeps.
    pending: Vec<u8>,
    /// The stream's rate in Chromium's config (the context's when opened), the unit of its trims.
    config_rate: u32,
    /// True until the first packet after opening or a flush.
    fresh: bool,
    /// The decoder hands each frame over one packet late (seen at the first packet; it always has so far).
    held: bool,
    /// HE-AAC (SBR, and PS): one copy per packet, frames one packet late (see feed).
    sbr: bool,
    /// HE-AAC: the next frame the decoder hands over was handed out already (by the first frame's twin).
    late: bool,
    /// AAC-LC: the next first copy's frame wasn't handed out yet (the twin gave nothing), so it's kept.
    keep_next: bool,
    setup: Setup,
}

/// How the decoder was set up, to make its twin the same way.
#[derive(Clone)]
struct Setup {
    asc: Vec<u8>,
    tries: Vec<(u32, u32)>,
    core_rate: u32,
    sbr: bool,
}

impl Drop for Dec {
    fn drop(&mut self) {
        unsafe { mf::release(self.mft) }
    }
}

/// HEAACWAVEINFO (a WAVEFORMATEX for WAVE_FORMAT_MPEG_HEAAC, raw AAC, then the AudioSpecificConfig), as a media type.
unsafe fn input_type(p: &mf::Platform, rate: u32, ch: u32, asc: &[u8]) -> Result<*mut c_void, Hr> {
    let mut blob = Vec::with_capacity(30 + asc.len());
    blob.extend_from_slice(&0x1610u16.to_le_bytes());
    blob.extend_from_slice(&(ch as u16).to_le_bytes());
    blob.extend_from_slice(&rate.to_le_bytes());
    blob.extend_from_slice(&(rate * ch * 2).to_le_bytes());
    blob.extend_from_slice(&1u16.to_le_bytes());
    blob.extend_from_slice(&16u16.to_le_bytes());
    blob.extend_from_slice(&((12 + asc.len()) as u16).to_le_bytes());
    // wPayloadType 0 (raw), wAudioProfileLevelIndication 0xFE (not given), wStructType 0, reserved.
    blob.extend_from_slice(&0u16.to_le_bytes());
    blob.extend_from_slice(&0xFEu16.to_le_bytes());
    blob.extend_from_slice(&0u16.to_le_bytes());
    blob.extend_from_slice(&0u16.to_le_bytes());
    blob.extend_from_slice(&0u32.to_le_bytes());
    blob.extend_from_slice(asc);
    let mut t = null_mut();
    let hr = (p.create_media_type)(&mut t);
    if hr < 0 {
        return Err(hr);
    }
    let hr = (p.init_from_wfx)(t, blob.as_ptr(), blob.len() as u32);
    if hr < 0 {
        mf::release(t);
        return Err(hr);
    }
    Ok(t)
}

fn default_mask(ch: u32) -> u64 {
    match ch {
        1 => 0x4,
        2 => 0x3,
        3 => 0x7,
        4 => 0x107,
        5 => 0x37,
        6 => 0x3f,
        _ => 0,
    }
}

/// Of the output types the decoder offers, the one to take: 32-bit float with every channel (it also offers 16-bit, and
/// for 5.1 a stereo mix down; the first type with the most channels wins). None when there's no float type at all: the
/// stream then fails to open rather than come out with fewer bits.
fn best_output(offers: &[(bool, u32, u32)]) -> Option<usize> {
    let mut best: Option<usize> = None;
    for (i, &(float, bits, ch)) in offers.iter().enumerate() {
        if float && bits == 32 && best.is_none_or(|b| ch > offers[b].2) {
            best = Some(i);
        }
    }
    best
}

/// Picks the output (best_output) and notes what it will be.
unsafe fn pick_output(d: &mut Dec) -> Result<(), Hr> {
    let mut types: Vec<*mut c_void> = Vec::new();
    let mut offers = Vec::new();
    loop {
        let mut t = null_mut();
        if com!(d.mft, 14, (u32, u32, *mut *mut c_void), 0, types.len() as u32, &mut t) < 0 || t.is_null() {
            break;
        }
        let float = mf::get_guid(t, &mf::MF_MT_SUBTYPE) == Some(mf::MF_AUDIO_FORMAT_FLOAT);
        offers.push((float, mf::get_u32(t, &mf::MF_MT_AUDIO_BITS_PER_SAMPLE).unwrap_or(0), mf::get_u32(t, &mf::MF_MT_AUDIO_NUM_CHANNELS).unwrap_or(0)));
        types.push(t);
    }
    let pick = best_output(&offers);
    let chosen = pick.map_or(null_mut(), |i| types[i]);
    for (i, &t) in types.iter().enumerate() {
        if Some(i) != pick {
            mf::release(t);
        }
    }
    if chosen.is_null() {
        log::once(log::ONCE_AAC_PCM16, &format!("Windows' AAC decoder offered no 32-bit float output ({offers:?}); not decoding"));
        return Err(av::AVERROR_EXTERNAL);
    }
    let hr = com!(d.mft, 16, (u32, *mut c_void, u32), 0, chosen, 0);
    if hr < 0 {
        mf::release(chosen);
        return Err(hr);
    }
    d.rate = mf::get_u32(chosen, &mf::MF_MT_AUDIO_SAMPLES_PER_SECOND).unwrap_or(0);
    d.channels = mf::get_u32(chosen, &mf::MF_MT_AUDIO_NUM_CHANNELS).unwrap_or(0);
    d.mask = mf::get_u32(chosen, &mf::MF_MT_AUDIO_CHANNEL_MASK).map(|m| m as u64).unwrap_or_else(|| default_mask(d.channels));
    if d.mask.count_ones() != d.channels {
        d.mask = default_mask(d.channels);
    }
    mf::release(chosen);
    let info = mf::output_info(d.mft);
    d.provides = info.flags & (mf::MFT_OUTPUT_STREAM_PROVIDES_SAMPLES | mf::MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES) != 0;
    // Room for the largest frame Windows' decoder gives (2048 samples of HE-AAC, 6 channels, float), at least.
    d.out_size = info.size.max(2048 * 6 * 4);
    log::debug!("aac out: rate={} ch={} mask={:#x} provides={} size={}", d.rate, d.channels, d.mask, d.provides, d.out_size);
    Ok(())
}

unsafe fn set_ctx_format(avctx: *mut c_void, d: &Dec) {
    wr::<i32>(avctx, ctx::SAMPLE_FMT, av::AV_SAMPLE_FMT_FLT);
    wr::<i32>(avctx, ctx::SAMPLE_RATE, d.rate as i32);
    wr::<i32>(avctx, ctx::CH_ORDER, if d.mask != 0 { av::AV_CHANNEL_ORDER_NATIVE } else { av::AV_CHANNEL_ORDER_UNSPEC });
    wr::<i32>(avctx, ctx::CH_NB, d.channels as i32);
    wr::<u64>(avctx, ctx::CH_MASK, d.mask);
}

unsafe extern "C" fn init(avctx: *mut c_void) -> i32 {
    if rd::<i32>(avctx, ctx::CODEC_ID) != av::AV_CODEC_ID_AAC || rd::<i32>(avctx, ctx::CODEC_TYPE) != av::AVMEDIA_TYPE_AUDIO {
        log::once(log::ONCE_LAYOUT, "AAC context isn't laid out as expected; not decoding");
        return av::AVERROR_EINVAL;
    }
    let rate: i32 = rd(avctx, ctx::SAMPLE_RATE);
    let ch: i32 = rd(avctx, ctx::CH_NB);
    let made;
    let mut asc = av::extradata(avctx);
    if asc.is_empty() {
        made = bits::asc_lc(rate.max(0) as u32, ch.max(1) as u32);
        asc = &made;
    }
    let parsed = bits::parse_asc(asc);
    log::debug!("aac init: rate={rate} ch={ch} asc={asc:02x?} parsed={parsed:?}");
    if let Some(a) = parsed {
        let out_rate = a.ext_rate.unwrap_or(a.rate);
        let channels = match a.channels {
            0 => 0,
            7 => 8,
            c if c <= 6 => c,
            _ => 99,
        };
        if out_rate > 48000 || a.rate > 48000 || channels > 6 {
            log::once(log::ONCE_AAC_LIMIT, &format!("AAC at {} Hz with channel configuration {} is past Windows' decoder (48 kHz, 5.1)", out_rate, a.channels));
            return av::AVERROR_PATCHWELCOME;
        }
    }
    // The context's rate and channels first (what Chromium's config says), then the AudioSpecificConfig's own.
    let mut tries: Vec<(u32, u32)> = Vec::new();
    if rate > 0 && ch > 0 {
        tries.push((rate as u32, ch as u32));
    }
    if let Some(a) = parsed {
        if a.channels > 0 {
            tries.push((a.rate, a.channels));
            if rate > 0 {
                tries.push((rate as u32, a.channels));
            }
        }
    }
    let setup = Setup { asc: asc.to_vec(), tries, core_rate: parsed.map_or(rate.max(0) as u32, |a| a.rate), sbr: parsed.is_some_and(|a| a.aot == 5 || a.aot == 29) };
    let mut d = match open(setup) {
        Ok(d) => d,
        Err(code) => return code,
    };
    d.config_rate = rate.max(0) as u32;
    set_ctx_format(avctx, &d);
    wr::<i32>(avctx, ctx::FRAME_SIZE, 1024);
    let pd: *mut c_void = rd(avctx, ctx::PRIV_DATA);
    wr::<*mut Dec>(pd, 0, Box::into_raw(d));
    0
}

/// A Windows AAC decoder set up for a stream (and again, the same way, for the first frame's twin: `first_frame`).
unsafe fn open(setup: Setup) -> Result<Box<Dec>, i32> {
    let Some(p) = mf::platform() else { return Err(av::AVERROR_EXTERNAL) };
    let Some(mft) = mf::AAC.create() else { return Err(av::AVERROR_EXTERNAL) };
    let mut d = Box::new(Dec {
        mft,
        rate: 0,
        channels: 0,
        mask: 0,
        provides: false,
        out_size: 0,
        pcm: Vec::new(),
        skip: 0,
        ordinal: 0,
        held_cut: Cut::None,
        carry: 0,
        pending: Vec::new(),
        config_rate: 0,
        fresh: true,
        held: true,
        sbr: setup.sbr,
        late: false,
        keep_next: false,
        setup,
    });
    let mut set = false;
    for &(r, c) in &d.setup.tries {
        if let Ok(t) = input_type(p, r, c, &d.setup.asc) {
            let hr = com!(d.mft, 15, (u32, *mut c_void, u32), 0, t, 0);
            mf::release(t);
            log::debug!("aac SetInputType rate={r} ch={c} hr={hr:#x}");
            if hr >= 0 {
                set = true;
                break;
            }
        }
    }
    if !set {
        log::once(log::ONCE_AAC_FAIL, &format!("Windows' AAC decoder wouldn't take this stream ({:?}, config {:02x?})", d.setup.tries, d.setup.asc));
        return Err(av::AVERROR_PATCHWELCOME);
    }
    if let Err(hr) = pick_output(&mut d) {
        log::once(log::ONCE_AAC_FAIL, &format!("Windows' AAC decoder gave no usable output ({hr:#x})"));
        return Err(av::AVERROR_EXTERNAL);
    }
    mf::message(d.mft, mf::MFT_MESSAGE_NOTIFY_BEGIN_STREAMING);
    mf::message(d.mft, mf::MFT_MESSAGE_NOTIFY_START_OF_STREAM);
    Ok(d)
}

unsafe fn dec_of<'a>(avctx: *mut c_void) -> Option<&'a mut Dec> {
    let pd: *mut c_void = rd(avctx, ctx::PRIV_DATA);
    if pd.is_null() {
        return None;
    }
    rd::<*mut Dec>(pd, 0).as_mut()
}

/// Takes everything the decoder has ready into `d.pcm` (or, with `keep` false, lets it go).
unsafe fn take_output(d: &mut Dec, keep: bool) -> Result<(), Hr> {
    let Some(p) = mf::platform() else { return Err(av::AVERROR_EXTERNAL) };
    loop {
        let own = if d.provides { null_mut() } else { mf::output_sample(p, d.out_size)? };
        let mut out = mf::OutputBuffer { stream_id: 0, sample: own, status: 0, events: null_mut() };
        let mut status = 0u32;
        let hr = com!(d.mft, 25, (u32, u32, *mut mf::OutputBuffer, *mut u32), 0, 1, &mut out, &mut status);
        mf::release(out.events);
        if hr == mf::MF_E_TRANSFORM_NEED_MORE_INPUT {
            mf::release(own);
            return Ok(());
        }
        if hr == mf::MF_E_TRANSFORM_STREAM_CHANGE {
            mf::release(own);
            log::debug!("aac stream change");
            pick_output(d)?;
            continue;
        }
        if hr < 0 {
            mf::release(own);
            return Err(hr);
        }
        if keep && !out.sample.is_null() {
            mf::with_bytes(out.sample, |ptr, n, _| d.pcm.extend_from_slice(std::slice::from_raw_parts(ptr, n)));
        }
        if out.sample != own {
            mf::release(out.sample);
        }
        mf::release(own);
    }
}

unsafe fn put(d: &mut Dec, p: &mf::Platform, data: &[u8], keep: bool) -> Result<(), Hr> {
    let s = mf::input_sample(p, data, None)?;
    let mut hr = com!(d.mft, 24, (u32, *mut c_void, u32), 0, s, 0);
    if hr == mf::MF_E_NOTACCEPTING {
        take_output(d, keep)?;
        hr = com!(d.mft, 24, (u32, *mut c_void, u32), 0, s, 0);
    }
    mf::release(s);
    if hr < 0 {
        return Err(hr);
    }
    take_output(d, keep)
}

/// One packet in, its own frame into `d.pcm`.
///
/// AAC-LC: the first copy pushes out the frame before (already handed over, so let go), the second this one's.
///
/// HE-AAC can't take a second copy: SBR's filter banks remember the core decoder's last output, which a repeated frame
/// changes, and the next frame would come out different (measured: up to 0.035 against FFmpeg, where one copy matches
/// to 2e-8). Nor can it be made to hand a frame over early: a drain does (once), but the frames after it come out up to
/// 0.04 off, for 28 frames; a fresh decoder given the last 32 packets and drained comes within 2e-10, at 3 ms a packet.
/// So each packet goes in once and its frame comes out with the next packet, or at the end of the stream
/// (AV_CODEC_CAP_DELAY), cut by its own packet's trims here (trims.rs, `late_out`). The first frame comes from a twin
/// decoder given the packet twice, so it's out on time with its packet, where its priming lands on it even without
/// the trims noted (MSE).
///
/// Whether the decoder holds frames back at all is seen at the first packet: if one comes out straight away, each
/// packet goes in once.
unsafe fn feed(d: &mut Dec, data: &[u8]) -> Result<(), Hr> {
    let Some(p) = mf::platform() else { return Err(av::AVERROR_EXTERNAL) };
    if std::mem::replace(&mut d.fresh, false) {
        put(d, p, data, true)?;
        d.held = d.pcm.is_empty();
        if !d.held {
            log::debug!("aac: Windows' decoder gives frames straight away");
            return Ok(());
        }
        first_frame(d, data);
        // An AudioSpecificConfig that doesn't say SBR is there (implicit signalling) is found out by the rate it comes out at.
        d.sbr = d.sbr || (d.rate != 0 && d.rate == 2 * d.setup.core_rate);
        log::debug!("aac: frames held back; {}", if d.sbr { "HE-AAC, one copy per packet" } else { "two copies per packet" });
        return Ok(());
    }
    if !d.held {
        return put(d, p, data, true);
    }
    if d.sbr {
        let late = std::mem::replace(&mut d.late, false);
        return put(d, p, data, !late);
    }
    // The first copy's frame is the one before: handed out already, unless the twin couldn't give the first frame.
    let keep = std::mem::replace(&mut d.keep_next, false);
    put(d, p, data, keep)?;
    put(d, p, data, true)
}

/// The first packet's frame, from a twin decoder set up the same way and given the packet twice; the real decoder keeps
/// its own state, and the copy of that frame it hands over with the next packet is let go (LC: the first of the two
/// copies; HE-AAC: `late`).
unsafe fn first_frame(d: &mut Dec, data: &[u8]) {
    // Without the twin's frame, the real decoder's copy of it is the one to keep: late, but not lost.
    d.late = false;
    d.keep_next = true;
    let Some(p) = mf::platform() else { return };
    let Ok(mut twin) = open(d.setup.clone()) else { return };
    twin.fresh = false;
    if put(&mut twin, p, data, true).is_err() || put(&mut twin, p, data, true).is_err() || twin.pcm.is_empty() {
        log::debug!("aac: the twin gave no first frame");
        return;
    }
    d.pcm = std::mem::take(&mut twin.pcm);
    (d.rate, d.channels, d.mask) = (twin.rate, twin.channels, twin.mask);
    d.late = true;
    d.keep_next = false;
}

/// FFmpeg's AAC decoder drops the 1024 samples of priming FAAC puts at the start, which FAAC signals nowhere but in the
/// encoder name it writes into a fill element of the first frame (libavcodec/aac/aacdec.c, decode_fill); here too, so
/// such files start where they did. Only a frame's first element is looked at: FAAC writes its name there.
fn faac_priming(frame: &[u8]) -> bool {
    let mut r = bits::Bits::new(frame);
    let (Some(6), Some(mut count)) = (r.u(3), r.u(4)) else { return false };
    if count == 15 {
        let Some(esc) = r.u(8) else { return false };
        count += esc;
        count -= 1;
    }
    // An extension payload: EXT_FILL (0), then 13 bits FFmpeg skips, then the text.
    let len = 8 * count as usize;
    if len < 4 + 13 + 7 * 8 || r.u(4) != Some(0) || r.u(13).is_none() {
        return false;
    }
    let mut text = Vec::new();
    for _ in 0..(len - 4 - 13) / 8 {
        match r.u(8) {
            Some(b) => text.push(b as u8),
            None => break,
        }
    }
    let Some(rest) = text.strip_prefix(b"libfaac ") else { return false };
    // sscanf("libfaac %d.%d"): digits, a dot, a digit.
    let digits = rest.iter().take_while(|c| c.is_ascii_digit()).count();
    digits > 0 && rest.get(digits) == Some(&b'.') && rest.get(digits + 1).is_some_and(|c| c.is_ascii_digit())
}

fn stride(d: &Dec) -> usize {
    4 * d.channels as usize
}

/// The samples of `d.pcm`, one frame from Windows' decoder, to keep, cut by the trims of the packet it belongs to.
/// `ours`: this cuts it by its packet's trims as Chromium would (Cut::Chromium), and Chromium's own cut is undone
/// (late_out); otherwise Chromium cuts it as it comes out. FAAC's priming, which FFmpeg's decoder drops itself, comes off here either way, as do side data's trims for
/// callers that don't cut themselves (AV_CODEC_FLAG2_SKIP_MANUAL unset), the way libavcodec/decode.c (discard_samples)
/// cuts them for its own decoders and not for one outside libavcodec.
unsafe fn cut_frame(avctx: *mut c_void, d: &mut Dec, cut: Cut, ours: bool) -> Option<std::ops::Range<usize>> {
    let st = stride(d);
    if st == 0 || d.pcm.len() < st {
        return None;
    }
    let n = d.pcm.len() / st;
    if rd::<i32>(avctx, ctx::FLAGS2) & av::AV_CODEC_FLAG2_SKIP_MANUAL != 0 {
        return Some(0..n);
    }
    let mut keep = match cut {
        Cut::Side { side, discard } => return trims::libav_cut(n, side, discard, &mut d.skip),
        _ => trims::libav_cut(n, None, false, &mut d.skip)?,
    };
    if ours {
        // Every frame, trims of its own or not: a front trim carried on from an earlier frame comes off it.
        let t = if let Cut::Chromium(t) = cut { t.at(d.config_rate, d.rate) } else { Trim::default() };
        let r = trims::chromium_cut(keep.len(), t, &mut d.carry)?;
        keep = keep.start + r.start..keep.start + r.end;
    }
    Some(keep)
}

/// Hands samples to libavcodec as one frame, in a buffer from the caller's own allocator, with `junk.0` frames of
/// silence before them and `junk.1` after: what Chromium will cut off this call's output by this packet's trims, whose
/// samples (a late frame's) were cut here already.
unsafe fn hand_out(avctx: *mut c_void, d: &mut Dec, frame: *mut c_void, got: *mut i32, pts: i64, samples: &[u8], junk: (usize, usize)) -> i32 {
    let st = stride(d);
    if st == 0 || samples.len() < st {
        return 0;
    }
    let n = samples.len() / st + junk.0 + junk.1;
    set_ctx_format(avctx, d);
    wr::<i32>(frame, frm::FORMAT, av::AV_SAMPLE_FMT_FLT);
    wr::<i32>(frame, frm::NB_SAMPLES, n as i32);
    wr::<i32>(frame, frm::SAMPLE_RATE, d.rate as i32);
    wr::<i32>(frame, frm::CH_ORDER, if d.mask != 0 { av::AV_CHANNEL_ORDER_NATIVE } else { av::AV_CHANNEL_ORDER_UNSPEC });
    wr::<i32>(frame, frm::CH_NB, d.channels as i32);
    wr::<u64>(frame, frm::CH_MASK, d.mask);
    wr::<i64>(frame, frm::PTS, pts);
    let Some(get_buffer) = rd::<Option<av::GetBuffer2>>(avctx, ctx::GET_BUFFER2) else { return av::AVERROR_EINVAL };
    let r = get_buffer(avctx, frame, 0);
    if r < 0 {
        return r;
    }
    let dst: *mut u8 = rd(frame, frm::DATA);
    if dst.is_null() {
        av::frame_unref(frame);
        return av::AVERROR_ENOMEM;
    }
    std::ptr::write_bytes(dst, 0, junk.0 * st);
    std::ptr::copy_nonoverlapping(samples.as_ptr(), dst.add(junk.0 * st), samples.len());
    std::ptr::write_bytes(dst.add(junk.0 * st + samples.len()), 0, junk.1 * st);
    *got = 1;
    0
}

/// The frame just out of a decoder whose frames are a packet late (`d.pcm`, cut by its own packet's trims `prev`), into
/// `d.pending`; then, unless Chromium throws away all of what comes out with this packet (`now`, its trims, all),
/// everything pending goes out, with the silence Chromium's cut by `now` takes off again, so Chromium's cutting changes
/// nothing and carries nothing on. A packet's front trims after the first are left to Chromium (AudioFileReader drops
/// them, FFmpegDemuxer cuts them), here as there.
unsafe fn late_out(avctx: *mut c_void, d: &mut Dec, frame: *mut c_void, got: *mut i32, pts: i64, prev: Cut, now: Cut) -> i32 {
    if let Some(keep) = cut_frame(avctx, d, prev, true) {
        let st = stride(d);
        d.pending.extend_from_slice(&d.pcm[keep.start * st..keep.end * st]);
    }
    d.pcm.clear();
    let now = match now {
        Cut::Chromium(t) => t.at(d.config_rate, d.rate),
        _ => Trim::default(),
    };
    if now.all || d.pending.is_empty() {
        return 0;
    }
    let pending = std::mem::take(&mut d.pending);
    let r = hand_out(avctx, d, frame, got, pts, &pending, (now.front as usize, now.back as usize));
    d.pending = pending;
    d.pending.clear();
    r
}

/// This packet's trims: its side data when it has any (a caller reading the file itself), else what av_read_frame
/// noted for it when Chromium read it (only looked up where frames may come out late: HE-AAC, or the first packet).
unsafe fn cut_of(d: &mut Dec, pk: *mut c_void, whole: &[u8]) -> Cut {
    let ordinal = d.ordinal;
    d.ordinal += 1;
    let side = av::packet_side_data(pk, av::AV_PKT_DATA_SKIP_SAMPLES).filter(|s| s.len() >= 10).map(|s| {
        (u32::from_le_bytes([s[0], s[1], s[2], s[3]]), u32::from_le_bytes([s[4], s[5], s[6], s[7]]))
    });
    let discard = rd::<i32>(pk, pkt::FLAGS) & av::AV_PKT_FLAG_DISCARD != 0;
    if side.is_some() || discard {
        return Cut::Side { side, discard };
    }
    if !(d.fresh || (d.held && d.sbr)) {
        return Cut::None;
    }
    match trims::take(whole, ordinal) {
        // Front trims past the first packet aren't the same for both of Chromium's readers: left to Chromium.
        Some(t) if ordinal > 0 => Cut::Chromium(Trim { front: 0, ..t }),
        Some(t) => Cut::Chromium(t),
        None => Cut::None,
    }
}

unsafe extern "C" fn decode(avctx: *mut c_void, frame: *mut c_void, got: *mut i32, pk: *mut c_void) -> i32 {
    *got = 0;
    let Some(d) = dec_of(avctx) else { return av::AVERROR_EINVAL };
    let data: *const u8 = rd(pk, pkt::DATA);
    let size: i32 = rd(pk, pkt::SIZE);
    let pts: i64 = rd(pk, pkt::PTS);
    if data.is_null() || size <= 0 {
        // End of the stream: HE-AAC's last frame is still in the decoder (LC's came out with its packet).
        if d.held && d.sbr && !d.fresh {
            mf::message(d.mft, mf::MFT_MESSAGE_COMMAND_DRAIN);
            // Right after the first packet, what's held is the frame its twin handed out already.
            let late = std::mem::replace(&mut d.late, false);
            if let Err(hr) = take_output(d, !late) {
                log::debug!("aac drain failed {hr:#x}");
            }
            d.fresh = true;
            let prev = std::mem::take(&mut d.held_cut);
            return late_out(avctx, d, frame, got, pts, prev, Cut::None).min(0);
        }
        return 0;
    }
    let whole = std::slice::from_raw_parts(data, size as usize);
    let cut = cut_of(d, pk, whole);
    // MSE's ADTS streams come with each frame's ADTS header on; Windows' decoder is set up for raw frames.
    let payload = match bits::strip_adts(whole) {
        Some(raw) => raw,
        None => {
            if bits::parse_adts(whole).is_some_and(|h| h.blocks > 0) {
                log::once(log::ONCE_ADTS_BLOCKS, "an ADTS frame with several raw data blocks went to the decoder as it was");
            }
            whole
        }
    };
    if faac_priming(payload) {
        d.skip = 1024;
    }
    let first = d.fresh;
    if let Err(hr) = feed(d, payload) {
        // A frame the decoder can't take is skipped, as FFmpeg's own decoder skips one it can't read.
        log::once(log::ONCE_AAC_FAIL, &format!("Windows' AAC decoder refused a frame ({hr:#x}, {size} bytes)"));
        d.pcm.clear();
        return size;
    }
    let r = if d.held && d.sbr {
        // HE-AAC: out came the previous packet's frame, or at the first packet its own from the twin (the decoder's
        // copy of it is let go), or if the twin gave none, nothing (the first frame comes next time). Every one of them
        // is cut here by its own packet's trims, the twin's too: Chromium's cut of it would carry a long priming on
        // into frames this cuts itself (an edit list's whole frames dropped), and count it twice.
        let own = if first && d.late {
            d.held_cut = Cut::None;
            cut
        } else {
            std::mem::replace(&mut d.held_cut, cut)
        };
        late_out(avctx, d, frame, got, pts, own, cut)
    } else {
        // This packet's own frame: AAC-LC, or HE-AAC from a decoder that gives frames straight away.
        match cut_frame(avctx, d, cut, false) {
            Some(keep) => {
                let mut pts = pts;
                let [num, den] = rd::<[i32; 2]>(avctx, ctx::PKT_TIMEBASE);
                if keep.start > 0 && pts != av::AV_NOPTS_VALUE && num > 0 && d.rate > 0 {
                    pts += (keep.start as i128 * den as i128 / (d.rate as i128 * num as i128)) as i64;
                }
                let st = stride(d);
                let pcm = std::mem::take(&mut d.pcm);
                let r = hand_out(avctx, d, frame, got, pts, &pcm[keep.start * st..keep.end * st], (0, 0));
                d.pcm = pcm;
                r
            }
            None => 0,
        }
    };
    d.pcm.clear();
    if r < 0 {
        r
    } else {
        size
    }
}

unsafe extern "C" fn close(avctx: *mut c_void) -> i32 {
    let pd: *mut c_void = rd(avctx, ctx::PRIV_DATA);
    if !pd.is_null() {
        let p: *mut Dec = rd(pd, 0);
        if !p.is_null() {
            drop(Box::from_raw(p));
            wr::<*mut Dec>(pd, 0, null_mut());
        }
    }
    0
}

unsafe extern "C" fn flush(avctx: *mut c_void) {
    if let Some(d) = dec_of(avctx) {
        mf::message(d.mft, mf::MFT_MESSAGE_COMMAND_FLUSH);
        mf::message(d.mft, mf::MFT_MESSAGE_NOTIFY_START_OF_STREAM);
        d.pcm.clear();
        d.pending.clear();
        d.fresh = true;
        d.late = false;
        d.keep_next = false;
        d.ordinal = 0;
        d.held_cut = Cut::None;
        d.carry = 0;
    }
}

pub static CODEC: FFCodec = FFCodec {
    // Chromium allows decoders by name ("aac"), and avformat_find_stream_info looks one up by this id.
    name: b"aac\0".as_ptr(),
    long_name: b"AAC (Windows Media Foundation)\0".as_ptr(),
    kind: av::AVMEDIA_TYPE_AUDIO,
    id: av::AV_CODEC_ID_AAC,
    // AV_CODEC_CAP_DELAY for HE-AAC's last frame (feed); for AAC-LC nothing is held back, as with FFmpeg's decoder.
    capabilities: av::AV_CODEC_CAP_DELAY | av::AV_CODEC_CAP_CHANNEL_CONF,
    max_lowres: 0,
    pad: [0; 3],
    priv_class: null(),
    profiles: null(),
    wrapper_name: b"mediafoundation\0".as_ptr(),
    bits: av::DECODER_BITS,
    priv_data_size: 8,
    update_thread_context: 0,
    update_thread_context_for_user: 0,
    defaults: 0,
    init,
    decode,
    close,
    flush,
    bsfs: 0,
    hw_configs: 0,
    codec_tags: 0,
    get_supported_config: 0,
    tail: [0; 3],
};

/// For libavformat's sake: with no AAC decoder in the free DLL, an MP4's AAC track keeps what its container says
/// (libavformat/isom.c): no sample format, and for HE-AAC v2 the core's one channel, where FFmpeg's decoder, run by
/// avformat_find_stream_info, would have said what comes out. Chromium makes its config from this, drops a track with no
/// sample format ("no supported streams"), and stops at frames that don't match the config (AudioFileReader::OnOutput,
/// the audio renderer). So it's said up front: float, and the rate and channels the AudioSpecificConfig says come out.
/// HE-AAC signalled implicitly (an AAC-LC config, SBR found in the first frame) still says the core's rate: only a
/// decoded frame would tell.
pub unsafe fn fill_params(avctx: *mut c_void) {
    if rd::<i32>(avctx, ctx::CODEC_ID) != av::AV_CODEC_ID_AAC || rd::<i32>(avctx, ctx::SAMPLE_FMT) >= 0 {
        return;
    }
    wr::<i32>(avctx, ctx::SAMPLE_FMT, av::AV_SAMPLE_FMT_FLT);
    let Some(a) = bits::parse_asc(av::extradata(avctx)) else { return };
    let (rate, channels) = a.output();
    let have: i32 = rd(avctx, ctx::CH_NB);
    if have == 0 && a.channels > 0 && a.channels <= 6 {
        wr::<i32>(avctx, ctx::CH_NB, channels as i32);
    } else if have == 1 && channels == 2 {
        // Parametric stereo: a mono core, stereo out.
        wr::<i32>(avctx, ctx::CH_ORDER, av::AV_CHANNEL_ORDER_NATIVE);
        wr::<i32>(avctx, ctx::CH_NB, 2);
        wr::<u64>(avctx, ctx::CH_MASK, default_mask(2));
    }
    if rd::<i32>(avctx, ctx::SAMPLE_RATE) == 0 || a.ext_rate.is_some() {
        wr::<i32>(avctx, ctx::SAMPLE_RATE, rate as i32);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What Windows' decoder offers for 5.1 (measured): float and 16-bit, all six channels, then both as a stereo mix.
    #[test]
    fn output_keeps_every_channel_in_float() {
        let five_one = [(true, 32, 6), (false, 16, 6), (true, 32, 2), (false, 16, 2)];
        assert_eq!(best_output(&five_one), Some(0));
        assert_eq!(best_output(&[(true, 32, 2), (true, 32, 6)]), Some(1));
        assert_eq!(best_output(&[(true, 32, 2), (true, 32, 2)]), Some(0));
        // 16-bit only: refused, not taken.
        assert_eq!(best_output(&[(false, 16, 2), (false, 16, 1)]), None);
        assert_eq!(best_output(&[]), None);
    }

    /// A raw AAC frame starting with a fill element (ID_FIL) whose extension payload is `text` (EXT_FILL), as FAAC
    /// writes its name into the first frame.
    fn fill_frame(text: &[u8], escape: bool) -> Vec<u8> {
        let mut bits: Vec<bool> = Vec::new();
        let mut put = |n: usize, v: u32| (0..n).rev().for_each(|i| bits.push((v >> i) & 1 == 1));
        // The payload: EXT_FILL (4 bits), 13 bits FFmpeg skips, the text; in whole bytes.
        let count = (4 + 13 + 8 * text.len()).div_ceil(8);
        put(3, 6);
        if escape || count >= 15 {
            put(4, 15);
            put(8, (count + 1 - 15) as u32);
        } else {
            put(4, count as u32);
        }
        put(4, 0);
        put(13, 0x1234);
        for &c in text {
            put(8, c as u32);
        }
        while bits.len() % 8 != 0 {
            bits.push(false);
        }
        bits.chunks(8).map(|b| b.iter().fold(0u8, |a, &x| (a << 1) | x as u8)).collect()
    }

    #[test]
    fn faac_priming_from_its_name() {
        assert!(faac_priming(&fill_frame(b"libfaac 1.28", false)));
        assert!(faac_priming(&fill_frame(b"libfaac 1.24.1 (Jan 2004) UNSTABLE", true)));
        // sscanf's "%d.%d" wants digits on both sides of the dot.
        assert!(!faac_priming(&fill_frame(b"libfaac 1.x", false)));
        assert!(!faac_priming(&fill_frame(b"libfaac .28", false)));
        assert!(!faac_priming(&fill_frame(b"Lavc61.3.100", false)));
        // Too short to hold it (FFmpeg reads names of 7 bytes or more only), or not a fill element first.
        assert!(!faac_priming(&fill_frame(b"lib", false)));
        let mut sce = fill_frame(b"libfaac 1.28", false);
        sce[0] &= 0x1f;
        assert!(!faac_priming(&sce));
        assert!(!faac_priming(&[]));
    }
}
