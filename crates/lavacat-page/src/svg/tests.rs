use super::*;

fn xml(body: &str) -> Vec<u8> {
    format!("<svg xmlns='http://www.w3.org/2000/svg' width='12' height='6' viewBox='0 0 2 1'>{body}</svg>").into_bytes()
}
fn icon() -> Vec<u8> {
    xml("<rect width='2' height='1' fill='red'/>")
}
fn setup(bytes: Vec<u8>) -> (SvgImages, NodeId) {
    let mut store = SvgImages::default();
    let doc = lavacat_html::parse_document(
        "<img src='a.svg'><img src='./a.svg'><video poster='a.svg'></video>",
        Default::default(),
    );
    store.offer("https://example.test/a.svg", bytes);
    store.bind(&doc, "https://example.test/");
    let ids = lavacat_html::collect_image_resources(&doc);
    assert_eq!(store.nodes.len(), 2);
    assert_eq!(store.nodes[&ids[0].node], store.nodes[&ids[1].node]);
    (store, ids[0].node)
}

#[test]
fn intrinsic_size_stays_distinct_from_cached_raster_sizes() {
    let (mut store, node) = setup(icon());
    let mut sizes = HashMap::new();
    store.add_sizes(&mut sizes);
    assert_eq!(sizes[&node], (12.0, 6.0));
    let first = store.image(node, 24.0, 12.0).unwrap();
    assert_eq!(first.pixel(5, 5), Some([255, 0, 0, 255]));
    assert!(Arc::ptr_eq(&first, &store.image(node, 23.8, 11.8).unwrap()));
    let second = store.image(node, 24.0, 24.0).unwrap();
    assert_eq!(second.pixel(5, 3), Some([0; 4]));
    assert_eq!(second.pixel(5, 9), Some([255, 0, 0, 255]));
    assert_eq!(store.cache.borrow().pixels, 24 * 36);
    let doc = lavacat_html::parse_document("<img src='other.svg'>", Default::default());
    store.bind(&doc, "https://example.test/");
    assert!(store.image(node, 24.0, 12.0).is_none());
}

#[test]
fn rejected_inputs_and_failed_renders_cannot_bypass_navigation_limits() {
    let mut store = SvgImages::default();
    for data in [vec![], vec![0xff], vec![b'<'; MAX_INPUT_BYTES + 1]] {
        store.offer("bad", data);
    }
    for _ in 0..MAX_DOCUMENTS {
        store.offer("broken", b"<not-svg/>".to_vec());
    }
    store.offer("good", icon());
    assert!(store.sources.is_empty());
    let (store, node) = setup(xml("<path d='Mbad'/>"));
    for _ in 0..2 {
        assert!(store.image(node, 24.0, 24.0).is_none());
    }
    assert_eq!(store.cache.borrow().pixels, 24 * 24);
    assert_eq!(store.cache.borrow().entries.len(), 1);
}

#[test]
fn target_limits_do_not_displace_existing_images() {
    let (store, node) = setup(icon());
    for v in [f32::INFINITY, f32::NAN, 0.0, -1.0, 4097.0] {
        assert!(store.image(node, v, 1.0).is_none());
    }
    assert!(store.image(node, 1025.0, 1024.0).is_none());
    let old = store.image(node, 10.0, 5.0).unwrap();
    {
        let mut cache = store.cache.borrow_mut();
        cache.pixels = MAX_PIXELS;
    }
    assert!(store.image(node, 12.0, 6.0).is_none());
    assert!(Arc::ptr_eq(&old, &store.image(node, 10.0, 5.0).unwrap()));
    let (store, node) = setup(icon());
    for width in 1..=MAX_TARGETS {
        assert!(store.image(node, width as f32, 1.0).is_some());
    }
    assert!(store.image(node, (MAX_TARGETS + 1) as f32, 1.0).is_none());
}

