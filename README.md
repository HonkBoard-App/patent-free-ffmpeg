# Patent-free FFmpeg for Windows

**Play and convert audio and video on Windows without shipping patented codecs, so you don't owe patent royalties.**

Free and open source (MIT). Made by the team behind [HonkBoard](https://honkboard.app), who built it for our own app.

---

## The problem

Many common media formats are covered by patents. If your app contains a decoder for them, you may owe royalties for
every copy you sell. The main ones are:

- **AAC**: the sound in almost every MP4 video and `.m4a` file. There's no free tier.
- **H.264**: the picture in most MP4 videos.
- **WMA, AMR and Dolby Digital Plus (E-AC-3)**: less common, but they're patented too.

Normal builds of FFmpeg include all of these, and so does the `ffmpeg.dll` that comes with Electron.

## The fix

**Windows already has decoders for these formats, and Microsoft pays for them.** This project leaves the patented
decoders out of FFmpeg and hands those formats to Windows' own decoders, the way Firefox does. Your app plays the
same files as before, but it doesn't contain a patented decoder.

## What's here

There are two parts. Use whichever fits your app, or both.

### 1. A small, audio-only `ffmpeg.exe`

**For you if** your app runs `ffmpeg.exe` to read, cut, convert or save audio.

- **2.7 MB**, compared with over 100 MB for a full FFmpeg.
- **Reads** MP3, WAV, FLAC, Ogg, Opus, ALAC, AC-3, APE, WavPack and more, plus the sound in MP4, MKV, WebM and AVI
  videos.
- **Saves** MP3, FLAC and WAV.
- **Doesn't contain** AAC, WMA, AMR, E-AC-3, H.264 or HEVC. It can still copy those tracks out of a file untouched,
  so Windows can decode them.
- **LGPL license**, so you can ship it with a paid, closed-source app.

**How to get it:** download `ffmpeg.exe` from the [latest release](https://github.com/HonkBoard-App/patent-free-ffmpeg/releases), and put it next to your app.

→ [Full details](audio-ffmpeg/README.md) · [Why each format is in or out](audio-ffmpeg/PATENTS.md)

### 2. An `ffmpeg.dll` for Electron apps

**For you if** your app is built with [Electron](https://www.electronjs.org) and runs on Windows.

Electron comes with two versions of its `ffmpeg.dll`:

| | Plays AAC and H.264? | Patent royalties? |
|---|---|---|
| Electron's normal `ffmpeg.dll` | Yes | Possibly owed |
| Electron's "free" `ffmpeg.dll` | **No**: videos play with no sound, and `.m4a` files won't open | None |
| **This project** (the free one, plus ours in front of it) | **Yes**, through Windows | None |

**How to use it:**

1. Download `electron-ffmpeg-mf-v<version>-win32-x64.zip` from the [releases](https://github.com/HonkBoard-App/patent-free-ffmpeg/releases). The version in the
   name must match your app's Electron version **exactly**.
2. Unzip it. Copy `ffmpeg.dll` and `ffmpeg_real.dll` into the folder with your app's `.exe`, replacing the
   `ffmpeg.dll` that's there.
3. Ship the zip's `NOTICE.txt`, `LGPL-2.1.txt` and `LICENSE-MIT.txt` with your app's other licenses.

That's all. Nothing in your code changes.

If anything doesn't match (a different Electron version, or a Windows edition without media support), it switches
itself off and behaves exactly like Electron's free DLL. It won't crash your app.

If there's no download for your Electron version, you can build it yourself. That takes a few minutes and needs
Rust installed.

→ [Full details, building, and Electron upgrades](electron-ffmpeg-mf/README.md)

---

## Common questions

**Does it make the sound or picture worse?**
No. Windows' decoders give the full-quality result, and nothing is resampled or mixed down along the way. We checked
the AAC output sample by sample against FFmpeg's own decoder.

**Does it work on every Windows PC?**
On Windows 10 and 11, yes. The "N" editions sold in Europe leave out Windows' media features until the free
[Media Feature Pack](https://support.microsoft.com/topic/media-feature-pack-list-for-windows-n-editions-c1c6fffa-d052-8338-7a79-a4bb980a700a)
is installed. Without it, these formats won't play, but nothing crashes.

**Mac or Linux?**
No. This relies on Windows' decoders. On a Mac, Apple's decoders could do the same job, but that isn't built.

**Is this legal advice?**
No. This is what we ship and why, written down so you can check it for yourself. If you sell software, have a
lawyer look at your situation.

## Contributing

Issues and pull requests are welcome. If a new Electron version needs updating, see
[Electron upgrades](electron-ffmpeg-mf/README.md#electron-upgrades).

## License

[MIT](LICENSE), © 2026 HonkBoard LLC. FFmpeg and LAME keep their own licenses (LGPL).

HonkBoard™ is a trademark of HonkBoard LLC. FFmpeg is a trademark of Fabrice Bellard. Electron is a trademark of the
OpenJS Foundation. Windows is a trademark of Microsoft Corporation. This project isn't affiliated with or endorsed by
any of them.
