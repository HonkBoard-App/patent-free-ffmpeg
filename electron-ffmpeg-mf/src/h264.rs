// H.264 through Windows' own decoder (Microsoft's H.264 decoder MFT, msmpeg2vdec.dll), handed to libavcodec as its
// "h264" decoder. Chromium plays H.264 on the graphics card and only comes here when it can't: no hardware decoder,
// hardware decoding turned off, a size or profile the card won't take, or WebCodecs asking for software. Without it, the
// free DLL has nothing to fall back on and such a video stays black.
//
// Frames go out the way Chromium's FFmpegVideoDecoder (media/filters/ffmpeg_video_decoder.cc) and WebRTC's H.264
// decoder expect of any libavcodec decoder: the caller's own get_buffer2 allocates each one from frame->width, height
// and format (and context->pix_fmt, which WebRTC reads), then the planes are copied in; frame->pts is the packet's
// presentation time, and the colour fields come from the stream's SPS, as FFmpeg's decoder reported them. 8-bit 4:2:0
// only, which is what Windows' decoder takes (it has no High 10 or 4:2:2); anything else fails to decode, so the page
// falls back to another format, as it would in a browser without H.264.

use crate::av::{self, ctx, frm, pkt, rd, wr, FFCodec};
use crate::bits::{self, Sps};
use crate::log;
use crate::mf::{self, com, Hr};
use std::collections::VecDeque;
use std::ffi::c_void;
use std::ptr::{null, null_mut};

#[derive(Clone, Copy, Debug, Default)]
struct Format {
    /// The decoder's picture size (coded, macroblock aligned) and Y row stride.
    width: u32,
    height: u32,
    stride: u32,
    /// What's shown of it.
    x: u32,
    y: u32,
    w: u32,
    h: u32,
}

struct Out {
    sample: *mut c_void,
    time: Option<i64>,
    key: bool,
    fmt: Format,
}

struct Dec {
    mft: *mut c_void,
    provides: bool,
    out_size: u32,
    fmt: Format,
    /// MP4's length-prefixed NAL units: the prefix size, from the avcC record.
    length_size: Option<usize>,
    /// The SPS and PPS from the extradata, in Annex B form, for the first picture after opening or a flush.
    params: Vec<u8>,
    need_params: bool,
    sps: Option<Sps>,
    queue: VecDeque<Out>,
    spare: Vec<*mut c_void>,
    draining: bool,
}

impl Drop for Dec {
    fn drop(&mut self) {
        unsafe {
            for o in self.queue.drain(..) {
                mf::release(o.sample);
            }
            for s in self.spare.drain(..) {
                mf::release(s);
            }
            // Told it's done first, so it lets go of what it holds for streaming (its worker threads, its pictures).
            mf::message(self.mft, mf::MFT_MESSAGE_COMMAND_FLUSH);
            mf::message(self.mft, mf::MFT_MESSAGE_NOTIFY_END_STREAMING);
            mf::release(self.mft);
        }
    }
}

/// Picks planar 4:2:0 output (I420 or IYUV, the same layout) and reads its size, stride and shown area.
unsafe fn negotiate(d: &mut Dec) -> Result<(), Hr> {
    let mut i = 0u32;
    let mut chosen = null_mut();
    loop {
        let mut t = null_mut();
        if com!(d.mft, 14, (u32, u32, *mut *mut c_void), 0, i, &mut t) < 0 {
            break;
        }
        let sub = mf::get_guid(t, &mf::MF_MT_SUBTYPE);
        if sub == Some(mf::MF_VIDEO_FORMAT_I420) || sub == Some(mf::MF_VIDEO_FORMAT_IYUV) {
            chosen = t;
            break;
        }
        mf::release(t);
        i += 1;
    }
    if chosen.is_null() {
        return Err(av::AVERROR_EXTERNAL);
    }
    let hr = com!(d.mft, 16, (u32, *mut c_void, u32), 0, chosen, 0);
    mf::release(chosen);
    if hr < 0 {
        return Err(hr);
    }
    let mut cur = null_mut();
    if com!(d.mft, 18, (u32, *mut *mut c_void), 0, &mut cur) < 0 || cur.is_null() {
        return Err(av::AVERROR_EXTERNAL);
    }
    let size = mf::get_u64(cur, &mf::MF_MT_FRAME_SIZE).unwrap_or(0);
    let (width, height) = ((size >> 32) as u32, size as u32);
    let stride = mf::get_u32(cur, &mf::MF_MT_DEFAULT_STRIDE).map(|s| (s as i32).unsigned_abs()).filter(|&s| s >= width).unwrap_or(width);
    let mut area = [0u8; 16];
    let (mut x, mut y, mut w, mut h) = (0, 0, width, height);
    if mf::get_blob(cur, &mf::MF_MT_MINIMUM_DISPLAY_APERTURE, &mut area) == Some(16) {
        // MFVideoArea: OffsetX and OffsetY as {fract: u16, value: i16}, then the size as two i32.
        let ox = i16::from_le_bytes([area[2], area[3]]).max(0) as u32;
        let oy = i16::from_le_bytes([area[6], area[7]]).max(0) as u32;
        let aw = i32::from_le_bytes([area[8], area[9], area[10], area[11]]).max(0) as u32;
        let ah = i32::from_le_bytes([area[12], area[13], area[14], area[15]]).max(0) as u32;
        if aw > 0 && ah > 0 && ox + aw <= width && oy + ah <= height {
            (x, y, w, h) = (ox, oy, aw, ah);
        }
    }
    mf::release(cur);
    d.fmt = Format { width, height, stride, x, y, w, h };
    let info = mf::output_info(d.mft);
    d.provides = info.flags & (mf::MFT_OUTPUT_STREAM_PROVIDES_SAMPLES | mf::MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES) != 0;
    let need = stride as u64 * height as u64 * 3 / 2;
    d.out_size = (info.size as u64).max(need).min(u32::MAX as u64) as u32;
    // A new size: the spare samples are the wrong size now.
    for s in d.spare.drain(..) {
        mf::release(s);
    }
    log::debug!("h264 out: {:?} provides={} size={}", d.fmt, d.provides, d.out_size);
    Ok(())
}

