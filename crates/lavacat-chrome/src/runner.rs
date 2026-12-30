//! Window-side orchestration for issue #4. Blocking IPC, distribution checks,
//! process replacement and heartbeat probes run outside the UI and raster
//! threads. Only a validated frame and the results of one HTML task turn
//! return to the event loop.
use crate::render::RenderThread;
use lavacat_jsrunner::{
    BackgroundPool, Distribution, Input, Isolation, LaunchPolicy, Mode, Navigation, PageUpdate,
    ResourceBroker, RunnerController, RunnerError, Usage, discover,
};
use lavacat_paint::Size;
use std::{
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
    thread::JoinHandle,
    time::{Duration, Instant},
};

const DEADLINE: Duration = Duration::from_secs(5);
const LOAD_DEADLINE: Duration = Duration::from_secs(35);

/// Ordered commands from the browser-owned event loop.
pub enum Action {
    /// Replace the current foreground document (HTML §7.4).
    Open(Navigation),
    /// Deliver user inputs, completions or timer ticks (HTML §8).
    Turn(Vec<Input>),
    /// Check the foreground child and report resource usage.
    Probe,
    /// Rotate to the next compatible installed distribution.
    Cycle,
    /// Re-read the catalog to load a new version of the current engine.
    Upgrade,
    /// Apply an engine preference and timer cadence.
    Profile(Mode),
    /// Switch tabs, optionally creating a new document or discarding the old one.
    Activate {
        /// Current tab ID.
        from: u64,
        /// Desired foreground ID.
        to: u64,
        /// Initial document for a new tab.
        create: Option<Navigation>,
        /// Whether to close the current tab instead of parking it.
        close: bool,
    },
    /// Release background process memory while keeping its recovery data.
    ReleaseBackground,
}

/// Privacy-preserving, per-window process counters. No page data or URLs.
#[derive(Default, Clone, Debug)]
pub struct Metrics {
    /// Foreground engine ID.
    pub engine: String,
    /// Running distribution version.
    pub version: String,
    /// Current scheduling preference.
    pub mode: Mode,
    /// Foreground process ID.
    pub pid: Option<u32>,
    /// Foreground service passed browser-verified OS isolation checks (#26).
    pub isolated: bool,
    /// Process shared by inactive tabs.
    pub background_pid: Option<u32>,
    /// Number of inactive tabs.
    pub background_tabs: usize,
    /// Last live report.
    pub usage: Usage,
    /// Bytes retained for foreground recovery.
    pub checkpoint_bytes: usize,
    /// Total completed IPC task turns.
    pub turns: u64,
    /// Total frames received.
    pub frames: u64,
    /// Bytes mapped for the most recent frame.
    pub frame_bytes: usize,
    /// Count of host calls without their arguments.
    pub host_requests: u64,
    /// Caught script exceptions.
    pub script_errors: u64,
    /// Number of health probes.
    pub probes: u64,
    /// Failed transactions.
    pub errors: u64,
    /// Completed distribution switches.
    pub switches: u64,
    /// Rejected candidate distributions.
    pub rollbacks: u64,
    /// Successful crash recoveries.
    pub recoveries: u64,
    /// Window-wide resident-memory terminations, including inactive pages.
    pub resident_exits: u64,
    /// Window-wide CPU-time terminations.
    pub cpu_exits: u64,
    /// Window-wide terminations on lost resource monitoring.
    pub monitor_exits: u64,
    /// Elapsed time for the most recent page transaction.
    pub elapsed: Duration,
}

impl Metrics {
    /// Timer floor for active documents. Input and media delivery bypass it.
    pub fn timer_delay(&self, delay_ms: u64) -> Duration {
        let minimum = match self.mode {
            Mode::Interactive => 4,
            Mode::Economy => 33,
        };
        Duration::from_millis(delay_ms.clamp(minimum, 86_400_000))
    }
    /// Maximum interval between health probes.
    pub fn heartbeat_interval(&self) -> Duration {
        Duration::from_secs(match self.mode {
            Mode::Interactive => 2,
            Mode::Economy => 5,
        })
    }
}

/// Lifecycle indication for discarding stale realm-local operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    /// The same page realm remains active.
    None,
    /// A new document or tab became active.
    Document,
    /// The document survived a switch or recovery in a new script realm.
    Realm,
}

