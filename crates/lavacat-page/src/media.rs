//! HTML §4.8.8, §4.8.11. Keep source selection and geometry in the page.
//! Pictures are composed by the browser at the exported image slots.
use crate::pipeline::{Page, scene_and_pool};
use lavacat_dom::{Document, Namespace, NodeId, NodeKind};
use lavacat_layout::{Fragment, Rect as Highlight};
use lavacat_paint::{Color, Command, Image, Rect, Scene};
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, sync::Arc};

/// Resolved, ordered media candidates. The opaque node index belongs to the
/// current document generation only. No document reference leaves the page.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaElement {
    /// Element handle in the page.
    pub node: u64,
    /// Finite HTTP(S) candidates passing the container hint check.
    pub urls: Vec<String>,
    /// A source was specified, even if every candidate was invalid.
    pub specified: bool,
    /// Whether there is a visual replacement box.
    pub video: bool,
    /// Whether a fetched poster is available for the initial paused state.
    pub poster: bool,
    /// Initial muted content attribute.
    pub muted: bool,
    /// Request automatic playback subject to host policy.
    pub autoplay: bool,
    /// Seek to the beginning at the end of playback.
    pub looped: bool,
}

/// State to expose before dispatching a media element task in its own realm.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MediaTask {
    /// Element handle in the current page.
    pub node: u64,
    /// Data-only HTMLMediaElement state mirror.
    pub json: String,
    /// Event type, absent for state-only updates.
    pub event: Option<String>,
    /// Display dimensions corrected for sample aspect ratio.
    pub size: Option<[u32; 2]>,
    /// Display decoded pictures instead of the poster.
    pub show_frame: bool,
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) struct VideoLayout {
    pub width: u32,
    pub height: u32,
    show: bool,
}

fn supported(hint: &str) -> bool {
    let kind = hint
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    matches!(
        kind.as_str(),
        "" | "video/mp4"
            | "audio/mp4"
            | "video/quicktime"
            | "video/webm"
            | "audio/webm"
            | "audio/ogg"
            | "video/ogg"
            | "application/ogg"
            | "video/x-matroska"
            | "audio/x-matroska"
    )
}

fn resolve(base: &str, url: &str) -> Option<String> {
    let url = url.trim();
    if url.is_empty() || url.len() > 8192 {
        return None;
    }
    let url = lavacat_network::resolve(base, url).ok()?;
    (url.len() <= 8192 && (url.starts_with("http://") || url.starts_with("https://")))
        .then_some(url)
}

/// Resolve relative candidates against the final document URL. Preserve an
/// empty explicit src as failure. Only direct source children participate.
pub fn elements(page: &Page, base: &str) -> Vec<MediaElement> {
    lavacat_html::collect_media_resources(&page.document.borrow())
        .into_iter()
        .take(64)
        .map(|m| {
            let specified = m.src.is_some() || !m.sources.is_empty();
            let urls = if let Some(src) = m.src {
                resolve(base, &src).into_iter().collect()
            } else {
                m.sources
                    .into_iter()
                    .filter(|s| s.mime.as_deref().is_none_or(supported))
                    .filter_map(|s| resolve(base, &s.src))
                    .take(16)
                    .collect()
            };
            MediaElement {
                node: m.node.index() as u64,
                urls,
                specified,
                video: m.video,
                poster: m.poster.is_some() && page.images.contains_key(&m.node),
                muted: m.muted,
                autoplay: m.autoplay,
                looped: m.looped,
            }
        })
        .collect()
}

fn is_video(doc: &Document, node: NodeId) -> bool {
    matches!(doc.node(node),Some(NodeKind::Element(data)) if data.namespace==Namespace::Html && data.name=="video")
}

/// Update intrinsic dimensions. Returns true only for changes that require
/// another layout/display list. Ordinary timeupdate tasks have no layout cost.
pub fn update_layout(page: &mut Page, task: &MediaTask) -> bool {
    let node = NodeId::from_index(task.node as usize);
    if !is_video(&page.document.borrow(), node) {
        return false;
    }
    let Some([width, height]) = task.size else {
        return page.video.remove(&node).is_some();
    };
    if width == 0 || height == 0 || width.max(height) > 32768 {
        return false;
    }
    let next = VideoLayout {
        width,
        height,
        show: task.show_frame,
    };
    page.video.insert(node, next) != Some(next)
}

