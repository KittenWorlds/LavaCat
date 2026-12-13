//! HTML §4.8.11.5–9. Asynchronous decoder, bounded lookahead, audio master
//! clock and a monotonic fallback for silent video or device failure.
use crate::{
    AudioFrame, AudioSink, DecodedFrame, MediaDecoder, MediaError, MediaInfo, SAMPLE_RATE,
    VideoFrame,
};
use std::{
    collections::VecDeque,
    sync::{Arc, atomic::AtomicBool},
    time::{Duration, Instant},
};
mod pump;
use pump::{Output, Pump};

/// A snapshot of the element at the time its event is queued.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MediaState {
    /// Index in the resolved list of source candidates.
    pub selected: usize,
    /// Metadata becomes available before loadedmetadata.
    pub info: Option<MediaInfo>,
    /// Official presentation position in seconds.
    pub current_time: f64,
    /// True before playback, after pause, or when ended.
    pub paused: bool,
    /// Whether playback reached the end of the resource.
    pub ended: bool,
    /// Whether the first post-seek frame is still pending.
    pub seeking: bool,
    /// HAVE_NOTHING through HAVE_ENOUGH_DATA, HTML §4.8.11.7.
    pub ready_state: u8,
    /// NETWORK_EMPTY through NETWORK_NO_SOURCE, HTML §4.8.11.4.
    pub network_state: u8,
    /// A terminal failure for this source generation.
    pub error: Option<MediaError>,
}

impl Default for MediaState {
    fn default() -> Self {
        Self {
            selected: 0,
            info: None,
            current_time: 0.,
            paused: true,
            ended: false,
            seeking: false,
            ready_state: 0,
            network_state: 2,
            error: None,
        }
    }
}

/// A media element task. Dispatch the state before firing the event.
#[derive(Clone, Copy, Debug)]
pub struct MediaTransition {
    /// HTML event type, e.g. `playing`.
    pub event: &'static str,
    /// State visible to listeners.
    pub state: MediaState,
}

/// Results of one nonblocking presentation step.
pub struct MediaUpdate {
    /// Next picture if due. Otherwise keep the previous image.
    pub frame: Option<VideoFrame>,
    /// Ordered HTML media element tasks.
    pub events: Vec<MediaTransition>,
    /// Requested delay until the next presentation check, or idle.
    pub next: Option<Duration>,
}

/// One HTML media element. A session owns its decoder generation and audio
/// device. Drop to cancel source loading, decoding and all pending events.
pub struct MediaSession {
    pump: Option<Pump>,
    presentation: Presentation,
}

impl MediaSession {
    /// Run source selection and decoder creation on the worker. The returned
    /// index identifies the successful candidate. The sink factory is called
    /// once for an audio track and may return None for silent fallback.
    pub fn start<D, F>(
        open: F,
        sink: fn() -> Option<Box<dyn AudioSink>>,
    ) -> Result<Self, MediaError>
    where
        D: MediaDecoder,
        F: FnOnce(Arc<AtomicBool>) -> Result<(usize, D), MediaError> + Send + 'static,
    {
        Ok(Self {
            pump: Some(Pump::start(open)?),
            presentation: Presentation::new(sink),
        })
    }

    /// Current state for the script mirror and layout.
    pub fn state(&self) -> MediaState {
        self.presentation.state
    }

    /// Start or resume after the embedder has checked autoplay permission.
    pub fn play(&mut self) {
        if self.state().ended {
            self.seek(0.);
        }
        self.presentation.play();
        self.control();
    }

    /// Freeze the clock and stop decoding past the bounded lookahead.
    pub fn pause(&mut self, now: Instant) {
        self.presentation.pause(now);
        self.control();
    }

    /// Coalesce repeated seeks, rejecting stale frames by generation.
    pub fn seek(&mut self, position: f64) {
        self.presentation.seek(position);
        self.control();
    }

    /// HTML §4.8.11.8. At the end of a looping resource seek to the start
    /// without stopping the clock permanently or emitting an ended event.
    pub fn set_loop(&mut self, looped: bool) {
        self.presentation.looped = looped;
    }

    /// Set linear volume, or 0 while muted.
    pub fn set_gain(&mut self, gain: f32) {
        self.presentation.gain = gain;
        if let Some(s) = self.presentation.sink.as_mut() {
            s.set_gain(gain);
        }
    }

    fn control(&self) {
        if let Some(p) = &self.pump {
            p.update(
                !self.state().paused,
                self.presentation.generation,
                self.state().current_time,
            );
        }
    }

