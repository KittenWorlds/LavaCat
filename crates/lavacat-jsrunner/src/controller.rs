mod broker;
mod effects;
mod isolation;
mod pool;
mod recovery;
use crate::protocol::{Bootstrap, Envelope, Request, Response};
use crate::{ABI_VERSION, LayoutFrame, RunnerError, error};
pub use broker::ResourceBroker;
use ipc_channel::ipc::{self, IpcSender};
pub use isolation::{Isolation, LaunchPolicy, LimitExits};
pub use pool::BackgroundPool;
use std::{
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
    process::Child,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

impl crate::Distribution {
    /// Decode one HTML §4.6.6 icon in a fresh, verified process, without a page or broker.
    /// The 16×16 result is private RGBA8. Invalid or disabled SVG returns no image.
    /// As with other blocking controller operations, call this off the UI thread.
    ///
    /// # Errors
    /// Returns a launch, verification, IPC or deadline error. Never retry with weaker isolation.
    pub fn decode_svg_icon(
        &self,
        bytes: &[u8],
        timeout: Duration,
        isolation: impl Into<LaunchPolicy>,
    ) -> Result<Option<lavacat_paint::Image>, RunnerError> {
        if bytes.len() > crate::MAX_ICON_BYTES {
            return Ok(None);
        }
        let input = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
        if input.trim_ascii_start().first() != Some(&b'<') {
            return Ok(None);
        }
        // Only this launch may receive the icon. Never forward its bytes to an
        // active document, even if both requests have the same origin.
        let mut child = self.start_with_isolation(timeout, isolation)?;
        let request = Request::RenderSvgIcon(recovery::transfer(bytes)?);
        match child.request(request)? {
            Response::SvgIcon(pixels) => Ok(pixels.map(|rows| {
                let side = crate::protocol::ICON_SIDE as u32;
                lavacat_paint::Image::new(side, side, rows.as_flattened().as_flattened().to_vec())
            })),
            _ => Err(error("invalid icon reply")),
        }
    }
}

/// One process per page. The controller exchanges versioned commands and owns
/// immutable recovery checkpoints, never a live Document or engine instance.
///
/// Every request has a finite timeout. A timeout kills/reaps the unresponsive
/// process so a late reply can never be mistaken for the next request's reply.
/// Drop also kills and reaps the process. This API blocks; a UI must call it from
/// an orchestration worker and publish frames back to its event loop.
pub struct RunnerController {
    executable: PathBuf,
    timeout: Duration,
    child: Option<Child>,
    policy: LaunchPolicy,
    page_pid: Option<u32>,
    commands: mpsc::SyncSender<Envelope>,
    frames: crate::snapshot::FrameInbox,
    replies: mpsc::Receiver<Response>,
    reader: Option<std::thread::JoinHandle<()>>,
    engine: String,
    version: String,
    checkpoint: Option<Arc<[u8]>>,
    viewport: Option<[f32; 2]>,
    suspended: bool,
    pressed: bool,
    recovery: Option<recovery::Recovery>,
}
impl RunnerController {
    /// Spawn an engine for a trusted embedder, without OS confinement.
    pub fn spawn(executable: impl AsRef<Path>, timeout: Duration) -> Result<Self, RunnerError> {
        Self::spawn_with_isolation(executable, timeout, Isolation::Trusted)
    }

    /// Launch one distribution and verify ABI and required isolation before
    /// any document bytes are sent (HTML §8.1.4, issue #26). No fallback.
    pub fn spawn_with_isolation(
        executable: impl AsRef<Path>,
        timeout: Duration,
        policy: impl Into<LaunchPolicy>,
    ) -> Result<Self, RunnerError> {
        let policy = policy.into();
        let isolation = policy.isolation;
        if timeout.is_zero() || timeout > Duration::from_secs(60) {
            return Err(error("timeout must be in (0, 60s]"));
        }
        let (commands, commands_rx) = ipc::channel::<Envelope>().map_err(error)?;
        let (replies_tx, replies_rx) = ipc::channel::<Response>().map_err(error)?;
        let installed = crate::distribution::verify_installed(executable.as_ref())?;
        let started = Instant::now();
        let mut child = isolation
            .command(executable.as_ref())?
            .spawn()
            .map_err(error)?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| error("runner stdout unavailable"))?;
        let (name_tx, name_rx) = mpsc::channel();
        let bootstrap_reader = std::thread::spawn(move || {
            let mut line = String::new();
            let result = BufReader::new(stdout.take(1025))
                .read_line(&mut line)
                .map(|_| line);
            let _ = name_tx.send(result);
        });
        let name = match name_rx.recv_timeout(timeout.saturating_sub(started.elapsed())) {
            Ok(Ok(name))
                if !name.trim().is_empty() && name.len() <= 1024 && !name.contains('\0') =>
            {
                name
            }
            _ => {
                policy.stop(&mut child);
                // A descendant may retain stdout; do not join an unbounded read.
                drop(bootstrap_reader);
                return Err(error(match isolation {
                    Isolation::Required => "page sandbox failed to start or timed out",
                    Isolation::Trusted => "runner bootstrap failed or timed out",
                }));
            }
        };
        let _ = bootstrap_reader.join();
        // One in-flight transaction. The worker absorbs a blocking platform send,
        // keeping the deadline on the controlling thread without per-input threads.
        let (queue, pending) = mpsc::sync_channel(1);
        std::thread::spawn(move || {
            while let Ok(request) = pending.recv() {
                if commands.send(request).is_err() {
                    break;
                }
            }
        });
        let (reply_tx, replies) = mpsc::sync_channel(1);
        let reader = std::thread::spawn(move || {
            while let Ok(reply) = replies_rx.recv() {
                if reply_tx.send(reply).is_err() {
                    break;
                }
            }
        });
        let mut controller = Self {
            frames: Default::default(),
            executable: executable.as_ref().to_owned(),
            timeout,
            child: Some(child),
            policy,
            page_pid: None,
            commands: queue,
            replies,
            reader: Some(reader),
            engine: String::new(),
            version: String::new(),
            checkpoint: None,
            viewport: None,
            suspended: false,
            pressed: false,
            recovery: None,
        };
        let remaining = controller.send_with_deadline(started, move || {
            let bootstrap = IpcSender::<Bootstrap>::connect(name.trim().to_owned())
                .map_err(|e| e.to_string())?;
            bootstrap
                .send(Bootstrap {
                    commands: commands_rx,
                    replies: replies_tx,
                })
                .map_err(|e| e.to_string())
        })?;
        let hello = controller
            .receive(remaining)
            .map_err(|err| match isolation {
                Isolation::Required => error("page sandbox readiness check failed"),
                Isolation::Trusted => err,
            })?;
        match hello {
            Response::Hello {
                abi,
                engine,
                version,
                capabilities,
            } if abi == ABI_VERSION
                && crate::distribution::compatible(&engine, &version, &capabilities)
                && installed.as_ref().is_none_or(|package| {
                    package.engine() == engine && package.version() == version
                }) =>
            {
                let child = controller
                    .child
                    .as_ref()
                    .ok_or_else(|| error("runner exited before hello"))?;
                controller.page_pid = Some(isolation.verify(child, &capabilities)?);
                controller.engine = engine;
                controller.version = version;
            }
            _ => return Err(error("unsupported runner ABI/hello")),
        }
        Ok(controller)
    }
    /// Distribution engine identifier, validated by the initial handshake.
    pub fn engine(&self) -> &str {
        &self.engine
    }
    /// SemVer of the distribution that completed the ABI handshake.
    pub fn version(&self) -> &str {
        &self.version
    }
    /// Change the next transaction deadline after a bounded network load.
    /// Includes transport backpressure, script execution and the reply.
    pub fn set_timeout(&mut self, timeout: Duration) -> Result<(), RunnerError> {
        if timeout.is_zero() || timeout > Duration::from_secs(60) {
            return Err(error("timeout must be in (0, 60s]"));
        }
        self.timeout = timeout;
        Ok(())
    }

    /// Operating-system process ID for health diagnostics.
    pub fn process_id(&self) -> Option<u32> {
        self.page_pid
    }
    /// Whether this live instance passed OS isolation checks at startup.
    pub fn is_isolated(&self) -> bool {
        self.page_pid.is_some() && self.policy.isolation == Isolation::Required
    }
    /// Collected limit terminations including any earlier replacements.
    pub fn limit_exits(&self) -> LimitExits {
        self.policy.limit_exits()
    }
    /// Terminate and reap an instance. The last committed checkpoint is retained
    /// for explicit recovery; no live DOM is accessed during termination.
    pub fn terminate(&mut self) {
        self.stop();
    }
    /// Probe health and restore the last DOM checkpoint when the process died or
    /// exceeded its deadline. Returns true if a replacement process was started.
    pub fn recover_if_unhealthy(&mut self) -> Result<bool, RunnerError> {
        if self.heartbeat().is_ok() {
            return Ok(false);
        }
        self.recover()?;
        Ok(true)
    }
    fn stop(&mut self) {
        self.page_pid = None;
        if let Some(mut child) = self.child.take() {
            self.policy.stop(&mut child);
        }
    }
    fn receive(&mut self, remaining: Duration) -> Result<Response, RunnerError> {
        match self.replies.recv_timeout(remaining) {
            Ok(Response::Error(message)) => Err(error(message)),
            Ok(response) => Ok(response),
            Err(e) => {
                self.stop();
                Err(error(format!("runner disconnected or timed out: {e}")))
            }
        }
    }
    fn request(&mut self, request: Request) -> Result<Response, RunnerError> {
        if self.child.is_none() {
            return Err(error("runner is not running; recover from a checkpoint"));
        }
        let envelope = Envelope {
            released: self.frames.take_releases().inspect_err(|_| self.stop())?,
            request,
        };
        if self.commands.try_send(envelope).is_err() {
            self.stop();
            return Err(error("runner writer is unavailable"));
        }
        self.receive(self.timeout)
    }
    // IPC connect/send can block too. Keep them outside the controlling thread
    // so the same deadline covers backpressure as well as the response wait.
    fn send_with_deadline(
        &mut self,
        started: Instant,
        operation: impl FnOnce() -> Result<(), String> + Send + 'static,
    ) -> Result<Duration, RunnerError> {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(operation))
                .unwrap_or_else(|_| Err("runner IPC operation panicked".into()));
            let _ = tx.send(result);
        });
        match rx.recv_timeout(self.timeout.saturating_sub(started.elapsed())) {
            Ok(Ok(())) => Ok(self.timeout.saturating_sub(started.elapsed())),
            Ok(Err(e)) => {
                self.stop();
                Err(error(e))
            }
            Err(e) => {
                self.stop();
                Err(error(format!(
                    "runner IPC send timed out/disconnected: {e}"
                )))
            }
        }
    }

    fn ack(&mut self, request: Request) -> Result<(), RunnerError> {
        match self.request(request)? {
            Response::Ack => Ok(()),
            _ => {
                self.stop();
                Err(error("unexpected runner reply"))
            }
        }
    }
    /// Replace the page context. Scripts are evaluated explicitly, so recovering
    /// a checkpoint never repeats network/user side effects by replaying scripts.
    pub fn create_context(&mut self, html: &str, css: &str) -> Result<(), RunnerError> {
        if html.len() > 4 * 1024 * 1024 || css.len() > 1024 * 1024 {
            return Err(error("context input exceeds budget"));
        }
        self.ack(Request::Create {
            html: html.into(),
            css: css.into(),
        })?;
        self.checkpoint = None;
        self.viewport = None;
        self.pressed = false;
        self.recovery = None;
        self.checkpoint()
    }
    /// Evaluate in the child, pump microtasks, and checkpoint the resulting DOM.
    /// A script exception is reported without killing a healthy instance.
    pub fn evaluate(&mut self, source: &str) -> Result<(), RunnerError> {
        if source.len() > 1024 * 1024 {
            return Err(error("script exceeds budget"));
        }
        self.ack(Request::Eval(source.into()))?;
        self.checkpoint()
    }
    /// Dispatch a basic bubbling/cancelable Event to a page-local node identity.
    /// The browser uses [`Self::turn`] for typed native input and hit testing.
    pub fn dispatch(&mut self, node: u64, kind: &str) -> Result<(), RunnerError> {
        if kind.len() > 256 {
            return Err(error("event type exceeds budget"));
        }
        self.ack(Request::Dispatch {
            node,
            kind: kind.into(),
        })?;
        self.checkpoint()
    }
    fn accept_frame(
        &mut self,
        publication: crate::protocol::Published,
    ) -> Result<LayoutFrame, RunnerError> {
        let result = self.frames.receive(publication);
        if result.is_err() {
            // Invalid publication or resource references desynchronize the cache.
            self.stop();
        }
        result
    }

    /// Generate a complete immutable layout frame; the previous frame remains
    /// valid until its last owner drops it. Three retained frames apply backpressure.
    pub fn layout(&mut self, width: f32, height: f32) -> Result<LayoutFrame, RunnerError> {
        match self.request(Request::Layout { width, height })? {
            Response::Frame(publication) => {
                let frame = self.accept_frame(publication)?;
                self.viewport = Some([width, height]);
                Ok(frame)
            }
            _ => Err(error("expected layout frame")),
        }
    }
    /// Update the engine-neutral recovery checkpoint. Browser pages also keep
    /// bounded scalar global values and remaining timer deadlines.
    pub fn checkpoint(&mut self) -> Result<(), RunnerError> {
        if self.recovery.is_some() {
            return self.save_page();
        }
        match self.request(Request::Export)? {
            Response::Checkpoint(snapshot)
                if !snapshot.is_empty() && snapshot.len() <= crate::MAX_SNAPSHOT_BYTES =>
            {
                self.checkpoint = Some(Arc::from(&snapshot[..]));
                Ok(())
            }
            _ => Err(error("expected DOM checkpoint")),
        }
    }
    /// Suspend script/event execution; heartbeat, layout and export stay usable.
    pub fn suspend(&mut self) -> Result<(), RunnerError> {
        self.ack(Request::Suspend)?;
        self.suspended = true;
        Ok(())
    }
    /// Resume a suspended instance.
    pub fn resume(&mut self) -> Result<(), RunnerError> {
        self.ack(Request::Resume)?;
        self.suspended = false;
        Ok(())
    }
    /// Query the page count, live frame slots and resource usage of an instance.
    pub fn usage(&mut self) -> Result<crate::Usage, RunnerError> {
        match self.request(Request::Status)? {
            Response::Status(usage) if self.frames.agrees_with(&usage) => Ok(usage),
            _ => {
                self.stop();
                Err(error("inconsistent instance usage"))
            }
        }
    }

    /// Explicit health probe. An unresponsive child is terminated on timeout.
    pub fn heartbeat(&mut self) -> Result<(), RunnerError> {
        self.ack(Request::Heartbeat)?;
        if self.recovery.as_ref().is_some_and(|r| r.pending) {
            self.maybe_save(false)?;
        }
        Ok(())
    }
    /// Restore the most recent committed DOM checkpoint in a fresh process.
    /// For a browser page, prefer [`Self::recover_page`] to receive the new frame.
    pub fn recover(&mut self) -> Result<(), RunnerError> {
        if self.recovery.is_some() {
            return self.recover_page().map(drop);
        }
        let snapshot = self
            .checkpoint
            .clone()
            .ok_or_else(|| error("no recovery checkpoint"))?;
        let mut replacement =
            Self::spawn_with_isolation(&self.executable, self.timeout, self.policy.clone())?;
        replacement.ack(Request::Import(recovery::transfer(&snapshot)?))?;
        if let Some([width, height]) = self.viewport {
            replacement.layout(width, height)?;
        }
        if self.suspended {
            replacement.suspend()?;
        }
        replacement.checkpoint = Some(snapshot);
        std::mem::swap(self, &mut replacement);
        Ok(())
    }
    /// Transactional engine-distribution handoff: freeze/export the old context,
    /// import and lay out in a candidate, then commit. Failure resumes the source.
    /// Old-process teardown happens after candidate readiness, not a fixed delay.
    /// The execution-state limitations of `recover` apply here too.
    pub fn switch_distribution(&mut self, executable: impl AsRef<Path>) -> Result<(), RunnerError> {
        if self.recovery.is_some() {
            return self.switch_page(executable, |_, _| true).map(drop);
        }
        let was_suspended = self.suspended;
        if !was_suspended {
            self.suspend()?;
        }
        let result = (|| {
            self.checkpoint()?;
            let snapshot = self
                .checkpoint
                .clone()
                .ok_or_else(|| error("no handoff snapshot"))?;
            let mut candidate =
                Self::spawn_with_isolation(executable, self.timeout, self.policy.clone())?;
            candidate.ack(Request::Import(recovery::transfer(&snapshot)?))?;
            if let Some([width, height]) = self.viewport {
                candidate.layout(width, height)?;
            }
            if was_suspended {
                candidate.suspend()?;
            }
            candidate.checkpoint = Some(snapshot);
            Ok(candidate)
        })();
        match result {
            Ok(mut candidate) => {
                std::mem::swap(self, &mut candidate);
                Ok(())
            }
            Err(e) => {
                if !was_suspended {
                    let _ = self.resume();
                }
                // Keep the desired state even when rollback cannot contact a
                // source that died during checkpoint export.
                self.suspended = was_suspended;
                Err(e)
            }
        }
    }
}
impl Drop for RunnerController {
    fn drop(&mut self) {
        self.stop();
        // Dropping the join handle is deliberate: a failed bootstrap may still
        // own the parent's reply sender while unwinding. EOF releases this
        // reader as soon as that sender drops; joining here would deadlock.
        self.reader.take();
    }
}