unsafe extern "C" fn init(avctx: *mut c_void) -> i32 {
    if rd::<i32>(avctx, ctx::CODEC_ID) != av::AV_CODEC_ID_H264 || rd::<i32>(avctx, ctx::CODEC_TYPE) != av::AVMEDIA_TYPE_VIDEO {
        log::once(log::ONCE_LAYOUT, "H.264 context isn't laid out as expected; not decoding");
        return av::AVERROR_EINVAL;
    }
    // Opened with FFmpeg's own allocator, this is avformat_find_stream_info decoding a few pictures to learn about the
    // file, not a player. The free DLL has no H.264 decoder for it to use, and Chromium plays such files fine without:
    // keeping it that way spares a Windows decoder (threads, a picture buffer) for every MP4 a page opens, most of which
    // the graphics card decodes.
    let gb = rd::<usize>(avctx, ctx::GET_BUFFER2);
    if av::DEFAULT_GET_BUFFER2.get().is_some_and(|&d| d == gb) {
        log::debug!("h264: opened by libavformat to look into a file; not decoding");
        return av::AVERROR_ENOSYS;
    }
    if rd::<i32>(avctx, ctx::LOWRES) != 0 {
        return av::AVERROR_ENOSYS;
    }
    let Some(p) = mf::platform() else { return av::AVERROR_EXTERNAL };
    let Some(mft) = mf::H264.create() else { return av::AVERROR_EXTERNAL };
    let mut d = Box::new(Dec {
        mft,
        provides: false,
        out_size: 0,
        fmt: Format::default(),
        length_size: None,
        params: Vec::new(),
        need_params: true,
        sps: None,
        queue: VecDeque::new(),
        spare: Vec::new(),
        draining: false,
    });
    let ex = av::extradata(avctx);
    if let Some(a) = bits::parse_avcc(ex) {
        d.length_size = Some(a.length_size);
        d.params = a.params;
        d.sps = a.sps.iter().find_map(|s| bits::parse_sps(s));
    } else if bits::has_start_code(ex) {
        d.params = ex.to_vec();
        d.sps = bits::nals(ex).into_iter().find_map(bits::parse_sps);
    }
    if let Some(s) = d.sps {
        if !supported(&s) {
            return av::AVERROR_PATCHWELCOME;
        }
    }
    // Low-latency mode (MF_LOW_LATENCY) gives the same pictures, a few packets sooner, at a third of the speed (1080p:
    // 128-147 pictures a second against 386-436; FFmpeg's decoder 296-325). So only for a
    // caller that asks for low delay, which with FFmpeg's decoder means no frame threading (thread_type without
    // FF_THREAD_FRAME: WebRTC, which sends a packet and takes a picture each time and counts "none yet" as an error,
    // and Chromium's FFmpegVideoDecoder for low-delay streams).
    let low_delay = rd::<i32>(avctx, ctx::THREAD_TYPE) & av::FF_THREAD_FRAME == 0;
    let (w, h) = (rd::<i32>(avctx, ctx::CODED_WIDTH).max(rd::<i32>(avctx, ctx::WIDTH)), rd::<i32>(avctx, ctx::CODED_HEIGHT).max(rd::<i32>(avctx, ctx::HEIGHT)));
    // Worker threads: left to itself, Windows' decoder starts one per core, each with its own buffers (eight 640x360
    // videos at once: 410 MB of the renderer; FFmpeg's decoder 81). Chromium gives FFmpeg's decoder three threads for
    // 1080p, in proportion to the picture's area, at least two (GetFFmpegVideoDecoderThreadCount); Windows' decoder
    // does less on each, and needs twice that to keep up with FFmpeg (1080p: 287-359 pictures a second against
    // 296-325; eight videos 232 MB; with Chromium's own count, 132-179 and 193 MB). Worked out here because the
    // caller's thread_count can't tell: libavcodec sets it to 1, before init, for a decoder that doesn't thread itself.
    // Set as an attribute of the decoder: its ICodecAPI refuses this one.
    let cores = std::thread::available_parallelism().map_or(2, |n| n.get()).min(16) as i64;
    let threads = (2 * (w.max(0) as i64 * h.max(0) as i64 * 3 / (1920 * 1080)).max(2)).clamp(2, cores.max(2)) as u32;
    let mut attrs = null_mut();
    if com!(d.mft, 8, (*mut *mut c_void), &mut attrs) >= 0 && !attrs.is_null() {
        mf::set_u32(attrs, &mf::CODECAPI_AVDEC_NUM_WORKER_THREADS, threads);
        if low_delay {
            mf::set_u32(attrs, &mf::MF_LOW_LATENCY, 1);
        }
        mf::release(attrs);
    }
    log::debug!("h264 worker threads {threads} for {w}x{h}, low delay {low_delay}");
    let mut t = null_mut();
    if (p.create_media_type)(&mut t) < 0 {
        return av::AVERROR_EXTERNAL;
    }
    mf::set_guid(t, &mf::MF_MT_MAJOR_TYPE, &mf::MF_MEDIA_TYPE_VIDEO);
    mf::set_guid(t, &mf::MF_MT_SUBTYPE, &mf::MF_VIDEO_FORMAT_H264);
    if w > 0 && h > 0 {
        mf::set_u64(t, &mf::MF_MT_FRAME_SIZE, ((w as u64) << 32) | h as u64);
    }
    let hr = com!(d.mft, 15, (u32, *mut c_void, u32), 0, t, 0);
    mf::release(t);
    if hr < 0 {
        log::once(log::ONCE_H264_FAIL, &format!("Windows' H.264 decoder wouldn't take the stream ({hr:#x})"));
        return av::AVERROR_EXTERNAL;
    }
    if let Err(hr) = negotiate(&mut d) {
        log::once(log::ONCE_H264_FAIL, &format!("Windows' H.264 decoder gave no 4:2:0 output ({hr:#x})"));
        return av::AVERROR_EXTERNAL;
    }
    mf::message(d.mft, mf::MFT_MESSAGE_NOTIFY_BEGIN_STREAMING);
    mf::message(d.mft, mf::MFT_MESSAGE_NOTIFY_START_OF_STREAM);
    wr::<i32>(avctx, ctx::PIX_FMT, av::AV_PIX_FMT_YUV420P);
    let pd: *mut c_void = rd(avctx, ctx::PRIV_DATA);
    wr::<*mut Dec>(pd, 0, Box::into_raw(d));
    0
}

