//! Consolidation policy for inactive pages. Keep one independent recovery
//! checkpoint per tab so a single failed pool cannot invalidate other tabs.
use super::{
    Isolation, LaunchPolicy, PageUpdate, RunnerController,
    recovery::{Backup, Recovery},
};
use crate::{MAX_BACKGROUND_PAGES, RunnerError, Usage, error, protocol::Request};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::Duration,
};

struct Parked {
    engine: String,
    executable: PathBuf,
    backup: Backup,
}

/// Inactive tabs share one process with a separate HTML arena, engine realm
/// and frozen active-document clock for each tab. Only foreground instances
/// can receive native input or publish display lists.
pub struct BackgroundPool {
    executable: PathBuf,
    timeout: Duration,
    policy: LaunchPolicy,
    runner: Option<RunnerController>,
    tabs: BTreeMap<u64, Parked>,
}

impl BackgroundPool {
    /// Select a trusted distribution for the pool. Spawn lazily on first use.
    pub fn new(executable: impl AsRef<Path>, timeout: Duration) -> Self {
        Self::with_isolation(executable, timeout, Isolation::Trusted)
    }
    /// Keep every resident and promoted page under a single policy (#26).
    pub fn with_isolation(
        executable: impl AsRef<Path>,
        timeout: Duration,
        policy: impl Into<LaunchPolicy>,
    ) -> Self {
        Self {
            policy: policy.into(),
            executable: executable.as_ref().to_owned(),
            timeout,
            runner: None,
            tabs: BTreeMap::new(),
        }
    }
    /// Number of inactive arenas, including suspended checkpoints.
    pub fn len(&self) -> usize {
        self.tabs.len()
    }
    /// Whether there are no inactive pages.
    pub fn is_empty(&self) -> bool {
        self.tabs.is_empty()
    }
    /// Process ID if resident.
    pub fn process_id(&self) -> Option<u32> {
        self.runner.as_ref().and_then(RunnerController::process_id)
    }

    fn store(runner: &mut RunnerController, id: u64, slot: &Parked) -> Result<(), RunnerError> {
        runner.ack(Request::Park {
            tab: id,
            backup: slot.backup.transfer()?,
            same_engine: runner.engine() == slot.engine,
        })
    }

    fn resident(&mut self) -> Result<&mut RunnerController, RunnerError> {
        if !self
            .runner
            .as_mut()
            .is_some_and(|child| child.heartbeat().is_ok())
        {
            let mut child = RunnerController::spawn_with_isolation(
                &self.executable,
                self.timeout,
                self.policy.clone(),
            )?;
            for (&id, slot) in &self.tabs {
                Self::store(&mut child, id, slot)?;
            }
            self.runner = Some(child);
        }
        self.runner
            .as_mut()
            .ok_or_else(|| error("background runner unavailable"))
    }

    /// Migrate a foreground tab. Only retire its process after the target
    /// has accepted the checkpoint. Errors preserve the source.
    pub fn park(&mut self, id: u64, source: &mut RunnerController) -> Result<(), RunnerError> {
        if source.policy.isolation != self.policy.isolation {
            return Err(error("background isolation mismatch"));
        }
        if self.tabs.contains_key(&id) || self.tabs.len() >= MAX_BACKGROUND_PAGES {
            return Err(error("background tab already present or pool full"));
        }
        let was_suspended = source.suspended;
        if !was_suspended {
            source.suspend()?;
        }
        let result = (|| {
            source.save_page()?;
            let slot = Parked {
                engine: source.engine().to_owned(),
                executable: source.executable.clone(),
                backup: source
                    .recovery
                    .as_ref()
                    .and_then(Recovery::backup)
                    .ok_or_else(|| error("page has no checkpoint"))?,
            };
            Self::store(self.resident()?, id, &slot)?;
            self.tabs.insert(id, slot);
            source.stop();
            source.recovery = None;
            Ok(())
        })();
        if result.is_err() && !was_suspended {
            let _ = source.resume();
        }
        if self.is_empty() {
            self.release();
        }
        result
    }

    /// Promote a tab to a dedicated foreground process. The final page can
    /// take over its whole process if the distributions match. Other pages
    /// retain their own frozen realms and cannot receive foreground tasks.
    pub fn promote(&mut self, id: u64) -> Result<(RunnerController, PageUpdate), RunnerError> {
        let slot = self
            .tabs
            .get(&id)
            .ok_or_else(|| error("unknown background tab"))?;
        if self.tabs.len() == 1
            && slot.executable == self.executable
            && let Some(mut runner) = self.runner.take()
            && let Ok(update) = runner.page_request(Request::Promote(id))
            && runner.save_restored(&slot.backup).is_ok()
        {
            self.tabs.remove(&id);
            return Ok((runner, update));
        }
        let mut runner = RunnerController::spawn_with_isolation(
            &slot.executable,
            self.timeout,
            self.policy.clone(),
        )?;
        if runner.engine() != slot.engine {
            return Err(error("foreground distribution changed"));
        }
        let update = runner.page_request(Request::RestorePage {
            backup: slot.backup.transfer()?,
            same_engine: true,
        })?;
        runner.save_restored(&slot.backup)?;
        self.remove(id);
        Ok((runner, update))
    }

    /// Discard an inactive tab and its private checkpoint (HTML §7.3).
    pub fn remove(&mut self, id: u64) -> bool {
        if self.tabs.remove(&id).is_none() {
            return false;
        }
        if self.tabs.is_empty()
            || self
                .runner
                .as_mut()
                .is_some_and(|r| r.ack(Request::Remove(id)).is_err())
        {
            self.release();
        }
        true
    }

    /// Release the shared child under memory pressure. The immutable
    /// checkpoints remain sufficient for promotion without a network fetch.
    pub fn release(&mut self) {
        self.runner = None;
    }

    /// Probe the pool and restore frozen pages if the process was lost.
    pub fn usage(&mut self) -> Result<Usage, RunnerError> {
        if self.tabs.is_empty() {
            return Ok(Usage::default());
        }
        self.resident()?.usage()
    }
}
