//! 只读的 SVG 2 secure static mode 图标子集。绘制前验证整棵树。

mod inline;
mod style;
pub use inline::{InlineBatch, InlineNode, InlinePaint};
mod viewport;

use roxmltree::{Document, Node, ParsingOptions};
use vello_cpu::kurbo::{Affine, Point};

use super::stroke::Dashes;
use super::{
    Color, Command, FillRule, Image, LineCap, LineJoin, MAX_COORD, MAX_PATH_BYTES, MAX_PIXELS,
    MAX_SEGMENTS, Size, StrokePaint, SvgError, SvgScene, checked_point, geometry, validate_size,
};
use style::Style;
use viewport::Viewport;

/// 返回内联 SVG 的 viewBox 宽高，用于 SVG 2 §8.12 的固有比例。
/// HTML 宿主只需传入单个属性的值，不建立第二棵 XML 树。
///
/// # Errors
/// 缺少四个有限坐标或非正尺寸时返回 [`SvgError::Invalid`]，超过预算时返回 [`SvgError::Limit`]。
pub fn view_box_dimensions(value: &str) -> Result<(f32, f32), SvgError> {
    if value.len() > MAX_DOCUMENT_BYTES {
        return Err(SvgError::Limit);
    }
    let [_, _, width, height] = viewport::view_box(value)?;
    Ok((width as f32, height as f32))
}

const SVG_NS: &str = "http://www.w3.org/2000/svg";
const MAX_DOCUMENT_BYTES: usize = 512 * 1024;
const MAX_EQUALS: usize = 4096;
const MAX_NODES: u32 = 4096;
const MAX_ELEMENTS: usize = 1024;
const MAX_DEPTH: usize = 32;
const MAX_ATTRIBUTES: usize = 64;
const MAX_LAYERS: usize = 64;
const MAX_LAYER_PIXELS: u64 = MAX_PIXELS * 8;

/// 从内存读取的 SVG 2 [静态图像](https://www.w3.org/TR/SVG2/conform.html#secure-static-mode)。
/// 仅支持基本图形、路径与组的表现属性。不会解析外部实体、请求资源或执行脚本。
pub struct SvgDocument<'a> {
    tree: Document<'a>,
    viewport: Viewport,
}

impl<'a> SvgDocument<'a> {
    /// 解析最多 512 KiB 的 UTF-8 SVG。拒绝 DTD、处理指令及主动内容。
    /// 路径与变换在给定目标视口后检查。
    ///
    /// # Errors
    /// 非法或不支持的文档返回 [`SvgError::Invalid`]。超过结构或尺寸预算返回 [`SvgError::Limit`]。
    pub fn parse(bytes: &'a [u8]) -> Result<Self, SvgError> {
        if bytes.len() > MAX_DOCUMENT_BYTES {
            return Err(SvgError::Limit);
        }
        let text = std::str::from_utf8(bytes).map_err(|_| SvgError::Invalid)?;
        // roxmltree 的 allow_dtd=false 仍可忽略空 DTD。这里对注释也保守拒绝。
        if text.contains("<!DOCTYPE") {
            return Err(SvgError::Invalid);
        }
        // 建树时需要比较属性和命名空间。等号数给出两者数量的保守上界。
        if text.bytes().filter(|&b| b == b'=').count() > MAX_EQUALS {
            return Err(SvgError::Limit);
        }
        let tree = Document::parse_with_options(
            text,
            ParsingOptions {
                allow_dtd: false,
                nodes_limit: MAX_NODES,
                entity_resolver: None,
            },
        )
        .map_err(|e| match e {
            roxmltree::Error::NodesLimitReached | roxmltree::Error::AttributesLimitReached => {
                SvgError::Limit
            }
            _ => SvgError::Invalid,
        })?;
        validate_tree(&tree)?;
        let viewport = Viewport::parse(tree.root_element())?;
        Ok(Self { tree, viewport })
    }

    /// SVG 2 §8.12 与 CSS Images §4.3.1 所得图像尺寸，按整像素向上取整。
    #[must_use]
    pub fn intrinsic_size(&self) -> Size {
        self.viewport.intrinsic
    }

    /// 在给定视口中解析 SVG 2 §8 的坐标变换并绘制非预乘 RGBA8 图像。
    ///
    /// # Errors
    /// 图形无效、超过总预算或光栅化失败时返回错误，不返回部分结果。
    pub fn rasterize(&self, size: Size) -> Result<Image, SvgError> {
        let mut builder = Builder::new(size)?;
        builder.visit(
            self.tree.root_element(),
            Style::default(),
            self.viewport.transform(size),
        )?;
        builder.scene.rasterize(size)
    }
}