/// A complete HTML task transaction. The page can produce effects without
/// publishing a frame, e.g. when a wheel event moves just the viewport.
pub struct PageUpdate {
    /// New immutable frame, present when layout or paint has changed.
    pub frame: Option<LayoutFrame>,
    /// Browser actions and next wakeup.
    pub effects: crate::PageEffects,
}

impl RunnerController {
    fn page_request(&mut self, request: Request) -> Result<PageUpdate, RunnerError> {
        self.commit_page(request, None)
    }

    fn commit_page(
        &mut self,
        request: Request,
        load: Option<&broker::Load>,
    ) -> Result<PageUpdate, RunnerError> {
        let grant = effects::Grant::for_request(&request, std::mem::take(&mut self.pressed));
        let Response::Page(mut reply) = self.request(request)? else {
            self.stop();
            return Err(error("expected page update"));
        };
        if !grant.allows(&reply.effects) || (load.is_none() && reply.registered_fonts != 0) {
            self.stop();
            return Err(error("invalid page effects"));
        }
        effects::filter_sources(&mut reply.effects);
        let frame = reply.frame.map(|f| self.accept_frame(f)).transpose()?;
        self.pressed = grant.pressed;
        if let Some(load) = load {
            load.registered_fonts(reply.registered_fonts);
        }
        Ok(PageUpdate {
            frame,
            effects: reply.effects,
        })
    }

