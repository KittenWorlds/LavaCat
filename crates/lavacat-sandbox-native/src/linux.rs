//! Linux 沙箱后端占位：seccomp-bpf + namespace 探针在下一任务接入。
//!
//! 未实现时返回 `UnsupportedPlatform`，按可信边界 ADR D1 语义 fail-closed，
//! 不伪装成已启用沙箱。
use super::{ProbeReport, SandboxError};
use std::path::Path;

pub fn probe_with(_executable: &Path) -> Result<ProbeReport, SandboxError> {
    Err(SandboxError::UnsupportedPlatform)
}
