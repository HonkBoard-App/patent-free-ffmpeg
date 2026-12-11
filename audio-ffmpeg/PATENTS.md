# What's in the audio-only FFmpeg, and why each part is free to ship

This is the reasoning behind which codecs [build.sh](build.sh) turns on and which it leaves out. It's our own research,
written down so others can check it. It isn't legal advice: if you sell software, have your own lawyer look.

## Left out: patented codecs

| Codec | Why it's out | What to use instead on Windows |
|---|---|---|
| AAC (LC, HE, LATM) | Patent pool (Via LA) with no free tier for decoders | Microsoft's AAC decoder (Media Foundation), licensed with Windows |
| E-AC-3 (Dolby Digital Plus) | Dolby patents | Windows' Dolby decoder (Media Foundation) |
| AMR-NB, AMR-WB | Patent pool | Windows' AMR-NB decoder (Windows has none for AMR-WB) |
| WMA (v1, v2, Pro, Lossless, Voice) | Microsoft patents | Windows' own WMA decoders |
| H.264, HEVC | Patent pools (this build has no video decoders at all) | Windows' decoders, or [electron-ffmpeg-mf](../electron-ffmpeg-mf) in Electron |
| Musepack (mpc7, mpc8 and their readers) | A pending patent application (on noise substitution) whose fate we couldn't trace | — |

The container readers for those formats stay in (MP4, Matroska, ASF, AVI, raw AAC, AMR, E-AC-3): reading a container
isn't decoding. So the build can still copy a patented track out unchanged, for example an AAC track into an `.m4a`,
for a decoder that's licensed to handle it.

## Kept in, and why each one is free

- **MP3, MP2, MP1**: the last US patents ran out in April 2017.
- **AC-3 (Dolby Digital)**: its patents ran out in March 2017.
- **G.722** (1988), **G.726** (1990), **IMA ADPCM** (1992), **GSM 06.10** (1990): their patents ran out long ago.
- **FLAC, Vorbis, Opus, Speex, WavPack, Monkey's Audio, TTA**: free formats. Opus comes with royalty-free grants from
  its contributors. Speex was made to avoid software patents and is BSD-licensed.
- **Apple Lossless (ALAC)**: Apple released it under Apache-2.0 in 2011.
- **PCM** in every bit depth, and A-law and μ-law: no patents.
- **Encoders**: LAME for MP3 (MP3's patents have run out), FLAC, and PCM WAV.

## Guards

A patented codec can't come back in without someone noticing:

1. `build.sh` reads FFmpeg's `config_components.h` after configuring, and stops if any patented or dropped decoder,
   encoder or reader is turned on.
2. The [workflow](../.github/workflows/audio-ffmpeg.yml) runs the built `ffmpeg.exe` under Wine and fails if one of them
   is listed.
3. [check-patented.cjs](check-patented.cjs) does the same check on any `ffmpeg.exe` you're about to ship.

## Licensing (copyright, not patents)

The build is **LGPL-2.1-or-later**: it uses no `--enable-gpl`, `--enable-nonfree` or `--enable-version3`, and its only
outside library is LAME (LGPL). To ship it in a closed-source app:

- Run `ffmpeg.exe` as a separate program. Don't link it into your own code.
- Ship the license texts (`FFMPEG-LICENSE.txt`, `LAME-LICENSE.txt`) and either the exact source tarballs (the build
  copies them into `dist/`) or a written offer of the source.
- Let users replace `ffmpeg.exe` with their own build.