/// One response to the event loop. A missing page is normal for heartbeats.
pub struct Notice {
    /// Navigation generation echoed from the sender.
    pub generation: u64,
    /// Change to the document or JS realm.
    pub change: Change,
    /// Newly published output or an explicit failure.
    pub result: Result<Option<PageUpdate>, RunnerError>,
    /// Updated process diagnostics.
    pub metrics: Metrics,
}

/// One nonblocking producer for a worker owning the active instance and
/// inactive pool. The shell coalesces input before submitting the next turn.
pub struct Worker {
    tx: Option<mpsc::SyncSender<(u64, Action)>>,
    thread: Option<JoinHandle<()>>,
    #[cfg(feature = "window")]
    pub(crate) icons: IconDecoder,
}

/// A copy of the window's trusted catalog root and mandatory launch policy.
/// No sender to the active page, resource broker or UI is reachable here.
#[cfg(feature = "window")]
#[derive(Clone)]
pub(crate) struct IconDecoder {
    root: PathBuf,
    policy: LaunchPolicy,
}

#[cfg(feature = "window")]
impl IconDecoder {
    pub(crate) fn decode(&self, bytes: &[u8]) -> Option<lavacat_paint::Image> {
        let packages = catalog(&self.root, Mode::Interactive).ok()?;
        packages
            .first()?
            .decode_svg_icon(bytes, DEADLINE, self.policy.clone())
            .ok()
            .flatten()
    }
}

impl Worker {
    /// Start a controller for a trusted embedder with its own navigation
    /// policy. `root` is the trusted installation directory. This uses the
    /// unrestricted HTTP broker and is not the browser window entry point.
    pub fn spawn(
        root: PathBuf,
        renderer: Arc<RenderThread>,
        notify: impl Fn(Notice) -> bool + Send + 'static,
    ) -> std::io::Result<Self> {
        Self::start(
            root,
            renderer,
            ResourceBroker::new().map_err(std::io::Error::other)?,
            Isolation::Trusted,
            notify,
        )
    }

    #[cfg(feature = "window")]
    pub(crate) fn spawn_with_broker(
        root: PathBuf,
        renderer: Arc<RenderThread>,
        resources: ResourceBroker,
        notify: impl Fn(Notice) -> bool + Send + 'static,
    ) -> std::io::Result<Self> {
        // Network access remains closed by LocalAccess independently of
        // OS support. An unavailable Linux sandbox never triggers retry in
        // the trusted embedder mode.
        let isolation = if cfg!(target_os = "linux") {
            Isolation::Required
        } else {
            Isolation::Trusted
        };
        Self::start(root, renderer, resources, isolation, notify)
    }

    fn start(
        root: PathBuf,
        renderer: Arc<RenderThread>,
        resources: ResourceBroker,
        isolation: Isolation,
        notify: impl Fn(Notice) -> bool + Send + 'static,
    ) -> std::io::Result<Self> {
        let (tx, rx) = mpsc::sync_channel(1);
        let policy = LaunchPolicy::from(isolation);
        #[cfg(feature = "window")]
        let icons = IconDecoder {
            root: root.clone(),
            policy: policy.clone(),
        };
        let thread = std::thread::Builder::new()
            .name("lavacat-controller".into())
            .spawn(move || {
                let mut session = Session::new(root, resources, policy);
                while let Ok((generation, action)) = rx.recv() {
                    let notice = session.run(generation, action, &renderer);
                    if !notify(notice) {
                        break;
                    }
                }
            })?;
        Ok(Self {
            tx: Some(tx),
            thread: Some(thread),
            #[cfg(feature = "window")]
            icons,
        })
    }

