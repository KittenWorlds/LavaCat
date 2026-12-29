use super::*;
use crate::{
    MAX_SNAPSHOT_BYTES,
    protocol::Published,
    snapshot::{Credits, LayoutSnapshot},
};
use ipc_channel::ipc::IpcSharedMemory;
use lavacat_page::pipeline::ContainerScrollArea;
use std::collections::HashMap;

fn rgba(c: Color) -> Rgba {
    [c.r, c.g, c.b, c.a]
}
fn bounds(r: Rect) -> [f32; 4] {
    [r.x, r.y, r.width, r.height]
}

#[derive(Hash, PartialEq, Eq, Clone, Copy)]
enum Key {
    Font(u64, u32),
    Image(usize),
}

#[derive(Default)]
pub(crate) struct Publisher {
    credits: Credits,
    cache: HashMap<Key, u32>,
    // Pin addresses used as keys. Bytes are also charged to the process cap.
    images: Vec<Arc<Image>>,
    bytes: usize,
}

impl Publisher {
    pub(crate) fn usage(&self) -> (usize, usize) {
        (self.bytes, self.credits.used())
    }

    pub fn release(&mut self, released: Vec<(u8, u64)>) -> Result<(), RunnerError> {
        self.credits.release(&released)
    }

    pub fn publish(
        &mut self,
        mut snapshot: LayoutSnapshot,
        scene: Scene,
        canvas: Scene,
        video: &HashMap<usize, u64>,
        bars: Vec<ContainerScrollArea>,
    ) -> Result<Published, RunnerError> {
        let slot = self.credits.next()?;
        let mut batch = Batch::default();
        snapshot.display = DisplayList {
            page: batch.list(self, scene, video)?,
            canvas: batch.list(self, canvas, &HashMap::new())?,
            bars: bars
                .into_iter()
                .map(|b| Bar {
                    node: b.node.index() as u64,
                    offset: b.scroll,
                    max: b.max_scroll,
                    rect: [
                        b.padding_box.x,
                        b.padding_box.y,
                        b.padding_box.width,
                        b.padding_box.height,
                    ],
                })
                .collect(),
        };
        let bytes = rkyv::to_bytes::<rkyv::rancor::Error>(&snapshot).map_err(error)?;
        if bytes.len() > MAX_SNAPSHOT_BYTES {
            return Err(error("layout frame exceeds budget"));
        }
        let memory = IpcSharedMemory::from_bytes(&bytes);
        let assets = (!batch.entries.is_empty()).then(|| AssetBatch {
            first: self.cache.len() as u32,
            entries: batch.entries,
            bytes: IpcSharedMemory::from_bytes(&batch.bytes),
        });
        // Publish only after every validation/allocation succeeded. A failed
        // frame neither consumes a credit nor advances the peer's asset table.
        self.credits.accept(slot, snapshot.sequence)?;
        self.bytes += batch.bytes.len();
        self.images.extend(batch.images);
        self.cache.extend(batch.keys);
        Ok(Published {
            slot,
            memory,
            assets,
        })
    }
}

#[derive(Default)]
struct Batch {
    keys: HashMap<Key, u32>,
    entries: Vec<AssetInfo>,
    images: Vec<Arc<Image>>,
    bytes: Vec<u8>,
}

impl Batch {
    fn asset(
        &mut self,
        base: &Publisher,
        key: Key,
        data: &[u8],
        info: AssetInfo,
    ) -> Result<u32, RunnerError> {
        if let Some(&id) = base.cache.get(&key).or_else(|| self.keys.get(&key)) {
            return Ok(id);
        }
        let index = base.cache.len() + self.entries.len();
        if index >= MAX_ASSETS || base.bytes + self.bytes.len() + data.len() > MAX_ASSET_BYTES {
            return Err(error("page resources exceed budget"));
        }
        self.keys.insert(key, index as u32);
        self.entries.push(info);
        self.bytes.extend_from_slice(data);
        Ok(index as u32)
    }

