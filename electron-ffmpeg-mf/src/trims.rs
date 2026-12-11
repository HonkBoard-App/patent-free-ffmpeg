// The container's trims (the encoder's priming at the start, its padding at the end) for decoders whose frames come out a
// packet late. Chromium's FFmpegAudioDecoder cuts each packet's trims off whatever frame comes out with that packet
// (media/base/audio_discard_helper.cc, made with delayed_discard false in ffmpeg_audio_decoder.cc), and gives the decoder
// the bare data, without the side data they came in. Windows' HE-AAC decoder hands each frame over one packet late, so
// left alone, the last packet's padding would come off the frame before it (up to 2047 of its samples), and the padding
// itself would stay in.
//
// So the trims are noted where the packets come from: av_read_frame, which both of Chromium's readers of files call
// (FFmpegDemuxer for <audio> and <video>, AudioFileReader for decodeAudioData), keeps each packet's trims here, keyed by
// its bytes and its place in its stream. The decoder finds its packet's, cuts each late frame itself exactly as
// Chromium would have cut it on time (`chromium_cut`, the helper's own rules), and pads what it hands over with silence
// that Chromium's cut for that call takes off again, so Chromium's own cutting changes nothing. MSE and WebCodecs don't
// read through av_read_frame: there the frames stay a packet late, with Chromium's cuts where they fall.

use crate::av::{self, pkt, rd};
use std::ffi::c_void;
use std::ops::Range;
use std::sync::Mutex;

/// One packet's trims, as Chromium reads them (media/ffmpeg/ffmpeg_common.cc, GetDiscardPaddingFromAVPacket): the
/// skip-samples side data when it asks for anything, else all of it for a packet marked discard. In the stream's samples.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Trim {
    pub front: u32,
    pub back: u32,
    pub all: bool,
}

impl Trim {
    pub fn of(side: Option<(u32, u32)>, discard: bool) -> Option<Trim> {
        match side {
            Some((front, back)) if front > 0 || back > 0 => Some(Trim { front, back, all: false }),
            _ if discard => Some(Trim { front: 0, back: 0, all: true }),
            _ => None,
        }
    }

    /// In frames of the decoder's output, converted the way Chromium converts them: to a time at its config's rate
    /// (AudioTimestampHelper::FramesToTime, whole microseconds), then to frames at the output's (TimeDeltaToFrames).
    pub fn at(self, config_rate: u32, out_rate: u32) -> Trim {
        let f = |n: u32| -> u32 {
            if n == 0 || config_rate == 0 || out_rate == 0 || config_rate == out_rate {
                return n;
            }
            let us = n as i64 * 1_000_000 / config_rate as i64;
            (us as f64 / 1e6 * out_rate as f64 + 0.5) as u32
        };
        Trim { front: f(self.front), back: f(self.back), all: self.all }
    }
}

/// Chromium's AudioDiscardHelper::ProcessBuffers (no decoder delay) on one decoded buffer of `n` frames with its packet's
/// trim: the frames kept, or None when the buffer goes entirely. `carry` is the helper's discard_frames_: a front trim
/// longer than the buffer is carried on to the next ones.
pub fn chromium_cut(n: usize, t: Trim, carry: &mut usize) -> Option<Range<usize>> {
    let (mut start, mut end) = (0, n);
    if *carry > 0 {
        let d = (*carry).min(n);
        *carry -= d;
        // A carried trim that takes everything takes the buffer's own trims with it.
        if d == n {
            return None;
        }
        start = d;
    }
    if t.all {
        return None;
    }
    if t.front > 0 {
        let rest = end - start;
        let d = (t.front as usize).min(rest);
        *carry = t.front as usize - d;
        if d == rest {
            return None;
        }
        start += d;
    }
    if t.back > 0 {
        // A back trim of more than what's left is refused, and the buffer with it.
        if t.back as usize >= end - start {
            return None;
        }
        end -= t.back as usize;
    }
    Some(start..end)
}

/// libavcodec's discard_samples (libavcodec/decode.c) on one frame of `n` samples, for callers that hand the decoder
/// packets with their skip-samples side data (`side`) and do no cutting of their own: the samples kept, or None.
/// `skip` is the decoder's own count of samples still to drop from the start (libavcodec's avci->skip_samples).
pub fn libav_cut(n: usize, side: Option<(u32, u32)>, discard: bool, skip: &mut u32) -> Option<Range<usize>> {
    let mut pad = 0;
    if let Some((s, p)) = side {
        if s > 0 {
            *skip = s;
        }
        pad = p as usize;
    }
    if discard {
        *skip = skip.saturating_sub(n as u32);
        return None;
    }
    let mut start = 0;
    if *skip > 0 {
        if n <= *skip as usize {
            *skip -= n as u32;
            return None;
        }
        start = *skip as usize;
        *skip = 0;
    }
    let mut end = n;
    if pad > 0 && pad <= end - start {
        if pad == end - start {
            return None;
        }
        end -= pad;
    }
    Some(start..end)
}

