// The few bitstream headers the decoders have to read themselves: AAC's AudioSpecificConfig (ISO/IEC 14496-3, to tell
// Windows' AAC decoder what it's getting) and ADTS frame headers (to take them off what MSE hands over), and for H.264
// the avcC box that MP4 files carry their parameter sets in, the Annex B start codes Windows' decoder wants instead, and
// the sequence parameter set (ITU-T H.264 7.3.2.1.1 and Annex E), for the picture size, pixel shape and colour signalling
// that FFmpeg's own decoder reported on every frame.

pub struct Bits<'a> {
    b: &'a [u8],
    pos: usize,
}

impl<'a> Bits<'a> {
    pub fn new(b: &'a [u8]) -> Self {
        Bits { b, pos: 0 }
    }
    pub fn u(&mut self, n: usize) -> Option<u32> {
        let mut v = 0u32;
        for _ in 0..n {
            let byte = *self.b.get(self.pos / 8)?;
            v = (v << 1) | ((byte >> (7 - self.pos % 8)) & 1) as u32;
            self.pos += 1;
        }
        Some(v)
    }
    pub fn flag(&mut self) -> Option<bool> {
        Some(self.u(1)? == 1)
    }
    /// Exp-Golomb, unsigned.
    pub fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while self.u(1)? == 0 {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        Some(((1u64 << zeros) - 1 + self.u(zeros)? as u64) as u32)
    }
    /// Exp-Golomb, signed.
    pub fn se(&mut self) -> Option<i32> {
        let k = self.ue()? as i64;
        Some(if k % 2 == 1 { ((k + 1) / 2) as i32 } else { -(k / 2) as i32 })
    }
}

pub const AAC_RATES: [u32; 13] = [96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350];

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub struct Asc {
    /// Audio object type: 2 is AAC-LC, 5 SBR (HE-AAC), 29 PS (HE-AAC v2).
    pub aot: u32,
    pub rate: u32,
    /// Channel configuration 1–7; 0 means the channels are set out in a program config element.
    pub channels: u32,
    /// The rate after SBR, when the config says it explicitly.
    pub ext_rate: Option<u32>,
    /// The config says parametric stereo is there (HE-AAC v2): a mono core comes out in stereo.
    pub ps: bool,
}

impl Asc {
    /// The rate and channels a decoder gives for this config, when the config says (explicit signalling: AOT 5 or 29,
    /// or the backward-compatible sync extensions). With implicit signalling only the first frame tells, and this is
    /// the core's.
    pub fn output(&self) -> (u32, u32) {
        (self.ext_rate.unwrap_or(self.rate), if self.ps && self.channels == 1 { 2 } else { self.channels })
    }
}

pub fn parse_asc(b: &[u8]) -> Option<Asc> {
    let mut r = Bits::new(b);
    let object = |r: &mut Bits| -> Option<u32> {
        let aot = r.u(5)?;
        if aot == 31 {
            Some(32 + r.u(6)?)
        } else {
            Some(aot)
        }
    };
    let rate_of = |r: &mut Bits| -> Option<u32> {
        let i = r.u(4)?;
        if i == 15 {
            r.u(24)
        } else {
            AAC_RATES.get(i as usize).copied()
        }
    };
    let aot = object(&mut r)?;
    let rate = rate_of(&mut r)?;
    let channels = r.u(4)?;
    let mut ext_rate = None;
    let mut ps = false;
    if aot == 5 || aot == 29 {
        ext_rate = Some(rate_of(&mut r)?);
        ps = aot == 29;
        return Some(Asc { aot, rate, channels, ext_rate, ps });
    }
    // AAC-LC's GASpecificConfig (frame length, depends on core, extension: 3 bits; a program config element when the
    // channel configuration is 0, which isn't read here), then the backward-compatible signalling ISO/IEC 14496-3
    // 1.6.5.1 puts after it: sync extension 0x2b7 with SBR's object type, and 0x548 for PS.
    let asc = Asc { aot, rate, channels, ext_rate, ps };
    if aot != 2 || channels == 0 || r.u(1).is_none() || r.flag() != Some(false) || r.u(1).is_none() {
        return Some(asc);
    }
    if r.u(11) != Some(0x2b7) || object(&mut r) != Some(5) || r.flag() != Some(true) {
        return Some(asc);
    }
    let Some(ext) = rate_of(&mut r) else { return Some(asc) };
    let ps = r.u(11) == Some(0x548) && r.flag() == Some(true);
    Some(Asc { ext_rate: Some(ext), ps, ..asc })
}