fn supported(s: &Sps) -> bool {
    let ok = s.chroma_format_idc == 1 && s.bit_depth_luma == 8 && s.bit_depth_chroma == 8;
    if !ok {
        log::once(
            log::ONCE_H264_FORMAT,
            &format!("H.264 with {}-bit, chroma format {} is past Windows' decoder (8-bit 4:2:0)", s.bit_depth_luma, s.chroma_format_idc),
        );
    }
    ok
}

unsafe fn dec_of<'a>(avctx: *mut c_void) -> Option<&'a mut Dec> {
    let pd: *mut c_void = rd(avctx, ctx::PRIV_DATA);
    if pd.is_null() {
        return None;
    }
    rd::<*mut Dec>(pd, 0).as_mut()
}

/// Moves every picture the decoder has ready onto the queue.
unsafe fn collect(d: &mut Dec) -> Result<(), Hr> {
    let Some(p) = mf::platform() else { return Err(av::AVERROR_EXTERNAL) };
    loop {
        let own = if d.provides {
            null_mut()
        } else {
            // A used one the decoder has let go of by now, else a new one.
            match d.spare.iter().position(|&s| mf::sole(s)) {
                Some(i) => {
                    let s = d.spare.swap_remove(i);
                    mf::reset(s);
                    s
                }
                None => {
                    log::debug!("h264 new output sample");
                    mf::output_sample(p, d.out_size)?
                }
            }
        };
        let mut out = mf::OutputBuffer { stream_id: 0, sample: own, status: 0, events: null_mut() };
        let mut status = 0u32;
        let hr = com!(d.mft, 25, (u32, u32, *mut mf::OutputBuffer, *mut u32), 0, 1, &mut out, &mut status);
        mf::release(out.events);
        if hr == mf::MF_E_TRANSFORM_NEED_MORE_INPUT {
            if !own.is_null() {
                d.spare.push(own);
            }
            return Ok(());
        }
        if hr == mf::MF_E_TRANSFORM_STREAM_CHANGE {
            mf::release(own);
            negotiate(d)?;
            continue;
        }
        if hr < 0 || out.sample.is_null() {
            mf::release(own);
            return Err(if hr < 0 { hr } else { av::AVERROR_EXTERNAL });
        }
        let key = mf::get_u32(out.sample, &mf::MF_SAMPLE_CLEAN_POINT).unwrap_or(0) != 0;
        let time = mf::sample_time(out.sample);
        if out.sample != own {
            // The decoder's own sample (it holds a reference for us); ours goes back for the next picture.
            if !own.is_null() {
                d.spare.push(own);
            }
        }
        d.queue.push_back(Out { sample: out.sample, time, key, fmt: d.fmt });
    }
}

