#![cfg_attr(
    not(all(feature = "service", feature = "controller")),
    allow(dead_code)
)]
use crate::{MAX_SNAPSHOT_BYTES, RunnerError, error};
use crate::{
    display::{Assets, DisplayList},
    protocol::Published,
};
use ipc_channel::ipc::IpcSharedMemory;
use lavacat_paint::{Image, Rect, Scene};
use rkyv::{Archive, Serialize};
use std::sync::{Arc, mpsc};

#[derive(Archive, Serialize)]
pub(crate) struct LayoutSnapshot {
    pub abi: u32,
    pub sequence: u64,
    pub width: f32,
    pub height: f32,
    pub nodes: Vec<LayoutNode>,
    pub display: DisplayList,
}
#[derive(Archive, Serialize)]
pub(crate) struct LayoutNode {
    pub node: u64,
    pub parent: u32,
    pub rect: [f32; 4],
    pub text: String,
}

/// One immutable frame, shared by readers in this process. The private archive
/// can outlive the runner. No DOM or engine types cross this API.
#[derive(Clone)]
pub struct LayoutFrame {
    memory: Arc<[u8]>,
    assets: Assets,
    lease: Option<Arc<Lease>>,
}

struct Lease {
    slot: u8,
    sequence: u64,
    release: mpsc::Sender<(u8, u64)>,
}
impl Drop for Lease {
    fn drop(&mut self) {
        let _ = self.release.send((self.slot, self.sequence));
    }
}
impl std::fmt::Debug for LayoutFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LayoutFrame")
            .field("bytes", &self.memory.len())
            .finish()
    }
}
mod credits;
pub(crate) use credits::Credits;

/// Process-local receiver. The control pipe owns one inbox per actual
/// service generation, so a late drop cannot free a replacement's slot.
pub(crate) struct FrameInbox {
    credits: Credits,
    assets: Assets,
    release: mpsc::Sender<(u8, u64)>,
    released: mpsc::Receiver<(u8, u64)>,
}

impl Default for FrameInbox {
    fn default() -> Self {
        let (release, released) = mpsc::channel();
        Self {
            credits: Credits::default(),
            assets: Assets::default(),
            release,
            released,
        }
    }
}

impl FrameInbox {
    pub(crate) fn agrees_with(&self, usage: &crate::Usage) -> bool {
        usage.retained_frames == self.credits.used()
            && usage.frames >= self.credits.last_sequence()
            && usage.asset_bytes == self.assets.byte_len()
    }

    pub(crate) fn take_releases(&mut self) -> Result<Vec<(u8, u64)>, RunnerError> {
        let released: Vec<_> = self.released.try_iter().collect();
        self.credits.release(&released)?;
        Ok(released)
    }

    pub(crate) fn receive(&mut self, publication: Published) -> Result<LayoutFrame, RunnerError> {
        if publication.slot != self.credits.next()? {
            return Err(error("invalid publication slot"));
        }
        // Stage new references until the whole display list has checked out.
        // Faces and image data remain shared with all older readers.
        let mut assets = self.assets.clone();
        if let Some(batch) = publication.assets {
            assets.extend(batch)?;
        }
        let mut frame = LayoutFrame::new(publication.memory, assets)?;
        let sequence = frame.sequence();
        self.credits.accept(publication.slot, sequence)?;
        self.assets = frame.assets.clone();
        frame.lease = Some(Arc::new(Lease {
            slot: publication.slot,
            sequence,
            release: self.release.clone(),
        }));
        Ok(frame)
    }
}