#[test]
fn byte_limits_apply_before_parsing_and_to_repeated_sizes() {
    let mut store = SvgImages {
        input_bytes: MAX_INPUT_BYTES - 1,
        ..Default::default()
    };
    store.offer("bad", icon());
    assert!(store.sources.is_empty());
    let (store, node) = setup(icon());
    store.cache.borrow_mut().parsed_bytes = MAX_REPARSED_BYTES - 1;
    assert!(store.image(node, 24.0, 24.0).is_none());
}

// SVG 2 §8.12 and CSS 2 §10.3.2. Exercise the real page and taffy pipeline.
fn svg_boxes(page: &crate::pipeline::Page, width: f32) -> Vec<(f32, f32)> {
    use lavacat_layout::Fragment;
    fn collect(fragment: &Fragment, doc: &Document, result: &mut Vec<(f32, f32)>) {
        if !fragment.anonymous
            && matches!(doc.node(fragment.node), Some(NodeKind::Element(e)) if e.name == "svg")
        {
            result.push((fragment.border_box.width, fragment.border_box.height));
        }
        for line in &fragment.lines {
            result.extend(line.images.iter().map(|img| (img.width, img.height)));
        }
        for child in &fragment.children {
            collect(child, doc, result);
        }
    }

    let root =
        crate::pipeline::layout_page(page, &lavacat_text::ParleyTextShaper::new(), width).unwrap();
    let mut boxes = Vec::new();
    collect(&root, &page.document.borrow(), &mut boxes);
    boxes
}

fn inline_boxes(html: &str, css: &str, width: f32) -> Vec<(f32, f32)> {
    svg_boxes(&crate::pipeline::load_page(html, css), width)
}

#[test]
fn inline_svg_is_one_replaced_box_using_computed_geometry() {
    let html = "<body><svg></svg><svg width='12.5' viewBox='0 0 5 4'><g><svg width='30' height='10'/></g></svg><svg height='20px' viewBox='0 0 4 1'/><svg width='40' height='10' style='height:25px'/><svg style='display:none' width='12'/>";
    let boxes = inline_boxes(html, "body{margin:0}", 800.0);
    assert_eq!(
        boxes,
        [(300.0, 150.0), (12.5, 10.0), (80.0, 20.0), (40.0, 25.0)]
    );
}

#[test]
fn inline_svg_only_ratio_or_percentage_tracks_definite_containing_width() {
    let html = "<div style='width:500px'><svg viewBox='0 0 10 8'/><svg viewBox='0 0 4 1' width='50%'/></div>";
    assert_eq!(inline_boxes(html, "", 900.0), [(500., 400.), (250., 62.5)]);
}

#[test]
fn inline_svg_handles_zero_size_invalid_viewbox_and_css_overrides() {
    let html = r#"<body><svg width="0" viewBox="0 0 2 1"/><svg width="20" viewBox="0 0 -2 1"/>
        <svg width="45" height="50" id="auto" viewBox="0 0 5 2"/>
        <svg id="hidden" width="10"><title>none</title><svg width="12"/></svg>
        <span><svg id="wrapped"><svg width="33"/></svg></span>"#;
    let css = "body{margin:0}#auto{width:auto}#hidden,#wrapped{display:contents}";
    assert_eq!(
        inline_boxes(html, css, 700.),
        [(0., 0.), (20., 150.), (125., 50.)]
    );
}

#[test]
fn inline_svg_reflows_the_same_document_in_a_resized_container() {
    let page = crate::pipeline::load_page(
        "<div><svg viewBox='0 0 3 2'/><svg class='block' viewBox='0 0 3 2'/><svg class='block' width='50%' viewBox='0 0 3 2'/><svg class='block' height='50%' viewBox='0 0 3 2'/></div>",
        "body{margin:0}div{width:75%;height:120px}.block{display:block}",
    );
    for width in [800., 400., 800.] {
        let boxes = svg_boxes(&page, width);
        assert_eq!(
            boxes,
            [
                (width * 0.75, width * 0.5),
                (width * 0.75, width * 0.5),
                (width * 0.375, width * 0.25),
                (90., 60.)
            ]
        );
    }
}

