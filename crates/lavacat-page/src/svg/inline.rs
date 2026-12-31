//! SVG 2 §5、§6、§13。只借用已解析的 DOM 与 CSS 计算值，不构造 XML。

use std::{collections::HashMap, sync::Arc};

use lavacat_css::{
    ComputedStyle, DisplayValue, SvgDashArray, SvgDashLength, SvgFillRule, SvgLineCap, SvgLineJoin,
    SvgPaint,
};
use lavacat_dom::{Document, ElementData, Namespace, NodeId, NodeKind};
use lavacat_paint::{
    Color, Image, Size,
    svg::{
        FillRule, InlineBatch, InlineNode, InlinePaint, LineCap, LineJoin, StrokeDashes,
        StrokePaint, SvgError,
    },
};

use crate::pipeline::{Page, to_color};

#[derive(Clone, Copy)]
struct Element<'a> {
    document: &'a Document,
    styles: &'a HashMap<NodeId, ComputedStyle>,
    id: NodeId,
}

impl Element<'_> {
    fn data(&self) -> Option<&ElementData> {
        match self.document.node(self.id) {
            Some(NodeKind::Element(e)) if e.namespace == Namespace::Svg => Some(e),
            _ => None,
        }
    }
}

impl InlineNode for Element<'_> {
    fn name(&self) -> Option<&str> {
        self.data().map(|e| e.name.as_str())
    }

    fn attributes(&self) -> impl Iterator<Item = (&str, &str)> {
        self.data()
            .into_iter()
            .flat_map(|e| &e.attributes)
            .filter(|attr| attr.namespace == Namespace::None)
            .map(|attr| (attr.name.as_str(), attr.value.as_str()))
    }

    fn children(self) -> impl Iterator<Item = Self> {
        self.document
            .children(self.id)
            .map(move |id| Self { id, ..self })
    }

    fn dashes(&self, diagonal: f64) -> Result<StrokeDashes, SvgError> {
        let svg = &self.styles.get(&self.id).ok_or(SvgError::Invalid)?.svg;
        let values = match &svg.stroke_dasharray {
            SvgDashArray::None => return Ok(StrokeDashes::default()),
            SvgDashArray::OverLimit => return Err(SvgError::Limit),
            SvgDashArray::Values(values) => values,
        };
        let resolve = |length| match length {
            SvgDashLength::Px(n) => Ok(f64::from(n)),
            SvgDashLength::Percent(fraction) => Ok(f64::from(fraction) * diagonal),
            _ => Err(SvgError::Invalid),
        };
        let mut lengths = [0.0; 32];
        let output = lengths.get_mut(..values.len()).ok_or(SvgError::Limit)?;
        for (slot, &length) in output.iter_mut().zip(values.iter()) {
            *slot = resolve(length)?;
        }
        StrokeDashes::from_lengths(output.iter().copied(), resolve(svg.stroke_dashoffset)?)
    }

    fn paint(&self) -> Option<InlinePaint> {
        let style = self.styles.get(&self.id)?;
        if style.display == DisplayValue::None {
            return None;
        }
        // CSS Color §6.4. 继承的 currentColor 在图形自身的 color 上求值。
        let resolve = |ink, opacity: f32| -> Option<Color> {
            let mut color = to_color(match ink {
                SvgPaint::None => return None,
                SvgPaint::Color(value) => value,
                SvgPaint::CurrentColor => style.color,
            });
            color.a = (f32::from(color.a) * opacity).round() as u8;
            Some(color)
        };
        let svg = &style.svg;
        let rule = match svg.fill_rule {
            SvgFillRule::EvenOdd => FillRule::EvenOdd,
            SvgFillRule::NonZero => FillRule::NonZero,
        };
        Some(InlinePaint {
            fill: resolve(svg.fill, svg.fill_opacity).map(|color| (color, rule)),
            stroke: resolve(svg.stroke, svg.stroke_opacity).map(|color| StrokePaint {
                color,
                width: svg.stroke_width,
                cap: match svg.stroke_linecap {
                    SvgLineCap::Butt => LineCap::Butt,
                    SvgLineCap::Round => LineCap::Round,
                    SvgLineCap::Square => LineCap::Square,
                },
                // SVG 2 §13.5.5。保留计算值，在后端边界近似两种候选连接方式。
                join: match svg.stroke_linejoin {
                    SvgLineJoin::Miter | SvgLineJoin::MiterClip => LineJoin::Miter,
                    SvgLineJoin::Round | SvgLineJoin::Arcs => LineJoin::Round,
                    SvgLineJoin::Bevel => LineJoin::Bevel,
                },
                miter_limit: svg.stroke_miterlimit,
            }),
            opacity: style.opacity,
        })
    }
}

pub(crate) fn image(
    page: &Page,
    id: NodeId,
    width: f32,
    height: f32,
    batch: &mut InlineBatch,
) -> Option<Arc<Image>> {
    let root = Element {
        document: &page.document.borrow(),
        styles: &page.styles,
        id,
    };
    if root.name() != Some("svg") || ![width, height].iter().all(|v| v.is_finite() && *v > 0.) {
        return None;
    }
    let size = Size {
        width: width.ceil() as u32,
        height: height.ceil() as u32,
    };
    batch.rasterize(root, size).ok().map(Arc::new)
}