/// A used output sample: kept for a later picture if it's ours and the right size still, else let go. The decoder keeps
/// samples it decoded into as reference pictures, and one handed back while it still does fails the next ProcessOutput,
/// so collect only takes a kept one the decoder has let go of (mf::sole), made like new (mf::reset).
unsafe fn recycle(d: &mut Dec, o: Out) {
    let same = o.fmt.stride == d.fmt.stride && o.fmt.height == d.fmt.height;
    if !d.provides && same && d.spare.len() < SPARE {
        d.spare.push(o.sample);
    } else {
        mf::release(o.sample);
    }
}

/// Used output samples kept for reuse: enough to cover the pictures a decoder keeps for reference (up to 16 in H.264,
/// usually 2 to 5), so a free one is nearly always there.
const SPARE: usize = 8;

/// Pictures waiting to be handed out. libavcodec takes one picture per packet from a decoder like this one (and at the
/// end of the stream, the rest), so a packet holding several pictures leaves the extra ones waiting, and a stream made of
/// such packets would pile them up without end (about 12 MB a picture at 4K). Windows' decoder lets go of at most a
/// decoded picture buffer's worth at once (16 pictures in H.264), which a well-formed stream then takes down again one a
/// packet; past that, the oldest go, as a decoder that can't keep up drops pictures.
const WAITING: usize = 16;

/// Keeps the queue to WAITING pictures, letting the oldest go.
unsafe fn cap_queue(d: &mut Dec) -> usize {
    let mut dropped = 0;
    while d.queue.len() > WAITING {
        if let Some(o) = d.queue.pop_front() {
            recycle(d, o);
            dropped += 1;
        }
    }
    if dropped > 0 {
        log::once(log::ONCE_H264_QUEUE, "H.264 packets holding more than one picture: the oldest waiting pictures were dropped");
    }
    dropped
}

/// Copies one decoded picture into a frame from the caller's allocator.
unsafe fn emit(avctx: *mut c_void, d: &mut Dec, frame: *mut c_void, got: *mut i32) -> i32 {
    let Some(o) = d.queue.pop_front() else { return 0 };
    let r = fill(avctx, d, frame, &o);
    recycle(d, o);
    if r < 0 {
        return r;
    }
    *got = 1;
    0
}

/// One plane's part to copy: from byte `at` of the buffer, rows `pitch` apart, the `w` x `h` rectangle at (x, y).
#[derive(Debug, PartialEq, Eq)]
struct Plane {
    at: usize,
    pitch: usize,
    x: usize,
    y: usize,
    w: usize,
    h: usize,
}

/// Where the shown picture's Y, U and V sit in a decoded I420 buffer of `len` bytes (row `pitch` from a 2-D buffer,
/// else the media type's stride), each checked to lie inside it. None for a layout this can't read safely: an odd
/// picture size or stride (4:2:0's planes come in whole pairs of rows and columns), rows stored bottom up (a negative
/// pitch), or a buffer too small for what it should hold.
fn i420_planes(f: Format, pitch: Option<i32>, len: usize) -> Option<[Plane; 3]> {
    if pitch.is_some_and(|p| p < 0) || f.width % 2 != 0 || f.height % 2 != 0 {
        return None;
    }
    let stride = pitch.map(|p| p as u32).filter(|&p| p >= f.width).unwrap_or(f.stride) as usize;
    if stride % 2 != 0 || stride < f.width as usize {
        return None;
    }
    let (rows, crows, cstride) = (f.height as usize, f.height as usize / 2, stride / 2);
    let u_at = stride * rows;
    let v_at = u_at + cstride * crows;
    if len < v_at + cstride * crows {
        return None;
    }
    let (x, y, w, h) = (f.x as usize, f.y as usize, f.w as usize, f.h as usize);
    // The chroma planes the caller's frame has for a w x h picture: half of each, rounded up.
    let (cx, cy, cw, ch) = (x / 2, y / 2, w.div_ceil(2), h.div_ceil(2));
    if x + w > f.width as usize || y + h > rows || cx + cw > cstride || cy + ch > crows {
        return None;
    }
    Some([
        Plane { at: 0, pitch: stride, x, y, w, h },
        Plane { at: u_at, pitch: cstride, x: cx, y: cy, w: cw, h: ch },
        Plane { at: v_at, pitch: cstride, x: cx, y: cy, w: cw, h: ch },
    ])
}

