use ipc_channel::ipc::{IpcReceiver, IpcSender, IpcSharedMemory};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub(crate) struct Bootstrap {
    pub commands: IpcReceiver<Envelope>,
    pub replies: IpcSender<Response>,
}
#[derive(Serialize, Deserialize)]
pub(crate) enum Request {
    Open {
        navigation: Navigation,
        resources: Vec<ResourceLane>,
    },
    SavePage,
    Park {
        tab: u64,
        backup: PageBackup,
        same_engine: bool,
    },
    Promote(u64),
    Remove(u64),
    Status,
    RestorePage {
        backup: PageBackup,
        same_engine: bool,
    },
    Turn(Vec<Input>),
    Create {
        html: String,
        css: String,
    },
    Eval(String),
    Dispatch {
        node: u64,
        kind: String,
    },
    Layout {
        width: f32,
        height: f32,
    },
    Export,
    Import(IpcSharedMemory),
    Suspend,
    Resume,
    Heartbeat,
    Shutdown,
    RenderSvgIcon(IpcSharedMemory),
}
#[derive(Serialize, Deserialize)]
pub(crate) enum Response {
    Hello {
        abi: u32,
        engine: String,
        version: String,
        capabilities: Vec<String>,
    },
    Ack,
    Status(Usage),
    Frame(Published),
    Page(Box<PageReply>),
    Saved(PageBackup),
    Checkpoint(IpcSharedMemory),
    Error(String),
    SvgIcon(Option<Box<IconPixels>>),
}

// A fixed-size payload, with no peer-controlled dimensions, length or resource IDs.
pub(crate) const ICON_SIDE: usize = 16;
pub(crate) type IconPixels = [[[u8; 4]; ICON_SIDE]; ICON_SIDE];

