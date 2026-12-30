//! SVG 2 §6.6 presentation attributes and §13 painting properties.

use super::*;
use crate::test_support::{build_document, find_first_by_name};

#[test]
fn svg_static_properties_reach_the_normal_declaration_parser() {
    let block = parse_inline_style(
        "fill: currentColor; stroke: none; stroke-width: 1.5; fill-rule: evenodd; opacity: .4; fill-opacity: 20%; stroke-opacity: 90%",
    );
    assert_eq!(block.len(), 7);
    for (item, name) in block.iter().zip([
        "fill",
        "stroke",
        "stroke-width",
        "fill-rule",
        "opacity",
        "fill-opacity",
        "stroke-opacity",
    ]) {
        assert_eq!(item.property.as_str(), name);
    }
}

#[test]
fn svg_presentation_values_use_the_svg_namespace_only() {
    let doc = build_document("<body color='red'><svg color='blue'><circle/></svg>");
    let body = find_first_by_name(&doc, "body").unwrap();
    let svg = find_first_by_name(&doc, "svg").unwrap();
    let circle = find_first_by_name(&doc, "circle").unwrap();
    let styles = compute_document_styles(&doc, &[], None);
    assert_eq!(styles[&body].color, Rgba::opaque(0, 0, 0));
    assert_eq!(styles[&circle].color, Rgba::opaque(0, 0, 255));
    assert_eq!(
        cascade(&doc, svg, &[], None, None).color,
        styles[&circle].color
    );
}

fn style(html: &str, name: &str, css: &str) -> ComputedStyle {
    let doc = build_document(html);
    let element = find_first_by_name(&doc, name).unwrap();
    let sheet = Stylesheet::parse(css);
    compute_document_styles(&doc, &[&sheet], None)
        .remove(&element)
        .unwrap()
}

#[test]
fn svg_presentation_priority_is_between_ua_and_first_universal_rule() {
    let doc = build_document(
        "<svg><rect fill='blue' stroke='yellow' stroke-width='4' display='none'/></svg>",
    );
    let rect = find_first_by_name(&doc, "rect").unwrap();
    let ua = Stylesheet::parse("rect { fill: red; stroke: green !important }");
    let sheet = Stylesheet::parse("* { fill: lime; stroke: red !important }");
    let hints = cascade(&doc, rect, &[], Some(&ua), None);
    assert_eq!(hints.svg.fill, SvgPaint::Color(Rgba::opaque(0, 0, 255)));
    assert_eq!(hints.svg.stroke_width, 4.0);
    assert_eq!(hints.display, DisplayValue::None);
    let color = SvgPaint::Color(Rgba::opaque(0, 128, 0));
    assert_eq!(hints.svg.stroke, color);
    let author = cascade(&doc, rect, &[&sheet], Some(&ua), None);
    assert_eq!(author.svg.fill, SvgPaint::Color(Rgba::opaque(0, 255, 0)));
    assert_eq!(author.svg.stroke, color);
    let styles = compute_document_styles(&doc, &[&sheet], Some(&ua));
    assert_eq!(styles[&rect].svg, author.svg);
}

#[test]
fn svg_inline_and_namespace_selectors_follow_the_same_cascade() {
    let style = style(
        "<svg><circle id='dot' stroke='black' fill='red' style='stroke: blue; fill: yellow; stroke-width: 3px !important'/></svg>",
        "circle",
        "svg > *|circle {fill: none !important; stroke: red; stroke-width: 8 !important; opacity: 25%} #dot {stroke: green} svg|circle {stroke: black !important}",
    );
    assert_eq!(style.svg.fill, SvgPaint::None);
    assert_eq!(style.svg.stroke, SvgPaint::Color(Rgba::opaque(0, 0, 255)));
    assert_eq!(style.svg.stroke_width, 3.0);
    assert_eq!(style.opacity, 0.25);
}

