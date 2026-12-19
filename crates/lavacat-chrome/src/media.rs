//! HTML §4.8.11. Playback and audio devices belong to the browser. The page
//! owns the element, its ordered candidate list and its script task queue.
//! Dropping an element drops its private decoder channel, including late frames.
use lavacat_dom::{HostCompletion, HostError, HostOperation, HostRequest};
use lavacat_media::{
    AudioSink, CpalAudioSink, HttpRangeSource, MediaDecoder, MediaError, MediaSession, MediaState,
    WorkerDecoder,
};
use lavacat_network::NetworkFetcher;
use lavacat_page::media::{MediaElement, MediaTask};
use lavacat_paint::Image;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Arc, atomic::Ordering},
    time::{Duration, Instant},
};

/// Delivery order matters. In particular the playing event precedes resolution
/// of all play promises taken by that task (HTML §4.8.11.8).
pub enum Delivery {
    /// Mirror properties, update intrinsic size and optionally dispatch an event.
    Task(MediaTask),
    /// Settle one request in its originating document.
    Completion(HostCompletion),
}

/// Nonblocking output consumed by the browser event loop.
#[derive(Default)]
pub struct Tick {
    /// Ordered tasks for the current realm only.
    pub deliveries: Vec<Delivery>,
    /// Request a redraw with the new image slots.
    pub redraw: bool,
    /// Earliest next poll. Idle elements need no timer.
    pub next: Option<Duration>,
}

impl Tick {
    fn complete(&mut self, id: u32, error: Option<HostError>) {
        self.deliveries.push(Delivery::Completion(HostCompletion {
            id,
            result: match error {
                Some(e) => Err(e),
                None => Ok("null".into()),
            },
        }));
    }
}

struct Backend {
    fetcher: Arc<dyn NetworkFetcher>,
    sink: fn() -> Option<Box<dyn AudioSink>>,
    #[cfg(feature = "media-tests")]
    decoder: Option<std::path::PathBuf>,
}

impl Backend {
    fn open(&self, urls: Vec<String>) -> Result<MediaSession, MediaError> {
        if urls.is_empty() {
            return Err(MediaError::Unsupported);
        }
        let fetcher = self.fetcher.clone();
        #[cfg(feature = "media-tests")]
        let decoder = self.decoder.clone();
        MediaSession::start(
            move |cancel| {
                let mut last = MediaError::Unsupported;
                for (index, url) in urls.iter().enumerate() {
                    if cancel.load(Ordering::Acquire) {
                        return Err(MediaError::Aborted);
                    }
                    let open = || {
                        let source =
                            Arc::new(HttpRangeSource::open(fetcher.clone(), url, cancel.clone())?);
                        #[cfg(feature = "media-tests")]
                        if let Some(path) = &decoder {
                            return WorkerDecoder::open_at(path, source, cancel.clone());
                        }
                        WorkerDecoder::open(source, cancel.clone())
                    };
                    match open() {
                        Ok(decoder) => return Ok((index, decoder)),
                        Err(e @ (MediaError::Aborted | MediaError::Unavailable)) => return Err(e),
                        Err(e) => last = e,
                    }
                }
                Err(last)
            },
            self.sink,
        )
    }
}

fn media_code(err: MediaError) -> u8 {
    match err {
        MediaError::Aborted => 1,
        MediaError::Network => 2,
        MediaError::Decode | MediaError::Worker => 3,
        MediaError::Budget | MediaError::Unsupported | MediaError::Unavailable => 4,
    }
}

struct Element {
    desc: MediaElement,
    session: Option<MediaSession>,
    frame: Option<Arc<Image>>,
    pending: Vec<u32>,
    paused_requests: VecDeque<Vec<u32>>,
    volume: f32,
    muted: bool,
    activated: bool,
    revealed: bool,
    running: bool,
    needs_load: bool,
}

impl Element {
    fn new(desc: MediaElement) -> Self {
        Self {
            muted: desc.muted,
            revealed: !desc.poster,
            desc,
            session: None,
            frame: None,
            pending: Vec::new(),
            paused_requests: VecDeque::new(),
            volume: 1.,
            activated: false,
            running: false,
            needs_load: true,
        }
    }

    fn settle(&mut self, tick: &mut Tick, error: Option<HostError>) {
        for id in self.pending.drain(..) {
            tick.complete(id, error);
        }
    }

    fn reset(&mut self, tick: &mut Tick) {
        self.settle(tick, Some(HostError::AbortError));
        for id in self.paused_requests.drain(..).flatten() {
            tick.complete(id, Some(HostError::AbortError));
        }
        self.session = None;
        tick.redraw |= self.frame.take().is_some();
        self.running = false;
        self.activated = false;
        self.revealed = !self.desc.poster;
        self.needs_load = true;
    }