unsafe fn fill(avctx: *mut c_void, d: &Dec, frame: *mut c_void, o: &Out) -> i32 {
    let f = o.fmt;
    if f.w == 0 || f.h == 0 {
        return av::AVERROR_INVALIDDATA;
    }
    wr::<i32>(avctx, ctx::WIDTH, f.w as i32);
    wr::<i32>(avctx, ctx::HEIGHT, f.h as i32);
    wr::<i32>(avctx, ctx::CODED_WIDTH, f.width as i32);
    wr::<i32>(avctx, ctx::CODED_HEIGHT, f.height as i32);
    wr::<i32>(avctx, ctx::PIX_FMT, av::AV_PIX_FMT_YUV420P);
    wr::<i32>(frame, frm::WIDTH, f.w as i32);
    wr::<i32>(frame, frm::HEIGHT, f.h as i32);
    wr::<i32>(frame, frm::FORMAT, av::AV_PIX_FMT_YUV420P);
    if let Some(s) = d.sps {
        if s.sar.0 > 0 && s.sar.1 > 0 {
            wr::<[i32; 2]>(avctx, ctx::SAMPLE_ASPECT_RATIO, [s.sar.0 as i32, s.sar.1 as i32]);
            wr::<[i32; 2]>(frame, frm::SAMPLE_ASPECT_RATIO, [s.sar.0 as i32, s.sar.1 as i32]);
        }
        if let Some((p, t, m)) = s.colour {
            wr::<[i32; 3]>(avctx, ctx::COLOR_PRIMARIES, [p as i32, t as i32, m as i32]);
            wr::<[i32; 3]>(frame, frm::COLOR_PRIMARIES, [p as i32, t as i32, m as i32]);
        }
        if let Some(full) = s.full_range {
            let range = if full { av::AVCOL_RANGE_JPEG } else { av::AVCOL_RANGE_MPEG };
            wr::<i32>(avctx, ctx::COLOR_RANGE, range);
            wr::<i32>(frame, frm::COLOR_RANGE, range);
        }
    }
    let Some(get_buffer) = rd::<Option<av::GetBuffer2>>(avctx, ctx::GET_BUFFER2) else { return av::AVERROR_EINVAL };
    let r = get_buffer(avctx, frame, 0);
    if r < 0 {
        log::debug!("h264 get_buffer2 failed {r} for {f:?}");
        return r;
    }
    let copied = mf::with_bytes(o.sample, |src, len, pitch| {
        let Some(planes) = i420_planes(f, pitch, len) else { return false };
        for (i, p) in planes.iter().enumerate() {
            let dst: *mut u8 = rd(frame, frm::DATA + i * 8);
            let ls: i32 = rd(frame, frm::LINESIZE + i * 4);
            if dst.is_null() || ls < 0 || (ls as usize) < p.w {
                return false;
            }
            for row in 0..p.h {
                std::ptr::copy_nonoverlapping(src.add(p.at + (p.y + row) * p.pitch + p.x), dst.add(row * ls as usize), p.w);
            }
        }
        true
    });
    if copied != Some(true) {
        log::debug!("h264 copy failed ({copied:?}) for {f:?}");
        // Its buffer goes back to the caller's pool now, through the release it gave with it.
        av::frame_unref(frame);
        return av::AVERROR_INVALIDDATA;
    }
    wr::<i64>(frame, frm::PTS, o.time.unwrap_or(av::AV_NOPTS_VALUE));
    let flags: i32 = rd(frame, frm::FLAGS);
    wr::<i32>(frame, frm::FLAGS, if o.key { flags | av::AV_FRAME_FLAG_KEY } else { flags & !av::AV_FRAME_FLAG_KEY });
    wr::<i32>(frame, frm::PICT_TYPE, if o.key { av::AV_PICTURE_TYPE_I } else { av::AV_PICTURE_TYPE_P });
    0
}

unsafe fn feed(d: &mut Dec, data: &[u8], time: Option<i64>, key: bool) -> Result<(), Hr> {
    let Some(p) = mf::platform() else { return Err(av::AVERROR_EXTERNAL) };
    let s = mf::input_sample(p, data, time)?;
    if key {
        mf::set_u32(s, &mf::MF_SAMPLE_CLEAN_POINT, 1);
    }
    let mut hr = com!(d.mft, 24, (u32, *mut c_void, u32), 0, s, 0);
    if hr == mf::MF_E_NOTACCEPTING {
        collect(d)?;
        hr = com!(d.mft, 24, (u32, *mut c_void, u32), 0, s, 0);
    }
    mf::release(s);
    if hr < 0 {
        return Err(hr);
    }
    collect(d)
}