#[test]
fn svg_paints_inherit_as_keywords_but_group_opacity_does_not() {
    let doc = build_document(
        "<div style='color: blue; fill: currentColor'><svg stroke='CURRENTCOLOR' stroke-opacity='50%' fill-rule='evenodd'><g color='red' opacity='.3' stroke-width='2.5' fill-opacity='.75'><path color='currentColor' fill='unset'/><circle color='lime' opacity='inherit'/><rect fill='initial' stroke='none' stroke-width='initial' fill-rule='nonzero' stroke-opacity='initial' fill-opacity='initial'/></g></svg></div>",
    );
    let styles = compute_document_styles(&doc, &[], None);
    let get = |name| &styles[&find_first_by_name(&doc, name).unwrap()];
    let path = get("path");
    assert_eq!(
        path.svg,
        SvgStyle {
            fill: SvgPaint::CurrentColor,
            stroke: SvgPaint::CurrentColor,
            stroke_width: 2.5,
            stroke_linecap: SvgLineCap::Butt,
            stroke_linejoin: SvgLineJoin::Miter,
            stroke_miterlimit: 4.0,
            fill_rule: SvgFillRule::EvenOdd,
            fill_opacity: 0.75,
            stroke_opacity: 0.5,
        }
    );
    assert_eq!(path.color, Rgba::opaque(255, 0, 0));
    assert_eq!(path.opacity, 1.0);
    assert_eq!(get("circle").svg, path.svg);
    assert_eq!(get("circle").color, Rgba::opaque(0, 255, 0));
    assert_eq!(get("circle").opacity, 0.3);
    assert_eq!(get("rect").svg, SvgStyle::default());
}

#[test]
fn svg_hints_cannot_introduce_declarations_important_or_references() {
    let item = style(
        "<svg><rect color='blue !important' fill='red; stroke: lime' stroke='url(#paint)' fill-rule='evenodd !important' opacity='0;' style='fill: url(external.svg#gradient) red; stroke: context-stroke' background-color='yellow'/></svg>",
        "rect",
        "",
    );
    assert_eq!(item.svg, SvgStyle::default());
    assert_eq!(item.color, Rgba::opaque(0, 0, 0));
    assert_eq!(item.opacity, 1.0);
    assert_eq!(item.background_color, Rgba::transparent());
    let html = style(
        "<div stroke='red' fill='none' opacity='0'></div>",
        "div",
        "",
    );
    assert_eq!(html.svg, SvgStyle::default());
    assert_eq!(html.opacity, 1.0);
}

#[test]
fn svg_recascade_observes_attribute_changes_and_exact_namespace_and_case() {
    let mut doc = build_document("<svg><path fill='red' stroke='red' style='opacity:.25'/></svg>");
    let path = find_first_by_name(&doc, "path").unwrap();
    let mut cache = InlineStyleCache::new();
    let mut again = |doc: &Document| {
        compute_document_styles_in_with_cache(doc, &[], None, None, &mut cache)
            .remove(&path)
            .unwrap()
    };
    assert_eq!(
        again(&doc).svg.fill,
        SvgPaint::Color(Rgba::opaque(255, 0, 0))
    );
    let Some(NodeKind::Element(node)) = doc.node_mut(path) else {
        unreachable!()
    };
    node.attributes[0].value = "none".into();
    node.attributes[1].namespace = Namespace::Other("urn:other".into());
    assert_eq!(again(&doc).svg.fill, SvgPaint::None);
    assert_eq!(again(&doc).svg.stroke, SvgPaint::None);
    let Some(NodeKind::Element(node)) = doc.node_mut(path) else {
        unreachable!()
    };
    node.attributes[0].name = "FILL".into();
    assert_eq!(again(&doc).svg, SvgStyle::default());
    assert_eq!(again(&doc).opacity, 0.25);
    assert!(presentation_attributes(&doc, doc.root()).is_empty());
}

#[test]
fn svg_numbers_are_finite_and_invalid_declarations_preserve_earlier_values() {
    let item = style(
        "<svg/>",
        "svg",
        "svg {stroke-width: 3pt; stroke-width: -1; stroke-width: -2px; stroke-width: 1e999; fill-opacity: -2; stroke-opacity: 150%; opacity: 0.5; opacity: 1e999; fill: #1234; stroke: rgb(0 255 0)}",
    );
    assert_eq!(item.svg.stroke_width, 4.0);
    assert_eq!(item.svg.stroke_opacity, 1.0);
    assert_eq!(item.svg.fill_opacity, 0.0);
    assert_eq!(item.opacity, 0.5);
    assert_eq!(
        item.svg.fill,
        SvgPaint::Color(Rgba {
            r: 17,
            g: 34,
            b: 51,
            a: 68
        })
    );
    assert_eq!(item.svg.stroke, SvgPaint::Color(Rgba::opaque(0, 255, 0)));
    assert_eq!(
        style("<svg stroke-width='0'/>", "svg", "").svg.stroke_width,
        0.0
    );
    assert_eq!(
        style("<svg stroke-width='1e30px'/>", "svg", "")
            .svg
            .stroke_width,
        MAX_CSS_LENGTH
    );
    for invalid in [
        "stroke-width: 5%",
        "stroke-width: 1em",
        "stroke-width: auto",
        "fill-rule: evenodd nonzero",
        "fill-rule: auto",
        "opacity: none",
        "color: currentcolor blue",
    ] {
        assert!(parse_inline_style(invalid).is_empty(), "{invalid}");
    }
}

