//! SVG 2 static-mode bridge and independent per-target / per-batch budgets.

use super::*;

const SIZE: Size = Size {
    width: 8,
    height: 8,
};
const PAINT: InlinePaint = InlinePaint {
    fill: Some((
        Color {
            r: 32,
            g: 67,
            b: 99,
            a: 255,
        },
        FillRule::EvenOdd,
    )),
    stroke: None,
    opacity: 1.0,
};

#[derive(Clone, Copy)]
struct Node<'a> {
    name: Option<&'a str>,
    attributes: &'a [(&'a str, &'a str)],
    children: &'a [Node<'a>],
    paint: Option<InlinePaint>,
}

const ROOT: Node<'static> = Node {
    name: Some("svg"),
    attributes: &[],
    children: &[],
    paint: Some(PAINT),
};

impl InlineNode for Node<'_> {
    fn name(&self) -> Option<&str> {
        self.name
    }
    fn attributes(&self) -> impl Iterator<Item = (&str, &str)> {
        self.attributes.iter().copied()
    }
    fn children(self) -> impl Iterator<Item = Self> {
        self.children.iter().copied()
    }
    fn paint(&self) -> Option<InlinePaint> {
        self.paint
    }
}

#[test]
fn bounded_adapter_uses_only_painted_shapes_and_checks_the_whole_target() {
    let shape = Node {
        name: Some("rect"),
        attributes: &[("width", "8"), ("height", "8")],
        ..ROOT
    };
    let children = [
        Node { name: None, ..ROOT },
        Node {
            name: Some("defs"),
            children: &[shape],
            ..ROOT
        },
        Node {
            paint: None,
            ..shape
        },
        Node {
            name: Some("path"),
            ..ROOT
        },
        Node {
            name: Some("g"),
            attributes: &[("transform", "scale(0)")],
            ..ROOT
        },
        Node {
            name: Some("g"),
            attributes: &[("transform", "translate(4 0)")],
            children: &[shape],
            ..ROOT
        },
    ];
    let mut batch = InlineBatch::default();
    let image = batch
        .rasterize(
            Node {
                children: &children,
                ..ROOT
            },
            SIZE,
        )
        .unwrap();
    assert_eq!(image.pixel(1, 2), Some([0; 4]));
    assert_eq!(image.pixel(6, 2), Some([32, 67, 99, 255]));
    assert_eq!(batch.rasterize(shape, SIZE).err(), Some(SvgError::Invalid));
    let bad = Node {
        paint: Some(InlinePaint {
            opacity: f32::NAN,
            ..PAINT
        }),
        ..shape
    };
    assert_eq!(
        batch
            .rasterize(
                Node {
                    children: &[shape, bad],
                    ..ROOT
                },
                SIZE
            )
            .err(),
        Some(SvgError::Invalid)
    );
    assert_eq!(batch.attempts, 3);
    assert_eq!(batch.pixels, 3 * 64);
}

#[test]
fn input_limits_apply_before_transform_and_path_parsing() {
    let attrs = [("a", "b"); MAX_ATTRIBUTES + 1];
    let text = " ".repeat(MAX_DOCUMENT_BYTES);
    let attrs_with_text = [("transform", text.as_str())];
    let children = vec![Node { name: None, ..ROOT }; MAX_NODES as usize];
    let elements = vec![
        Node {
            name: Some("g"),
            ..ROOT
        };
        MAX_ELEMENTS
    ];
    for target in [
        Node {
            attributes: &attrs,
            ..ROOT
        },
        Node {
            attributes: &attrs_with_text,
            ..ROOT
        },
        Node {
            children: &children,
            ..ROOT
        },
        Node {
            children: &elements,
            ..ROOT
        },
    ] {
        assert_eq!(
            InlineBatch::default().rasterize(target, SIZE).err(),
            Some(SvgError::Limit)
        );
    }
}

#[test]
fn failed_targets_are_charged_and_batches_do_not_share_quotas() {
    let half = Node {
        paint: Some(InlinePaint {
            opacity: 0.5,
            ..PAINT
        }),
        ..ROOT
    };
    for mut batch in [
        InlineBatch {
            attempts: 64,
            ..Default::default()
        },
        InlineBatch {
            pixels: 4 * MAX_PIXELS - 63,
            ..Default::default()
        },
        InlineBatch {
            layer_pixels: 2 * MAX_LAYER_PIXELS - 63,
            ..Default::default()
        },
        InlineBatch {
            nodes: 4 * MAX_NODES as usize,
            ..Default::default()
        },
        InlineBatch {
            bytes: 4 * MAX_DOCUMENT_BYTES - 2,
            ..Default::default()
        },
    ] {
        assert_eq!(batch.rasterize(half, SIZE).err(), Some(SvgError::Limit));
    }
    let mut batch = InlineBatch::default();
    batch.rasterize(half, SIZE).unwrap();
    assert_eq!(batch.layer_pixels, 64);
    assert_eq!(batch.bytes, 3);
    for _ in 1..64 {
        assert_eq!(
            batch
                .rasterize(
                    ROOT,
                    Size {
                        width: 0,
                        height: 1
                    }
                )
                .err(),
            Some(SvgError::Limit)
        );
    }
    assert_eq!(batch.rasterize(half, SIZE).err(), Some(SvgError::Limit));
}