unsafe extern "C" fn decode(avctx: *mut c_void, frame: *mut c_void, got: *mut i32, pk: *mut c_void) -> i32 {
    *got = 0;
    let Some(d) = dec_of(avctx) else { return av::AVERROR_EINVAL };
    let data: *const u8 = rd(pk, pkt::DATA);
    let size: i32 = rd(pk, pkt::SIZE);
    if data.is_null() || size <= 0 {
        // End of stream: the pictures still held for reordering come out one per call until none are left.
        if !d.draining {
            d.draining = true;
            mf::message(d.mft, mf::MFT_MESSAGE_NOTIFY_END_OF_STREAM);
            mf::message(d.mft, mf::MFT_MESSAGE_COMMAND_DRAIN);
            if let Err(hr) = collect(d) {
                log::debug!("h264 drain failed {hr:#x}");
            }
        }
        return emit(avctx, d, frame, got);
    }
    if d.draining {
        // More input after the end: start a new stream.
        d.draining = false;
        mf::message(d.mft, mf::MFT_MESSAGE_NOTIFY_START_OF_STREAM);
    }
    let raw = std::slice::from_raw_parts(data, size as usize);
    let Some(converted) = bits::to_annexb(raw, d.length_size) else { return av::AVERROR_INVALIDDATA };
    let annexb: &[u8] = &converted;
    let mut has_sps = false;
    for nal in bits::nals(annexb) {
        if nal[0] & 31 == 7 {
            has_sps = true;
            if let Some(s) = bits::parse_sps(nal) {
                if !supported(&s) {
                    return av::AVERROR_PATCHWELCOME;
                }
                d.sps = Some(s);
            }
        }
    }
    let with_params;
    let mut input = annexb;
    if d.need_params && !has_sps && !d.params.is_empty() {
        with_params = [d.params.as_slice(), annexb].concat();
        input = &with_params;
    }
    d.need_params = false;
    let pts: i64 = rd(pk, pkt::PTS);
    let key = rd::<i32>(pk, pkt::FLAGS) & av::AV_PKT_FLAG_KEY != 0;
    log::debug!("h264 packet {size} B, NAL types {:?}, pts {pts}, {} pictures waiting", bits::nals(input).iter().map(|n| n[0] & 31).collect::<Vec<_>>(), d.queue.len());
    if let Err(hr) = feed(d, input, (pts != av::AV_NOPTS_VALUE).then_some(pts), key) {
        log::once(log::ONCE_H264_FAIL, &format!("Windows' H.264 decoder refused a picture ({hr:#x}, {size} bytes)"));
        return av::AVERROR_INVALIDDATA;
    }
    cap_queue(d);
    let r = emit(avctx, d, frame, got);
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
        while let Some(o) = d.queue.pop_front() {
            recycle(d, o);
        }
        if d.draining {
            d.draining = false;
            mf::message(d.mft, mf::MFT_MESSAGE_NOTIFY_START_OF_STREAM);
        }
        d.need_params = true;
    }
}

