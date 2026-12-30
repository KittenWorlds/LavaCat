//! HTML §§4.8.8, 4.8.9, 4.8.11.2. Collect original attributes. Resource
//! selection, type support and URL resolution belong to the embedder.
use super::{Document, Namespace, NodeId, NodeKind, attribute_value};

/// A direct source child of a media element, in document order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaSourceCandidate {
    /// Nonempty source URL, relative to the document.
    pub src: String,
    /// Optional type hint, including codecs.
    pub mime: Option<String>,
}

/// A connected HTML media element and its declarative source selection state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaResource {
    /// Element identity in this document's arena.
    pub node: NodeId,
    /// True for video. Audio has no visual replacement box.
    pub video: bool,
    /// Presence of this attribute takes precedence over all source children,
    /// even when the value is the empty string (HTML §4.8.11.5).
    pub src: Option<String>,
    /// Direct `source` children in tree order.
    pub sources: Vec<MediaSourceCandidate>,
    /// Nonempty video poster URL, also collected as an image.
    pub poster: Option<String>,
    /// Initial muted content attribute.
    pub muted: bool,
    /// Autoplay requested. The host must still enforce user activation.
    pub autoplay: bool,
    /// Restart on reaching the end.
    pub looped: bool,
}

/// Collect HTML video and audio elements, including elements with no source
/// yet. Skip their fallback subtrees (HTML §4.8.11 resource selection).
#[must_use]
pub fn collect_media_resources(doc: &Document) -> Vec<MediaResource> {
    let mut media = Vec::new();
    collect(doc, doc.root(), &mut media);
    media
}

fn collect(doc: &Document, parent: NodeId, out: &mut Vec<MediaResource>) {
    for node in doc.children(parent) {
        let Some(NodeKind::Element(data)) = doc.node(node) else {
            continue;
        };
        // 静态 SVG 内的 HTML 集成点不产生媒体描述符。
        if data.namespace == Namespace::Svg {
            continue;
        }
        if data.namespace != Namespace::Html || !matches!(data.name.as_str(), "video" | "audio") {
            collect(doc, node, out);
            continue;
        }
        let video = data.name == "video";
        let sources = doc
            .children(node)
            .filter_map(|child| {
                let NodeKind::Element(source) = doc.node(child)? else {
                    return None;
                };
                if source.namespace != Namespace::Html || source.name != "source" {
                    return None;
                }
                let src = attribute_value(source, "src")?.trim();
                if src.is_empty() {
                    return None;
                }
                Some(MediaSourceCandidate {
                    src: src.to_owned(),
                    mime: attribute_value(source, "type").map(str::to_owned),
                })
            })
            .collect();
        let attr = |name| attribute_value(data, name);
        out.push(MediaResource {
            node,
            video,
            src: attr("src").map(str::to_owned),
            sources,
            poster: attr("poster")
                .filter(|v| video && !v.trim().is_empty())
                .map(str::to_owned),
            muted: attr("muted").is_some(),
            autoplay: attr("autoplay").is_some(),
            looped: attr("loop").is_some(),
        });
    }
}
