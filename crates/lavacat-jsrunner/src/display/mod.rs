//! CSS 2.2 §9.9 painting order. A frame stores a flat, ordered command stream.
//! The compositor queries only intersecting commands and keeps all clip edges.
//! Large, immutable faces and bitmaps are published once per process.
#![cfg_attr(
    not(all(feature = "service", feature = "controller")),
    allow(dead_code)
)]
use crate::{
    RunnerError, error,
    protocol::{AssetBatch, AssetInfo},
};
use lavacat_paint::{Color, Command, GradientStop, Image, Rect, Scene, TextGlyph};
use lavacat_text::ResolvedFont;
use rkyv::{Archive, Serialize};
use std::sync::Arc;

#[cfg(feature = "service")]
mod publish;
#[cfg(feature = "service")]
pub(crate) use publish::Publisher;

const MAX_ASSET_BYTES: usize = 256 * 1024 * 1024;
const MAX_ASSETS: usize = 16384;

#[derive(Clone)]
enum Asset {
    Font(ResolvedFont),
    Image(Arc<Image>),
}

#[derive(Clone, Default)]
pub(crate) struct Assets {
    items: Arc<Vec<Asset>>,
    bytes: usize,
}

impl Assets {
    pub(crate) fn byte_len(&self) -> usize {
        self.bytes
    }

    pub fn extend(&mut self, batch: AssetBatch) -> Result<(), RunnerError> {
        if batch.first as usize != self.items.len()
            || self.items.len() + batch.entries.len() > MAX_ASSETS
            || self.bytes.saturating_add(batch.bytes.len()) > MAX_ASSET_BYTES
        {
            return Err(error("invalid resource batch"));
        }
        let mut cursor = &batch.bytes[..];
        let mut take = |n: usize| {
            let (item, tail) = cursor
                .split_at_checked(n)
                .ok_or_else(|| error("short resource batch"))?;
            cursor = tail;
            Ok::<_, RunnerError>(item)
        };
        let mut items = Vec::with_capacity(batch.entries.len());
        for entry in batch.entries {
            items.push(match entry {
                AssetInfo::Font { length, index, id } => {
                    let bytes = Arc::from(take(length as usize)?);
                    Asset::Font(
                        ResolvedFont::from_snapshot(bytes, index, id)
                            .ok_or_else(|| error("invalid font face"))?,
                    )
                }
                AssetInfo::Image { width, height } => {
                    if width == 0 || height == 0 || width.max(height) > 16384 {
                        return Err(error("invalid image geometry"));
                    }
                    let data = take(width as usize * height as usize * 4)?;
                    Asset::Image(Arc::new(Image::new(width, height, data.to_vec())))
                }
            })
        }
        if !cursor.is_empty() {
            return Err(error("trailing resource bytes"));
        }
        Arc::make_mut(&mut self.items).extend(items);
        self.bytes += batch.bytes.len();
        Ok(())
    }
    fn font(&self, index: u32) -> Option<&ResolvedFont> {
        match self.items.get(index as usize)? {
            Asset::Font(f) => Some(f),
            _ => None,
        }
    }
    fn image(&self, index: u32) -> Option<&Arc<Image>> {
        match self.items.get(index as usize)? {
            Asset::Image(i) => Some(i),
            _ => None,
        }
    }
}

type Rgba = [u8; 4];

#[derive(Archive, Serialize, Default)]
pub(crate) struct DisplayList {
    page: Vec<Entry>,
    canvas: Vec<Entry>,
    bars: Vec<Bar>,
}

#[derive(Archive, Serialize)]
struct Bar {
    node: u64,
    rect: [f32; 4],
    offset: f32,
    max: f32,
}

#[derive(Archive, Serialize)]
struct Entry {
    bounds: Option<[f32; 2]>,
    op: Op,
}

#[derive(Archive, Serialize)]
struct Glyph {
    id: u32,
    font: u32,
    x: f32,
    y: f32,
}

#[derive(Archive, Serialize)]
struct Stop {
    offset: f32,
    color: Rgba,
}