pub static CODEC: FFCodec = FFCodec {
    name: b"h264\0".as_ptr(),
    long_name: b"H.264 (Windows Media Foundation)\0".as_ptr(),
    kind: av::AVMEDIA_TYPE_VIDEO,
    id: av::AV_CODEC_ID_H264,
    capabilities: av::AV_CODEC_CAP_DELAY,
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

/// Windows' own decoder on a small stream, driven the way libavcodec drives it, through structs laid out as av.rs says.
/// Skipped on a PC without the decoder. testdata/testsrc2-96x64.h264 is FFmpeg's generated test pattern, 60 pictures
/// with no B-frames (as WebRTC sends): `ffmpeg -f lavfi -i testsrc2=size=96x64:rate=30:duration=2 -c:v libx264
/// -preset medium -crf 30 -g 30 -bf 0 -x264-params slices=1:aud=0 -pix_fmt yuv420p -f h264`.
#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    const STREAM: &[u8] = include_bytes!("../testdata/testsrc2-96x64.h264");

    thread_local! {
        static PLANES: RefCell<Vec<Vec<u8>>> = const { RefCell::new(Vec::new()) };
    }

    /// The caller's allocator: three planes for frame->width x height, kept until the test ends.
    unsafe extern "C" fn get_buffer(_: *mut c_void, frame: *mut c_void, _: i32) -> i32 {
        let (w, h) = (rd::<i32>(frame, frm::WIDTH) as usize, rd::<i32>(frame, frm::HEIGHT) as usize);
        PLANES.with(|p| {
            let mut p = p.borrow_mut();
            for (i, (pw, ph)) in [(w, h), (w.div_ceil(2), h.div_ceil(2)), (w.div_ceil(2), h.div_ceil(2))].into_iter().enumerate() {
                let ls = pw.next_multiple_of(32);
                p.push(vec![0u8; ls * ph]);
                wr::<*mut u8>(frame, frm::DATA + i * 8, p.last_mut().unwrap().as_mut_ptr());
                wr::<i32>(frame, frm::LINESIZE + i * 4, ls as i32);
            }
        });
        0
    }

    struct Harness {
        ctx: Vec<u64>,
        _pd: Box<u64>,
        _extradata: Vec<u8>,
        frame: Vec<u64>,
    }

    impl Harness {
        unsafe fn open(extradata: &[u8], thread_type: i32) -> Option<Harness> {
            mf::H264.create().map(|t| mf::release(t))?;
            let mut h = Harness { ctx: vec![0; 128], _pd: Box::new(0), _extradata: extradata.to_vec(), frame: vec![0; 64] };
            let c = h.ctx.as_mut_ptr() as *mut c_void;
            wr::<i32>(c, ctx::CODEC_TYPE, av::AVMEDIA_TYPE_VIDEO);
            wr::<i32>(c, ctx::CODEC_ID, av::AV_CODEC_ID_H264);
            wr::<*mut u64>(c, ctx::PRIV_DATA, &mut *h._pd);
            wr::<*const u8>(c, ctx::EXTRADATA, if extradata.is_empty() { null() } else { h._extradata.as_ptr() });
            wr::<i32>(c, ctx::EXTRADATA_SIZE, extradata.len() as i32);
            wr::<i32>(c, ctx::WIDTH, 96);
            wr::<i32>(c, ctx::HEIGHT, 64);
            wr::<i32>(c, ctx::THREAD_TYPE, thread_type);
            wr::<av::GetBuffer2>(c, ctx::GET_BUFFER2, get_buffer);
            (init(c) == 0).then_some(h)
        }

        fn dec(&mut self) -> &mut Dec {
            unsafe { dec_of(self.ctx.as_mut_ptr() as *mut c_void).unwrap() }
        }

        /// One packet (None: the end of the stream), and the picture that came out, as a hash of what's shown.
        unsafe fn send(&mut self, data: Option<&[u8]>, pts: i64) -> Option<u64> {
            let mut pk = vec![0u64; 16];
            let p = pk.as_mut_ptr() as *mut c_void;
            wr::<i64>(p, pkt::PTS, pts);
            if let Some(b) = data {
                wr::<*const u8>(p, pkt::DATA, b.as_ptr());
                wr::<i32>(p, pkt::SIZE, b.len() as i32);
                wr::<i32>(p, pkt::FLAGS, (pts % 30 == 0) as i32);
            }
            self.frame.fill(0);
            let f = self.frame.as_mut_ptr() as *mut c_void;
            let mut got = 0;
            let r = decode(self.ctx.as_mut_ptr() as *mut c_void, f, &mut got, p);
            assert!(r >= 0, "decode failed {r}");
            (got == 1).then(|| {
                let (w, h) = (rd::<i32>(f, frm::WIDTH) as usize, rd::<i32>(f, frm::HEIGHT) as usize);
                let mut all = Vec::new();
                for (i, (pw, ph)) in [(w, h), (w.div_ceil(2), h.div_ceil(2)), (w.div_ceil(2), h.div_ceil(2))].into_iter().enumerate() {
                    let (d, ls) = (rd::<*const u8>(f, frm::DATA + i * 8), rd::<i32>(f, frm::LINESIZE + i * 4) as usize);
                    for row in 0..ph {
                        all.extend_from_slice(std::slice::from_raw_parts(d.add(row * ls), pw));
                    }
                }
                crate::trims::hash(&all)
            })
        }

        /// The rest at the end of the stream.
        unsafe fn drain(&mut self) -> Vec<u64> {
            std::iter::from_fn(|| self.send(None, 0)).collect()
        }
    }

    impl Drop for Harness {
        fn drop(&mut self) {
            unsafe { close(self.ctx.as_mut_ptr() as *mut c_void) };
        }
    }

    /// The stream's access units, as Annex B: each picture's slice with the parameter sets and SEI before it.
    fn pictures() -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        let mut au = Vec::new();
        for nal in bits::nals(STREAM) {
            au.extend_from_slice(&[0, 0, 0, 1]);
            au.extend_from_slice(nal);
            if matches!(nal[0] & 31, 1 | 5) {
                out.push(std::mem::take(&mut au));
            }
        }
        out
    }

    /// An access unit as MP4 has it: 4-byte lengths, here after an SEI of `sei` bytes (0: none) put first, which makes
    /// the first length read 00 00 01 xx for 256 to 511 bytes.
    fn length_prefixed(au: &[u8], sei: usize) -> Vec<u8> {
        let mut out = Vec::new();
        if sei > 0 {
            // user_data_unregistered (type 5): its size as 255s and a rest, a UUID, filler, the stop bit.
            let payload = (0..sei).rev().find(|p| 4 + p / 255 + p == sei).unwrap();
            let mut s = vec![0x06, 5];
            let mut n = payload;
            while n >= 255 {
                s.push(255);
                n -= 255;
            }
            s.push(n as u8);
            s.extend(std::iter::repeat_n(0x55, payload));
            s.push(0x80);
            assert_eq!(s.len(), sei);
            out.extend_from_slice(&(s.len() as u32).to_be_bytes());
            out.extend_from_slice(&s);
        }
        for nal in bits::nals(au) {
            out.extend_from_slice(&(nal.len() as u32).to_be_bytes());
            out.extend_from_slice(nal);
        }
        out
    }

    fn avcc() -> Vec<u8> {
        let nals = bits::nals(STREAM);
        let sps = nals.iter().find(|n| n[0] & 31 == 7).unwrap();
        let pps = nals.iter().find(|n| n[0] & 31 == 8).unwrap();
        let mut rec = vec![1, sps[1], sps[2], sps[3], 0xff, 0xe1];
        rec.extend_from_slice(&(sps.len() as u16).to_be_bytes());
        rec.extend_from_slice(sps);
        rec.push(1);
        rec.extend_from_slice(&(pps.len() as u16).to_be_bytes());
        rec.extend_from_slice(pps);
        rec
    }

    unsafe fn decode_all(h: &mut Harness, packets: &[Vec<u8>]) -> Vec<u64> {
        let mut out: Vec<u64> = packets.iter().enumerate().filter_map(|(i, p)| h.send(Some(p), i as i64)).collect();
        out.extend(h.drain());
        out
    }

    /// Bug: a length-prefixed packet whose first length reads like a start code went to Windows' decoder as Annex B,
    /// and the picture was lost (corrupting the rest of the GOP). Every picture must decode as from Annex B.
    #[test]
    fn length_prefixed_packets_whatever_their_first_length() {
        unsafe {
            let pics = pictures();
            assert_eq!(pics.len(), 60);
            let Some(mut annexb) = Harness::open(&[], 3) else { return };
            let want = decode_all(&mut annexb, &pics);
            assert_eq!(want.len(), 60);
            for sei in [0, 300, 256, 511] {
                let mut mp4 = Harness::open(&avcc(), 3).unwrap();
                let packets: Vec<Vec<u8>> = pics.iter().map(|p| length_prefixed(p, sei)).collect();
                if sei > 0 {
                    assert!(bits::has_start_code(&packets[5]), "the packets should start like a start code");
                }
                assert_eq!(decode_all(&mut mp4, &packets), want, "SEI of {sei} bytes first");
            }
        }
    }

    /// Bug: packets of several pictures each left all but one waiting, without end. Capped, the oldest go.
    #[test]
    fn packets_of_several_pictures_stay_bounded() {
        unsafe {
            let pics: Vec<Vec<u8>> = (0..4).flat_map(|_| pictures()).collect();
            let Some(mut h) = Harness::open(&avcc(), 3) else { return };
            let mut out = 0;
            let mut most = 0;
            for (i, three) in pics.chunks(3).enumerate() {
                let packet: Vec<u8> = three.iter().flat_map(|p| length_prefixed(p, 0)).collect();
                out += h.send(Some(&packet), i as i64 * 3).is_some() as usize;
                most = most.max(h.dec().queue.len());
                assert!(h.dec().queue.len() <= WAITING, "{} pictures waiting after packet {i}", h.dec().queue.len());
            }
            let drained = h.drain().len();
            eprintln!("3 pictures a packet: {out} out with their packets, {drained} at the end, at most {most} waiting");
            out += drained;
            assert!(out < pics.len(), "{out} pictures out: none dropped");
        }
    }

    /// WebRTC sends a packet and takes a picture, and counts none as an error: without frame threading asked for,
    /// every packet of a stream without B-frames gives its picture.
    #[test]
    fn low_delay_hands_out_a_picture_per_packet() {
        unsafe {
            let pics = pictures();
            let Some(mut h) = Harness::open(&avcc(), 2) else { return };
            let missing: Vec<usize> = (0..pics.len()).filter(|&i| h.send(Some(&length_prefixed(&pics[i], 0)), i as i64).is_none()).collect();
            assert_eq!(missing, Vec::<usize>::new());
            // With frame threading, Windows' decoder holds pictures back as FFmpeg's would.
            let mut held = Harness::open(&avcc(), 3).unwrap();
            let late = (0..pics.len()).filter(|&i| held.send(Some(&length_prefixed(&pics[i], 0)), i as i64).is_none()).count();
            assert!(late > 0);
        }
    }

    #[test]
    fn i420_layouts() {
        let f = Format { width: 96, height: 64, stride: 96, x: 0, y: 0, w: 96, h: 64 };
        let full = 96 * 64 * 3 / 2;
        let p = i420_planes(f, None, full).unwrap();
        assert_eq!((p[1].at, p[2].at, p[1].pitch, p[1].w, p[1].h), (6144, 7680, 48, 48, 32));
        // A padded pitch from a 2-D buffer; a shown area of odd size, cropped.
        let p = i420_planes(Format { w: 95, h: 63, ..f }, Some(128), 128 * 64 * 3 / 2).unwrap();
        assert_eq!((p[0].pitch, p[1].at, p[1].w, p[1].h), (128, 8192, 48, 32));
        assert!(i420_planes(f, None, full - 1).is_none());
        assert!(i420_planes(f, Some(-96), full).is_none());
        assert!(i420_planes(Format { height: 63, ..f }, None, full).is_none());
        assert!(i420_planes(Format { width: 95, stride: 95, ..f }, None, full).is_none());
        assert!(i420_planes(Format { x: 2, ..f }, None, full).is_none());
    }
}
