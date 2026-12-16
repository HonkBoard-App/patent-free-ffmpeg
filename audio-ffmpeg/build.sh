#!/usr/bin/env bash
# Builds an audio-only FFmpeg for Windows x64 (cross-compiled on Ubuntu with mingw-w64).
# LGPL-2.1-or-later: no --enable-gpl, --enable-nonfree or --enable-version3, and the only external library is LAME (LGPL).
# Output in ./dist: ffmpeg.exe, the license texts, the exact source tarballs and BUILD-INFO.txt.
# It reads audio (including the sound track of video files), trims/fades/speeds/changes volume, and writes MP3, WAV and
# FLAC, or copies a sound track into an .m4a as it is.
# No patented codec is built in: AAC, E-AC-3, AMR and WMA are left to Windows' own decoders (Media Foundation), which
# Microsoft licenses. Every decoder and encoder here is free of patents, or its patents have run out; PATENTS.md gives
# each one's reason. The check after the build stops it if a patented one gets back in.
set -euo pipefail

FFMPEG_VERSION=8.1.4
FFMPEG_SHA256=8155bdaf6640bfcec206d543a152832d1737a225eb64edf7d9e4f912f0f04bac
LAME_VERSION=3.100
HOST=x86_64-w64-mingw32
ROOT=$(pwd)
PREFIX=$ROOT/prefix
DIST=$ROOT/dist
mkdir -p src "$PREFIX" "$DIST"

curl -fsSL -o "src/ffmpeg-$FFMPEG_VERSION.tar.xz" "https://ffmpeg.org/releases/ffmpeg-$FFMPEG_VERSION.tar.xz"
printf '%s  %s\n' "$FFMPEG_SHA256" "src/ffmpeg-$FFMPEG_VERSION.tar.xz" | sha256sum -c -
curl -fsSL -o "src/lame-$LAME_VERSION.tar.gz" "https://downloads.sourceforge.net/project/lame/lame/$LAME_VERSION/lame-$LAME_VERSION.tar.gz"
tar -xf "src/ffmpeg-$FFMPEG_VERSION.tar.xz" -C src
tar -xf "src/lame-$LAME_VERSION.tar.gz" -C src

# LAME (MP3 encoder), static library only
cd "src/lame-$LAME_VERSION"
./configure --host=$HOST --prefix="$PREFIX" --enable-static --disable-shared --disable-frontend --disable-decoder --disable-gtktest
make -j"$(nproc)"
make install
cd "$ROOT"

DECODERS=mp3,mp3float,mp2,mp2float,mp1,mp1float,alac,flac,vorbis,opus,speex,ac3,ape,wavpack,tta,gsm,gsm_ms,pcm_s8,pcm_u8,pcm_s16le,pcm_s16be,pcm_u16le,pcm_u16be,pcm_s24le,pcm_s24be,pcm_s32le,pcm_s32be,pcm_f32le,pcm_f32be,pcm_f64le,pcm_f64be,pcm_alaw,pcm_mulaw,adpcm_ima_wav,adpcm_ms,adpcm_ima_qt,adpcm_g722,adpcm_g726,adpcm_g726le,adpcm_yamaha
# The demuxers only read containers (no decoding): AAC, E-AC-3, AMR and WMA tracks in them are copied out for Windows.
DEMUXERS=mp3,wav,w64,aiff,flac,ogg,matroska,mov,aac,ac3,eac3,caf,au,amr,avi,flv,asf,ape,wv,tta,gsm,g722,g726,g726le,mpegts,mpegps,voc
PARSERS=mpegaudio,aac,aac_latm,flac,vorbis,opus,ac3,gsm
FILTERS=abuffer,abuffersink,aformat,anull,aresample,atrim,asetpts,asetrate,afade,volume
ENCODERS=libmp3lame,flac,pcm_s16le,pcm_s24le,pcm_s32le,pcm_f32le
# mp4/ipod: a sound track copied as it is into an .m4a (aac_adtstoasc rewrites a raw .aac file's frame headers for it);
# ogg: an Opus or Vorbis track copied out of a video or .mka.
MUXERS=mp3,wav,flac,mp4,ipod,ogg
BSFS=aac_adtstoasc
PATENTED='aac aac_fixed aac_latm eac3 amrnb amrwb wmav1 wmav2 wmapro wmalossless wmavoice h264 hevc'
# Musepack (decoders mpc7 and mpc8, readers mpc and mpc8): left out, as a pending patent application could not be
# traced to its end. The check below stops the build if it comes back.
DROPPED_CODECS='mpc7 mpc8'
DROPPED_DEMUXERS='mpc mpc8'