// Returning credits in the next command keeps final-reader Drop nonblocking.
// Both slot and sequence must match before a slot can be reused.
#[derive(Serialize, Deserialize)]
pub(crate) struct Envelope {
    pub released: Vec<(u8, u64)>,
    pub request: Request,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Published {
    pub slot: u8,
    pub memory: IpcSharedMemory,
    pub assets: Option<AssetBatch>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct AssetBatch {
    pub first: u32,
    pub entries: Vec<AssetInfo>,
    pub bytes: IpcSharedMemory,
}

#[derive(Serialize, Deserialize)]
pub(crate) enum AssetInfo {
    Font { length: u32, index: u32, id: u64 },
    Image { width: u32, height: u32 },
}

/// Both endpoints are minted by the browser and valid for one Open only.
/// The child never supplies a reply channel, raw headers or a byte budget.
#[derive(Serialize, Deserialize)]
pub(crate) struct ResourceLane {
    pub requests: IpcSender<ResourceQuery>,
    pub responses: IpcReceiver<Option<ResourceData>>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct ResourceData {
    pub bytes: IpcSharedMemory,
    // One of at most 32 browser-owned candidates for this Open, or zero.
    pub font_bit: u32,
}

/// Fetch §2.2.5. Each variant implies an anonymous GET for that destination.
#[derive(Serialize, Deserialize)]
pub(crate) enum ResourceQuery {
    Style(String),
    Script(String),
    Image(String),
    Font(String),
}

/// Committed HTML navigation, supplied by the browser after Fetch redirects.
#[derive(Serialize, Deserialize)]
pub struct Navigation {
    /// Decoded document source (HTML §13).
    pub html: String,
    /// Final response URL used to resolve relative URLs.
    pub base_url: String,
    /// Secure Contexts §3.1 decision made by the browser.
    pub secure: bool,
    /// Content viewport in CSS pixels, excluding the toolbar.
    pub viewport: [f32; 2],
}

/// UI Events modifier state, sampled with the input.
#[derive(Clone, Copy, Default, Serialize, Deserialize)]
pub struct Modifiers {
    /// Control.
    pub ctrl: bool,
    /// Shift.
    pub shift: bool,
    /// Alt or Option.
    pub alt: bool,
    /// Meta or Command.
    pub meta: bool,
}

/// Native primary pointer event kind (UI Events §5).
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PointerPhase {
    /// Press the primary button.
    Down,
    /// Move in the viewport.
    Move,
    /// Release the primary button.
    Up,
}

/// Native mouse coordinates. The renderer owns viewport scrolling.
#[derive(Clone, Copy, Default, Serialize, Deserialize)]
pub struct Pointer {
    /// Client coordinates relative to the content viewport.
    pub client: [f32; 2],
    /// CSSOM View scrollY at the time of the event.
    pub scroll_y: f32,
    /// Modifier state.
    pub modifiers: Modifiers,
}

/// Default key action requested by the browser, subject to DOM cancellation.
#[derive(Clone, Copy, Default, Serialize, Deserialize)]
pub enum KeyAction {
    /// No default action in the page.
    #[default]
    None,
    /// Select all text in the document.
    SelectAll,
    /// Read the selection for a browser-initiated clipboard operation.
    Copy,
}

/// Native keyboard state (UI Events §6).
#[derive(Serialize, Deserialize)]
pub struct KeyInput {
    /// Input serial chosen by the browser to correlate cancellation.
    pub serial: u64,
    /// Logical key value.
    pub key: String,
    /// Physical key name.
    pub code: String,
    /// True for keydown, false for keyup.
    pub down: bool,
    /// Auto-repeat.
    pub repeat: bool,
    /// Active modifiers.
    pub modifiers: Modifiers,
    /// Page-local default action.
    pub action: KeyAction,
}

/// Ordered HTML task inputs sent to the page thread as a batch.
#[derive(Serialize, Deserialize)]
pub enum Input {
    /// Viewport size in CSS pixels.
    Resize([f32; 2]),
    /// Mouse movement or primary button transition.
    Pointer(PointerPhase, Pointer),
    /// Dispatch a cancelable wheel event before scroll chaining.
    Wheel {
        /// Location used for hit testing.
        at: Pointer,
        /// Horizontal and vertical wheel deltas.
        delta: [f64; 2],
        /// Use line units instead of CSS pixels.
        lines: bool,
        /// Vertical amount in CSS pixels for the default action.
        pixels: f32,
    },
    /// Press or release a keyboard key.
    Key(KeyInput),
    /// Set the scrollTop of a page scroll container during a thumb drag.
    ScrollContainer(u64, f32),
    /// Cancel an incomplete pointer sequence on focus loss.
    CancelPointer,
    /// Resolve one broker request and drain its microtasks.
    Complete(lavacat_dom::HostCompletion),
    /// Apply a media state change and optionally dispatch an event.
    Media(lavacat_page::media::MediaTask),
}

/// CSS cursor selected by the hit-tested page.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Cursor {
    /// Normal arrow.
    #[default]
    Default,
    /// Selectable text.
    Text,
    /// Hyperlink.
    Link,
}

/// Results of one HTML task batch. Device requests remain untrusted and
/// must be validated by the browser against the committed navigation.
#[derive(Default, Serialize, Deserialize)]
pub struct PageEffects {
    /// HTML document title, including removal.
    pub title: Option<String>,
    /// Resolved shortcut icon at navigation commit.
    pub favicon: Option<String>,
    /// Last pointer hit, if applicable.
    pub cursor: Option<Cursor>,
    /// Follow this link after an uncanceled click.
    pub navigate: Option<String>,
    /// Unconsumed vertical wheel distance for the viewport.
    pub scroll_by: f32,
    /// Input serial, allowed default, and text for an authorized copy only.
    pub keys: Vec<(u64, bool, Option<String>)>,
    /// Broker requests in page order.
    pub requests: Vec<lavacat_dom::HostRequest>,
    /// HTML media descriptor list when it changes.
    pub media: Option<Vec<lavacat_page::media::MediaElement>>,
    /// Delay in milliseconds to the next HTML timer, if any.
    pub timer_ms: Option<u64>,
    /// Number of nodes allocated in this document arena.
    pub node_count: u64,
    /// Count of caught page script failures during this turn.
    pub script_errors: u32,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct PageReply {
    pub registered_fonts: u32,
    pub frame: Option<Published>,
    pub effects: PageEffects,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct PageBackup {
    pub resources: IpcSharedMemory,
    pub state: IpcSharedMemory,
}

/// Process resources reported without URLs, page content or device data.
#[derive(Default, Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Usage {
    /// Number of distinct document arenas.
    pub documents: usize,
    /// Page-local arena nodes, including detached nodes.
    pub dom_nodes: usize,
    /// Unique paint asset bytes in this instance.
    pub asset_bytes: usize,
    /// Immutable frames awaiting a final-reader acknowledgement.
    pub retained_frames: usize,
    /// Number of frames published since process creation.
    pub frames: u64,
}

#[cfg(any(feature = "controller", feature = "service"))]
pub(crate) const REQUIRED: &[&str] = &[
    "dom-ir-v2",
    "layout-ir-v2",
    "page-v1",
    "resource-broker-v2",
    "recovery-v1",
    "background-v1",
];
