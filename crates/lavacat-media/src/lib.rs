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

#[cfg(feature = "decode")]
mod audio;
#[cfg(feature = "decode")]
pub use audio::AudioSink;
#[cfg(feature = "audio-output")]
mod audio_output;
#[cfg(feature = "audio-output")]
pub use audio_output::CpalAudioSink;
#[cfg(any(feature = "test-sink", all(test, feature = "decode")))]
mod test_sink;
#[cfg(any(feature = "test-sink", all(test, feature = "decode")))]
pub use test_sink::NoopAudioSink;

#[cfg(feature = "playback")]
mod playback;
#[cfg(feature = "playback")]
pub use playback::{MediaSession, MediaState, MediaTransition, MediaUpdate};
