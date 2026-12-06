# FFmpeg boundary and build decision (issue #23, M0)

Status: proposed for merge. This is a development probe, not browser playback.

## Choice

Use `rsmpeg = 0.18.0+ffmpeg.8.0` (MIT, MSRV 1.81) and the locked
`rusty_ffmpeg` 0.16.x bindings (MIT), compiled against FFmpeg **8.0.4**.
The 8.0 branch's patched release is pinned by SHA-256 in
`tools/media/build-ffmpeg.sh`; do not use an arbitrary distro/homebrew FFmpeg.
Upstream 9.x requires a separate binding compatibility review.

Choose strategy **B: explicit native prefix, dynamic linking**. Provision that
prefix from pinned source before Cargo, rather than building C inside a Cargo
build script (A). For production M1, `decode` will be a default capability;
this decision does not approve a permanently disabled production feature (C).
The M0 tool is a non-facade workspace member with `default=[]`, and `ffmpeg`
only enables the native validation executable/tests. No product crate depends
on it. Ordinary workspace builds retain their previous native prerequisites.

`rsmpeg` supplies RAII custom AVIO, configuration/license/version accessors and
Send wrappers without adding unsafe to our code. `ffmpeg-next` would require
reviewing its WTFPL license outside the current whitelist; there is no reason
to expand that whitelist for this probe. Writing our own C binding is rejected.
The new Rust dependency graph is covered by deny/about with all features.

## Boundary verified by the probe

- Inspect all **seven** linked libraries, including avfilter and avdevice required
  by rusty_ffmpeg. These two libraries have no enabled filters/devices. Require
  explicit `--disable-gpl --disable-nonfree --disable-version3`, dynamic builds,
  no external libraries and no network/protocols. Check each library's LGPL
  license and runtime ABI against its generated headers before allocating a
  format context. A runtime with a different major or older minor/micro fails.
- Memory bytes enter `AVIOContextCustom`; no URL is passed to FFmpeg.
  The CLI's local-file read is development scaffolding, not a browser fetcher.
  Bound compressed reads at 256 MiB, set probe/analyze limits, allow only
  mov/matroska/ogg and the PRD's decoder names. The smoke test reads at most
  128 packets. This is not the M1 decoder or its full resource-budget policy.
- Both supplied C callback closures catch Rust unwinding before returning to C.
  EOF returns AVERROR_EOF, failure returns a negative code, AVSEEK_SIZE does
  not change the cursor, and checked seeks reject negative/out-of-range values.
- The format context takes ownership of custom IO. Its Drop closes the format
  first; the attached IO then frees FFmpeg's current buffer and opaque state.
  No manual pb/free or borrowed binding object crosses the facade boundary.
- Compile-time Send assertions cover custom IO and format contexts. Contexts
  are created/used/dropped inside one worker; Send is not Sync and is not a
  license for concurrent access. Only owned application results cross threads.
- FFmpeg and rsmpeg still contain unsafe internally. catch_unwind does not
  contain C memory corruption, allocation abort or process termination.
  Untrusted production decoding remains subject to M1 budgets and M5 hardening.

## Provisioning / native provenance

The script disables autodetection, protocols, networking, programs, GPL,
nonfree and version3, enables shared libraries and only the selected
containers/codecs. Disabling x86 assembly avoids a nasm bootstrap requirement
for M0; **these builds are not performance measurements or release binaries**.
The Linux native probe uses Ubuntu 24.04 with explicit clang/libclang 18
for binding generation. Ubuntu 26.04's libclang 21 produced opaque format/
bitstream structures with rusty_ffmpeg0.16.7/bindgen0.71.1 in the initial CI;
this records the observed incompatibility, without assigning an unproven root
cause or patching third-party FFI. Newer generators need a separate matrix
check. Linux/macOS use the native C toolchain; Windows explicitly selects the MSVC linker (avoiding Git/MSYS GNU `link.exe`
shadowing) and uses MSVC from an MSYS2 build
shell and links the resulting import libraries into a native MSVC Rust binary.
`FFMPEG_LIBS_DIR`, `FFMPEG_INCLUDE_DIR` and `FFMPEG_LINK_MODE=dynamic` select
only the provisioned prefix (Windows import .lib files install beside DLLs
in `prefix/bin`; Unix libraries install in `prefix/lib`). Runtime search paths
also point to that prefix.

The prefix records source URL, digest, configure invocation, config.h and LGPL
text. CI publishes probe/provenance text, not a native binary release. Native
redistribution duties and the patch/CVE workflow are in
[the native dependency inventory](../media-native-dependencies.md).

## Exit evidence / limits

M0 requires root CI plus native Linux/macOS/Windows check, Clippy, tests and
worker smoke runs. Review actual PR checks before merging. No WPT/media-element
conformance is claimed: there is no HTMLMediaElement, JS Promise, audio output,
frame decoding, Range source, renderer hookup or playback benchmark here.
Issue #23 stays open for M1–M5 after this prerequisite PR is merged.

References (primary sources):

- https://github.com/larksuite/rsmpeg (Cargo.toml, avformat/avio.rs,
  avformat/avformat.rs, avutil/version.rs, macros.rs)
- https://github.com/CCExtractor/rusty_ffmpeg (build.rs; seven native libraries)
- https://ffmpeg.org/doxygen/8.0/avio_read_callback_8c-example.html
- https://ffmpeg.org/legal.html
- https://ffmpeg.org/download.html
- https://html.spec.whatwg.org/multipage/media.html#media-elements