#[test]
fn inline_svg_uses_only_outer_view_boxes() {
    let doc = lavacat_html::parse_document(
        "<svg viewBox='0 0 4 3'><svg viewBox='0 0 3 1'/><foreignObject><div><svg viewBox='0 0 5 4'/></div></foreignObject></svg><svg viewBox='0 0 2 1'/>",
        Default::default(),
    );
    let mut sizes = HashMap::new();
    add_inline_ratios(&doc, &mut sizes);
    assert_eq!(sizes.len(), 2);
    assert!(sizes.values().any(|&s| s == (4., 3.)));
    assert!(sizes.values().any(|&s| s == (2., 1.)));
}

#[test]
fn inline_svg_auto_dimensions_are_bounded_in_both_formatting_contexts() {
    let html = "<svg viewBox='0 0 0.00001 10000'/><svg style='display:block' viewBox='0 0 0.00001 10000'/>";
    let boxes = inline_boxes(html, "body{margin:0}", 500.);
    assert_eq!(boxes.len(), 2);
    for (w, h) in boxes {
        assert!(
            w.is_finite() && h.is_finite() && h <= lavacat_css::MAX_CSS_LENGTH,
            "{w} x {h}"
        );
    }
}

#[test]
fn inline_svg_two_definite_axes_override_the_ratio_for_block_layout() {
    let html = "<svg width='200' height='10' viewBox='0 0 1 2'/><svg width='50%' height='20' viewBox='0 0 1 2'/>";
    assert_eq!(
        inline_boxes(html, "body{margin:0}svg{display:block}", 400.),
        [(200., 10.), (200., 20.)]
    );
}

fn render_inline(html: &str, css: &str) -> Vec<Arc<Image>> {
    use crate::pipeline::{build_scene, layout_page, load_page};
    let page = load_page(html, css);
    let root = layout_page(&page, &lavacat_text::ParleyTextShaper::new(), 600.).unwrap();
    build_scene(&page, &root).images
}

#[test]
fn inline_svg_paints_current_color_and_group_transform_from_the_dom() {
    let icons = render_inline(
        r#"<div style="color:red"><svg width="40" height="20" viewBox="0 0 10 10" fill="currentColor">
          <defs><rect width="10" height="10" fill="orange"/></defs>
          <g transform="translate(2 0)"><rect class="mark" width="4" height="10"/></g>
          <g style="display:none"><rect width="10" height="10" fill="red"/></g>
        </svg></div>"#,
        r#"@namespace v url("http://www.w3.org/2000/svg"); v|rect.mark {color:#1655bb}"#,
    );
    assert_eq!(icons.len(), 1);
    let icon = &icons[0];
    assert_eq!((icon.width, icon.height), (40, 20));
    assert_eq!(icon.pixel(12, 8), Some([0; 4]));
    assert_eq!(icon.pixel(16, 8), Some([22, 85, 187, 255]));
    assert_eq!(icon.pixel(24, 8), Some([0; 4]));
}

#[test]
fn inline_svg_paints_block_and_inline_shapes_with_group_opacity() {
    let icons = render_inline(
        r#"<svg style="display:block" width="24" height="12" viewBox="0 0 1 1" preserveAspectRatio="none">
             <g opacity=".5"><rect width="1" height="1" fill="blue"/><circle cx=".5" cy=".5" r=".4" fill="blue"/></g>
           </svg><svg width="10" height="10">
             <path fill="red" style="fill: lime; fill-rule: evenodd" d="M0 0H10V10H0Z M3 3H7V7H3Z"/>
           </svg>"#,
        "",
    );
    assert_eq!(icons.len(), 2);
    for x in [1, 12, 22] {
        let [r, g, b, a] = icons[0].pixel(x, 6).unwrap();
        assert_eq!([r, g, b], [0, 0, 255]);
        assert!((127..=128).contains(&a));
    }
    assert_eq!(icons[1].pixel(1, 5), Some([0, 255, 0, 255]));
    assert_eq!(icons[1].pixel(5, 5), Some([0; 4]));
}