#[test]
fn svg_root_geometry_is_a_presentation_hint() {
    use SizeValue::{Auto, Length, Percent};
    let computed = style("<svg width='15.5' height='25%'/>", "svg", "");
    assert_eq!(
        (computed.width, computed.height),
        (Length(15.5), Percent(0.25))
    );
    let overridden = style(
        "<svg width='12' height='0' style='height:1in'/>",
        "svg",
        "* { width:auto }",
    );
    assert_eq!((overridden.width, overridden.height), (Auto, Length(96.)));
    let zero = style("<svg width='0' height='5.5px'/>", "svg", "svg {height:42}");
    assert_eq!((zero.width, zero.height), (Length(0.), Length(5.5)));
    for invalid in ["-5", "-1px", "10 20", "1e99", "30!important", "10tail"] {
        let html = format!("<svg width='{invalid}'/>");
        assert_eq!(style(&html, "svg", "").width, Auto, "{invalid}");
    }
    assert_eq!(style("<body width='12'>", "body", "").width, Auto);
    assert_eq!(style("<svg><g width='25'/></svg>", "g", "").width, Auto);
}

#[test]
fn svg_stroke_geometry_properties_are_typed_declarations() {
    assert_eq!(
        parse_inline_style("stroke-linecap: round; stroke-linejoin: bevel; stroke-miterlimit: .5")
            .len(),
        3
    );
    assert!(
        parse_inline_style("stroke-linecap: flat; stroke-linejoin: square; stroke-miterlimit: -1")
            .is_empty()
    );
}

#[test]
fn svg_stroke_inheritance_priority_initial_and_keyword_case() {
    let html = "<body stroke-linecap='round'><svg stroke-linecap='square' stroke-linejoin='round' stroke-miterlimit='3.5'><g><path stroke-linecap='round'/></g></svg>";
    assert_eq!(style(html, "body", "").svg.stroke_linecap, SvgLineCap::Butt);
    let g = style(html, "g", "").svg;
    assert_eq!(g.stroke_linecap, SvgLineCap::Square);
    assert_eq!(g.stroke_linejoin, SvgLineJoin::Round);
    assert_eq!(g.stroke_miterlimit, 3.5);
    let inherit =
        "path { stroke-linecap:inherit; stroke-linejoin:unset; stroke-miterlimit:inherit }";
    assert_eq!(style(html, "path", inherit).svg, g);
    let reset =
        "path { stroke-linecap:initial; stroke-linejoin:initial; stroke-miterlimit:initial }";
    assert_eq!(style(html, "path", reset).svg, SvgStyle::default());
    let mixed = style(
        html,
        "path",
        "path { stroke-linecap:buTT; stroke-linejoin:MiTer-CLiP; stroke-miterlimit: 8e-1 }",
    )
    .svg;
    assert_eq!(mixed.stroke_linecap, SvgLineCap::Butt);
    assert_eq!(mixed.stroke_linejoin, SvgLineJoin::MiterClip);
    assert_eq!(mixed.stroke_miterlimit, 0.8);
    let invalid = "path { stroke-linecap:flat; stroke-linejoin:miter bevel; stroke-miterlimit: -1; stroke-miterlimit:3px; stroke-miterlimit:1e9999 }";
    let path = style(html, "path", invalid).svg;
    assert_eq!(path.stroke_linecap, SvgLineCap::Round);
    assert_eq!(path.stroke_linejoin, SvgLineJoin::Round);
    assert_eq!(path.stroke_miterlimit, 3.5);
}
