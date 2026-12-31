//! SVG 2 §5.1、§6 和 §13。只读的 HTML 内联 SVG，不把宿主 DOM 转写成 XML。

use super::{
    Affine, Builder, Color, FillRule, Image, MAX_ATTRIBUTES, MAX_DEPTH, MAX_DOCUMENT_BYTES,
    MAX_ELEMENTS, MAX_EQUALS, MAX_LAYER_PIXELS, MAX_NODES, MAX_PATH_BYTES, MAX_PIXELS,
    MAX_SEGMENTS, Size, StrokePaint, SvgError, Viewport, geometry, style,
};

/// SVG 2 §13 绘制时的使用值。颜色已含 fill-opacity 或 stroke-opacity，
/// 元素本身的 opacity 仍须在合成整组之后应用。
#[derive(Clone, Copy, Debug)]
pub struct InlinePaint {
    /// 填充颜色和内部判定规则。无填充时为 None。
    pub fill: Option<(Color, FillRule)>,
    /// 描边的颜色、宽度和几何样式。
    pub stroke: Option<StrokePaint>,
    /// 组或单个元素的不透明度，必须在 0 到 1 之间。
    pub opacity: f32,
}

/// SVG 2 §5.1 的只读节点视图。由宿主提供已解析的命名空间和 CSS 使用值。
/// 调用期间视图必须稳定，不得读取外部资源、执行脚本或触发 DOM 变更。
pub trait InlineNode: Copy {
    /// 只对 SVG 命名空间元素提供本地名，其余节点返回 None。
    fn name(&self) -> Option<&str>;
    /// 当前元素无命名空间的属性名和值。
    fn attributes(&self) -> impl Iterator<Item = (&str, &str)>;
    /// 按树序枚举直接子节点。
    fn children(self) -> impl Iterator<Item = Self>;
    /// display:none 或无计算样式时返回 None 并跳过子树。
    fn paint(&self) -> Option<InlinePaint>;
    /// SVG 2 §13.5.6。使用归一化对角线解析百分比。默认产生实线。
    ///
    /// # Errors
    /// 使用值无效或超限时返回 [`SvgError`]，整张图像回退。
    fn dashes(&self, _normalized_diagonal: f64) -> Result<super::Dashes, SvgError> {
        Ok(super::Dashes::default())
    }
}

/// 一次页面场景构建中的 SVG 2 静态绘制预算。各图像均使用独立坐标和图层栈。
/// 尝试次数、节点、字节、目标和图层像素在整批内累计，失败不退还已用额度。
#[derive(Default)]
pub struct InlineBatch {
    attempts: usize,
    pixels: u64,
    layer_pixels: u64,
    nodes: usize,
    bytes: usize,
}

impl InlineBatch {
    /// 按 SVG 2 §8.2 将最外层 SVG 映射到实际布局给定的视口。
    /// 只解释基本图形、路径和组。其他元素及其子树不产生绘制操作。
    ///
    /// # Errors
    /// 几何、变换或样式无效时返回 [`SvgError::Invalid`]，超限返回
    /// [`SvgError::Limit`]，渲染线程失败返回 [`SvgError::Render`]。不会交付半张图。
    pub fn rasterize(&mut self, root: impl InlineNode, size: Size) -> Result<Image, SvgError> {
        if self.attempts >= 64 {
            return Err(SvgError::Limit);
        }
        self.attempts += 1;
        let mut builder = Builder::new(size)?;
        let pixels = u64::from(size.width) * u64::from(size.height);
        if pixels > 4 * MAX_PIXELS - self.pixels {
            return Err(SvgError::Limit);
        }
        self.pixels += pixels;
        let mut tree = Tree {
            batch: self,
            size,
            diagonal: 0.0,
            nodes: 0,
            elements: 0,
            attributes: 0,
            bytes: 0,
        };
        // 合成组与半透明的零长线帽都占用图层。不成功的尝试同样收费。
        let available = (2 * MAX_LAYER_PIXELS - tree.batch.layer_pixels) / pixels;
        let initial = builder.layers_left.min(available as usize);
        builder.layers_left = initial;
        let result = tree.visit(&mut builder, root, Affine::IDENTITY, 1);
        tree.batch.layer_pixels += (initial - builder.layers_left) as u64 * pixels;
        result?;
        builder.scene.rasterize(size)
    }
}

struct Tree<'a> {
    batch: &'a mut InlineBatch,
    size: Size,
    diagonal: f64,
    nodes: u32,
    elements: usize,
    attributes: usize,
    bytes: usize,
}

impl Tree<'_> {
    fn charge_bytes(&mut self, len: usize) -> Result<(), SvgError> {
        if len > MAX_DOCUMENT_BYTES - self.bytes || len > 4 * MAX_DOCUMENT_BYTES - self.batch.bytes
        {
            return Err(SvgError::Limit);
        }
        self.bytes += len;
        self.batch.bytes += len;
        Ok(())
    }

    fn visit(
        &mut self,
        builder: &mut Builder,
        node: impl InlineNode,
        parent: Affine,
        depth: usize,
    ) -> Result<(), SvgError> {
        self.nodes += 1;
        self.batch.nodes += 1;
        if self.nodes > MAX_NODES || self.batch.nodes > 4 * MAX_NODES as usize {
            return Err(SvgError::Limit);
        }
        let Some(name) = node.name() else {
            return Ok(());
        };
        self.elements += 1;
        if depth > MAX_DEPTH || self.elements > MAX_ELEMENTS {
            return Err(SvgError::Limit);
        }
        let root = depth == 1;
        if root && name != "svg" {
            return Err(SvgError::Invalid);
        }
        let container = root || name == "g";
        if !container
            && !matches!(
                name,
                "rect" | "circle" | "ellipse" | "line" | "polyline" | "polygon" | "path"
            )
        {
            // defs, title, nested svg, foreignObject, script and links are inert.
            return Ok(());
        }
        let Some(paint) = node.paint() else {
            return Ok(());
        };
        self.charge_bytes(name.len())?;
        for (index, (key, value)) in node.attributes().enumerate() {
            self.attributes += 1;
            if index >= MAX_ATTRIBUTES || self.attributes > MAX_EQUALS {
                return Err(SvgError::Limit);
            }
            self.charge_bytes(key.len())?;
            self.charge_bytes(value.len())?;
        }
        let attr = |key: &str| {
            node.attributes()
                .find_map(|(name, value)| (name == key).then_some(value))
        };
        let parent = if root {
            let viewport =
                Viewport::inline(self.size, attr("viewBox"), attr("preserveAspectRatio"))?;
            self.diagonal = viewport.normalized_diagonal(self.size);
            viewport.transform(self.size)
        } else {
            parent
        };
        let transform = style::transform(attr("transform"), root, parent)?;
        if transform.determinant() == 0.0 {
            return Ok(());
        }
        let geometry = if container {
            None
        } else {
            let Some(shape) = geometry::shape(
                name,
                attr,
                MAX_SEGMENTS - builder.scene.segments,
                MAX_PATH_BYTES - builder.scene.bytes,
            )?
            else {
                return Ok(());
            };
            Some(shape)
        };
        let dashes =
            if geometry.is_some() && paint.stroke.is_some_and(|s| s.width > 0.0 && s.color.a > 0) {
                node.dashes(self.diagonal)?
            } else {
                super::Dashes::default()
            };
        builder.emit(geometry, transform, paint, &dashes, |builder| {
            for child in node.children() {
                self.visit(builder, child, transform, depth + 1)?;
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests;
