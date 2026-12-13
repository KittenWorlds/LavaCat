//! Deterministic test clock with the same backpressure and underrun semantics.
use crate::{AudioFrame, AudioSink, MediaError, SAMPLE_RATE, audio::samples};
use std::time::Instant;

/// Test-only sink. Pass simulated instants to advance time without sleeping.
#[derive(Default)]
pub struct NoopAudioSink {
    base: u32,
    end: u32,
    since: Option<Instant>,
}

impl AudioSink for NoopAudioSink {
    fn open() -> Result<Self, MediaError> {
        Ok(Self::default())
    }
    fn queue(&mut self, frame: &AudioFrame) -> bool {
        let end = samples(frame.pts).saturating_add((frame.data.len() / 2) as u32);
        if end.saturating_sub(self.base) > SAMPLE_RATE * 2 {
            return false;
        }
        self.end = self.end.max(end);
        true
    }
    fn clock(&mut self, now: Instant) -> f64 {
        let played = self.since.map_or(0, |t| {
            samples(now.saturating_duration_since(t).as_secs_f64())
        });
        let current = self.end.min(self.base.saturating_add(played));
        if self.since.is_some() && (current == self.end || current - self.base >= SAMPLE_RATE / 2) {
            self.base = current;
            self.since = Some(now);
        }
        current as f64 / SAMPLE_RATE as f64
    }
    fn set_running(&mut self, running: bool, now: Instant) {
        if running != self.since.is_some() {
            self.base = samples(self.clock(now));
            self.since = running.then_some(now);
        }
    }
    fn flush(&mut self, position: f64) {
        self.base = samples(position);
        self.end = self.base;
        self.since = None;
    }
    fn set_gain(&mut self, _gain: f32) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn virtual_device_stops_on_pause_starvation_and_seek() {
        let mut sink = NoopAudioSink::open().unwrap();
        let start = Instant::now();
        let t = |ms| start + Duration::from_millis(ms);
        assert!(sink.queue(&AudioFrame {
            pts: 0.,
            data: vec![0.; 9600],
            rate: SAMPLE_RATE,
            channels: 2
        }));
        sink.set_running(true, t(0));
        assert_eq!(sink.clock(t(25)), 0.025);
        sink.set_running(false, t(40));
        assert_eq!(sink.clock(t(90)), 0.04);
        sink.set_running(true, t(200));
        assert_eq!(sink.clock(t(500)), 0.1);
        sink.flush(15.);
        assert_eq!(sink.clock(t(700)), 15.);
    }
}