fn validate_tree(tree: &Document<'_>) -> Result<(), SvgError> {
    let root = tree.root_element();
    if !root.has_tag_name((SVG_NS, "svg")) {
        return Err(SvgError::Invalid);
    }
    let mut elements = 0;
    for node in tree.descendants() {
        if node.is_pi() {
            return Err(SvgError::Invalid);
        }
        if !node.is_element() {
            continue;
        }
        elements += 1;
        if elements > MAX_ELEMENTS
            || node.attributes().len() > MAX_ATTRIBUTES
            || node.ancestors().take(MAX_DEPTH + 2).count() > MAX_DEPTH + 1
        {
            return Err(SvgError::Limit);
        }
        let tag = node.tag_name();
        if tag.namespace() != Some(SVG_NS)
            || (node != root && tag.name() == "svg")
            || matches!(
                tag.name(),
                "script"
                    | "style"
                    | "animate"
                    | "animateMotion"
                    | "animateColor"
                    | "animateTransform"
                    | "set"
                    | "discard"
                    | "image"
                    | "feImage"
                    | "use"
                    | "foreignObject"
                    | "a"
                    | "audio"
                    | "video"
                    | "iframe"
            )
        {
            return Err(SvgError::Invalid);
        }
        for attr in node.attributes() {
            let name = attr.name();
            if matches!(name, "href" | "src" | "base" | "style")
                || name.get(..2).is_some_and(|s| s.eq_ignore_ascii_case("on"))
                || attr
                    .value()
                    .as_bytes()
                    .windows(4)
                    .any(|s| s.eq_ignore_ascii_case(b"url("))
            {
                return Err(SvgError::Invalid);
            }
        }
    }
    Ok(())
}

struct Builder {
    scene: SvgScene,
    layers_left: usize,
}

impl Builder {
    fn new(size: Size) -> Result<Self, SvgError> {
        validate_size(size)?;
        let pixels = u64::from(size.width) * u64::from(size.height);
        Ok(Self {
            scene: SvgScene::default(),
            layers_left: MAX_LAYERS.min((MAX_LAYER_PIXELS / pixels) as usize),
        })
    }

    fn visit(
        &mut self,
        node: Node<'_, '_>,
        inherited: Style,
        parent: Affine,
    ) -> Result<(), SvgError> {
        let name = node.tag_name().name();
        let transform = style::transform(node.attribute("transform"), name == "svg", parent)?;
        if transform.determinant() == 0.0 {
            return Ok(());
        }
        let container = matches!(name, "svg" | "g");
        let geometry = if container {
            None
        } else {
            let Some(shape) = geometry::shape(
                name,
                |key| node.attribute(key),
                MAX_SEGMENTS - self.scene.segments,
                MAX_PATH_BYTES - self.scene.bytes,
            )?
            else {
                return Ok(());
            };
            Some(shape)
        };
        let style = inherited.inherit(node)?;
        let paint = InlinePaint {
            opacity: style::opacity(node.attribute("opacity"), 1.0)?,
            fill: style.fill(),
            stroke: style.stroke(),
        };
        self.emit(geometry, transform, paint, &style.dashes, |builder| {
            for child in node.children().filter(Node::is_element) {
                builder.visit(child, style, transform)?;
            }
            Ok(())
        })
    }

    // Shared for XML presentation attributes and computed HTML/SVG styles.
    fn emit(
        &mut self,
        geometry: Option<geometry::Geometry>,
        transform: Affine,
        paint: InlinePaint,
        dashes: &Dashes,
        children: impl FnOnce(&mut Self) -> Result<(), SvgError>,
    ) -> Result<(), SvgError> {
        let opacity = paint.opacity;
        if !(0.0..=1.0).contains(&opacity) {
            return Err(SvgError::Invalid);
        }
        if opacity < 1.0 {
            self.layers_left = self.layers_left.checked_sub(1).ok_or(SvgError::Limit)?;
            self.scene.commands.push(Command::PushOpacity(opacity));
        }
        if let Some(mut shape) = geometry {
            let bounds = shape.path.control_box();
            for rect in [bounds, transform.transform_rect_bbox(bounds)] {
                checked_point(Point::new(rect.x0, rect.y0))?;
                checked_point(Point::new(rect.x1, rect.y1))?;
            }
            let mut caps = None;
            let mut dashed = None;
            if let Some(ink) = paint.stroke {
                let [a, b, c, d, _, _] = transform.as_coeffs();
                let scale = (a.abs() + c.abs()).max(b.abs() + d.abs());
                ink.check(scale)?;
                ink.check(1.0)?;
                let remaining = (MAX_SEGMENTS - self.scene.segments)
                    .checked_sub(shape.cost)
                    .ok_or(SvgError::Limit)?;
                let mut left = remaining;
                if ink.width > 0.0 && ink.color.a > 0 {
                    dashed = dashes.expand(&shape.path, transform, &mut left)?;
                    shape.cost += remaining - left;
                }
                caps = ink.zero_caps(dashed.as_ref().unwrap_or(&shape.path), transform, left)?;
                if caps.is_some() && ink.color.a < 255 {
                    self.layers_left = self.layers_left.checked_sub(1).ok_or(SvgError::Limit)?;
                }
            }
            self.scene.commands.push(Command::Transform(transform));
            self.scene
                .push_geometry(shape, paint.fill, paint.stroke, dashed, caps)?;
        } else {
            children(self)?;
        }
        if opacity < 1.0 {
            self.scene.commands.push(Command::PopOpacity);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
