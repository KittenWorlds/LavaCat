//! Per-page runner processes for HTML §8. The runner owns the document,
//! script engine and layout. The controller consumes immutable, validated
//! display lists, with the final reader returning the frame credit.
#![forbid(unsafe_code)]

#[cfg(feature = "controller")]
mod controller;
mod display;
#[cfg(any(feature = "controller", feature = "service"))]
mod distribution;
#[cfg(any(feature = "controller", feature = "service"))]
pub use distribution::Mode;
#[cfg(feature = "service")]
pub use distribution::manifest;
#[cfg(feature = "controller")]
pub use distribution::{Distribution, discover};
mod protocol;
pub use protocol::{
    Cursor, Input, KeyAction, KeyInput, Modifiers, Navigation, PageEffects, Pointer, PointerPhase,
    Usage,
};
#[cfg(feature = "service")]
mod runtime;
#[cfg(feature = "service")]
pub use runtime::{RealmFactory, serve};

mod snapshot;

#[cfg(feature = "controller")]
pub use controller::{
    BackgroundPool, Isolation, LaunchPolicy, LimitExits, PageUpdate, ResourceBroker,
    RunnerController,
};
pub use snapshot::{LayoutFrame, LayoutNodeView};

#[cfg(any(feature = "controller", feature = "service"))]
const MAX_URL_BYTES: usize = 64 * 1024;

#[cfg(any(feature = "controller", feature = "service"))]
pub(crate) const MAX_COPY_BYTES: usize = 1024 * 1024;

#[cfg(any(feature = "controller", feature = "service"))]
impl KeyInput {
    // HTML §6.4. Only a non-shortcut keydown can activate this document.
    pub(crate) fn activates(&self) -> bool {
        self.down
            && self.key != "Escape"
            && !self.modifiers.ctrl
            && !self.modifiers.meta
            && !self.modifiers.alt
    }
}

#[cfg(any(feature = "controller", all(feature = "service", feature = "svg")))]
pub(crate) const MAX_ICON_BYTES: usize = 512 * 1024;

/// Protocol ABI. A distribution must agree before a context can be created.
pub const ABI_VERSION: u32 = 10;
/// The browser consolidates at most four inactive tabs in one process.
pub const MAX_BACKGROUND_PAGES: usize = 4;
/// Maximum simultaneously retained layout frames per process.
pub const FRAME_SLOTS: usize = 3;
/// Limit for immutable layout frames / DOM checkpoints.
pub const MAX_SNAPSHOT_BYTES: usize = 16 * 1024 * 1024;

/// Shared upper bound for an immutable HTML/subresource recovery pack.
/// A page above this limit remains interactive but needs reload on failure.
pub const MAX_RESOURCE_BYTES: usize = 64 * 1024 * 1024;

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
/// on one worker (WHATWG HTML §8.1.4). Stdout is reserved for bootstrap only.
#[cfg(feature = "quickjs")]
pub fn run_quickjs_service() -> Result<(), RunnerError> {
    serve("quickjs-ng", quickjs)
}

#[cfg(feature = "quickjs")]
fn quickjs(
    doc: std::rc::Rc<std::cell::RefCell<lavacat_dom::Document>>,
) -> Result<lavacat_dom::JsrtRuntime, lavacat_dom::JsrtError> {
    lavacat_jsrt_rquickjs::Jsrt::from_shared(doc).map(lavacat_jsrt_rquickjs::Jsrt::into_runtime)
}

/// Run a Boa distribution using the same HTML §8.1.4 service and IPC ABI.
#[cfg(feature = "boa")]
pub fn run_boa_service() -> Result<(), RunnerError> {
    serve("boa", |doc| Ok(lavacat_jsrt_boa::runtime(doc)))
}
