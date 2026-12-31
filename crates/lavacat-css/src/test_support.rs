//! 测试辅助：用 lavacat-html 构造 arena 测试文档并定位元素。
//!
//! 仅在 `cfg(test)` 下编译；lavacat-html 是 dev-dependency，不进入公共 API。

use lavacat_dom::{Document, NodeId, NodeKind};
use lavacat_html::ParseOptions;

/// 级联测试按当前功能集选择 HTML 默认样式表，关闭该功能时仍比较两条匹配路径。
#[cfg(feature = "cascade")]
pub(crate) fn ua_sheet() -> Option<&'static crate::Stylesheet> {
    #[cfg(feature = "ua-stylesheet")]
    {
        Some(crate::html_ua_stylesheet())
    }
    #[cfg(not(feature = "ua-stylesheet"))]
    {
        None
    }
}

/// 解析完整 HTML 文档。
#[must_use]
pub fn build_document(html: &str) -> Document {
    lavacat_html::parse_document(html, ParseOptions::default())
}

/// 按树序找第一个局部名匹配的元素。
#[must_use]
pub fn find_first_by_name(document: &Document, name: &str) -> Option<NodeId> {
    fn walk(document: &Document, root: NodeId, name: &str) -> Option<NodeId> {
        if matches!(document.node(root), Some(NodeKind::Element(data)) if data.name == name) {
            return Some(root);
        }
        for child in document.children(root) {
            if let Some(found) = walk(document, child, name) {
                return Some(found);
            }
        }
        None
    }
    walk(document, document.root(), name)
}