    fn list(
        &mut self,
        base: &Publisher,
        scene: Scene,
        video: &HashMap<usize, u64>,
    ) -> Result<Vec<Entry>, RunnerError> {
        let vertical = scene.vertical_bounds();
        let mut entries = Vec::with_capacity(scene.commands.len());
        for (command, extents) in scene.commands.into_iter().zip(vertical) {
            use Command::*;
            let op = match command {
                FillRect { rect, color } => Op::Fill(bounds(rect), rgba(color)),
                StrokeRect { rect, color, width } => Op::Stroke(bounds(rect), rgba(color), width),
                FillRoundedRect { rect, radii, color } => {
                    Op::Rounded(bounds(rect), radii, rgba(color))
                }
                StrokeRoundedRect {
                    rect,
                    radii,
                    color,
                    width,
                } => Op::Edge(bounds(rect), radii, rgba(color), width),
                FillGradient {
                    rect,
                    radii,
                    start,
                    end,
                    stops,
                } => Op::Gradient {
                    rect: bounds(rect),
                    radii,
                    start,
                    end,
                    stops: stops
                        .into_iter()
                        .map(|s| Stop {
                            offset: s.offset,
                            color: rgba(s.color),
                        })
                        .collect(),
                },
                DrawText {
                    baseline,
                    size,
                    color,
                    glyphs,
                    fonts,
                } => Op::Text {
                    baseline,
                    size,
                    color: rgba(color),
                    glyphs: glyphs
                        .into_iter()
                        .map(|g| Glyph {
                            id: g.id,
                            x: g.x,
                            y: g.y,
                            font: g.font,
                        })
                        .collect(),
                    fonts: fonts
                        .into_iter()
                        .map(|font| {
                            self.asset(
                                base,
                                Key::Font(font.id(), font.index()),
                                font.data(),
                                AssetInfo::Font {
                                    length: font.data().len() as u32,
                                    index: font.index(),
                                    id: font.id(),
                                },
                            )
                        })
                        .collect::<Result<_, _>>()?,
                },
                DrawImage { rect, image } => {
                    if let Some(&node) = video.get(&image) {
                        Op::Video(bounds(rect), node)
                    } else {
                        let image = scene
                            .images
                            .get(image)
                            .ok_or_else(|| error("missing image"))?;
                        let key = Key::Image(Arc::as_ptr(image) as usize);
                        let count = self.entries.len();
                        let index = self.asset(
                            base,
                            key,
                            &image.data,
                            AssetInfo::Image {
                                width: image.width,
                                height: image.height,
                            },
                        )?;
                        if self.entries.len() != count {
                            self.images.push(image.clone())
                        }
                        Op::Image(bounds(rect), index)
                    }
                }
                PushClip { rect } => Op::Push(bounds(rect)),
                PopClip => Op::Pop,
            };
            entries.push(Entry {
                bounds: extents.map(|(low, high)| [low, high]),
                op,
            });
        }
        Ok(entries)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ABI_VERSION,
        snapshot::{FrameInbox, LayoutNode},
    };

    fn frame(sequence: u64) -> LayoutSnapshot {
        LayoutSnapshot {
            abi: ABI_VERSION,
            sequence,
            width: 640.,
            height: 480.,
            nodes: vec![LayoutNode {
                node: 0,
                parent: u32::MAX,
                rect: [0., 0., 640., 480.],
                text: String::new(),
            }],
            display: Default::default(),
        }
    }

    #[test]
    fn complete_display_list_preserves_paint_order_resources_and_tile_clips() {
        let mut publisher = Publisher::default();
        let mut inbox = FrameInbox::default();
        let rect = Rect {
            x: 12.,
            y: 15.,
            width: 240.,
            height: 121.,
        };
        let color = Color::opaque(14, 59, 125);
        let radii = [3., 5., 7., 11.];
        let image = Arc::new(Image::new(2, 1, vec![0, 65, 81, 255, 255, 22, 0, 0]));
        let face = ResolvedFont::from_snapshot(
            Arc::from(
                &include_bytes!("../../../lavacat-text/tests/data/SpaceMono-Regular.ttf")[..],
            ),
            0,
            55,
        )
        .unwrap();
        let scene = Scene {
            commands: vec![
                Command::PushClip { rect },
                Command::FillRect { rect, color },
                Command::FillRoundedRect { rect, color, radii },
                Command::StrokeRect {
                    rect,
                    color,
                    width: 2.,
                },
                Command::StrokeRoundedRect {
                    rect,
                    color,
                    radii,
                    width: 2.,
                },
                Command::FillGradient {
                    rect,
                    radii,
                    start: [12., 15.],
                    end: [23., 18.],
                    stops: vec![GradientStop { offset: 0.5, color }],
                },
                Command::DrawText {
                    baseline: 44.,
                    size: 16.,
                    color,
                    fonts: vec![face],
                    glyphs: vec![TextGlyph {
                        id: 20,
                        font: 0,
                        x: 12.,
                        y: 0.,
                    }],
                },
                Command::DrawImage { rect, image: 0 },
                Command::PopClip,
            ],
            images: vec![image],
        };
        for seq in 1..=6 {
            publisher.release(inbox.take_releases().unwrap()).unwrap();
            let publication = publisher
                .publish(
                    frame(seq),
                    scene.clone(),
                    Scene::default(),
                    &HashMap::new(),
                    vec![],
                )
                .unwrap();
            assert_eq!(publication.slot, (seq as u8 - 1) % 3);
            assert_eq!(publication.assets.is_some(), seq == 1);
            let view = inbox.receive(publication).unwrap();
            assert_eq!(view.scene_for_band(0., 256., |_| None), scene);
            assert_eq!(
                view.scene_for_band(500., 756., |_| None).commands,
                [Command::PushClip { rect }, Command::PopClip]
            );
        }
    }