    /// Commit a decoded response in an isolated HTML §8 page realm.
    pub fn open_page(&mut self, navigation: crate::Navigation) -> Result<PageUpdate, RunnerError> {
        self.open_page_with_broker(navigation, &ResourceBroker::new()?)
    }

    /// Commit an HTML §8 page using a browser-owned Fetch §2.2.5 broker.
    /// The caller may share the broker across separate navigation processes.
    /// Its channels are issued only for this transaction; recovery is offline.
    pub fn open_page_with_broker(
        &mut self,
        navigation: crate::Navigation,
        broker: &ResourceBroker,
    ) -> Result<PageUpdate, RunnerError> {
        if navigation.html.len() > lavacat_page::resources::MAX_DOCUMENT_BODY_BYTES * 3
            || navigation.base_url.len() > crate::MAX_URL_BYTES
        {
            return Err(error("navigation exceeds budget"));
        }
        let (scope, resources) = broker.begin(self.timeout, &navigation.base_url)?;
        let update = self.commit_page(
            Request::Open {
                navigation,
                resources,
            },
            Some(&scope),
        )?;
        drop(scope);
        self.checkpoint = None;
        self.viewport = None;
        self.recovery = Some(recovery::Recovery::default());
        self.maybe_save(true)?;
        Ok(update)
    }

    /// Handle ordered UI/host tasks. An empty batch services HTML timers.
    pub fn turn(&mut self, inputs: Vec<crate::Input>) -> Result<PageUpdate, RunnerError> {
        if inputs.len() > 256 {
            return Err(error("task batch exceeds budget"));
        }
        let urgent = inputs.iter().any(|input| {
            matches!(
                input,
                crate::Input::Key(_)
                    | crate::Input::Pointer(crate::PointerPhase::Up, _)
                    | crate::Input::Complete(_)
                    | crate::Input::Resize(_)
            )
        });
        let changed = inputs.is_empty()
            || inputs
                .iter()
                .any(|input| !matches!(input, crate::Input::Pointer(crate::PointerPhase::Move, _)));
        let update = self.page_request(Request::Turn(inputs))?;
        if changed || update.frame.is_some() || !update.effects.requests.is_empty() {
            self.maybe_save(urgent)?;
        }
        Ok(update)
    }
}
