use ipc_channel::ipc::{IpcReceiver, IpcSender, IpcSharedMemory};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub(crate) struct Bootstrap {
    pub commands: IpcReceiver<Envelope>,
    pub replies: IpcSender<Response>,
}
#[derive(Serialize, Deserialize)]
pub(crate) enum Request {
    Create { html: String, css: String },
    Eval(String),
    Dispatch { node: u64, kind: String },
    Layout { width: f32, height: f32 },
    Export,
    Import(IpcSharedMemory),
    Suspend,
    Resume,
    Heartbeat,
    Shutdown,
}
#[derive(Serialize, Deserialize)]
pub(crate) enum Response {
    Hello {
        abi: u32,
        engine: String,
        capabilities: Vec<String>,
    },
    Ack,
    Frame(Published),
    Checkpoint(IpcSharedMemory),
    Error(String),
}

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