    fn publication(slot: u8, sequence: u64) -> Published {
        let bytes = rkyv::to_bytes::<rkyv::rancor::Error>(&frame(sequence)).unwrap();
        Published {
            slot,
            memory: IpcSharedMemory::from_bytes(&bytes),
            assets: None,
        }
    }

    #[test]
    fn tile_intervals_are_finite_and_ordered_before_credit_is_spent() {
        for canvas in [false, true] {
            let packet = |bounds| {
                let mut snapshot = frame(1);
                let list = if canvas {
                    &mut snapshot.display.canvas
                } else {
                    &mut snapshot.display.page
                };
                list.push(Entry {
                    bounds,
                    op: Op::Fill([0., -5., 1., 1.], [0; 4]),
                });
                let bytes = rkyv::to_bytes::<rkyv::rancor::Error>(&snapshot).unwrap();
                Published {
                    slot: 0,
                    memory: IpcSharedMemory::from_bytes(&bytes),
                    assets: None,
                }
            };
            let mut inbox = FrameInbox::default();
            for bounds in [
                [2., 1.],
                [-1., -2.],
                [f32::NAN, 0.],
                [0., f32::INFINITY],
                [f32::NEG_INFINITY, 0.],
                [1., f32::NAN],
            ] {
                assert!(inbox.receive(packet(Some(bounds))).is_err(), "{bounds:?}");
                assert!(inbox.take_releases().unwrap().is_empty());
            }
            let frame = inbox.receive(packet(Some([-5., -4.]))).unwrap();
            drop(frame);
            assert_eq!(inbox.take_releases().unwrap(), [(0, 1)]);
            for bounds in [None, Some([0., 0.])] {
                FrameInbox::default().receive(packet(bounds)).unwrap();
            }
        }
    }

    #[test]
    fn receipt_checks_the_ring_sequence_and_last_reader_independently() {
        let mut inbox = FrameInbox::default();
        for bad in [publication(3, 1), publication(1, 1), publication(0, 0)] {
            assert!(inbox.receive(bad).is_err());
        }
        let first = inbox.receive(publication(0, 1)).unwrap();
        let pinned = first.clone();
        drop(first);
        assert!(inbox.take_releases().unwrap().is_empty());
        assert!(inbox.receive(publication(0, 2)).is_err());
        assert!(inbox.receive(publication(1, 1)).is_err());
        let second = inbox.receive(publication(1, 3)).unwrap();
        let third = inbox.receive(publication(2, 4)).unwrap();
        assert!(inbox.receive(publication(0, 5)).is_err());
        drop(pinned);
        // A local drop does not grant a credit until the next command.
        assert!(inbox.receive(publication(0, 5)).is_err());
        assert_eq!(inbox.take_releases().unwrap(), [(0, 1)]);
        assert!(inbox.receive(publication(0, 1)).is_err());
        let replacement = inbox.receive(publication(0, 5)).unwrap();
        drop(second);
        drop(replacement);
        drop(third);
        assert_eq!(inbox.take_releases().unwrap(), [(1, 3), (0, 5), (2, 4)]);
        assert!(inbox.take_releases().unwrap().is_empty());
    }