    fn emit(&self, tick: &mut Tick, state: MediaState, event: Option<&str>) {
        let size = state
            .info
            .and_then(|m| m.video)
            .map(|v| v.display_size().into());
        let [width, height] = size.unwrap_or_default();
        let current = self
            .desc
            .urls
            .get(state.selected)
            .map_or("", String::as_str);
        tick.deliveries.push(Delivery::Task(MediaTask {
            node: self.desc.node,
            size,
            show_frame: self.revealed && self.frame.is_some(),
            event: event.map(str::to_owned),
            json: json!({
                "currentSrc":current, "currentTime":state.current_time,
                "duration":state.info.map(|i| i.duration), "paused":state.paused,
                "ended":state.ended, "seeking":state.seeking, "muted":self.muted,
                "volume":self.volume, "networkState":state.network_state,
                "readyState":state.ready_state, "videoWidth":width, "videoHeight":height,
                "error":state.error.map(|e| json!({"code":media_code(e)}))
            })
            .to_string(),
        }));
    }

    fn load(&mut self, backend: &Backend, tick: &mut Tick) {
        if !std::mem::take(&mut self.needs_load) {
            return;
        }
        let mut state = MediaState::default();
        if !self.desc.specified {
            state.network_state = 0;
        } else {
            match backend.open(self.desc.urls.clone()) {
                Ok(mut session) => {
                    session.set_loop(self.desc.looped);
                    session.set_gain(if self.muted { 0. } else { self.volume });
                    if self.muted && self.desc.autoplay {
                        session.play();
                    }
                    self.session = Some(session);
                }
                Err(e) => {
                    state.error = Some(e);
                    state.network_state = 3;
                }
            }
        }
        self.emit(tick, state, state.error.map(|_| "error"));
    }

    fn command(
        &mut self,
        backend: &Backend,
        tick: &mut Tick,
        r: &HostRequest,
        data: &Value,
        now: Instant,
    ) -> Result<bool, HostError> {
        let action = data["action"].as_str().ok_or(HostError::TypeError)?;
        if action == "load" {
            self.reset(tick);
            return Ok(false);
        }
        self.load(backend, tick);
        let value = &data["value"];
        match action {
            "play" => {
                if !r.user_activation && !self.muted && !self.activated {
                    return Err(HostError::NotAllowedError);
                }
                let session = self.session.as_mut().ok_or(HostError::NotSupportedError)?;
                if session.state().error.is_some() {
                    return Err(HostError::NotSupportedError);
                }
                self.activated |= r.user_activation;
                self.revealed = true;
                if self.running {
                    return Ok(false);
                }
                self.pending.push(r.id);
                session.play();
                return Ok(true);
            }
            "pause" => {
                if let Some(s) = &mut self.session
                    && !s.state().paused
                {
                    s.pause(now);
                    // Take promises *at pause time*. A subsequent play in the
                    // same turn belongs to the next playing event.
                    self.paused_requests
                        .push_back(std::mem::take(&mut self.pending));
                }
                self.running = false;
                self.activated = false;
            }
            "seek" => {
                let position = value.as_f64().ok_or(HostError::TypeError)?;
                if let Some(s) = &mut self.session {
                    self.revealed = true;
                    self.running = false;
                    s.seek(position);
                }
            }
            "volume" | "muted" => {
                if action == "volume" {
                    self.volume = value
                        .as_f64()
                        .filter(|v| (0.0..=1.0).contains(v))
                        .ok_or(HostError::DataError)? as f32;
                } else {
                    self.muted = value.as_bool().ok_or(HostError::TypeError)?;
                }
                let mut state = MediaState {
                    network_state: 0,
                    ..Default::default()
                };
                if let Some(s) = &mut self.session {
                    // Muted autoplay cannot be used to start audible playback.
                    if !self.muted && !self.activated && !s.state().paused {
                        if r.user_activation {
                            self.activated = true;
                        } else {
                            s.pause(now);
                            self.paused_requests
                                .push_back(std::mem::take(&mut self.pending));
                            self.running = false;
                        }
                    }
                    s.set_gain(if self.muted { 0. } else { self.volume });
                    state = s.state();
                }
                self.emit(tick, state, Some("volumechange"));
            }
            _ => return Err(HostError::TypeError),
        }
        Ok(false)
    }

    fn poll(&mut self, backend: &Backend, tick: &mut Tick, now: Instant) {
        self.load(backend, tick);
        let Some(session) = &mut self.session else {
            return;
        };
        let update = session.poll(now);
        if let Some(delay) = update.next {
            tick.next = Some(tick.next.map_or(delay, |d| d.min(delay)));
        }
        if let Some(frame) = update.frame {
            self.frame = Some(Arc::new(Image::new(frame.width, frame.height, frame.data)));
            tick.redraw |= self.revealed;
        }
        for transition in update.events {
            let event = transition.event;
            if event == "playing" {
                self.revealed = true;
                self.running = true;
            }
            self.emit(tick, transition.state, Some(event));
            match event {
                "playing" => self.settle(tick, None),
                "error" => {
                    self.running = false;
                    self.settle(tick, Some(HostError::NotSupportedError));
                }
                "waiting" | "seeking" => self.running = false,
                "pause" => {
                    self.running = false;
                    for id in self.paused_requests.pop_front().unwrap_or_default() {
                        tick.complete(id, Some(HostError::AbortError));
                    }
                }
                "ended" => {
                    self.activated = false;
                    self.running = false;
                    self.settle(tick, Some(HostError::AbortError));
                }
                _ => {}
            }
        }
    }
}

