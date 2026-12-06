# Native media dependencies (M0, development only)

| Component | Version | License | Use |
| --- | --- | --- | --- |
| FFmpeg avformat/avcodec/avutil/swscale/swresample/avfilter/avdevice | 8.0.4 | LGPL-2.1-or-later with the recorded configuration | Dynamically linked boundary probe; no browser integration |
| rsmpeg | 0.18.0+ffmpeg.8.0 | MIT | Safe native wrappers (Rust graph tracked by Cargo.lock/about) |
| rusty_ffmpeg | 0.16.x (exact resolution in Cargo.lock) | MIT | Generated bindings; requires libclang while building |

Source: https://ffmpeg.org/releases/ffmpeg-8.0.4.tar.xz

SHA-256: `4ac09a40b68b0d5328c195b264ed92021d821bfc26dfba80c3be25c47aec2e3a`.

`bash tools/media/build-ffmpeg.sh "$PWD/.workbuddy/media-native"` provisions the
prefix. The script verifies this digest before extraction. The reviewed digest
pins bytes; release maintainers should additionally authenticate new upstream
archives with the signing key published at https://ffmpeg.org/download.html.
No unverified binary download, pkg-manager FFmpeg, GPL component or encoder is
part of this build. Synthetic Ogg/WAV fixtures are generated locally using
`tools/media-probe/fixtures/regenerate.sh`; the generator's executable is not
shipped. Tests use committed bytes, not an installed ffmpeg CLI.

The prefix's `share/lavacat-media/` contains the exact source URL/digest,
configure command, config.h and COPYING.LGPLv2.1. Each native CI run additionally
records the configuration/license/version reported by all seven loaded libraries.
These are engineering checks, not a legal opinion on codec patents.

## Before shipping native libraries

M0 artifacts contain evidence text, not a browser/native-library release. A
future release that includes FFmpeg must carry its exact corresponding source,
any patches, build instructions/configuration, license texts and notices on the
same distribution site, and keep the dynamic library replaceable. Add FFmpeg
to the product About/NOTICE and downloadable dependency inventory, independently
of cargo-about (which does not scan C). Follow the upstream legal checklist:
https://ffmpeg.org/legal.html. Do not silently reuse this development prefix as
a release artifact (assembly is disabled and performance has not been assessed).

## Security updates

Before enabling production decoding and before each release, compare the pinned
branch's latest point release and affected fixes at https://ffmpeg.org/security.html
and https://ffmpeg.org/download.html. If a relevant unresolved vulnerability is
found, block media/native distribution until a patched version is pinned.
Do not add an advisory ignore as a substitute for updating native code.

To update: verify upstream signature and archive, review the branch ABI, replace
version/digest in the script and this inventory, regenerate binding lock data if
needed, then run the complete native three-platform matrix, damaged-input tests
and root license gates. Record the native inventory and configure evidence with
the release. `cargo deny` passing alone says nothing about FFmpeg CVEs.
