//! Per-page runner processes for HTML §8. The runner owns the document,
//! script engine and layout. The controller consumes immutable, validated
//! display lists, with the final reader returning the frame credit.
#![forbid(unsafe_code)]

#[cfg(feature = "controller")]
mod controller;
mod display;
mod protocol;
#[cfg(feature = "quickjs")]
mod runtime;
mod snapshot;

#[cfg(feature = "controller")]
pub use controller::RunnerController;
pub use snapshot::{LayoutFrame, LayoutNodeView};

/// Protocol ABI. A distribution must agree before a context can be created.
pub const ABI_VERSION: u32 = 2;
/// Maximum simultaneously retained layout frames per process.
pub const FRAME_SLOTS: usize = 3;
/// Limit for immutable layout frames / DOM checkpoints.
pub const MAX_SNAPSHOT_BYTES: usize = 16 * 1024 * 1024;

/// Engine-independent runner failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunnerError(pub String);
impl std::fmt::Display for RunnerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for RunnerError {}
fn error(value: impl std::fmt::Display) -> RunnerError {
    RunnerError(value.to_string())
}

/// Run the QuickJS distribution's private IPC service. DOM and JS stay together
/// on this thread (WHATWG HTML §8.1.4). Stdout is reserved for bootstrap only.
#[cfg(feature = "quickjs")]
pub fn run_quickjs_service() -> Result<(), RunnerError> {
    runtime::serve()
}
