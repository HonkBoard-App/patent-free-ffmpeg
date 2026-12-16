# Audio-only FFmpeg for Windows

[`build.sh`](build.sh) checks the source archive digest and builds FFmpeg 8.1.4 with LAME 3.100 into a single `ffmpeg.exe` for Windows x64. It has
no patented codecs, and it's licensed LGPL-2.1-or-later.

## What it can do

| | |
|---|---|
| **Read** | MP3, MP2, MP1, WAV/W64, AIFF, FLAC, Ogg (Vorbis, Opus, Speex), ALAC, AC-3, APE, WavPack, TTA, GSM, G.722, G.726, PCM and ADPCM variants, and the sound track of MP4, MKV, WebM, AVI, FLV, MPEG-TS and MPEG-PS files |
| **Filter** | `atrim`, `asetpts`, `asetrate`, `aresample`, `afade`, `volume`, `aformat` |
| **Write** | MP3 (LAME), FLAC, WAV (16-, 24- and 32-bit integer, 32-bit float) |
| **Copy a track unchanged** | into `.m4a`, `.ogg`, `.mp3`, `.flac` or `.wav` (`-c copy`) |
| **Left out** | AAC, E-AC-3, AMR, WMA, H.264, HEVC and Musepack ([why](PATENTS.md)), plus video decoding, networking, `ffprobe` and `ffplay` |

Some examples:

```sh
ffmpeg -i song.flac -q:a 2 song.mp3                                    # convert to MP3
ffmpeg -i in.wav -af "atrim=start=1:end=5,asetpts=PTS-STARTPTS" out.flac   # cut seconds 1 to 5
ffmpeg -i video.mp4 -vn -c:a copy sound.m4a                            # copy an AAC track out, untouched
```

## Getting it

**Download it:** `ffmpeg.exe`, its licenses and its exact source are in each `ffmpeg-free-*`
[release](https://github.com/HonkBoard-App/patent-free-ffmpeg/releases).

**Build it on GitHub:** in your fork, go to **Actions → Build audio-only FFmpeg → Run workflow**. It builds the exe,
tests it under Wine, and publishes a release.

**Build it yourself** on Ubuntu 24.04 (or WSL):

```sh
sudo apt-get install -y mingw-w64 nasm make pkg-config xz-utils
bash audio-ffmpeg/build.sh      # the result goes in ./dist
```

## Keeping patented codecs out

The build stops if a patented codec gets switched on. To check any `ffmpeg.exe` yourself:

```sh
node audio-ffmpeg/check-patented.cjs path/to/ffmpeg.exe
```

It exits with code 1 and names any codec it finds. You can also `require()` it from a release script:
`patentedDecoders(exe)` returns the list.

## Shipping it with a closed-source app (LGPL)

- Run `ffmpeg.exe` as a separate program. Don't link it into your code.
- Include `FFMPEG-LICENSE.txt` and `LAME-LICENSE.txt`, and either the source tarballs (the build puts them in `dist/`)
  or a written offer of the source.
- Let users replace `ffmpeg.exe` with their own build.

## Decoding the formats it leaves out

Use Windows' **Media Foundation** Source Reader, and ask it for 32-bit float output, so it adds no resampling or
channel mixing. Some things we learned:

- **Copy the track out first.** Windows picks its reader by file extension, so copy the track into a container it
  knows (`-c copy`: AAC → `.m4a`, E-AC-3 → `.mp4`), or give it a hard link with the right extension.
- **Dolby (E-AC-3).** By default Windows makes the dialogue louder and compresses the sound heavily. To get the sound as
  it was mastered, set `CODECAPI_AVDecDDOperationalMode` to 3 and both
  `CODECAPI_AVDecDDDynamicRangeScaleHigh` and `CODECAPI_AVDecDDDynamicRangeScaleLow` to 0, on the decoder's attributes
  (`IMFSourceReaderEx::GetTransformForStream`, then `GetAttributes`). Mono E-AC-3 still comes out 3.01 dB quieter
  than FFmpeg's decoder gives.
- **AMR-WB and AAC in LATM** (found in TV recordings): Windows has no decoder for either.
- **Windows N editions** have none of these decoders until the Media Feature Pack is installed.