/// Browser-side media sessions for one document generation (HTML §4.8.11).
pub struct MediaHost {
    backend: Backend,
    elements: BTreeMap<u64, Element>,
    queue: Tick,
}

impl MediaHost {
    /// Production playback uses the installed decoder and the default device.
    pub fn new(fetcher: Arc<dyn NetworkFetcher>) -> Self {
        Self {
            backend: Backend {
                fetcher,
                sink: || CpalAudioSink::open().ok().map(|s| Box::new(s) as _),
                #[cfg(feature = "media-tests")]
                decoder: None,
            },
            elements: BTreeMap::new(),
            queue: Tick::default(),
        }
    }

    /// Headless native integration only. The decoder path is supplied by the
    /// test harness, never by content or a page IPC message.
    #[cfg(feature = "media-tests")]
    pub fn for_tests(fetcher: Arc<dyn NetworkFetcher>, decoder: std::path::PathBuf) -> Self {
        let mut host = Self::new(fetcher);
        host.backend.decoder = Some(decoder);
        host.backend.sink = || Some(Box::new(lavacat_media::NoopAudioSink::default()));
        host
    }

    /// Abort downloads, decoders, audio and all outstanding tasks on navigation.
    pub fn clear(&mut self) {
        self.elements.clear();
        self.queue = Tick::default();
    }

    /// A replacement realm has a new promise ID space. Retain the decoder,
    /// clock and displayed picture, but never settle an old play promise in it.
    pub fn rebind(&mut self) {
        self.queue = Tick::default();
        for element in self.elements.values_mut() {
            element.pending.clear();
            element.paused_requests.clear();
            if let Some(session) = &element.session {
                element.emit(&mut self.queue, session.state(), None);
            }
        }
    }

    /// Pictures currently available for the archived display list. Whether
    /// to show a poster instead is decided by the page's media task.
    pub fn pictures(&self) -> std::collections::HashMap<u64, Arc<Image>> {
        self.elements
            .iter()
            .filter_map(|(&node, el)| {
                el.frame
                    .as_ref()
                    .filter(|_| el.revealed)
                    .map(|frame| (node, frame.clone()))
            })
            .collect()
    }

    /// Reconcile changed sources before processing commands from the same
    /// script turn. Coalesce src setter plus explicit load into one actual open.
    pub fn sync(&mut self, list: Vec<MediaElement>) {
        let mut previous = std::mem::take(&mut self.elements);
        for desc in list.into_iter().take(64) {
            let node = desc.node;
            let value = if let Some(mut el) = previous.remove(&node) {
                let changed = el.desc.urls != desc.urls || el.desc.specified != desc.specified;
                el.desc = desc;
                if changed {
                    el.reset(&mut self.queue);
                } else if let Some(session) = &mut el.session {
                    session.set_loop(el.desc.looped);
                }
                el
            } else {
                Element::new(desc)
            };
            self.elements.insert(node, value);
        }
        for mut removed in previous.into_values() {
            removed.reset(&mut self.queue);
        }
    }

    /// Handle one HTMLMediaElement method call. Every request gets exactly one
    /// completion, including commands for methods returning undefined.
    pub fn submit(&mut self, r: HostRequest, now: Instant) {
        let result = (|| {
            if r.operation != HostOperation::Media {
                return Err(HostError::TypeError);
            }
            let data: Value = serde_json::from_str(&r.payload).map_err(|_| HostError::TypeError)?;
            let node = data["node"].as_u64().ok_or(HostError::TypeError)?;
            let element = self
                .elements
                .get_mut(&node)
                .ok_or(HostError::NotSupportedError)?;
            element.command(&self.backend, &mut self.queue, &r, &data, now)
        })();
        if !matches!(result, Ok(true)) {
            self.queue.complete(r.id, result.err());
        }
    }

    /// Select pictures due at the current presentation time. No I/O waits.
    pub fn poll(&mut self, now: Instant) -> Tick {
        let mut tick = std::mem::take(&mut self.queue);
        for element in self.elements.values_mut() {
            element.poll(&self.backend, &mut tick, now);
        }
        tick
    }

    /// Share a decoded picture with the raster thread without copying pixels.
    pub fn frame(&self, node: u64) -> Option<Arc<Image>> {
        self.elements.get(&node)?.frame.clone()
    }
}
