#!/usr/bin/env bash
# Pinned development prefix. Never download a prebuilt GPL-enabled binary.
set -euo pipefail
version=8.0.4
sha256=4ac09a40b68b0d5328c195b264ed92021d821bfc26dfba80c3be25c47aec2e3a
root=${1:?usage: build-ffmpeg.sh absolute-build-directory}
mkdir -p "$root"
root=$(cd "$root" && pwd)
archive="$root/ffmpeg-$version.tar.xz"
if [[ ! -f "$archive" ]]; then
    curl --fail --location --retry 3 "https://ffmpeg.org/releases/ffmpeg-$version.tar.xz" -o "$archive"
fi
if command -v sha256sum >/dev/null; then
    actual=$(sha256sum "$archive" | cut -d ' ' -f 1)
else
    actual=$(shasum -a 256 "$archive" | cut -d ' ' -f 1)
fi
[[ "$actual" == "$sha256" ]] || { echo 'FFmpeg archive checksum mismatch' >&2; exit 1; }
if [[ ! -d "$root/ffmpeg-$version" ]]; then
    tar -xJf "$archive" -C "$root"
fi
mkdir -p "$root/build" "$root/prefix/share/lavacat-media"
cd "$root/build"
options=(
    --prefix="$root/prefix"
    --disable-autodetect --disable-everything --disable-programs --disable-doc
    --disable-gpl --disable-nonfree --disable-version3
    --enable-shared --disable-static --disable-network --disable-protocols
    --disable-x86asm
    --enable-avcodec --enable-avformat --enable-avutil
    --enable-avdevice --enable-avfilter --enable-swscale --enable-swresample
    --enable-demuxer=mov,matroska,ogg
    --enable-decoder=h264,vp8,vp9,av1,aac,opus,vorbis,mp3,flac
    --enable-parser=h264,vp8,vp9,av1,aac,opus,vorbis,mpegaudio,flac
)
case "${OSTYPE:-}" in
    msys*|cygwin*) options+=(--toolchain=msvc --arch=x86_64 --target-os=win64) ;;
esac
"$root/ffmpeg-$version/configure" "${options[@]}"
make -j "${MEDIA_BUILD_JOBS:-2}"
make install
notice="$root/prefix/share/lavacat-media"
cp "$root/ffmpeg-$version/COPYING.LGPLv2.1" "$notice/"
cp config.h "$notice/"
printf '%q ' "${options[@]}" > "$notice/configure.txt"
printf '\nsource=https://ffmpeg.org/releases/ffmpeg-%s.tar.xz\nsha256=%s\n' "$version" "$sha256" > "$notice/source.txt"
