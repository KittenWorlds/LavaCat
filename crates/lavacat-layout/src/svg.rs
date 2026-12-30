//! SVG 2 §8.12、CSS 2 §10.3.2、§10.6.2。外层 svg 使用单个替换盒。
//! viewBox 提供比例，不把它的用户单位尺寸当成固有像素尺寸。

use crate::Context;
use lavacat_css::{ComputedStyle, MAX_CSS_LENGTH, SizeValue};
use lavacat_dom::{Document, Namespace, NodeId, NodeKind};

pub(crate) fn is_root(doc: &Document, node: NodeId) -> bool {
    matches!(doc.node(node), Some(NodeKind::Element(e))
        if e.namespace == Namespace::Svg && e.name == "svg")
}

pub(crate) fn ratio(size: Option<&(f32, f32)>) -> Option<f32> {
    let &(width, height) = size?;
    if !width.is_finite() || !height.is_finite() || width <= 0. || height <= 0. {
        return None;
    }
    let aspect = width / height;
    (aspect.is_finite() && aspect > 0.).then_some(aspect)
}

fn length(size: SizeValue, basis: Option<f32>) -> Option<f32> {
    let value = match size {
        SizeValue::Length(px) => px,
        SizeValue::Percent(p) => p * basis?,
        _ => return None,
    };
    value.is_finite().then(|| value.clamp(0., MAX_CSS_LENGTH))
}

pub(crate) fn dimensions(
    style: &ComputedStyle,
    ratio: Option<f32>,
    available: Option<f32>,
) -> (f32, f32) {
    let width = length(style.width, available);
    let height = length(style.height, None);
    let (width, height) = match (width, height, ratio) {
        (Some(w), Some(h), _) => (w, h),
        (None, Some(h), Some(r)) => (h * r, h),
        (w, None, Some(r)) => {
            let w = w.or(available).unwrap_or(300.);
            (w, w / r)
        }
        (w, h, None) => (w.unwrap_or(300.), h.unwrap_or(150.)),
    };
    (width.min(MAX_CSS_LENGTH), height.min(MAX_CSS_LENGTH))
}

/// 每次 measure 使用本次可用宽度，绝不沿用上一次的计算结果。
pub(crate) fn measure_image(
    ctx: &Context<'_>,
    image: &mut crate::inline::AtomicImage,
    available: f32,
    min_content: bool,
) {
    if !is_root(ctx.document, image.node) {
        return;
    }
    let available =
        (!min_content && available.is_finite()).then(|| available.clamp(0., MAX_CSS_LENGTH));
    (image.width, image.height) = dimensions(
        &image.style,
        ratio(ctx.image_sizes.get(&image.node)),
        available,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MetricsCache, inline::AtomicImage};
    use lavacat_text::ParleyTextShaper;
    use std::collections::HashMap;

    #[test]
    fn finite_ratios_and_dimensions_respect_length_limits() {
        assert_eq!(ratio(None), None);
        for size in [
            (0., 1.),
            (1., -1.),
            (f32::NAN, 2.),
            (1., f32::INFINITY),
            (f32::MAX, f32::MIN_POSITIVE),
        ] {
            assert_eq!(ratio(Some(&size)), None);
        }
        let mut style = ComputedStyle::initial();
        assert_eq!(dimensions(&style, None, Some(400.)), (300., 150.));
        style.height = SizeValue::Length(40.);
        assert_eq!(dimensions(&style, Some(2.), None), (80., 40.));
        style.width = SizeValue::Length(0.);
        assert_eq!(dimensions(&style, Some(2.), None), (0., 40.));
        style.height = SizeValue::Auto;
        style.width = SizeValue::Length(f32::NAN);
        assert_eq!(dimensions(&style, Some(2.), None), (300., 150.));
        style.width = SizeValue::Percent(0.5);
        assert_eq!(
            dimensions(&style, Some(1e-8), Some(800.)),
            (400., MAX_CSS_LENGTH)
        );
    }

    #[test]
    fn each_measure_resolves_a_fresh_available_width_for_svg_only() {
        let document = lavacat_html::parse_document("<svg></svg><img>", Default::default());
        let node = document
            .descendants(document.root())
            .find(|&id| is_root(&document, id))
            .unwrap();
        let ctx = Context {
            document: &document,
            shaper: &ParleyTextShaper::new(),
            styles: &HashMap::new(),
            image_sizes: &HashMap::from([(node, (12., 3.))]),
            metrics: MetricsCache::default(),
        };
        let mut image = AtomicImage {
            node,
            width: 0.,
            height: 0.,
            style: ComputedStyle::initial(),
        };
        for (available, min, w) in [
            (500., false, 500.),
            (0., true, 300.),
            (f32::INFINITY, false, 300.),
            (0., false, 0.),
            (260., false, 260.),
        ] {
            measure_image(&ctx, &mut image, available, min);
            assert_eq!((image.width, image.height), (w, w / 4.));
        }
        image.node = document.next_sibling(node).unwrap();
        measure_image(&ctx, &mut image, 123., false);
        assert_eq!((image.width, image.height), (260., 65.));
    }
}