/// Return the normal display list and the image slots to substitute in the
/// renderer. Clips, z order and scrolling are shared with static images.
pub fn scene(
    page: &Page,
    root: &Fragment,
    highlights: &[Highlight],
) -> (Scene, HashMap<usize, u64>) {
    let (scene, pool) = scene_and_pool(page, root, 0., 0., highlights);
    let slots = pool
        .into_iter()
        .filter_map(|(node, index)| {
            page.video
                .get(&node)
                .filter(|layout| layout.show)
                .map(|_| (index, node.index() as u64))
        })
        .collect();
    (scene, slots)
}

fn contain(bounds: Rect, w: u32, h: u32) -> Rect {
    let scale = (bounds.width / w as f32).min(bounds.height / h as f32);
    let (width, height) = (w as f32 * scale, h as f32 * scale);
    Rect {
        x: bounds.x + (bounds.width - width) * 0.5,
        y: bounds.y + (bounds.height - height) * 0.5,
        width,
        height,
    }
}

pub(crate) fn draw_video(
    page: &Page,
    node: NodeId,
    rect: Rect,
    scene: &mut Scene,
    pool: &mut HashMap<NodeId, usize>,
) -> bool {
    if !is_video(&page.document.borrow(), node) {
        return false;
    }
    if rect.width <= 0. || rect.height <= 0. {
        return true;
    }
    scene.commands.push(Command::FillRect {
        rect,
        color: Color::opaque(0, 0, 0),
    });
    let (image, width, height) = if let Some(v) = page.video.get(&node).filter(|v| v.show) {
        // A single black pixel is a safe placeholder when a frame is late.
        (
            Arc::new(Image::new(1, 1, vec![0, 0, 0, 255])),
            v.width,
            v.height,
        )
    } else if let Some(poster) = page.images.get(&node) {
        (Arc::clone(poster), poster.width, poster.height)
    } else {
        return true;
    };
    if width == 0 || height == 0 {
        return true;
    }
    let index = scene.images.len();
    pool.insert(node, index);
    scene.images.push(image);
    scene.commands.push(Command::DrawImage {
        rect: contain(rect, width, height),
        image: index,
    });
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipeline::{layout_page, load_page};
    use lavacat_text::ParleyTextShaper;

    #[test]
    fn source_choice_respects_explicit_src_and_final_document_url() {
        let page = load_page(
            r#"<video muted autoplay loop>
            <source src=skip type=video/unsupported>
            <source src=file:///private>
            <source src=clip.webm type='Video/WebM; codecs="vp9"'>
            <source src=../other.mp4></video>
            <audio src=""><source src=skip></audio><video></video>"#,
            "",
        );
        let list = elements(&page, "https://example.org/final/home");
        assert_eq!(
            list[0].urls,
            [
                "https://example.org/final/clip.webm",
                "https://example.org/other.mp4"
            ]
        );
        assert!(list[0].muted && list[0].autoplay && list[0].looped);
        assert!(list[1].specified && list[1].urls.is_empty() && !list[1].video);
        assert!(!list[2].specified);
    }

    #[test]
    fn letterboxes_video_and_swaps_the_poster_in_place() {
        let mut page = load_page(
            r#"<video width=240 height=180 poster="x.png"></video>"#,
            "body{margin:0} video{display:block}",
        );
        let node = elements(&page, "https://example.org/")[0].node;
        let id = NodeId::from_index(node as usize);
        let poster = Arc::new(Image::new(1, 1, vec![255; 4]));
        page.images.insert(id, poster.clone());
        let mut task = MediaTask {
            node,
            size: Some([320, 180]),
            show_frame: false,
            json: String::new(),
            event: None,
        };
        assert!(update_layout(&mut page, &task));
        let root = layout_page(&page, &ParleyTextShaper::new(), 640.).unwrap();
        let (paint, slots) = scene(&page, &root, &[]);
        assert!(slots.is_empty() && Arc::ptr_eq(&paint.images[0], &poster));
        task.show_frame = true;
        assert!(update_layout(&mut page, &task));
        assert!(!update_layout(&mut page, &task));
        let (paint, slots) = scene(&page, &root, &[]);
        assert_eq!(slots.get(&0), Some(&node));
        let translated = paint.translated(0., -10.);
        assert!(translated.commands.iter().any(|c|matches!(c,Command::DrawImage{rect,image:0} if rect.width==240. && rect.height==135. && rect.y==12.5)));
        assert!(Arc::ptr_eq(&paint.images[0], &translated.images[0]));
        task.size = None;
        assert!(update_layout(&mut page, &task));
        assert!(!update_layout(&mut page, &task));
    }
}
