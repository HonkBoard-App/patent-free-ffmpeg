# electron-ffmpeg-mf

A replacement `ffmpeg.dll` for Electron on Windows. It plays AAC and H.264 through Windows' own decoders, so your app
can ship Electron's patent-free FFmpeg and still play them.

## How it works

Electron loads a file called `ffmpeg.dll`. You ship two DLLs:

- **`ffmpeg_real.dll`**: Electron's own free build of FFmpeg, renamed and otherwise unchanged. It has no AAC or H.264
  decoder.
- **`ffmpeg.dll`**: this project. It's a thin layer in front of the real one.

Almost every function call goes straight to `ffmpeg_real.dll`. The DLL's export table does the forwarding, so there's
no extra code in the way. Six functions are ours:

| Function | What ours does |
|---|---|
| `avcodec_find_decoder` | When the free DLL has no AAC or H.264 decoder, it hands back ours. Ours pass the compressed data to Microsoft's AAC and H.264 decoders (Media Foundation). |
| `avcodec_parameters_to_context` | Fills in what FFmpeg leaves blank about an AAC track when it has no AAC decoder |
| `av_log_set_level` | Chromium calls it before a renderer's sandbox closes, so it's where the proxy gets Media Foundation ready |
| `av_read_frame`, `av_seek_frame`, `avformat_close_input` | Keep track of each packet's start and end trims for HE-AAC, whose frames come out of Windows' decoder one packet late |

Everything works as before: `<audio>`, `<video>`, Media Source Extensions, WebCodecs, `decodeAudioData`,
`setSinkId`, and capturing a page's sound.

### When something doesn't match

The proxy reads FFmpeg's internal structures at fixed positions, which are only correct for one FFmpeg version. Before
it hands out a decoder, it checks two things:

- that `ffmpeg_real.dll` is the exact build it was made for;
- that new structures from that DLL hold FFmpeg's default values at every position it uses.

If either check fails, or the PC has no Media Foundation (Windows N without the Media Feature Pack), the proxy stays
out of the way and the free DLL works alone. That means no AAC or H.264, but no crash.

## Using a ready-made download

1. Download `electron-ffmpeg-mf-v<version>-win32-x64.zip` from the [releases](https://github.com/HonkBoard-App/patent-free-ffmpeg/releases). The version must
   match your Electron version **exactly**.
2. Put `ffmpeg.dll` and `ffmpeg_real.dll` beside your app's `.exe`, replacing its `ffmpeg.dll`.
3. Include `NOTICE.txt`, `LGPL-2.1.txt` and `LICENSE-MIT.txt` with your app's licenses.

With electron-builder, one way to do this is an `afterPack` hook that copies the two DLLs into
`context.appOutDir`.

## Building it yourself

You need [Rust](https://rustup.rs) (the `stable-x86_64-pc-windows-gnu` toolchain is what we test) and Node 18 or newer.
The crate has no dependencies. Run these from your Electron app's folder, or add `--electron <path to node_modules/electron>`:

```sh
node path/to/electron-ffmpeg-mf/ffmpeg-mf.cjs build     # downloads the free DLL, checks it, builds both into ./out
node path/to/electron-ffmpeg-mf/ffmpeg-mf.cjs install   # copies them into node_modules/electron/dist, for development
node path/to/electron-ffmpeg-mf/ffmpeg-mf.cjs check     # checks that a folder has the right pair
```

- **`build`** checks the free zip's hash three ways: against Electron's release, Electron's own `checksums.json`, and
  [`pinned.json`](pinned.json). Then it checks that the built DLL exports every function the free one does.
- **`npm install` puts Electron's normal DLL back.** Calling `installIfBuilt(dir)` (from
  `require('./ffmpeg-mf.cjs')`) in a postinstall script puts the pair back quickly.
- **For packaging**, run `install(appDir, built(), { stamp: false })`, then `check(appDir)`.
- **`free` and `proprietary`** swap in the free DLL alone, or Electron's normal one, to compare.

On GitHub, **Actions → Build the Electron ffmpeg.dll → Run workflow** builds the pinned version and publishes the zip.

`cargo test` runs the unit tests (the bitstream parsers, H.264 headers and trims) without Electron.

**Currently pinned:** Electron 44.12.2 (Chromium 152, FFmpeg `2b68d2ba`).

## Electron upgrades

Each Electron version can bring a new FFmpeg, so the proxy is pinned to one at a time.

1. Install the new Electron, then run `node ffmpeg-mf.cjs pin`. It finds the new FFmpeg revision, and lists any changes
   Electron made to FFmpeg since the pinned version.
   - **Same FFmpeg, and nothing relevant changed:** it pins the new version. Go to step 2.
   - **Same FFmpeg, but a patch touches the structures the proxy reads:** it pins nothing. Read those patches, then pin
     by hand (below).
   - **A new FFmpeg:** it pins nothing. Compare these between the two revisions: AVCodecContext
     (`libavcodec/avcodec.h`), AVFrame (`libavutil/frame.h`), AVPacket (`libavcodec/packet.h`), AVCodec
     (`libavcodec/codec.h`), FFCodec (`libavcodec/codec_internal.h`), and how `libavcodec/decode.c` takes frames from a
     decoder. They're at `https://chromium.googlesource.com/chromium/third_party/ffmpeg/+/<revision>/<file>`. Update
     any offset in `src/av.rs` that moved, set `FFMPEG_REVISION`, and put the new revision, Electron version and zip
     hash in `pinned.json`, with `freeDllSha256` left empty.
2. Run `node ffmpeg-mf.cjs build`. It fills in `freeDllSha256`.
3. Test AAC and H.264 playback, and run `cargo test`.

A pull request with a new pin is very welcome.

## Logging

Problems are logged once per process, to stderr (Electron's `--enable-logging` shows it) and to the Windows debugger
stream (DebugView). Set `FFMPEG_MF_LOG=1` for more detail, and `FFMPEG_MF_LOGFILE=<file>` to also write it to a file.
Sandboxed renderers don't see environment variables, so `build --debug-log <file>` compiles the logging in instead.
`check` refuses such a build, so it can't ship by mistake.

## License

The proxy is MIT. `ffmpeg_real.dll` is Electron's build of Chromium's FFmpeg, under LGPL-2.1. Keep both as separate
files that users can replace, as the LGPL requires.
