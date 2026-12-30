//! CSS Namespaces 3 §2–3. Namespace bindings belong only to the stylesheet.

use super::*;
use crate::matches_selector;
use crate::test_support::{build_document, find_first_by_name};

const SVG: &str = "http://www.w3.org/2000/svg";

fn circles(doc: &Document) -> [NodeId; 2] {
    let mut nodes = doc
        .descendants(doc.root())
        .filter(|id| matches!(doc.node(*id), Some(NodeKind::Element(e)) if e.name == "circle"));
    let result = [nodes.next().unwrap(), nodes.next().unwrap()];
    assert!(nodes.next().is_none());
    result
}

#[test]
fn declared_prefix_distinguishes_svg_and_html_without_leaking_to_queries() {
    let doc = build_document("<svg><circle/></svg><circle></circle>");
    let [svg, html] = circles(&doc);
    let sheet = Stylesheet::parse(&format!(
        "@namespace s url({SVG}); s|circle {{ fill: lime }} S|circle {{ fill: red }}"
    ));
    assert_eq!(sheet.rules().len(), 1);
    assert_eq!(sheet.rules()[0].selector_text(), "s|circle");
    let styles = compute_document_styles(&doc, &[&sheet], None);
    assert_eq!(
        styles[&svg].svg.fill,
        SvgPaint::Color(Rgba::opaque(0, 255, 0))
    );
    assert_eq!(styles[&html].svg, SvgStyle::default());
    assert!(
        Stylesheet::parse("s|circle { fill: red }")
            .rules()
            .is_empty()
    );
    assert!(matches_selector("s|circle", &doc, svg).is_err());
}

#[test]
fn default_namespace_limits_types_and_implied_universal_but_not_attributes() {
    let doc = build_document("<svg><circle class='dot'/></svg><circle class='dot'></circle>");
    let [svg, html] = circles(&doc);
    let sheet = Stylesheet::parse(&format!(
        "@namespace '{SVG}'; .dot {{fill: lime}} circle[class] {{stroke: red}} *|circle {{stroke-width:3}}"
    ));
    let styles = compute_document_styles(&doc, &[&sheet], None);
    assert_eq!(
        styles[&svg].svg.fill,
        SvgPaint::Color(Rgba::opaque(0, 255, 0))
    );
    assert_eq!(
        styles[&svg].svg.stroke,
        SvgPaint::Color(Rgba::opaque(255, 0, 0))
    );
    assert_eq!(styles[&html].svg.fill, SvgStyle::default().fill);
    assert_eq!(styles[&html].svg.stroke, SvgPaint::None);
    for target in [svg, html] {
        assert_eq!(styles[&target].svg.stroke_width, 3.0);
    }
}

#[test]
fn namespace_bindings_are_shared_with_media_and_frozen_before_the_first_rule() {
    let doc = build_document("<svg><circle/></svg>");
    let circle = find_first_by_name(&doc, "circle").unwrap();
    let sheet = Stylesheet::parse_with_viewport(
        &format!(
            "@namespace s 'wrong'; @NAMESPACE s url('{SVG}');
        @media (min-width: 500px) {{ @namespace s 'other'; s|circle {{stroke: red}} }}
        @namespace s 'changed'; s|circle {{fill: lime}}"
        ),
        MediaViewport {
            width: 640.,
            height: 480.,
        },
    );
    assert_eq!(sheet.rules().len(), 2);
    let style = cascade(&doc, circle, &[&sheet], None, None);
    assert_eq!(style.svg.stroke, SvgPaint::Color(Rgba::opaque(255, 0, 0)));
    assert_eq!(style.svg.fill, SvgPaint::Color(Rgba::opaque(0, 255, 0)));
    for rule in [
        "@media print {}",
        "body {}",
        "@font-face {font-family: t; src: local('t')}",
    ] {
        let sheet = Stylesheet::parse(&format!(
            "{rule} @namespace s '{SVG}'; s|circle {{ fill: red }}"
        ));
        assert_eq!(
            cascade(&doc, circle, &[&sheet], None, None).svg,
            SvgStyle::default()
        );
    }
}

#[test]
fn invalid_namespace_rules_do_not_bind_or_hide_following_rules() {
    let doc = build_document("<svg><circle/></svg>");
    let circle = find_first_by_name(&doc, "circle").unwrap();
    let sheet = Stylesheet::parse(&format!(
        "@namespace bad '{SVG}' {{}} @namespace extra '{SVG}' other;
        @namespace no_url; @namespace ok '{SVG}';
        bad|circle {{stroke:red}} extra|circle {{fill: red}} no_url|circle {{stroke-width:5}}
        ok|circle {{opacity:.25}}"
    ));
    assert_eq!(sheet.rules().len(), 1);
    let style = cascade(&doc, circle, &[&sheet], None, None);
    assert_eq!(style.svg, SvgStyle::default());
    assert_eq!(style.opacity, 0.25);
}

#[test]
fn namespace_of_xlink_attribute_is_independent_of_the_svg_element() {
    let doc = build_document("<svg><a xlink:href='#target'></a></svg>");
    let link = find_first_by_name(&doc, "a").unwrap();
    let sheet = Stylesheet::parse(&format!(
        "@namespace '{SVG}'; @namespace x 'http://www.w3.org/1999/xlink';
        a[x|href] {{fill:lime}} a[href] {{fill:red}} a[*|href] {{stroke-width:2}}"
    ));
    let style = cascade(&doc, link, &[&sheet], None, None);
    assert_eq!(style.svg.fill, SvgPaint::Color(Rgba::opaque(0, 255, 0)));
    assert_eq!(style.svg.stroke_width, 2.0);
}
