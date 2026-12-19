//! Native checks and custom IO shared by the development probe and decoder worker.
//!
//! See FFmpeg's `avio_read_callback.c` example and
//! `docs/decisions/2026-12-06-media-ffmpeg.md`. The worker links FFmpeg outside the browser.

#![deny(unsafe_code)]

#[cfg(feature = "ffmpeg")]
pub mod native;
pub mod policy;
pub mod source;

#[cfg(feature = "ffmpeg")]
mod decoder;
#[cfg(feature = "ffmpeg")]
pub use decoder::FfmpegDecoder;