/// FNV-1a over a packet's bytes: what both ends (av_read_frame and the decoder) see of it.
pub fn hash(data: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64 ^ data.len() as u64;
    for &b in data {
        h = (h ^ b as u64).wrapping_mul(0x0100_0000_01b3);
    }
    h
}

struct Noted {
    key: u64,
    /// The packet's place in its stream since the file was opened or last seeked: the same count the decoder keeps
    /// since it was opened or flushed, so a packet identical to another one elsewhere (digital silence) isn't mistaken.
    ordinal: u64,
    trim: Trim,
}

struct Table {
    noted: Vec<Noted>,
    /// (AVFormatContext, stream index) → packets read since it was opened or seeked.
    counts: Vec<(usize, i32, u64)>,
}

static TABLE: Mutex<Table> = Mutex::new(Table { noted: Vec::new(), counts: Vec::new() });

/// Only a few packets have trims (each file's first and last ones); a bounded list, oldest out, is plenty.
const NOTED: usize = 256;

/// After av_read_frame gave `packet` from `ctx`: counted in its stream, and noted if it has trims.
pub unsafe fn note_read(ctx: *mut c_void, packet: *mut c_void) {
    let size: i32 = rd(packet, pkt::SIZE);
    let data: *const u8 = rd(packet, pkt::DATA);
    // Chromium drops empty packets as it reads (ffmpeg_demuxer.cc, ReadFrameAndDiscardEmpty); they're not counted.
    if size <= 0 || data.is_null() {
        return;
    }
    let stream: i32 = rd(packet, pkt::STREAM_INDEX);
    let side = av::packet_side_data(packet, av::AV_PKT_DATA_SKIP_SAMPLES).filter(|s| s.len() >= 8).map(|s| {
        (u32::from_le_bytes([s[0], s[1], s[2], s[3]]), u32::from_le_bytes([s[4], s[5], s[6], s[7]]))
    });
    let trim = Trim::of(side, rd::<i32>(packet, pkt::FLAGS) & av::AV_PKT_FLAG_DISCARD != 0);
    let Ok(mut t) = TABLE.lock() else { return };
    let ordinal = match t.counts.iter_mut().find(|c| c.0 == ctx as usize && c.1 == stream) {
        Some(c) => {
            c.2 += 1;
            c.2 - 1
        }
        None => {
            // Files are closed through avformat_close_input, which forgets them; this is only in case one isn't.
            if t.counts.len() >= NOTED {
                t.counts.remove(0);
            }
            t.counts.push((ctx as usize, stream, 1));
            0
        }
    };
    if let Some(trim) = trim {
        let key = hash(std::slice::from_raw_parts(data, size as usize));
        if t.noted.len() >= NOTED {
            t.noted.remove(0);
        }
        t.noted.push(Noted { key, ordinal, trim });
    }
}

/// A seek or a close: the file's streams count from 0 again (or are gone).
pub fn reset(ctx: *mut c_void) {
    if let Ok(mut t) = TABLE.lock() {
        t.counts.retain(|c| c.0 != ctx as usize);
    }
}

