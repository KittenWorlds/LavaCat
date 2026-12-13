//! HTML §4.8.11.8, media playback clock.
use crate::{AudioFrame, MediaError};
use std::time::Instant;

/// An audio device consuming interleaved, 48 kHz stereo PCM. The presentation
/// clock advances only by consumed sample frames, including muted playback.
pub trait AudioSink {
    /// Open the default output device for this fixed output format.
    fn open() -> Result<Self, MediaError>
    where
        Self: Sized;
    /// Queue a whole block, returning false for backpressure.
    fn queue(&mut self, frame: &AudioFrame) -> bool;
    /// Playback position in seconds, excluding silence injected on starvation.
    fn clock(&mut self, now: Instant) -> f64;
    /// Drop old samples and select the next starting timestamp after a seek.
    fn flush(&mut self, position: f64);
    /// Begin or suspend consumption without losing queued samples.
    fn set_running(&mut self, running: bool, now: Instant);
    /// Set output gain in [0,1]. Mute is zero gain.
    fn set_gain(&mut self, gain: f32);
    /// If the device disconnected, use the monotonic clock instead.
    fn failed(&self) -> bool {
        false
    }
}

#[cfg(any(feature = "audio-output", feature = "test-sink", test))]
pub(super) fn samples(t: f64) -> u32 {
    (t * crate::SAMPLE_RATE as f64).round() as u32
}