    /// Queue one transaction. Refuse backpressure without blocking winit.
    pub fn submit(&self, generation: u64, action: Action) -> Result<(), RunnerError> {
        self.tx
            .as_ref()
            .expect("live controller")
            .try_send((generation, action))
            .map_err(|_| RunnerError("controller busy or disconnected".into()))
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct Session {
    root: PathBuf,
    resources: ResourceBroker,
    policy: LaunchPolicy,
    active: Option<RunnerController>,
    pool: Option<BackgroundPool>,
    packages: Vec<Distribution>,
    chosen: Option<String>,
    metrics: Metrics,
    recovered: Option<Instant>,
}
type ResultPage = Result<(Change, Option<PageUpdate>), RunnerError>;

fn catalog(root: &Path, mode: Mode) -> Result<Vec<Distribution>, RunnerError> {
    #[cfg(debug_assertions)]
    if !root.join("runners").exists() {
        let mut list = Vec::new();
        for (binary, engine, profile) in [
            ("quickjs", "quickjs-ng", Mode::Interactive),
            ("boa", "boa", Mode::Economy),
        ] {
            let path = root.join(format!(
                "lavacat-jsrunner-{binary}{}",
                std::env::consts::EXE_SUFFIX
            ));
            if path.is_file() {
                list.push(Distribution::development(path, engine, profile));
            }
        }
        #[cfg(feature = "dev-runner")]
        if list.is_empty() {
            let path = std::env::current_exe().map_err(|e| RunnerError(e.to_string()))?;
            if path.file_stem() == Some(std::ffi::OsStr::new("lavacat")) {
                list.push(Distribution::development(
                    path,
                    "quickjs-ng",
                    Mode::Interactive,
                ));
            }
        }
        if !list.is_empty() {
            list.sort_by_key(|p| p.mode() != mode);
            return Ok(list);
        }
    }
    discover(root, mode)
}

impl Session {
    fn new(root: PathBuf, resources: ResourceBroker, policy: LaunchPolicy) -> Self {
        Self {
            root,
            resources,
            policy,
            active: None,
            pool: None,
            packages: vec![],
            chosen: None,
            metrics: Metrics::default(),
            recovered: None,
        }
    }

    fn page(&mut self) -> Result<&mut RunnerController, RunnerError> {
        self.active
            .as_mut()
            .ok_or_else(|| RunnerError("no active page".into()))
    }

    fn load(&mut self, nav: Navigation) -> Result<(RunnerController, PageUpdate), RunnerError> {
        if self.packages.is_empty() {
            self.packages = catalog(&self.root, self.metrics.mode)?;
        }
        let package = self
            .packages
            .iter()
            .find(|entry| Some(entry.engine()) == self.chosen.as_deref())
            .unwrap_or(&self.packages[0]);
        let mut runner = package.start_with_isolation(LOAD_DEADLINE, self.policy.clone())?;
        let output = runner.open_page_with_broker(nav, &self.resources)?;
        runner.set_timeout(DEADLINE)?;
        Ok((runner, output))
    }

    fn run(&mut self, generation: u64, action: Action, renderer: &RenderThread) -> Notice {
        let start = Instant::now();
        let outcome = self.apply(action, renderer);
        let outcome = match outcome {
            Err(_)
                if self
                    .active
                    .as_ref()
                    .is_some_and(|r| r.process_id().is_none())
                    && self
                        .recovered
                        .is_none_or(|at| at.elapsed() > Duration::from_secs(10)) =>
            {
                self.recovered = Some(Instant::now());
                self.metrics.errors += 1;
                self.page()
                    .and_then(RunnerController::recover_page)
                    .map(|update| {
                        self.metrics.recoveries += 1;
                        (Change::Realm, Some(update))
                    })
            }
            other => other,
        };
        let (change, result) = match outcome {
            Ok((kind, data)) => (kind, Ok(data)),
            Err(err) => {
                self.metrics.errors += 1;
                (Change::None, Err(err))
            }
        };
        let m = &mut self.metrics;
        if let Ok(Some(page)) = &result {
            m.turns += 1;
            m.host_requests += page.effects.requests.len() as u64;
            m.script_errors += u64::from(page.effects.script_errors);
            m.usage.dom_nodes = page.effects.node_count as usize;
            if let Some(frame) = &page.frame {
                m.frames += 1;
                m.frame_bytes = frame.bytes();
            }
        }
        if let Some(runner) = &mut self.active {
            m.engine = runner.engine().to_owned();
            m.version = runner.version().to_owned();
            m.checkpoint_bytes = runner.checkpoint_bytes();
            if change != Change::None
                && let Ok(usage) = runner.usage()
            {
                m.usage = usage;
            }
            m.pid = runner.process_id();
            m.isolated = runner.is_isolated();
        }
        if self.active.is_none() {
            m.isolated = false;
            m.pid = None;
            m.usage = Usage::default();
            m.checkpoint_bytes = 0;
        }
        m.background_pid = self.pool.as_ref().and_then(BackgroundPool::process_id);
        m.background_tabs = self.pool.as_ref().map_or(0, BackgroundPool::len);
        let exits = self.policy.limit_exits();
        m.resident_exits = exits.resident;
        m.cpu_exits = exits.cpu;
        m.monitor_exits = exits.unavailable;
        m.elapsed = start.elapsed();
        Notice {
            generation,
            change,
            result,
            metrics: m.clone(),
        }
    }

    fn apply(&mut self, action: Action, renderer: &RenderThread) -> ResultPage {
        match action {
            Action::Open(nav) => {
                self.active = None;
                self.recovered = None;
                let (runner, output) = self.load(nav)?;
                self.active = Some(runner);
                Ok((Change::Document, Some(output)))
            }
            Action::Turn(inputs) => Ok((Change::None, Some(self.page()?.turn(inputs)?))),
            Action::Probe => {
                self.metrics.probes += 1;
                let runner = self.page()?;
                runner.heartbeat()?;
                self.metrics.usage = runner.usage()?;
                if self.metrics.mode == Mode::Interactive
                    && let Some(pool) = &mut self.pool
                {
                    let _ = pool.usage();
                }
                Ok((Change::None, None))
            }
            Action::ReleaseBackground => {
                if let Some(pool) = &mut self.pool {
                    pool.release();
                }
                Ok((Change::None, None))
            }
            Action::Activate {
                from,
                to,
                create,
                close,
            } => self.activate(from, to, create, close),
            Action::Profile(_) | Action::Cycle | Action::Upgrade => self.switch(action, renderer),
        }
    }

    fn switch(&mut self, action: Action, renderer: &RenderThread) -> ResultPage {
        let mode = if let Action::Profile(mode) = &action {
            *mode
        } else {
            self.metrics.mode
        };
        let packages = catalog(&self.root, mode)?;
        let active = self.page()?;
        let current = packages.iter().position(|p| p.engine() == active.engine());
        let index = match action {
            Action::Cycle if packages.len() == 1 => {
                return Err(RunnerError("no other installed engine".into()));
            }
            Action::Cycle => current.map_or(0, |i| (i + 1) % packages.len()),
            Action::Upgrade => {
                current.ok_or_else(|| RunnerError("current package unavailable".into()))?
            }
            _ => 0,
        };
        let target = &packages[index];
        let update = if target.engine() != active.engine()
            || target.version() != active.version()
            || matches!(action, Action::Upgrade)
        {
            let result = active.switch_page(target.executable(), |engine, frame| {
                if engine != target.engine() {
                    return false;
                }
                let [width, height] = frame.viewport();
                let scene = frame.scene_for_band(0., height, |_| None);
                renderer
                    .render(
                        scene,
                        Size {
                            width: width as u32,
                            height: height as u32,
                        },
                    )
                    .is_ok()
            });
            match result {
                Ok(output) => {
                    self.metrics.switches += 1;
                    Some(output)
                }
                Err(err) => {
                    self.metrics.rollbacks += 1;
                    return Err(err);
                }
            }
        } else {
            None
        };
        self.chosen = Some(target.engine().to_owned());
        self.packages = packages;
        self.metrics.mode = mode;
        if mode == Mode::Economy
            && let Some(pool) = &mut self.pool
        {
            pool.release();
        }
        Ok((
            if update.is_some() {
                Change::Realm
            } else {
                Change::None
            },
            update,
        ))
    }

    fn activate(
        &mut self,
        from: u64,
        to: u64,
        create: Option<Navigation>,
        close: bool,
    ) -> ResultPage {
        if from == to {
            return Err(RunnerError("cannot reactivate current tab".into()));
        }
        let creating = create.is_some();
        let (mut next, update) = match create {
            Some(nav) => self.load(nav)?,
            None => self
                .pool
                .as_mut()
                .ok_or_else(|| RunnerError("no inactive tab".into()))?
                .promote(to)?,
        };
        if !close && let Some(source) = &mut self.active {
            let pool = self.pool.get_or_insert_with(|| {
                BackgroundPool::with_isolation(
                    self.packages[0].executable(),
                    DEADLINE,
                    self.policy.clone(),
                )
            });
            if let Err(err) = pool.park(from, source) {
                if !creating {
                    pool.park(to, &mut next)?;
                }
                return Err(err);
            }
            if self.metrics.mode == Mode::Economy {
                pool.release();
            }
        }
        self.recovered = None;
        self.active = Some(next);
        Ok((Change::Document, Some(update)))
    }
}