cd "src/ffmpeg-$FFMPEG_VERSION"
PKG_CONFIG_PATH="$PREFIX/lib/pkgconfig" ./configure \
  --prefix="$PREFIX" --arch=x86_64 --target-os=mingw32 --cross-prefix=$HOST- --pkg-config=pkg-config --pkg-config-flags=--static \
  --disable-everything --disable-autodetect --disable-network --disable-doc --disable-debug \
  --disable-ffplay --disable-ffprobe --disable-avdevice --disable-swscale \
  --enable-small --enable-protocol=file,pipe \
  --enable-decoder=$DECODERS --enable-demuxer=$DEMUXERS --enable-parser=$PARSERS --enable-filter=$FILTERS \
  --enable-libmp3lame --enable-encoder=$ENCODERS --enable-muxer=$MUXERS --enable-bsf=$BSFS \
  --extra-cflags="-I$PREFIX/include" --extra-ldflags="-L$PREFIX/lib -static"
make -j"$(nproc)"
$HOST-strip ffmpeg.exe
cp ffmpeg.exe "$DIST/"
cp COPYING.LGPLv2.1 "$DIST/FFMPEG-LICENSE.txt"
cp "$ROOT/src/lame-$LAME_VERSION/COPYING" "$DIST/LAME-LICENSE.txt"
CONFIG=$(grep -m1 'FFMPEG_CONFIGURATION' config.h | sed 's/^#define FFMPEG_CONFIGURATION "//; s/"$//')
cd "$ROOT"

if echo "$CONFIG" | grep -Eq -- '--enable-(gpl|nonfree|version3)'; then echo 'Not an LGPL-2.1 build'; exit 1; fi
# No patented decoder or encoder: config.h says which were built in.
for c in $PATENTED; do
  if grep -Eq "^#define CONFIG_$(echo "$c" | tr a-z A-Z)_(DECODER|ENCODER) 1" "src/ffmpeg-$FFMPEG_VERSION/config_components.h"; then echo "Patented codec built in: $c"; exit 1; fi
done
for c in $DROPPED_CODECS; do
  if grep -Eq "^#define CONFIG_$(echo "$c" | tr a-z A-Z)_(DECODER|ENCODER) 1" "src/ffmpeg-$FFMPEG_VERSION/config_components.h"; then echo "Dropped codec built in: $c (Musepack: a pending patent application could not be traced to its end)"; exit 1; fi
done
for c in $DROPPED_DEMUXERS; do
  if grep -Eq "^#define CONFIG_$(echo "$c" | tr a-z A-Z)_DEMUXER 1" "src/ffmpeg-$FFMPEG_VERSION/config_components.h"; then echo "Dropped reader built in: $c (Musepack: a pending patent application could not be traced to its end)"; exit 1; fi
done
cp "src/ffmpeg-$FFMPEG_VERSION.tar.xz" "src/lame-$LAME_VERSION.tar.gz" "$DIST/"
cat > "$DIST/BUILD-INFO.txt" <<EOF
FFmpeg $FFMPEG_VERSION, audio-only build (LGPL-2.1-or-later, no GPL or non-free parts)
With LAME $LAME_VERSION (LGPL-2.0-or-later) for MP3 encoding, linked statically.
No patented codecs: AAC, E-AC-3, AMR and WMA are left to Windows' own decoders.

Built by audio-ffmpeg/build.sh in https://github.com/HonkBoard-App/patent-free-ffmpeg (cross-compiled with mingw-w64 on Ubuntu).
Exact source: ffmpeg-$FFMPEG_VERSION.tar.xz (https://ffmpeg.org/releases/) and lame-$LAME_VERSION.tar.gz (https://lame.sourceforge.io)
sha256:
$(cd "$DIST" && sha256sum "ffmpeg-$FFMPEG_VERSION.tar.xz" "lame-$LAME_VERSION.tar.gz" ffmpeg.exe)

configuration: $CONFIG
EOF
cat "$DIST/BUILD-INFO.txt"
ls -la "$DIST"
