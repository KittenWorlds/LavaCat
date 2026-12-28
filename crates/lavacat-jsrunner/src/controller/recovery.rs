//! Browser instance replacement, with the source frozen through renderer
//! validation. The owning shell decides when a candidate is ready to commit.
use super::*;
use crate::protocol::PageBackup;

// Transport mappings have no OS seal. Keep neither a peer's mapping nor a
// mapping already sent to a different service as our recovery source.
pub(super) fn transfer(bytes: &[u8]) -> Result<ipc::IpcSharedMemory, RunnerError> {
    // ipc-channel 0.23 has an infallible API and can panic on OS allocation
    // failure. Let the surrounding replacement transaction keep its source.
    std::panic::catch_unwind(|| ipc::IpcSharedMemory::from_bytes(bytes))
        .map_err(|_| error("checkpoint allocation failed"))
}

pub(super) struct Backup {
    resources: Arc<[u8]>,
    state: Arc<[u8]>,
}

impl Backup {
    pub(super) fn transfer(&self) -> Result<PageBackup, RunnerError> {
        Ok(PageBackup {
            resources: transfer(&self.resources)?,
            state: transfer(&self.state)?,
        })
    }
}

#[derive(Default)]
pub(super) struct Recovery {
    pub(super) pending: bool,
    updated: Option<Instant>,
    resources: Option<Arc<[u8]>>,
    state: Option<Arc<[u8]>>,
}

impl Recovery {
    pub(super) fn backup(&self) -> Option<Backup> {
        Some(Backup {
            resources: self.resources.clone()?,
            state: self.state.clone()?,
        })
    }

    fn record(&mut self, backup: PageBackup) -> Result<(), RunnerError> {
        if backup.resources.is_empty()
            || backup.resources.len() > crate::MAX_RESOURCE_BYTES
            || backup.state.is_empty()
            || backup.state.len() > crate::MAX_SNAPSHOT_BYTES
            || self
                .resources
                .as_ref()
                .is_some_and(|pack| pack.len() != backup.resources.len())
        {
            return Err(error("invalid page checkpoint"));
        }
        // ABI 9 repeats the navigation's immutable pack with every save.
        // Only the first transfer supplies bytes, including across restarts.
        self.resources
            .get_or_insert_with(|| Arc::from(&backup.resources[..]));
        self.state = Some(Arc::from(&backup.state[..]));
        self.updated = Some(Instant::now());
        self.pending = false;
        Ok(())
    }

    fn invalidate(&mut self) {
        self.state = None;
        self.updated = Some(Instant::now());
        self.pending = false;
    }
}

impl RunnerController {
    /// Bytes in the usable checkpoint (response pack plus page state).
    /// Zero indicates that the page would require a reload on failure.
    pub fn checkpoint_bytes(&self) -> usize {
        self.recovery
            .as_ref()
            .and_then(Recovery::backup)
            .map_or(0, |b| b.resources.len() + b.state.len())
    }

    pub(super) fn save_page(&mut self) -> Result<(), RunnerError> {
        let Response::Saved(backup) = self.request(Request::SavePage)? else {
            return Err(error("expected page checkpoint"));
        };
        self.recovery.get_or_insert_default().record(backup)
    }

    pub(super) fn save_restored(&mut self, previous: &Backup) -> Result<(), RunnerError> {
        self.recovery = Some(Recovery {
            resources: Some(previous.resources.clone()),
            ..Default::default()
        });
        self.save_page()
    }

    pub(super) fn maybe_save(&mut self, urgent: bool) -> Result<(), RunnerError> {
        let Some(r) = &mut self.recovery else {
            return Ok(());
        };
        if !urgent
            && r.updated
                .is_some_and(|t| t.elapsed() < Duration::from_millis(250))
        {
            r.pending = true;
            return Ok(());
        }
        match self.save_page() {
            Err(_) if self.child.is_some() => {
                // Oversized live pages remain usable. A stale checkpoint must
                // not silently resurrect a previous document state.
                if let Some(r) = &mut self.recovery {
                    r.invalidate();
                }
                Ok(())
            }
            result => result,
        }
    }