    #[test]
    fn invalid_frame_does_not_advance_credits_or_the_asset_table() {
        let mut inbox = FrameInbox::default();
        let batch = || AssetBatch {
            first: 0,
            entries: vec![AssetInfo::Image {
                width: 1,
                height: 1,
            }],
            bytes: IpcSharedMemory::from_bytes(&[1, 2, 3, 255]),
        };
        let broken = Published {
            slot: 0,
            memory: IpcSharedMemory::from_bytes(&[0]),
            assets: Some(batch()),
        };
        assert!(inbox.receive(broken).is_err());
        assert!(inbox.take_releases().unwrap().is_empty());
        let valid = Published {
            assets: Some(batch()),
            ..publication(0, 1)
        };
        let reader = inbox.receive(valid).unwrap();
        let usage = crate::Usage {
            frames: 1,
            retained_frames: 1,
            asset_bytes: 4,
            ..Default::default()
        };
        assert!(inbox.agrees_with(&usage));
        assert!(!inbox.agrees_with(&crate::Usage {
            retained_frames: 0,
            ..usage
        }));
        assert!(!inbox.agrees_with(&crate::Usage { frames: 0, ..usage }));
        assert!(!inbox.agrees_with(&crate::Usage {
            asset_bytes: 1,
            ..usage
        }));
        // The same slot and sequence can occur in a fresh service. Releasing
        // the original reader cannot acknowledge a different generation.
        drop(inbox);
        let mut fresh = FrameInbox::default();
        let current = fresh.receive(publication(0, 1)).unwrap();
        assert_eq!(reader.sequence(), 1);
        drop(reader);
        assert!(fresh.take_releases().unwrap().is_empty());
        drop(current);
        assert_eq!(fresh.take_releases().unwrap(), [(0, 1)]);
    }

    #[test]
    fn mixed_or_duplicate_releases_do_not_return_partial_credit() {
        let mut publisher = Publisher::default();
        for seq in 1..=3 {
            publisher
                .publish(
                    frame(seq),
                    Scene::default(),
                    Scene::default(),
                    &HashMap::new(),
                    vec![],
                )
                .unwrap();
        }
        for invalid in [
            vec![(0, 1), (0, 1)],
            vec![(0, 1), (3, 4)],
            vec![(2, 3), (1, 1)],
            vec![(0, 1), (1, 2), (2, 3), (0, 1)],
        ] {
            assert!(publisher.release(invalid).is_err());
            assert_eq!(publisher.usage(), (0, 3));
        }
        publisher.release(vec![(0, 1), (2, 3), (1, 2)]).unwrap();
        assert_eq!(publisher.usage(), (0, 0));
    }

    #[test]
    fn failed_publication_does_not_commit_an_asset_prefix() {
        let mut assets = Assets::default();
        let batch = || AssetBatch {
            first: 0,
            entries: vec![AssetInfo::Image {
                width: 1,
                height: 1,
            }],
            bytes: IpcSharedMemory::from_bytes(&[1, 2, 3, 255]),
        };
        let mut bad = batch();
        bad.entries.push(AssetInfo::Image {
            width: 1,
            height: 1,
        });
        assert!(assets.extend(bad).is_err());
        assets
            .extend(batch())
            .expect("the first index must still be available");
    }

    #[test]
    fn bad_asset_reference_clips_and_stale_acks_do_not_publish() {
        let mut publisher = Publisher::default();
        let mut assets = Assets::default();
        let mut inbox = FrameInbox::default();
        assert!(publisher.release(vec![(0, 1)]).is_err());
        let mut scene = Scene {
            commands: vec![Command::PopClip],
            ..Default::default()
        };
        let publication = publisher
            .publish(
                frame(1),
                scene.clone(),
                Scene::default(),
                &HashMap::new(),
                vec![],
            )
            .unwrap();
        assert!(inbox.receive(publication).is_err());
        assert!(publisher.release(vec![(0, 2)]).is_err());
        publisher.release(vec![(0, 1)]).unwrap();
        assert!(publisher.release(vec![(0, 1)]).is_err());
        scene.commands[0] = Command::DrawImage {
            rect: Rect {
                x: 0.,
                y: 0.,
                width: 3.,
                height: 3.,
            },
            image: 50,
        };
        assert!(
            publisher
                .publish(frame(2), scene, Scene::default(), &HashMap::new(), vec![])
                .is_err()
        );
        assert!(
            assets
                .extend(AssetBatch {
                    first: 0,
                    entries: vec![AssetInfo::Image {
                        width: 1,
                        height: 1
                    }],
                    bytes: IpcSharedMemory::from_bytes(&[0])
                })
                .is_err()
        );
    }
}
