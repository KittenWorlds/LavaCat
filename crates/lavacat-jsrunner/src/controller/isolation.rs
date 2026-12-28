//! Browser-owned policy for each service lifetime (issue #26, T2/T4).
use crate::{RunnerError, error};
use std::{
    path::Path,
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
};

/// A browser policy, never inferred from a page URL or installed manifest.
/// Replacement processes and inactive tabs retain this setting.
#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub enum Isolation {
    /// Existing embedder mode for trusted content only. No OS confinement.
    Trusted,
    /// Require a fresh, verified OS boundary or refuse to start the page.
    Required,
}

impl Isolation {
    pub(super) fn command(self, executable: &Path) -> Result<Command, RunnerError> {
        match self {
            Self::Trusted => {
                let mut command = Command::new(executable);
                command
                    .arg("--lavacat-jsrunner")
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::inherit());
                Ok(command)
            }
            #[cfg(target_os = "linux")]
            Self::Required => Ok(lavacat_sandbox_linux::command(executable)),
            #[cfg(not(target_os = "linux"))]
            Self::Required => Err(error("page sandbox unsupported on this platform")),
        }
    }

    pub(super) fn verify(self, child: &Child, capabilities: &[String]) -> Result<u32, RunnerError> {
        if self == Self::Trusted {
            return Ok(child.id());
        }
        #[cfg(target_os = "linux")]
        {
            lavacat_sandbox_linux::verified_pid(child.id(), capabilities)
                .map_err(|_| error("page sandbox kernel verification failed"))
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = capabilities;
            Err(error("required page sandbox unavailable"))
        }
    }
}

/// Supervisors report a fixed set of kernel-controlled exit categories.
/// No document, origin, credentials, input data or page error messages.
#[derive(Debug, Copy, Clone, Default, Eq, PartialEq)]
pub struct LimitExits {
    /// Resident memory budget exceeded.
    pub resident: u64,
    /// Kernel CPU time limit reached.
    pub cpu: u64,
    /// Monitoring disappeared while a page was still live.
    pub unavailable: u64,
}

/// Browser-owned launch settings and counters for one window. Clone to
/// share accounting across replacements, inactive pages and failed opens.
/// Passing just an Isolation to a launch API creates a private policy.
#[derive(Debug, Clone)]
pub struct LaunchPolicy {
    pub(super) isolation: Isolation,
    exits: Arc<Mutex<LimitExits>>,
}

impl From<Isolation> for LaunchPolicy {
    fn from(isolation: Isolation) -> Self {
        Self {
            isolation,
            exits: Default::default(),
        }
    }
}

impl LaunchPolicy {
    /// Snapshot of collected supervisor exits. No IPC or process queries.
    pub fn limit_exits(&self) -> LimitExits {
        *self
            .exits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn stop(&self, child: &mut Child) {
        #[cfg(target_os = "linux")]
        if self.isolation == Isolation::Required {
            use lavacat_sandbox_linux::Limit;
            if let Some(reason) = lavacat_sandbox_linux::stop(child) {
                let mut exits = self
                    .exits
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let counter = match reason {
                    Limit::Resident => &mut exits.resident,
                    Limit::Cpu => &mut exits.cpu,
                    Limit::Unavailable => &mut exits.unavailable,
                };
                *counter = counter.saturating_add(1);
            }
            return;
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}
