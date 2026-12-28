//! Browser instance replacement, with the source frozen through renderer
//! validation. The owning shell decides when a candidate is ready to commit.
use super::*;
use crate::protocol::PageBackup;

#[derive(Default)]
pub(super) struct Recovery {
    pub(super) pending: bool,
    updated: Option<Instant>,
    pub(super) backup: Option<PageBackup>,
}

impl RunnerController {
    /// Bytes retained for recovery (immutable response pack plus page state).
    /// Zero indicates that the page would require a reload on failure.
    pub fn checkpoint_bytes(&self) -> usize {
        self.recovery
            .as_ref()
            .and_then(|r| r.backup.as_ref())
            .map_or(0, |b| b.resources.len() + b.state.len())
    }

    pub(super) fn save_page(&mut self) -> Result<(), RunnerError> {
        let Response::Saved(backup) = self.request(Request::SavePage)? else {
            return Err(error("expected page checkpoint"));
        };
        if backup.resources.is_empty()
            || backup.resources.len() > crate::MAX_RESOURCE_BYTES
            || backup.state.is_empty()
            || backup.state.len() > crate::MAX_SNAPSHOT_BYTES
        {
            return Err(error("invalid page checkpoint"));
        }
        self.recovery = Some(Recovery {
            updated: Some(Instant::now()),
            backup: Some(backup),
            pending: false,
        });
        Ok(())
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
                self.recovery = Some(Recovery {
                    updated: Some(Instant::now()),
                    ..Default::default()
                });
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
            .and_then(|r| r.backup.as_ref())
            .ok_or_else(|| error("no page checkpoint, reload required"))?;
        let mut next = Self::spawn_with_isolation(path, self.timeout, self.policy.clone())?;
        if same_engine && next.engine() != self.engine() {
            return Err(error("recovery engine mismatch"));
        }
        let update = next.page_request(Request::RestorePage {
            backup: backup.clone(),
            same_engine,
        })?;
        if update.frame.is_none() {
            return Err(error("restored page has no frame"));
        }
        next.save_page()?;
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
