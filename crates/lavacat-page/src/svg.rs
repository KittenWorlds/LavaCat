//! HTML §4.8.4 图片在页面进程中的受限 SVG 分支。
//! 图像字节仅由浏览器代理交付。内联 SVG 从已解析的 HTML DOM 读取。缓存与预算随导航销毁，不进入共享帧。

mod inline;
pub(crate) use inline::image as inline_image;

use std::{cell::RefCell, collections::HashMap, sync::Arc};

use lavacat_dom::{Document, NodeId, NodeKind};
use lavacat_paint::{Image, Size, svg::SvgDocument};

// SVG 2 §8.12：viewBox 仅提供固有比例。具体宽高由布局按包含块求值。
pub(crate) fn add_inline_ratios(document: &Document, sizes: &mut HashMap<NodeId, (f32, f32)>) {
    use lavacat_dom::Namespace;
    // 只为外层替换盒提供比例。嵌套 SVG 和 HTML 集成点不另建布局项。
    let mut skip_below = u32::MAX;
    for node in document.descendants(document.root()) {
        if document.depth(node) > skip_below {
            continue;
        }
        skip_below = u32::MAX;
        let Some(NodeKind::Element(element)) = document.node(node) else {
            continue;
        };
        if element.namespace != Namespace::Svg {
            continue;
        }
        skip_below = document.depth(node);
        if element.name == "svg"
            && let Some(attr) = element
                .attributes
                .iter()
                .find(|a| a.namespace == Namespace::None && a.name == "viewBox")
            && let Ok(size) = lavacat_paint::svg::view_box_dimensions(&attr.value)
        {
            sizes.insert(node, size);
        }
    }
}

// 所有限额按文档计数。失败的解析和光栅化也消耗预算。
const MAX_DOCUMENTS: usize = 32;
const MAX_INPUT_BYTES: usize = 2 * 1024 * 1024;
const MAX_TARGETS: usize = 64;
const MAX_REPARSED_BYTES: usize = 4 * 1024 * 1024;
const MAX_PIXELS: u64 = 4 * 1024 * 1024;

struct Source {
    bytes: Vec<u8>,
    intrinsic: Size,
}

#[derive(Default)]
struct Cache {
    entries: HashMap<(usize, u32, u32), Option<Arc<Image>>>,
    pixels: u64,
    parsed_bytes: usize,
}

/// 一次页面导航内的 SVG 源数据、节点绑定和绘制结果。
/// 仅由独立页面进程的 [`crate::resources::fetch_runner_page_data`] 提供内容。
#[derive(Default)]
pub struct SvgImages {
    urls: HashMap<String, usize>,
    sources: Vec<Source>,
    nodes: HashMap<NodeId, usize>,
    cache: RefCell<Cache>,
    attempts: usize,
    input_bytes: usize,
}

impl SvgImages {
    pub(crate) fn offer(&mut self, url: &str, bytes: Vec<u8>) {
        if self.attempts >= MAX_DOCUMENTS || bytes.len() > MAX_INPUT_BYTES - self.input_bytes {
            return;
        }
        // IPC 和离线恢复只交付响应体。快速排除二进制数据，最终由 XML 根命名空间判定。
        let input = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
        if input.trim_ascii_start().first() != Some(&b'<') {
            return;
        }
        self.attempts += 1;
        self.input_bytes += bytes.len();
        if let Ok(intrinsic) = SvgDocument::parse(&bytes).map(|doc| doc.intrinsic_size()) {
            self.urls.insert(url.to_owned(), self.sources.len());
            self.sources.push(Source { bytes, intrinsic });
        }
    }

    /// DOM 更新后按当前 HTML img 的绝对 URL 重建绑定。缺失的地址不触发新请求。
    pub fn bind(&mut self, document: &Document, base: &str) {
        self.nodes.clear();
        if self.sources.is_empty() {
            return;
        }
        for item in lavacat_html::collect_image_resources(document) {
            if let Some(NodeKind::Element(element)) = document.node(item.node)
                && element.name == "img"
                && let Ok(url) = lavacat_network::resolve(base, &item.src)
                && let Some(&id) = self.urls.get(&url)
            {
                self.nodes.insert(item.node, id);
            }
        }
    }

    pub(crate) fn add_sizes(&self, sizes: &mut HashMap<NodeId, (f32, f32)>) {
        for (&node, &id) in &self.nodes {
            let size = self.sources[id].intrinsic;
            sizes.insert(node, (size.width as f32, size.height as f32));
        }
    }

    pub(crate) fn image(&self, node: NodeId, width: f32, height: f32) -> Option<Arc<Image>> {
        let &id = self.nodes.get(&node)?;
        if ![width, height].iter().all(|&v| v > 0.0 && v <= 4096.0) {
            return None;
        }
        let size = Size {
            width: width.ceil() as u32,
            height: height.ceil() as u32,
        };
        let key = (id, size.width, size.height);
        let mut cache = self.cache.borrow_mut();
        if let Some(image) = cache.entries.get(&key) {
            return image.clone();
        }
        let bytes = &self.sources[id].bytes;
        let pixels = u64::from(size.width) * u64::from(size.height);
        if cache.entries.len() >= MAX_TARGETS
            || pixels > 1024 * 1024
            || pixels > MAX_PIXELS - cache.pixels
            || bytes.len() > MAX_REPARSED_BYTES - cache.parsed_bytes
        {
            return None;
        }
        cache.pixels += pixels;
        cache.parsed_bytes += bytes.len();
        let image = SvgDocument::parse(bytes)
            .and_then(|doc| doc.rasterize(size))
            .ok()
            .map(Arc::new);
        cache.entries.insert(key, image.clone());
        image
    }
}

#[cfg(test)]
mod tests;