impl LayoutFrame {
    fn new(memory: IpcSharedMemory, assets: Assets) -> Result<Self, RunnerError> {
        if memory.len() > MAX_SNAPSHOT_BYTES {
            return Err(error("layout frame exceeds budget"));
        }
        let frame = Self {
            // No rkyv view may borrow the sender's unsealed mapping. Copy
            // once after the size check and validate these exact bytes.
            memory: Arc::from(&memory[..]),
            assets,
            lease: None,
        };
        let view = frame.view()?;
        if !view.width.to_native().is_finite()
            || !view.height.to_native().is_finite()
            || !(1.0..=16384.0).contains(&view.width.to_native())
            || !(1.0..=16384.0).contains(&view.height.to_native())
        {
            return Err(error("invalid frame viewport"));
        }
        if view.abi.to_native() != crate::ABI_VERSION
            || view.nodes.is_empty()
            || view.nodes.len() > 100_000
        {
            return Err(error("invalid layout ABI or node count"));
        }
        for (index, node) in view.nodes.iter().enumerate() {
            let parent = node.parent.to_native();
            if (parent == u32::MAX) != (index == 0)
                || (parent != u32::MAX && parent as usize >= index)
            {
                return Err(error("invalid layout parent"));
            }
            if node.rect.iter().any(|x| !x.to_native().is_finite())
                || node.rect[2].to_native() < 0.0
                || node.rect[3].to_native() < 0.0
            {
                return Err(error("invalid layout geometry"));
            }
        }
        view.display.check(&frame.assets)?;
        Ok(frame)
    }
    fn view(&self) -> Result<&ArchivedLayoutSnapshot, RunnerError> {
        rkyv::access::<ArchivedLayoutSnapshot, rkyv::rancor::Error>(&self.memory).map_err(error)
    }
    /// Emit the commands for one CSS-pixel tile, with immutable images shared
    /// by reference. Omit absent video frames and retain their black backdrop.
    pub fn scene_for_band(
        &self,
        top: f32,
        bottom: f32,
        video: impl Fn(u64) -> Option<Arc<Image>>,
    ) -> Scene {
        self.view()
            .expect("validated frame")
            .display
            .band(&self.assets, top, bottom, video)
    }
    /// Viewport-fixed canvas background, CSS 2.2 §14.2.
    pub fn canvas(&self) -> Scene {
        self.view()
            .expect("validated frame")
            .display
            .canvas(&self.assets)
    }
    /// Scrollbar geometry in page space, CSS Overflow §2.2. Each item contains
    /// a node handle, padding box, scrollTop and maximum scrollTop.
    pub fn scroll_areas(&self) -> impl Iterator<Item = (u64, Rect, f32, f32)> + '_ {
        self.view().expect("validated frame").display.bars()
    }
    /// Size of the shared layout and display list, excluding cached resources.
    pub fn bytes(&self) -> usize {
        self.memory.len()
    }

    /// Sequence assigned only after the runner completed layout.
    pub fn sequence(&self) -> u64 {
        self.view().expect("validated frame").sequence.to_native()
    }
    /// Physical CSS-pixel viewport used for this frame.
    pub fn viewport(&self) -> [f32; 2] {
        let v = self.view().expect("validated frame");
        [v.width.to_native(), v.height.to_native()]
    }
    /// Number of flat layout nodes, read from the retained archive.
    pub fn node_count(&self) -> usize {
        self.view().expect("validated frame").nodes.len()
    }
    /// Iterate in-place node views with one archive validation for the entire
    /// traversal; no tree allocation or per-node validation scan is performed.
    pub fn nodes(&self) -> impl ExactSizeIterator<Item = LayoutNodeView<'_>> {
        self.view()
            .expect("validated frame")
            .nodes
            .iter()
            .map(|node| LayoutNodeView { node })
    }
    /// Borrow one flat layout node without deserialization or rebuilding a tree.
    pub fn node(&self, index: usize) -> Option<LayoutNodeView<'_>> {
        self.view()
            .ok()?
            .nodes
            .get(index)
            .map(|node| LayoutNodeView { node })
    }
}

/// Borrowed view into a validated archive node (CSS box geometry only).
pub struct LayoutNodeView<'a> {
    node: &'a ArchivedLayoutNode,
}
impl LayoutNodeView<'_> {
    /// Stable page-local DOM identity, or None for anonymous layout boxes.
    pub fn identity(&self) -> Option<u64> {
        match self.node.node.to_native() {
            u64::MAX => None,
            id => Some(id),
        }
    }
    /// Parent flat-array index; None denotes the root.
    pub fn parent(&self) -> Option<usize> {
        match self.node.parent.to_native() {
            u32::MAX => None,
            index => Some(index as usize),
        }
    }
    /// Absolute border-box x/y/width/height, CSS px (CSS 2.2 §8.1).
    pub fn rect(&self) -> [f32; 4] {
        self.node.rect.map(|v| v.to_native())
    }
    /// Visible text represented by this box's line runs, borrowed in place.
    pub fn text(&self) -> &str {
        self.node.text.as_str()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn published_frame_uses_private_storage_before_first_view() {
        let snapshot = LayoutSnapshot {
            abi: crate::ABI_VERSION,
            sequence: 1,
            width: 10.0,
            height: 10.0,
            display: Default::default(),
            nodes: vec![LayoutNode {
                node: 0,
                parent: u32::MAX,
                rect: [0.0; 4],
                text: "retained".into(),
            }],
        };
        let bytes = rkyv::to_bytes::<rkyv::rancor::Error>(&snapshot).unwrap();
        let memory = IpcSharedMemory::from_bytes(&bytes);
        let incoming = memory.as_ptr();
        let frame = LayoutFrame::new(memory, Assets::default()).unwrap();
        assert_ne!(frame.memory.as_ptr(), incoming);
        let reader = frame.clone();
        assert!(Arc::ptr_eq(&frame.memory, &reader.memory));
        drop(frame);
        assert_eq!(reader.node(0).unwrap().text(), "retained");
    }

    #[test]
    fn malformed_archives_and_invalid_parent_are_rejected() {
        assert!(
            LayoutFrame::new(IpcSharedMemory::from_bytes(&[0; 12]), Assets::default()).is_err()
        );
        let snapshot = LayoutSnapshot {
            abi: crate::ABI_VERSION,
            sequence: 1,
            width: 10.0,
            height: 10.0,
            display: Default::default(),
            nodes: vec![LayoutNode {
                node: 0,
                parent: 0,
                rect: [0.0; 4],
                text: "bad".into(),
            }],
        };
        let bytes = rkyv::to_bytes::<rkyv::rancor::Error>(&snapshot).unwrap();
        assert!(LayoutFrame::new(IpcSharedMemory::from_bytes(&bytes), Assets::default()).is_err());
    }
}
