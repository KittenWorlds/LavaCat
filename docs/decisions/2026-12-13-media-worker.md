# Media resource and decoder boundary (#23)

[HTML §4.8.11](https://html.spec.whatwg.org/multipage/media.html#media-elements)
requires fetching, seeking on a media timeline and notifying a document.
[HTTP §§13–15](https://www.rfc-editor.org/rfc/rfc9110#section-14) allows an
origin to ignore Range. No FFmpeg protocol, shell command or CLI is involved in
playback. The browser is the only network client in this path.

## Deployment and ownership

Keep the [M0 choice](2026-12-06-media-ffmpeg.md) of rsmpeg 0.18 with a pinned
LGPL dynamic prefix. Put that dependency in the separately built worker.
The default media facade includes the production decoder client and a bounded
HTTP source. This preserves ordinary Rust workspace builds without FFmpeg
headers. A missing sibling executable yields an explicit unavailable error.
The worker is a trusted installation component. No search of PATH, page
supplied options or executable downloads are allowed.

One decoder owns one child. Panic containment alone cannot contain C faults.
On drop, cancellation, or a stalled request (15 s), the process owner kills
and reaps it. Pausing has no deadline. Each command can ask for at most 4096
reads of at most 64 KiB. These are fault and resource boundaries. They are
not an OS sandbox or a guarantee against host memory exhaustion.

A single pull cursor returns either audio or video, using the demux order.
Separate pull queues risk retaining an entire track while waiting for the other.
The browser verifies ABI 1, dimensions, sizes and timestamps independently.
Only fixed-size metadata travels in control records. RGBA and native-endian
interleaved f32 travel in the same private host-local pipe after validation.
The worker receives a length and answers with positional reads. No unrelated
file descriptor, credential or URL is part of the protocol.

## Rust dependency decisions

- **serde 1** (MIT/Apache-2.0) derives private records. Its established
  derive support avoids maintaining parallel manual field readers. No public
  method accepts a serializer. Unsafe code in the dependency stays internal.
- **postcard 1.1** (MIT/Apache-2.0) already participates in the locked IPC
  stack. Its safe slice API supports a 128-byte stack buffer. Unlike a
  general JSON document this control grammar has no unbounded fields.
  Disable heapless defaults. Reject trailing bytes and unknown variants.
- **bytemuck 1.25** (MIT/Apache-2.0/Zlib) is already used by the graphics
  stack. Safe casts of owned, aligned f32 slices avoid per-sample serialization
  and local raw pointer manipulation. Only audio bytes use this dependency.
- **lavacat-network** owns reqwest and RFC 9110 response parsing. Normal
  whole-resource caching cannot key or validate partial responses. The range
  operation bypasses it and caps bytes during transfer. A 206 window retains
  at most 256 KiB. Pin the effective URL, length and available strong ETag
  across refills. There is no version guarantee on origins without validators.
  A first 200 response is accepted only inside the 256 MiB compressed budget.
  Subsequent 200 responses at nonzero offsets fail. Identity encoding only.

The workspace lock and all-features deny/about checks cover the Rust graph.
Synthetic fixtures use the system FFmpeg CLI only for authoring. Regeneration
is reproducible with the same encoder builds. CI reads the committed files.

## Native adapter

The same custom AVIO callbacks serve the probe and product worker. The only
local unsafe operation is in the non-facade adapter's `decoder/convert.rs::pcm`.
rsmpeg has a safe copy for pictures but no equivalent PCM accessor. After a
successful swresample conversion into a fresh aligned AVFrame, copy exactly
the checked initialized stereo pairs. The length, stride, sample format,
alignment and channel count are checked before forming the slice. Neither
this slice nor its owner crosses the process boundary. All other local adapter
code denies unsafe. The media facade and both binaries forbid it entirely.

References include FFmpeg 8 [AVIO](https://ffmpeg.org/doxygen/8.0/avio_read_callback_8c-example.html),
[demuxing](https://ffmpeg.org/doxygen/8.0/group__lavf__decoding.html),
[send/receive](https://ffmpeg.org/doxygen/8.0/group__lavc__encdec.html) and
[resampling](https://ffmpeg.org/doxygen/8.0/group__lswr.html).
Limit streams to eight, coded pictures to 2,073,600 pixels, audio to eight
input channels, 8–192 kHz and 65,536 samples per block. The output is RGBA8
and 48 kHz stereo. Mid-stream format changes requiring new presentation
dimensions fail closed. Limit finite timelines to six hours. Custom seeks go
back to a keyframe, reset both codecs and the resampler, then discard preroll.
Null packets drain delayed frames. No codec, demuxer or IO context is shared.