#[derive(Archive, Serialize)]
enum Op {
    Fill([f32; 4], Rgba),
    Stroke([f32; 4], Rgba, f32),
    Rounded([f32; 4], [f32; 4], Rgba),
    Edge([f32; 4], [f32; 4], Rgba, f32),
    Gradient {
        rect: [f32; 4],
        radii: [f32; 4],
        start: [f32; 2],
        end: [f32; 2],
        stops: Vec<Stop>,
    },
    Text {
        baseline: f32,
        size: f32,
        color: Rgba,
        glyphs: Vec<Glyph>,
        fonts: Vec<u32>,
    },
    Image([f32; 4], u32),
    Video([f32; 4], u64),
    Push([f32; 4]),
    Pop,
}

fn color([r, g, b, a]: Rgba) -> Color {
    Color { r, g, b, a }
}
fn rect([x, y, width, height]: [f32; 4]) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

impl ArchivedDisplayList {
    pub(crate) fn check(&self, assets: &Assets) -> Result<(), RunnerError> {
        if self.page.len() > 1_000_000 || self.canvas.len() > 64 || self.bars.len() > 100_000 {
            return Err(error("display list exceeds budget"));
        }
        for bar in self.bars.iter() {
            if bar.rect.iter().any(|x| !x.to_native().is_finite())
                || !bar.max.to_native().is_finite()
                || !(0.0..=bar.max.to_native()).contains(&bar.offset.to_native())
            {
                return Err(error("invalid scroll geometry"));
            }
        }
        for list in [&self.canvas, &self.page] {
            let mut depth = 0usize;
            for entry in list.iter() {
                if let Some([low, high]) = entry.bounds.as_ref()
                    && (!low.to_native().is_finite()
                        || !high.to_native().is_finite()
                        || low.to_native() > high.to_native())
                {
                    return Err(error("invalid tile bounds"));
                }
                use ArchivedOp::*;
                let geometry = match &entry.op {
                    Text {
                        baseline,
                        size,
                        glyphs,
                        fonts,
                        ..
                    } => {
                        if !baseline.to_native().is_finite()
                            || !size.to_native().is_finite()
                            || fonts
                                .iter()
                                .any(|index| assets.font(index.to_native()).is_none())
                            || glyphs.iter().any(|g| {
                                g.font.to_native() as usize >= fonts.len()
                                    || !g.x.to_native().is_finite()
                                    || !g.y.to_native().is_finite()
                            })
                        {
                            return Err(error("invalid text run"));
                        }
                        continue;
                    }
                    Push(bounds) => {
                        depth += 1;
                        if depth > 1024 || entry.bounds.is_some() {
                            return Err(error("invalid clip"));
                        }
                        bounds
                    }
                    Pop => {
                        if depth == 0 || entry.bounds.is_some() {
                            return Err(error("unmatched clip"));
                        }
                        depth -= 1;
                        continue;
                    }
                    Image(bounds, i) => {
                        if assets.image(i.to_native()).is_none() {
                            return Err(error("invalid image reference"));
                        }
                        bounds
                    }
                    Gradient {
                        rect,
                        radii,
                        start,
                        end,
                        stops,
                    } => {
                        if radii
                            .iter()
                            .chain(start)
                            .chain(end)
                            .any(|v| !v.to_native().is_finite())
                            || stops.iter().any(|s| !s.offset.to_native().is_finite())
                        {
                            return Err(error("invalid gradient"));
                        }
                        rect
                    }
                    Stroke(_, _, w) | Edge(_, _, _, w) if !w.to_native().is_finite() => {
                        return Err(error("invalid stroke"));
                    }
                    Rounded(_, r, _) | Edge(_, r, _, _)
                        if r.iter().any(|v| !v.to_native().is_finite()) =>
                    {
                        return Err(error("invalid radii"));
                    }
                    Fill(r, _) | Stroke(r, ..) | Rounded(r, ..) | Edge(r, ..) | Video(r, _) => r,
                };
                if geometry.iter().any(|x| !x.to_native().is_finite()) {
                    return Err(error("invalid display geometry"));
                }
            }
            if depth != 0 {
                return Err(error("unclosed clip"));
            }
        }
        Ok(())
    }