#[test]
fn inline_svg_budget_failures_do_not_leak_partial_pixels_or_hide_siblings() {
    let too_deep = format!("{}{}", "<g>".repeat(32), "</g>".repeat(32));
    let too_many = "<rect/>".repeat(1024);
    let huge_path = format!("<path d='M1 1{}'/>", "A1 1 0 0 0 1 1".repeat(4097));
    let valid = "<svg width='4' height='4'><rect width='4' height='4' fill='blue'/></svg>";
    for invalid in [
        too_deep.as_str(),
        too_many.as_str(),
        huge_path.as_str(),
        "<g transform='scale(30000)'/>",
        "<path d='M1 1L30000 5'/>",
        "<path d='M1 1L2 2' stroke='black' stroke-width='32' transform='scale(40)'/>",
        "<rect width='-1'/>",
    ] {
        let html = format!(
            "<svg width='8' height='8'><rect width='8' height='8' fill='red'/>{invalid}</svg>{valid}"
        );
        let images = render_inline(&html, "");
        assert_eq!(images.len(), 1, "expected only the sibling image");
        assert_eq!(images[0].pixel(1, 1), Some([0, 0, 255, 255]));
    }
}

#[test]
fn inline_svg_active_and_non_rendering_subtrees_preserve_safe_siblings() {
    let icons = render_inline(
        r#"<svg width="30" height="10" fill="red" onload="invalid()">
        <g transform="scale(0)"><rect width="30" height="10"/></g>
        <title>graphic</title>
        <desc><img src="never.png"></desc>
        <foreignObject><svg><rect width="30" height="10"/></svg></foreignObject>
        <script>invalid()</script><use href="no.svg"/><image href="other.png"/>
        <unknown><rect width="30" height="10"/></unknown>
        <svg width="30" height="10"><rect width="30" height="10"/></svg>
        <path d=""/><line x1="0" y1="5" x2="30" y2="5" stroke="currentColor"
            color="blue" stroke-width="4" stroke-opacity=".5"/>
    </svg>"#,
        "",
    );
    assert_eq!(icons.len(), 1);
    assert_eq!(icons[0].pixel(12, 1), Some([0; 4]));
    assert_eq!(icons[0].pixel(12, 5), Some([0, 0, 255, 128]));
}

#[test]
fn inline_svg_zero_or_over_budget_targets_do_not_erase_a_later_icon() {
    let icons = render_inline(
        "<svg width='0' height='20'/><svg width='4097' height='20'/><svg width='2000' height='2000'/><svg width='12' height='8'><ellipse cx='6' cy='4' rx='6' ry='4' fill='red'/></svg>",
        "",
    );
    assert_eq!(icons.len(), 1);
    assert_eq!(icons[0].pixel(6, 4), Some([255, 0, 0, 255]));
}

#[test]
fn svg_stroke_geometry_css_overrides_the_default_cap_in_page_pixels() {
    let icons = render_inline(
        "<svg width='40' height='20' stroke='red' stroke-width='8'><path d='M10 10H30' stroke-linecap='butt'/></svg>",
        "svg { display:block } path { stroke-linecap:square }",
    );
    assert_eq!(icons[0].pixel(6, 6), Some([255, 0, 0, 255]));
    assert_eq!(icons[0].pixel(5, 6), Some([0; 4]));
}