/// A two-byte AAC-LC AudioSpecificConfig, for streams that come with none (ADTS in MSE says it all per frame).
pub fn asc_lc(rate: u32, channels: u32) -> [u8; 2] {
    let sfi = AAC_RATES.iter().position(|&r| r == rate).unwrap_or(4) as u16;
    let v: u16 = (2 << 11) | (sfi << 7) | ((channels.clamp(1, 7) as u16) << 3);
    v.to_be_bytes()
}

#[derive(Debug, PartialEq, Eq)]
pub struct Adts {
    pub header_len: usize,
    pub frame_len: usize,
    /// One less than the audio object type.
    pub profile: u32,
    pub sfi: u32,
    pub channels: u32,
    /// Raw data blocks in the frame, less one.
    pub blocks: u32,
}

pub fn parse_adts(b: &[u8]) -> Option<Adts> {
    if b.len() < 7 || b[0] != 0xff || b[1] & 0xf6 != 0xf0 {
        return None;
    }
    let protection_absent = b[1] & 1 == 1;
    Some(Adts {
        header_len: if protection_absent { 7 } else { 9 },
        frame_len: (((b[3] & 3) as usize) << 11) | ((b[4] as usize) << 3) | ((b[5] as usize) >> 5),
        profile: (b[2] >> 6) as u32,
        sfi: ((b[2] >> 2) & 15) as u32,
        channels: (((b[2] & 1) << 2) | (b[3] >> 6)) as u32,
        blocks: (b[6] & 3) as u32,
    })
}

/// The raw AAC frame inside one ADTS frame that fills `b` exactly (CRC or not), or None when `b` isn't one, or holds
/// more than one raw data block (whose per-block CRCs would need splitting it up: not seen from any site).
pub fn strip_adts(b: &[u8]) -> Option<&[u8]> {
    let h = parse_adts(b)?;
    (h.frame_len == b.len() && h.blocks == 0 && h.header_len < b.len()).then(|| &b[h.header_len..])
}

pub fn has_start_code(b: &[u8]) -> bool {
    b.starts_with(&[0, 0, 1]) || b.starts_with(&[0, 0, 0, 1])
}