    /// Drain only bounded pending work and choose the frame due at `now`.
    pub fn poll(&mut self, now: Instant) -> MediaUpdate {
        let p = &mut self.presentation;
        p.advance(now);
        if let Some(pump) = &self.pump {
            for _ in 0..32 {
                if !p.capacity() {
                    break;
                }
                let Some(output) = pump.try_recv() else {
                    break;
                };
                p.receive(output, now);
            }
        }
        let generation = p.generation;
        let result = p.present(now);
        let rewound = generation != p.generation;
        if p.state.error.is_some() {
            self.pump.take();
        } else if rewound {
            self.control();
        }
        result
    }
}

struct Presentation {
    state: MediaState,
    generation: u64,
    video: VecDeque<VideoFrame>,
    pending_audio: Option<AudioFrame>,
    audio_until: f64,
    sink: Option<Box<dyn AudioSink>>,
    factory: fn() -> Option<Box<dyn AudioSink>>,
    gain: f32,
    eof: bool,
    loaded: bool,
    looped: bool,
    playing: bool,
    last: Option<Instant>,
    notified: f64,
    last_frame: Option<f64>,
    events: Vec<MediaTransition>,
}

impl Presentation {
    fn new(factory: fn() -> Option<Box<dyn AudioSink>>) -> Self {
        Self {
            state: MediaState::default(),
            generation: 0,
            video: VecDeque::new(),
            pending_audio: None,
            audio_until: 0.,
            sink: None,
            factory,
            gain: 1.,
            eof: false,
            loaded: false,
            looped: false,
            playing: false,
            last: None,
            notified: 0.,
            last_frame: None,
            events: Vec::new(),
        }
    }

    fn emit(&mut self, event: &'static str) {
        self.events.push(MediaTransition {
            event,
            state: self.state,
        });
    }

    fn play(&mut self) {
        if self.state.error.is_some() || !self.state.paused {
            return;
        }
        self.state.paused = false;
        self.emit("play");
        if self.state.ready_state < 3 {
            self.emit("waiting");
        }
    }

    fn pause(&mut self, now: Instant) {
        if self.state.paused {
            return;
        }
        self.advance(now);
        self.state.paused = true;
        self.run(false, now);
        self.emit("timeupdate");
        self.emit("pause");
    }

    fn run(&mut self, playing: bool, now: Instant) {
        self.playing = playing;
        self.last = playing.then_some(now);
        if let Some(sink) = &mut self.sink {
            sink.set_running(playing, now);
        }
    }

    fn seek(&mut self, position: f64) {
        if !position.is_finite() || self.state.error.is_some() {
            return;
        }
        let target = position.clamp(
            0.,
            self.state.info.map_or(crate::MAX_DURATION, |i| i.duration),
        );
        self.generation = self.generation.wrapping_add(1);
        self.state.seeking = true;
        self.state.ended = false;
        self.state.current_time = target;
        self.notified = target;
        self.state.ready_state = u8::from(self.state.info.is_some());
        self.state.network_state = 2;
        self.eof = false;
        self.video.clear();
        self.pending_audio = None;
        self.last_frame = None;
        self.audio_until = target;
        self.emit("seeking");
        if self.playing {
            self.emit("waiting");
        }
        self.playing = false;
        self.last = None;
        if let Some(sink) = &mut self.sink {
            sink.flush(target);
        }
    }

    fn capacity(&self) -> bool {
        self.video.len() < 3
            && (self.sink.is_some() || self.audio_until - self.state.current_time < 1.)
            && self.pending_audio.is_none()
            && self.state.error.is_none()
    }

    fn queue(&mut self, frame: AudioFrame) {
        if self.sink.as_mut().is_some_and(|s| !s.queue(&frame)) {
            self.pending_audio = Some(frame);
            return;
        }
        self.audio_until = self
            .audio_until
            .max(frame.pts + frame.data.len() as f64 / (2. * SAMPLE_RATE as f64));
    }

    fn receive(&mut self, output: Output, now: Instant) {
        match output {
            Output::Metadata(index, info) => {
                self.state.selected = index;
                self.state.info = Some(info);
                self.state.current_time = self.state.current_time.min(info.duration);
                self.state.ready_state = 1;
                if info.audio.is_some() {
                    self.sink = (self.factory)();
                    if let Some(s) = &mut self.sink {
                        s.set_gain(self.gain);
                        s.flush(self.state.current_time);
                    }
                }
                self.emit("loadedmetadata");
            }
            Output::Frame(id, frame) if id == self.generation => match frame {
                DecodedFrame::Video(v) => self.video.push_back(v),
                DecodedFrame::Audio(a) => self.queue(a),
            },
            Output::Eof(id) if id == self.generation => {
                self.eof = true;
                self.state.network_state = 1;
            }
            Output::Failed(e) => self.fail(e, now),
            _ => {} // A preceding seek finished after the next request.
        }
    }