#[test]
fn inherited_stroke_limit_rejects_only_the_oversize_inline_image() {
    let images = render_inline(
        "<svg width='40' height='20'><rect width='40' height='20' fill='red'/><path stroke='red' d='M0 0L5 5'/></svg>
         <svg width='40' height='20'><line x1='10' y1='10' x2='30' y2='10' stroke='blue'/></svg>",
        "svg { display:block; stroke-width:8; stroke-miterlimit:1024 } line { stroke-linecap:round; stroke-linejoin:round }",
    );
    assert_eq!(images.len(), 1);
    assert_eq!(images[0].pixel(7, 10), Some([0, 0, 255, 255]));
    assert_eq!(images[0].pixel(6, 6), Some([0; 4]));
}

#[test]
fn css_dash_percentages_resolve_against_the_view_box_diagonal() {
    let images = render_inline(
        "<svg width='80' height='80' viewBox='0 0 40 40' stroke='red' stroke-width='2' stroke-dasharray='10% 10%'><path d='M0 4H40'/><path id='second' d='M0 12H40'/></svg>",
        "svg { display:block } #second { stroke-dashoffset:4px }",
    );
    assert_eq!(images.len(), 1);
    let img = &images[0];
    for x in 0..80 {
        let on = x % 16 < 8;
        assert_eq!(
            img.pixel(x, 8),
            Some(if on { [255, 0, 0, 255] } else { [0; 4] }),
            "x={x}"
        );
        assert_eq!(
            img.pixel(x, 24),
            Some(if !on { [255, 0, 0, 255] } else { [0; 4] }),
            "x={x}"
        );
    }
}

#[test]
fn css_dash_offset_uses_the_normalized_diagonal_without_a_view_box() {
    let images = render_inline(
        "<svg width='56' height='8' stroke='blue' stroke-width='2'><path d='M0 4H56'/></svg>",
        "path { stroke-dasharray:10%; stroke-dashoffset:-10% }",
    );
    assert_eq!(images.len(), 1);
    for x in 0..56 {
        let expected = if x % 8 < 4 { [0; 4] } else { [0, 0, 255, 255] };
        assert_eq!(images[0].pixel(x, 4), Some(expected), "x={x}");
    }
}

#[test]
fn css_dash_budgets_fail_atomically_and_preserve_unaffected_siblings() {
    let many = "1 ".repeat(33);
    let repeated = "<path d='M0 4H120'/>".repeat(18);
    for (values, path) in [
        (many.as_str(), "<path d='M0 4H120'/>"),
        ("0.00001 0.00001", "<path d='M0 4H120'/>"),
        ("16385 1", "<path d='M0 4H120'/>"),
        ("1 1; stroke-dashoffset:-16385", "<path d='M0 4H120'/>"),
        ("0.5 0.5", repeated.as_str()),
    ] {
        let html = format!(
            "<svg width='120' height='10'><rect width='120' height='10' fill='red'/><g stroke='blue' style='stroke-dasharray:{values}'>{path}</g></svg><svg width='12' height='8'><rect width='12' height='8' fill='lime'/></svg>"
        );
        let icons = render_inline(&html, "svg {display:block}");
        assert_eq!(icons.len(), 1, "{values}");
        assert_eq!(icons[0].pixel(4, 4), Some([0, 255, 0, 255]));
    }
}

#[test]
fn css_dash_limits_ignore_inactive_strokes_and_unused_inherited_values() {
    let html = format!(
        "<svg width='16' height='8' stroke-dasharray='{}'><rect width='16' height='8' fill='red'/><g stroke='blue'><path stroke-width='0' d='M0 2H16'/><path stroke-opacity='0' d='M0 4H16'/><path d='M0 6H16' stroke-width='2' stroke-dasharray='0 0'/></g></svg>",
        "1 ".repeat(33)
    );
    let images = render_inline(&html, "");
    assert_eq!(images.len(), 1);
    assert_eq!(images[0].pixel(8, 2), Some([255, 0, 0, 255]));
    assert_eq!(images[0].pixel(9, 6), Some([0, 0, 255, 255]));
}
