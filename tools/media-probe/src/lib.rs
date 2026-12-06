//! Development probes for the FFmpeg boundary, not a production media facade.
//!
//! See FFmpeg's `avio_read_callback.c` example and
//! `docs/decisions/2026-12-06-media-ffmpeg.md`. No browser behavior is changed.

#![forbid(unsafe_code)]

#[cfg(feature = "ffmpeg")]
pub mod native;
pub mod policy;
pub mod source;
