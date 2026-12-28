//! Browser-owned policy for each service lifetime (issue #26, T2/T4).
use crate::{RunnerError, error};
use std::{
    path::Path,
    process::{Child, Command, Stdio},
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

    pub(super) fn stop(self, child: &mut Child) {
        #[cfg(target_os = "linux")]
        if self == Self::Required {
            return lavacat_sandbox_linux::stop(child);
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}