    fn replacement(
        &self,
        path: &Path,
        same_engine: bool,
    ) -> Result<(Self, PageUpdate), RunnerError> {
        let backup = self
            .recovery
            .as_ref()
            .and_then(Recovery::backup)
            .ok_or_else(|| error("no page checkpoint, reload required"))?;
        let mut next = Self::spawn_with_isolation(path, self.timeout, self.policy.clone())?;
        if same_engine && next.engine() != self.engine() {
            return Err(error("recovery engine mismatch"));
        }
        let update = next.page_request(Request::RestorePage {
            backup: backup.transfer()?,
            same_engine,
        })?;
        if update.frame.is_none() {
            return Err(error("restored page has no frame"));
        }
        next.save_restored(&backup)?;
        Ok((next, update))
    }

    /// Replace a crashed instance from the last successful page checkpoint.
    /// The same distribution reinstalls listeners and restores script data.
    pub fn recover_page(&mut self) -> Result<PageUpdate, RunnerError> {
        let (mut next, update) = self.replacement(&self.executable, true)?;
        if self.suspended {
            next.suspend()?;
        }
        std::mem::swap(self, &mut next);
        Ok(update)
    }

    /// Freeze, export and import in a new distribution. The renderer receives
    /// the validated candidate before commit. Rejecting the frame or failing
    /// to initialize the new process thaws the source, preserving its realm.
    pub fn switch_page(
        &mut self,
        executable: impl AsRef<Path>,
        ready: impl FnOnce(&str, &LayoutFrame) -> bool,
    ) -> Result<PageUpdate, RunnerError> {
        let suspended = self.suspended;
        if !suspended {
            self.suspend()?;
        }
        let result = (|| {
            self.save_page()?;
            let (mut next, update) = self.replacement(executable.as_ref(), false)?;
            if suspended {
                next.suspend()?;
            }
            let frame = update
                .frame
                .as_ref()
                .ok_or_else(|| error("missing candidate frame"))?;
            if !ready(next.engine(), frame) {
                return Err(error("renderer rejected candidate"));
            }
            Ok((next, update))
        })();
        match result {
            Ok((mut next, update)) => {
                std::mem::swap(self, &mut next);
                Ok(update)
            }
            Err(failure) => {
                if !suspended {
                    let _ = self.resume();
                    self.suspended = false;
                }
                Err(failure)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wire(resources: &[u8], state: &[u8]) -> PageBackup {
        PageBackup {
            resources: ipc::IpcSharedMemory::from_bytes(resources),
            state: ipc::IpcSharedMemory::from_bytes(state),
        }
    }

    #[test]
    fn checkpoint_storage_is_private_and_each_handoff_is_independent() {
        let mut recovery = Recovery::default();
        let packet = wire(b"pack", b"one");
        let source = (packet.resources.as_ptr(), packet.state.as_ptr());
        recovery.record(packet).unwrap();
        let backup = recovery.backup().unwrap();
        assert_ne!(source.0, backup.resources.as_ptr());
        assert_ne!(source.1, backup.state.as_ptr());
        let first = backup.transfer().unwrap();
        let second = backup.transfer().unwrap();
        assert_ne!(backup.resources.as_ptr(), first.resources.as_ptr());
        assert_ne!(backup.state.as_ptr(), first.state.as_ptr());
        assert_ne!(first.resources.as_ptr(), second.resources.as_ptr());
        assert_ne!(first.state.as_ptr(), second.state.as_ptr());
        assert_eq!(&second.resources[..], b"pack");
        assert_eq!(&second.state[..], b"one");
    }

    #[test]
    fn only_a_new_navigation_can_replace_a_retained_response_pack() {
        let mut recovery = Recovery::default();
        recovery.record(wire(b"pack", b"one")).unwrap();
        let original = recovery.backup().unwrap();
        recovery.record(wire(b"late", b"two")).unwrap();
        let current = recovery.backup().unwrap();
        assert!(Arc::ptr_eq(&original.resources, &current.resources));
        assert_eq!(&*current.resources, b"pack");
        assert_eq!(&*original.state, b"one");
        assert_eq!(&*current.state, b"two");
        for invalid in [wire(b"longer", b"x"), wire(b"pack", b""), wire(b"", b"x")] {
            assert!(recovery.record(invalid).is_err());
        }
        recovery.invalidate();
        assert!(recovery.backup().is_none());
        recovery.record(wire(b"late", b"three")).unwrap();
        assert_eq!(&*recovery.backup().unwrap().resources, b"pack");
        let mut next = Recovery::default();
        next.record(wire(b"next", b"new")).unwrap();
        assert_eq!(&*next.backup().unwrap().resources, b"next");
    }
}