/// The NAL units of an Annex B stream, without their start codes.
pub fn nals(b: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= b.len() {
        if b[i] == 0 && b[i + 1] == 0 && b[i + 2] == 1 {
            starts.push(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut out = Vec::with_capacity(starts.len());
    for (k, &s) in starts.iter().enumerate() {
        let mut e = if k + 1 < starts.len() { starts[k + 1] - 3 } else { b.len() };
        // A four-byte start code's extra zero, and trailing zeros, belong to no NAL.
        while e > s && b[e - 1] == 0 {
            e -= 1;
        }
        if e > s {
            out.push(&b[s..e]);
        }
    }
    out
}

/// A packet as Annex B, for a stream whose extradata gave its NAL units' length size (`length_size`, from avcC) or none.
///
/// With avcC, the packet is length-prefixed, and a length can begin like a start code: four-byte lengths of 256 to 511
/// read 00 00 01 xx, and a one-byte NAL unit 00 00 00 01. So the lengths are tried first, and the packet is taken as
/// Annex B only when they don't tile it exactly and it starts with a start code (Annex B data under avcC extradata).
pub fn to_annexb(raw: &[u8], length_size: Option<usize>) -> Option<std::borrow::Cow<'_, [u8]>> {
    use std::borrow::Cow;
    let Some(n) = length_size else { return Some(Cow::Borrowed(raw)) };
    match lengths_to_annexb(raw, n) {
        Some(v) => Some(Cow::Owned(v)),
        None => has_start_code(raw).then_some(Cow::Borrowed(raw)),
    }
}

/// Length-prefixed NAL units (MP4's way, `size` bytes each length) rewritten with Annex B start codes.
pub fn lengths_to_annexb(b: &[u8], size: usize) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(b.len() + 16);
    let mut i = 0;
    while i < b.len() {
        if i + size > b.len() {
            return None;
        }
        let mut n = 0usize;
        for k in 0..size {
            n = (n << 8) | b[i + k] as usize;
        }
        i += size;
        if n == 0 || i + n > b.len() {
            return None;
        }
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(&b[i..i + n]);
        i += n;
    }
    Some(out)
}

pub struct AvcC {
    pub length_size: usize,
    /// The SPS and PPS units, each after a start code.
    pub params: Vec<u8>,
    pub sps: Vec<Vec<u8>>,
}

/// AVCDecoderConfigurationRecord (ISO/IEC 14496-15 5.3.3.1).
pub fn parse_avcc(b: &[u8]) -> Option<AvcC> {
    if b.len() < 7 || b[0] != 1 {
        return None;
    }
    let length_size = (b[4] & 3) as usize + 1;
    let mut i = 5;
    let mut params = Vec::new();
    let mut sps = Vec::new();
    for kind in 0..2 {
        let count = if kind == 0 { (*b.get(i)? & 31) as usize } else { *b.get(i)? as usize };
        i += 1;
        for _ in 0..count {
            let n = ((*b.get(i)? as usize) << 8) | *b.get(i + 1)? as usize;
            i += 2;
            let unit = b.get(i..i + n)?;
            params.extend_from_slice(&[0, 0, 0, 1]);
            params.extend_from_slice(unit);
            if kind == 0 {
                sps.push(unit.to_vec());
            }
            i += n;
        }
    }
    Some(AvcC { length_size, params, sps })
}

/// A NAL unit's payload with the emulation prevention bytes (00 00 03) taken out.
pub fn unescape(nal: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(nal.len());
    let mut zeros = 0;
    for &x in nal {
        if zeros >= 2 && x == 3 {
            zeros = 0;
            continue;
        }
        zeros = if x == 0 { zeros + 1 } else { 0 };
        out.push(x);
    }
    out
}

#[derive(Debug, PartialEq, Eq, Clone, Copy, Default)]
pub struct Sps {
    pub profile_idc: u32,
    pub chroma_format_idc: u32,
    pub bit_depth_luma: u32,
    pub bit_depth_chroma: u32,
    /// The picture size after cropping (what's shown).
    pub width: u32,
    pub height: u32,
    /// Sample (pixel) aspect ratio; 0:1 when not given.
    pub sar: (u32, u32),
    /// colour_primaries, transfer_characteristics, matrix_coefficients: the same numbers as FFmpeg's AVColor* enums.
    pub colour: Option<(u32, u32, u32)>,
    pub full_range: Option<bool>,
}

const SAR_TABLE: [(u32, u32); 17] = [
    (0, 1),
    (1, 1),
    (12, 11),
    (10, 11),
    (16, 11),
    (40, 33),
    (24, 11),
    (20, 11),
    (32, 11),
    (80, 33),
    (18, 11),
    (15, 11),
    (64, 33),
    (160, 99),
    (4, 3),
    (3, 2),
    (2, 1),
];

fn skip_scaling_list(r: &mut Bits, size: usize) -> Option<()> {
    let mut last = 8i32;
    let mut next = 8i32;
    for _ in 0..size {
        if next != 0 {
            next = (last + r.se()? + 256) % 256;
        }
        if next != 0 {
            last = next;
        }
    }
    Some(())
}

/// A sequence parameter set, given the whole NAL unit (its one-byte header included).
pub fn parse_sps(nal: &[u8]) -> Option<Sps> {
    if nal.first()? & 31 != 7 {
        return None;
    }
    let raw = unescape(&nal[1..]);
    let mut r = Bits::new(&raw);
    let profile_idc = r.u(8)?;
    r.u(8)?;
    r.u(8)?;
    r.ue()?;
    let mut s = Sps { profile_idc, chroma_format_idc: 1, bit_depth_luma: 8, bit_depth_chroma: 8, ..Default::default() };
    if [100, 110, 122, 244, 44, 83, 86, 118, 128, 138, 139, 134, 135].contains(&profile_idc) {
        s.chroma_format_idc = r.ue()?;
        if s.chroma_format_idc == 3 {
            r.u(1)?;
        }
        s.bit_depth_luma = 8 + r.ue()?;
        s.bit_depth_chroma = 8 + r.ue()?;
        r.u(1)?;
        if r.flag()? {
            let lists = if s.chroma_format_idc != 3 { 8 } else { 12 };
            for i in 0..lists {
                if r.flag()? {
                    skip_scaling_list(&mut r, if i < 6 { 16 } else { 64 })?;
                }
            }
        }
    }
    r.ue()?;
    match r.ue()? {
        0 => {
            r.ue()?;
        }
        1 => {
            r.u(1)?;
            r.se()?;
            r.se()?;
            let n = r.ue()?;
            if n > 255 {
                return None;
            }
            for _ in 0..n {
                r.se()?;
            }
        }
        _ => {}
    }
    r.ue()?;
    r.u(1)?;
    let mbs_w = r.ue()? + 1;
    let map_h = r.ue()? + 1;
    let frame_mbs_only = r.flag()?;
    if !frame_mbs_only {
        r.u(1)?;
    }
    r.u(1)?;
    let mut w = mbs_w.checked_mul(16)?;
    let mut h = map_h.checked_mul(16)?.checked_mul(if frame_mbs_only { 1 } else { 2 })?;
    if r.flag()? {
        let (l, rt, t, b) = (r.ue()?, r.ue()?, r.ue()?, r.ue()?);
        let (sub_w, sub_h) = match s.chroma_format_idc {
            1 => (2, 2),
            2 => (2, 1),
            _ => (1, 1),
        };
        let cx = sub_w;
        let cy = sub_h * if frame_mbs_only { 1 } else { 2 };
        w = w.checked_sub((l + rt).checked_mul(cx)?)?;
        h = h.checked_sub((t + b).checked_mul(cy)?)?;
    }
    s.width = w;
    s.height = h;
    s.sar = (0, 1);
    if r.flag().unwrap_or(false) {
        if r.flag()? {
            let idc = r.u(8)?;
            if idc == 255 {
                s.sar = (r.u(16)?, r.u(16)?);
            } else if let Some(&sar) = SAR_TABLE.get(idc as usize) {
                s.sar = sar;
            }
        }
        if r.flag()? {
            r.u(1)?;
        }
        if r.flag()? {
            r.u(3)?;
            s.full_range = Some(r.flag()?);
            if r.flag()? {
                s.colour = Some((r.u(8)?, r.u(8)?, r.u(8)?));
            }
        }
    }
    Some(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Writes fields MSB first, the way the parsers read them, and adds emulation prevention for NAL units.
    struct W {
        bits: Vec<bool>,
    }
    impl W {
        fn new() -> Self {
            W { bits: Vec::new() }
        }
        fn u(&mut self, n: usize, v: u32) -> &mut Self {
            for i in (0..n).rev() {
                self.bits.push((v >> i) & 1 == 1);
            }
            self
        }
        fn ue(&mut self, v: u32) -> &mut Self {
            let x = v as u64 + 1;
            let len = 64 - x.leading_zeros() as usize;
            for _ in 0..len - 1 {
                self.bits.push(false);
            }
            for i in (0..len).rev() {
                self.bits.push((x >> i) & 1 == 1);
            }
            self
        }
        fn se(&mut self, v: i32) -> &mut Self {
            self.ue(if v > 0 { (2 * v - 1) as u32 } else { (-2 * v) as u32 })
        }
        fn bytes(&self) -> Vec<u8> {
            let mut out = vec![0u8; self.bits.len().div_ceil(8)];
            for (i, &b) in self.bits.iter().enumerate() {
                if b {
                    out[i / 8] |= 0x80 >> (i % 8);
                }
            }
            out
        }
        /// As an SPS NAL unit: header byte, payload with a stop bit, emulation prevention.
        fn sps_nal(&mut self) -> Vec<u8> {
            self.bits.push(true);
            while self.bits.len() % 8 != 0 {
                self.bits.push(false);
            }
            let mut out = vec![0x67];
            let mut zeros = 0;
            for x in self.bytes() {
                if zeros >= 2 && x <= 3 {
                    out.push(3);
                    zeros = 0;
                }
                zeros = if x == 0 { zeros + 1 } else { 0 };
                out.push(x);
            }
            out
        }
    }

    #[test]
    fn exp_golomb_round_trip() {
        let mut w = W::new();
        for v in [0, 1, 2, 3, 7, 8, 255, 65535, 1 << 20] {
            w.ue(v);
        }
        for v in [0, 1, -1, 2, -2, 100, -100] {
            w.se(v);
        }
        let b = w.bytes();
        let mut r = Bits::new(&b);
        for v in [0, 1, 2, 3, 7, 8, 255, 65535, 1 << 20] {
            assert_eq!(r.ue(), Some(v));
        }
        for v in [0, 1, -1, 2, -2, 100, -100] {
            assert_eq!(r.se(), Some(v));
        }
    }

    #[test]
    fn audio_specific_config() {
        // 44.1 kHz stereo AAC-LC: 0x12 0x10.
        assert_eq!(parse_asc(&[0x12, 0x10]), Some(Asc { aot: 2, rate: 44100, channels: 2, ext_rate: None, ps: false }));
        // 48 kHz, channel configuration 3 (front three), AAC-LC.
        assert_eq!(parse_asc(&[0x11, 0x98]), Some(Asc { aot: 2, rate: 48000, channels: 3, ext_rate: None, ps: false }));
        let six = parse_asc(&asc_lc(48000, 6)).unwrap();
        assert_eq!((six.aot, six.rate, six.channels), (2, 48000, 6));
        // Explicit HE-AAC: SBR at 24 kHz core, 48 kHz out.
        let he = W::new().u(5, 5).u(4, 6).u(4, 2).u(4, 3).u(5, 2).bytes();
        assert_eq!(parse_asc(&he), Some(Asc { aot: 5, rate: 24000, channels: 2, ext_rate: Some(48000), ps: false }));
        // An escaped object type and an explicit rate.
        let odd = W::new().u(5, 31).u(6, 10).u(4, 15).u(24, 37800).u(4, 1).bytes();
        assert_eq!(parse_asc(&odd), Some(Asc { aot: 42, rate: 37800, channels: 1, ext_rate: None, ps: false }));
        assert_eq!(parse_asc(&[0x12]), None);
        assert_eq!(asc_lc(44100, 2), [0x12, 0x10]);
    }

    /// What the decoder will give, from the configs real files carry: HE-AAC v1 and v2 said outright (AOT 5 and 29, two
    /// phone videos'), Nero's backward-compatible sync extension, and implicit signalling (the core's, until a frame).
    #[test]
    fn audio_specific_config_output() {
        let out = |b: &[u8]| parse_asc(b).unwrap().output();
        assert_eq!(out(&[0x2b, 0x92, 0x08, 0x00]), (44100, 2));
        assert_eq!(out(&[0xeb, 0x8a, 0x08, 0x00]), (44100, 2));
        assert_eq!(parse_asc(&[0xeb, 0x8a, 0x08, 0x00]).unwrap().channels, 1);
        assert_eq!(out(&[0x13, 0x90, 0x56, 0xe5, 0xa0]), (44100, 2));
        // Sync extensions for SBR and then PS, on a mono core.
        let v2 = W::new().u(5, 2).u(4, 6).u(4, 1).u(3, 0).u(11, 0x2b7).u(5, 5).u(1, 1).u(4, 3).u(11, 0x548).u(1, 1).bytes();
        assert_eq!(out(&v2), (48000, 2));
        assert_eq!(out(&[0x13, 0x10]), (24000, 2));
        assert_eq!(out(&[0x13, 0x08]), (24000, 1));
    }

    fn adts_header(crc: bool, len: usize, blocks: u32) -> Vec<u8> {
        let mut h = W::new();
        h.u(12, 0xfff).u(1, 0).u(2, 0).u(1, if crc { 0 } else { 1 }).u(2, 1).u(4, 4).u(1, 0).u(3, 2).u(4, 0).u(13, len as u32).u(11, 0x7ff).u(2, blocks);
        let mut b = h.bytes();
        if crc {
            b.extend_from_slice(&[0xab, 0xcd]);
        }
        b
    }

    #[test]
    fn adts_with_and_without_crc() {
        for crc in [false, true] {
            let payload = [1u8, 2, 3, 4, 5];
            let hl = if crc { 9 } else { 7 };
            let mut frame = adts_header(crc, hl + payload.len(), 0);
            frame.extend_from_slice(&payload);
            let h = parse_adts(&frame).unwrap();
            assert_eq!((h.header_len, h.frame_len, h.profile, h.sfi, h.channels, h.blocks), (hl, frame.len(), 1, 4, 2, 0));
            assert_eq!(strip_adts(&frame), Some(&payload[..]));
            // Not a whole frame, or two raw blocks: left as it is.
            assert_eq!(strip_adts(&frame[..frame.len() - 1]), None);
            let mut two = adts_header(crc, hl + payload.len(), 1);
            two.extend_from_slice(&payload);
            assert_eq!(strip_adts(&two), None);
        }
        assert_eq!(strip_adts(&[0x21, 0x10, 0x05]), None);
    }

    #[test]
    fn annexb_and_lengths() {
        let b = [0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x68, 3, 0, 0, 0, 1, 0x65, 9, 9];
        let n = nals(&b);
        assert_eq!(n, vec![&[0x67, 1, 2][..], &[0x68, 3][..], &[0x65, 9, 9][..]]);
        let len = [0, 0, 0, 3, 0x67, 1, 2, 0, 0, 0, 2, 0x68, 3];
        assert_eq!(lengths_to_annexb(&len, 4).unwrap(), vec![0, 0, 0, 1, 0x67, 1, 2, 0, 0, 0, 1, 0x68, 3]);
        assert_eq!(lengths_to_annexb(&[0, 5, 1], 2), None);
        assert!(has_start_code(&[0, 0, 1, 0x65]) && has_start_code(&[0, 0, 0, 1, 0x65]) && !has_start_code(&[0, 0, 2]));
    }

    /// Length-prefixed packets whose first length reads as a start code: a NAL unit of 256 to 511 bytes (00 00 01 xx),
    /// or of one byte (00 00 00 01). Both are MP4 packets, to be converted, not passed on as Annex B.
    #[test]
    fn lengths_that_look_like_start_codes() {
        let annexb = |raw: &[u8], n| to_annexb(raw, n).map(|c| c.into_owned());
        for first in [256usize, 300, 511, 1] {
            let mut nal = vec![0x41u8; first];
            nal[0] = if first == 1 { 0x09 } else { 0x41 };
            let mut raw = (first as u32).to_be_bytes().to_vec();
            raw.extend_from_slice(&nal);
            raw.extend_from_slice(&[0, 0, 0, 3, 0x41, 0x9a, 0x02]);
            let mut want = vec![0, 0, 0, 1];
            want.extend_from_slice(&nal);
            want.extend_from_slice(&[0, 0, 0, 1, 0x41, 0x9a, 0x02]);
            assert_eq!(annexb(&raw, Some(4)), Some(want), "first NAL of {first} bytes");
        }
        // Two-byte lengths: a 1-byte NAL is 00 01, which no start code begins with; 256 bytes is 01 00.
        let raw = [0, 1, 0x09, 0, 2, 0x41, 0x9a];
        assert_eq!(annexb(&raw, Some(2)), Some(vec![0, 0, 0, 1, 0x09, 0, 0, 0, 1, 0x41, 0x9a]));
    }

    /// Annex B where avcC said lengths (some muxers and pages do that): the lengths don't tile it, so it's kept as it is.
    #[test]
    fn annexb_despite_avcc() {
        let raw = [0, 0, 0, 1, 0x65, 0x88, 0x84, 0, 0, 1, 0x65, 0x11];
        assert_eq!(to_annexb(&raw, Some(4)).as_deref(), Some(&raw[..]));
        let three = [0, 0, 1, 0x41, 0x9a, 0x02, 0x40];
        assert_eq!(to_annexb(&three, Some(4)).as_deref(), Some(&three[..]));
        // Without avcC everything is Annex B already.
        assert_eq!(to_annexb(&[1, 2, 3], None).as_deref(), Some(&[1u8, 2, 3][..]));
        // Neither tiling lengths nor a start code: refused.
        assert_eq!(to_annexb(&[0, 0, 0, 9, 0x41], Some(4)), None);
    }

    #[test]
    fn avcc_record() {
        let sps = [0x67, 0x64, 0x00, 0x28];
        let pps = [0x68, 0xee, 0x3c];
        let mut rec = vec![1, 0x64, 0, 0x28, 0xff, 0xe1, 0, sps.len() as u8];
        rec.extend_from_slice(&sps);
        rec.extend_from_slice(&[1, 0, pps.len() as u8]);
        rec.extend_from_slice(&pps);
        let a = parse_avcc(&rec).unwrap();
        assert_eq!(a.length_size, 4);
        assert_eq!(a.sps, vec![sps.to_vec()]);
        let mut want = vec![0, 0, 0, 1];
        want.extend_from_slice(&sps);
        want.extend_from_slice(&[0, 0, 0, 1]);
        want.extend_from_slice(&pps);
        assert_eq!(a.params, want);
        assert!(parse_avcc(&rec[..rec.len() - 1]).is_none());
    }

    #[test]
    fn unescape_removes_emulation_prevention() {
        assert_eq!(unescape(&[0x67, 0, 0, 3, 1, 0, 0, 3, 0, 5]), vec![0x67, 0, 0, 1, 0, 0, 0, 5]);
    }

    /// Writes an SPS with the given profile, size, cropping and VUI, the way an encoder would.
    fn sps(profile: u32, mbs: (u32, u32), frame_mbs_only: bool, crop: Option<(u32, u32, u32, u32)>, vui: Option<(u32, Option<(u32, u32)>, Option<(bool, Option<(u32, u32, u32)>)>)>) -> Vec<u8> {
        let mut w = W::new();
        w.u(8, profile).u(8, 0).u(8, 40).ue(0);
        if profile == 100 {
            w.ue(1).ue(0).ue(0).u(1, 0).u(1, 1);
            // One scaling list present, with a few deltas, the rest absent.
            w.u(1, 1).se(3).se(-2).se(0);
            for _ in 0..13 {
                w.se(0);
            }
            for _ in 1..8 {
                w.u(1, 0);
            }
        }
        w.ue(0).ue(1).u(1, 0).se(-1).se(2).ue(2).se(5).se(-5).ue(4).u(1, 0).ue(mbs.0 - 1).ue(mbs.1 - 1).u(1, frame_mbs_only as u32);
        if !frame_mbs_only {
            w.u(1, 0);
        }
        w.u(1, 1);
        match crop {
            Some((l, r, t, b)) => {
                w.u(1, 1).ue(l).ue(r).ue(t).ue(b);
            }
            None => {
                w.u(1, 0);
            }
        }
        match vui {
            None => {
                w.u(1, 0);
            }
            Some((idc, ext, signal)) => {
                w.u(1, 1).u(1, 1).u(8, idc);
                if let Some((a, b)) = ext {
                    w.u(16, a).u(16, b);
                }
                w.u(1, 0);
                match signal {
                    None => {
                        w.u(1, 0);
                    }
                    Some((full, colour)) => {
                        w.u(1, 1).u(3, 5).u(1, full as u32);
                        match colour {
                            None => {
                                w.u(1, 0);
                            }
                            Some((p, t, m)) => {
                                w.u(1, 1).u(8, p).u(8, t).u(8, m);
                            }
                        }
                    }
                }
                w.u(1, 0);
            }
        }
        w.sps_nal()
    }

    #[test]
    fn sps_size_and_cropping() {
        // 1920x1080: 120x68 macroblocks cropped by 4 chroma rows (8 luma).
        let s = parse_sps(&sps(100, (120, 68), true, Some((0, 0, 0, 4)), None)).unwrap();
        assert_eq!((s.width, s.height, s.chroma_format_idc, s.bit_depth_luma, s.sar, s.colour, s.full_range), (1920, 1080, 1, 8, (0, 1), None, None));
        // Baseline 640x360, fields (not frame_mbs_only) doubling the height.
        let s = parse_sps(&sps(66, (40, 12), false, Some((0, 0, 0, 6)), None)).unwrap();
        assert_eq!((s.width, s.height), (640, 360));
    }

    #[test]
    fn sps_vui_aspect_and_colour() {
        let s = parse_sps(&sps(100, (45, 30), true, None, Some((14, None, Some((false, Some((1, 1, 1)))))))).unwrap();
        assert_eq!((s.width, s.height, s.sar, s.colour, s.full_range), (720, 480, (4, 3), Some((1, 1, 1)), Some(false)));
        let s = parse_sps(&sps(66, (80, 45), true, None, Some((255, Some((64, 45)), Some((true, None)))))).unwrap();
        assert_eq!((s.sar, s.colour, s.full_range), ((64, 45), None, Some(true)));
        let s = parse_sps(&sps(66, (80, 45), true, None, Some((1, None, None)))).unwrap();
        assert_eq!((s.width, s.height, s.sar, s.colour), (1280, 720, (1, 1), None));
        // BT.2020 PQ, limited range.
        let s = parse_sps(&sps(100, (240, 135), true, None, Some((1, None, Some((false, Some((9, 16, 9)))))))).unwrap();
        assert_eq!((s.width, s.height, s.colour), (3840, 2160, Some((9, 16, 9))));
    }

    #[test]
    fn sps_rejects_garbage() {
        assert_eq!(parse_sps(&[0x68, 1, 2, 3]), None);
        assert_eq!(parse_sps(&[0x67, 0x64]), None);
        assert_eq!(parse_sps(&[]), None);
    }
}
