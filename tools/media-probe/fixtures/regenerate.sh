#!/usr/bin/env bash
# Synthetic local test signals. The ffmpeg executable is only a generator;
# generated media does not bundle or link its executable or libraries.
set -euo pipefail
cd "$(dirname "$0")"
for format in ogg wav; do
    codec=libvorbis
    [[ "$format" != wav ]] || codec=pcm_s16le
    ffmpeg -hide_banner -loglevel error -f lavfi \
        -i sine=frequency=440:sample_rate=48000:duration=0.1 \
        -map_metadata -1 -c:a "$codec" -fflags +bitexact -flags:a +bitexact \
        -y "tone.$format"
done