/// The trims noted for the packet `data`, the `ordinal`-th since its decoder was opened or flushed (taken: each is used
/// once). None for a packet with none, or one that didn't come through av_read_frame.
pub fn take(data: &[u8], ordinal: u64) -> Option<Trim> {
    let mut t = TABLE.lock().ok()?;
    if t.noted.is_empty() {
        return None;
    }
    let key = hash(data);
    let at = t.noted.iter().rposition(|n| n.key == key && n.ordinal == ordinal)?;
    Some(t.noted.remove(at).trim)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: Trim = Trim { front: 0, back: 0, all: false };
    fn front(n: u32) -> Trim {
        Trim { front: n, ..NONE }
    }
    fn back(n: u32) -> Trim {
        Trim { back: n, ..NONE }
    }
    const ALL: Trim = Trim { front: 0, back: 0, all: true };

    #[test]
    fn as_chromium_reads_them() {
        assert_eq!(Trim::of(Some((2112, 0)), true), Some(front(2112)));
        assert_eq!(Trim::of(Some((0, 0)), true), Some(ALL));
        assert_eq!(Trim::of(None, true), Some(ALL));
        assert_eq!(Trim::of(Some((0, 0)), false), None);
        assert_eq!(Trim::of(Some((0, 1520)), false), Some(back(1520)));
    }

    #[test]
    fn units_as_chromium_converts_them() {
        assert_eq!(back(1520).at(48000, 48000), back(1520));
        // 1520 samples at 24 kHz: 63333 us, 3039.98 frames at 48 kHz, rounded.
        assert_eq!(back(1520).at(24000, 48000), back(3040));
        assert_eq!(front(1).at(44100, 48000), front(1));
        assert_eq!(ALL.at(24000, 48000), ALL);
    }

    /// HE-AAC with Apple's priming (2112 at the output rate) over 2048-frame buffers, then 1520 of padding at the end.
    #[test]
    fn priming_over_two_frames_then_padding() {
        let mut carry = 0;
        assert_eq!(chromium_cut(2048, front(2112), &mut carry), None);
        assert_eq!(carry, 64);
        assert_eq!(chromium_cut(2048, NONE, &mut carry), Some(64..2048));
        assert_eq!(carry, 0);
        assert_eq!(chromium_cut(2048, NONE, &mut carry), Some(0..2048));
        assert_eq!(chromium_cut(2048, back(1520), &mut carry), Some(0..528));
        // Padding of a whole frame (iTunSMPB's remainder past one frame): the last frame goes.
        assert_eq!(chromium_cut(2048, back(2048), &mut carry), None);
    }

    #[test]
    fn whole_discards_and_carries() {
        let mut carry = 0;
        assert_eq!(chromium_cut(2048, front(4160), &mut carry), None);
        // A packet marked discard, but the carried trim takes the buffer first and goes on past it.
        assert_eq!(chromium_cut(2048, ALL, &mut carry), None);
        assert_eq!(carry, 64);
        assert_eq!(chromium_cut(2048, NONE, &mut carry), Some(64..2048));
        // Marked discard with nothing carried: all of it.
        assert_eq!(chromium_cut(1024, ALL, &mut carry), None);
        // Front and back on one buffer.
        assert_eq!(chromium_cut(1024, Trim { front: 100, back: 24, all: false }, &mut carry), Some(100..1000));
        // A back trim of what's left or more drops the buffer.
        assert_eq!(chromium_cut(1024, Trim { front: 1000, back: 24, all: false }, &mut carry), None);
    }

    #[test]
    fn libavcodec_cuts() {
        let mut skip = 0;
        // FFmpeg's own encoder: 1024 of priming on the first packet, a short last frame.
        assert_eq!(libav_cut(1024, Some((1024, 0)), false, &mut skip), None);
        assert_eq!(libav_cut(1024, None, false, &mut skip), Some(0..1024));
        assert_eq!(libav_cut(1024, Some((0, 1007)), false, &mut skip), Some(0..17));
        // Priming past a frame carries; padding over the frame's size is ignored, as decode.c ignores it.
        assert_eq!(libav_cut(2048, Some((2112, 0)), false, &mut skip), None);
        assert_eq!(skip, 64);
        assert_eq!(libav_cut(2048, Some((0, 4096)), false, &mut skip), Some(64..2048));
        // A frame marked discard eats the skip count.
        skip = 3000;
        assert_eq!(libav_cut(2048, None, true, &mut skip), None);
        assert_eq!(skip, 952);
        // FAAC's 1024 (the decoder's own skip) on a frame with no side data.
        skip = 1024;
        assert_eq!(libav_cut(1024, None, false, &mut skip), None);
        assert_eq!(skip, 0);
    }

    #[test]
    fn table_matches_bytes_and_place() {
        let a = [1u8, 2, 3, 4];
        let silent = [0x21u8, 0x10, 0x04];
        {
            let mut t = TABLE.lock().unwrap();
            t.noted.push(Noted { key: hash(&a), ordinal: 0, trim: front(2112) });
            t.noted.push(Noted { key: hash(&silent), ordinal: 66, trim: back(1520) });
        }
        // The same bytes earlier in the stream (digital silence repeats) aren't the last packet.
        assert_eq!(take(&silent, 40), None);
        assert_eq!(take(&silent, 66), Some(back(1520)));
        assert_eq!(take(&silent, 66), None);
        assert_eq!(take(&a, 0), Some(front(2112)));
        assert_ne!(hash(&[0, 0]), hash(&[0]));
    }
}
