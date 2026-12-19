#!/usr/bin/env bash
# Synthetic audio/video only. This authoring CLI is not linked or distributed.
# Byte-stable on the same ffmpeg + encoder versions. No external media input.
set -euo pipefail
cd "$(dirname "$0")"
run() {
    ffmpeg -hide_banner -loglevel error -nostdin -y -filter_threads 1 "$@"
}
source_video=(-f lavfi -i 'testsrc2=s=160x90:r=24:d=2')
source_audio=(-f lavfi -i 'sine=frequency=440:sample_rate=44100:duration=2')
flags=(-map_metadata -1 -fflags +bitexact -flags:v +bitexact -flags:a +bitexact -threads 1)
run "${source_video[@]}" "${source_audio[@]}" "${flags[@]}" \
    -c:v libx264 -g 12 -crf 25 -c:a aac -b:a 64k -movflags +faststart av.mp4
run "${source_video[@]}" "${source_audio[@]}" "${flags[@]}" \
    -c:v libvpx-vp9 -g 12 -crf 35 -b:v 0 -c:a libopus -b:a 48k av.webm
run "${source_audio[@]}" "${flags[@]}" -c:a libvorbis -q:a 2 tone.ogg
run "${source_video[@]}" "${flags[@]}" -vf setsar=4/3 -c:v libx264 -g 12 -crf 28 -an silent.mp4
run -f lavfi -i 'testsrc2=s=1280x720:r=30:d=3' "${flags[@]}" \
    -c:v libx264 -g 30 -preset veryfast -b:v 1300k -movflags +faststart -an hd.mp4
run -f lavfi -i 'smptebars=s=160x90' -frames:v 1 -threads 1 poster.png
run "${source_video[@]}" "${flags[@]}" -c:v mpeg4 -frames:v 2 -an unlisted.mp4
head -c 52 av.mp4 > corrupt.mp4
for fixture in *.mp4 *.webm *.ogg *.png; do
    test "$(wc -c < "$fixture")" -lt 1000000 || exit 1
done