    fn fail(&mut self, error: MediaError, now: Instant) {
        self.state.error = Some(error);
        self.state.paused = true;
        self.state.seeking = false;
        self.state.network_state = 3;
        self.run(false, now);
        self.emit("error");
    }

    fn advance(&mut self, now: Instant) {
        if self.sink.as_ref().is_some_and(|s| s.failed()) {
            self.sink = None;
        }
        if let Some(a) = self.pending_audio.take() {
            self.queue(a);
        }
        let Some(info) = self.state.info else {
            return;
        };
        if !self.playing {
            return;
        }
        let previous = self.last.replace(now).unwrap_or(now);
        let time = self.state.current_time;
        let mut next = time + now.saturating_duration_since(previous).as_secs_f64();
        if let Some(sink) = &mut self.sink {
            let clock = sink.clock(now);
            if clock < self.audio_until - 0.0001 || !self.eof && self.video.is_empty() {
                next = clock;
            }
        }
        if !self.eof && info.video.is_none() {
            next = next.min(self.audio_until);
        }
        self.state.current_time = next.clamp(time, info.duration);
    }

    fn present(&mut self, now: Instant) -> MediaUpdate {
        let mut frame = None;
        if let Some(info) = self.state.info
            && self.state.error.is_none()
        {
            let time = self.state.current_time;
            while let Some(v) = self.video.front() {
                if self.last_frame.is_some() && v.pts > time + 0.001 {
                    break;
                }
                let v = self.video.pop_front().expect("front checked");
                if time - v.pts > 0.100 {
                    continue;
                }
                self.last_frame = Some(v.pts);
                frame = Some(v);
            }
            let has_picture = self.last_frame.is_some();
            let has_data = if info.video.is_some() {
                has_picture
            } else {
                self.audio_until > time
            };
            let at_end = self.eof && time + 0.0001 >= info.duration;
            if !has_data && self.eof && !at_end && !self.loaded {
                self.fail(MediaError::Decode, now);
            } else {
                if has_data && !self.loaded {
                    self.loaded = true;
                    self.state.ready_state = 2;
                    self.emit("loadeddata");
                }
                let buffered = if info.video.is_some() {
                    !self.video.is_empty() || self.last_frame.is_some_and(|t| time - t < 0.100)
                } else {
                    self.audio_until > time + 0.0001
                };
                if self.state.seeking && (has_data || self.eof) {
                    self.state.seeking = false;
                    self.emit("timeupdate");
                    self.emit("seeked");
                }
                if self.eof || buffered {
                    let was_waiting = self.state.ready_state < 3;
                    self.state.ready_state = if self.eof { 4 } else { 3 };
                    if was_waiting {
                        self.emit("canplay");
                    }
                    if !self.state.paused && !self.playing && !at_end {
                        self.run(true, now);
                        self.emit("playing");
                    }
                } else if self.playing {
                    self.state.ready_state = 2;
                    self.run(false, now);
                    self.emit("timeupdate");
                    self.emit("waiting");
                }
                if at_end && self.looped && !self.state.paused {
                    self.seek(0.);
                } else if at_end && !self.state.ended {
                    self.state.ended = true;
                    self.emit("timeupdate");
                    self.run(false, now);
                    if !self.state.paused {
                        self.state.paused = true;
                        self.emit("pause");
                    }
                    self.emit("ended");
                } else if self.playing && time - self.notified >= 0.25 {
                    self.notified = time;
                    self.emit("timeupdate");
                }
            }
        }
        let next = if self.state.error.is_some()
            || self.state.ended
            || (self.state.paused && !self.state.seeking && self.loaded)
        {
            None
        } else {
            let delay = self
                .video
                .front()
                .map(|v| v.pts - self.state.current_time)
                .unwrap_or(if self.playing { 0.016 } else { 0.008 });
            Some(Duration::from_secs_f64(delay.clamp(0.001, 0.05)))
        };
        MediaUpdate {
            frame,
            events: std::mem::take(&mut self.events),
            next,
        }
    }
}

#[cfg(test)]
mod tests;
