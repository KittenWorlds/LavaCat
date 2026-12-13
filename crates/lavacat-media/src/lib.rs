//! Media resources and presentation for HTML §4.8.11. No DOM, layout, device
//! or FFmpeg types cross this boundary. Native code is in a separate executable.
#![forbid(unsafe_code)]

#[cfg(feature = "decode")]
mod decode;
#[cfg(feature = "decode")]
pub use decode::*;

#[cfg(feature = "http-source")]
mod http_source;
#[cfg(feature = "http-source")]
pub use http_source::HttpRangeSource;