    pub fn bars(&self) -> impl Iterator<Item = (u64, Rect, f32, f32)> + '_ {
        self.bars.iter().map(|b| {
            (
                b.node.to_native(),
                rect(b.rect.map(|x| x.to_native())),
                b.offset.to_native(),
                b.max.to_native(),
            )
        })
    }

    pub fn canvas(&self, assets: &Assets) -> Scene {
        paint(
            &self.canvas,
            assets,
            f32::NEG_INFINITY,
            f32::INFINITY,
            |_| None,
        )
    }

    pub fn band(
        &self,
        assets: &Assets,
        top: f32,
        bottom: f32,
        video: impl Fn(u64) -> Option<Arc<Image>>,
    ) -> Scene {
        paint(&self.page, assets, top, bottom, video)
    }
}

// Translate archived commands directly to the raster backend's visible tile.
// No Fragment, DOM node, or intermediate layout tree is allocated here.
fn paint(
    entries: &[ArchivedEntry],
    assets: &Assets,
    top: f32,
    bottom: f32,
    video: impl Fn(u64) -> Option<Arc<Image>>,
) -> Scene {
    let mut out = Scene::default();
    for entry in entries {
        if let Some([min, max]) = entry.bounds.as_ref()
            && (max.to_native() < top - 1. || min.to_native() > bottom + 1.)
        {
            continue;
        }
        use ArchivedOp::*;
        out.commands.push(match &entry.op {
            Fill(r, c) => Command::FillRect {
                rect: rect(r.map(|x| x.to_native())),
                color: color(*c),
            },
            Stroke(r, c, w) => Command::StrokeRect {
                rect: rect(r.map(|x| x.to_native())),
                color: color(*c),
                width: w.to_native(),
            },
            Rounded(r, radii, c) => Command::FillRoundedRect {
                rect: rect(r.map(|x| x.to_native())),
                radii: radii.map(|x| x.to_native()),
                color: color(*c),
            },
            Edge(r, radii, c, w) => Command::StrokeRoundedRect {
                rect: rect(r.map(|x| x.to_native())),
                radii: radii.map(|x| x.to_native()),
                color: color(*c),
                width: w.to_native(),
            },
            Gradient {
                rect: r,
                radii,
                start,
                end,
                stops,
            } => Command::FillGradient {
                rect: rect(r.map(|x| x.to_native())),
                radii: radii.map(|x| x.to_native()),
                start: start.map(|x| x.to_native()),
                end: end.map(|x| x.to_native()),
                stops: stops
                    .iter()
                    .map(|s| GradientStop {
                        offset: s.offset.to_native(),
                        color: color(s.color),
                    })
                    .collect(),
            },
            Text {
                baseline,
                size,
                color: c,
                glyphs,
                fonts,
            } => Command::DrawText {
                baseline: baseline.to_native(),
                size: size.to_native(),
                color: color(*c),
                glyphs: glyphs
                    .iter()
                    .map(|g| TextGlyph {
                        id: g.id.to_native(),
                        x: g.x.to_native(),
                        y: g.y.to_native(),
                        font: g.font.to_native(),
                    })
                    .collect(),
                fonts: fonts
                    .iter()
                    .map(|i| assets.font(i.to_native()).expect("validated face").clone())
                    .collect(),
            },
            Image(r, index) => {
                out.images.push(
                    assets
                        .image(index.to_native())
                        .expect("validated image")
                        .clone(),
                );
                Command::DrawImage {
                    rect: rect(r.map(|x| x.to_native())),
                    image: out.images.len() - 1,
                }
            }
            Video(r, node) => {
                let Some(frame) = video(node.to_native()) else {
                    continue;
                };
                out.images.push(frame);
                Command::DrawImage {
                    rect: rect(r.map(|x| x.to_native())),
                    image: out.images.len() - 1,
                }
            }
            Push(r) => Command::PushClip {
                rect: rect(r.map(|x| x.to_native())),
            },
            Pop => Command::PopClip,
        });
    }
    out
}
