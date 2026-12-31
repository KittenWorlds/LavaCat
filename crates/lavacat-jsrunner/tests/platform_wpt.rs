//! Offline, pinned WPT inputs. See data/platform-wpt/README.md for the scope
//! of each native assertion and the intentionally small synchronous harness.
#![cfg(feature = "process-tests")]
#![forbid(unsafe_code)]

use lavacat_css::{DisplayValue, Rgba, Stylesheet, compute_document_styles, matches_selector};
use lavacat_dom::{Document, NodeId, NodeKind};
use lavacat_html::{StyleResource, collect_style_resources, parse_document};
use lavacat_jsrunner::{Isolation, RunnerController};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::time::Duration;

const FILES: &[&str] = &[
    "dom/nodes/ParentNode-querySelector-argument-stringification.html",
    "dom/nodes/ParentNode-querySelector-basic-has.html",
    "dom/nodes/ParentNode-querySelector-case-insensitive.html",
    "dom/nodes/ParentNode-querySelector-hyphen-prefix.html",
    "dom/events/Event-constructors.any.js",
    "dom/events/Event-dispatch-order-at-target.html",
    "css/selectors/first-child.html",
    "css/selectors/last-child.html",
    "css/css-cascade/unset-val-001.html",
    "css/css-cascade/unset-val-002.html",
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Baseline {
    path: String,
    sha256: String,
    expected: String,
    reason: Option<String>,
}

fn elements(document: &Document) -> impl Iterator<Item = NodeId> + '_ {
    (0..document.node_count())
        .map(NodeId::from_index)
        .filter(|&id| matches!(document.node(id), Some(NodeKind::Element(_))))
}

fn find(document: &Document, attr: &str, value: &str) -> NodeId {
    let mut ids = elements(document).filter(|&id| {
        matches!(document.node(id), Some(NodeKind::Element(e))
            if e.attributes.iter().any(|a| a.name == attr && a.value == value))
    });
    let result = ids.next().expect("missing WPT target");
    assert!(ids.next().is_none(), "ambiguous WPT target");
    result
}

fn script(document: &Document) -> String {
    let mut sources = elements(document).filter_map(|id| {
        let NodeKind::Element(e) = document.node(id)? else {
            return None;
        };
        if e.name != "script" || e.attributes.iter().any(|a| a.name == "src") {
            return None;
        }
        Some(
            document
                .children(id)
                .filter_map(|child| match document.node(child) {
                    Some(NodeKind::Text(s)) => Some(s.as_str()),
                    _ => None,
                })
                .collect::<String>(),
        )
    });
    let source = sources.next().expect("missing WPT script");
    assert!(sources.next().is_none() && !source.trim().is_empty());
    source
}

fn scripted(runner: &mut RunnerController, path: &str, source: &str) -> String {
    let (html, code) = if path.ends_with(".any.js") {
        ("<!doctype html><body>", source.to_owned())
    } else {
        (source, script(&parse_document(source, Default::default())))
    };
    runner.create_context(html, "").unwrap();
    runner
        .evaluate(include_str!("data/platform-wpt/harness.js"))
        .unwrap();
    runner.evaluate(&code).unwrap();
    runner
        .evaluate(
            r#"
        const report = document.createElement("p");
        report.textContent = "LAVACAT_WPT_" + __wptResult;
        document.body.appendChild(report);
    "#,
        )
        .unwrap();
    let layout = runner.layout(960., 720.).unwrap();
    let mut results = layout
        .nodes()
        .filter_map(|n| n.text().strip_prefix("LAVACAT_WPT_").map(str::to_owned));
    let result = results.next().expect("missing WPT results");
    assert!(results.next().is_none() && !result.is_empty());
    result
}

fn native(path: &str, source: &str) -> String {
    let document = parse_document(source, Default::default());
    let code = |pass| if pass { 'P' } else { 'A' };
    if let Some(file) = path.strip_prefix("css/selectors/") {
        let selector = match file {
            "first-child.html" => ":first-child",
            "last-child.html" => ":last-child",
            _ => panic!("unexpected selector fixture"),
        };
        return (1..=5)
            .map(|i| {
                let target = find(&document, "id", &format!("target{i}"));
                let NodeKind::Element(e) = document.node(target).unwrap() else {
                    unreachable!()
                };
                let expected = !e
                    .attributes
                    .iter()
                    .any(|a| a.name == "data-expected" && a.value == "false");
                code(matches_selector(selector, &document, target).unwrap() == expected)
            })
            .collect();
    }
    let stylesheets = collect_style_resources(&document);
    let [StyleResource::Inline { css }] = stylesheets.as_slice() else {
        panic!("expected one inline sheet")
    };
    let sheet = Stylesheet::parse(css);
    let styles = compute_document_styles(&document, &[&sheet], None);
    match path {
        "css/css-cascade/unset-val-001.html" => {
            let inner = &styles[&find(&document, "class", "inner square")];
            [
                code(inner.color == Rgba::opaque(0, 128, 0)),
                code(inner.background_color.a == 0),
            ]
            .into_iter()
            .collect()
        }
        "css/css-cascade/unset-val-002.html" => {
            let fail = &styles[&find(&document, "class", "square fail")];
            code(fail.display == DisplayValue::Inline).to_string()
        }
        _ => panic!("unexpected cascade fixture"),
    }
}

// No passing case can compensate for losing another. A new pass must also
// update its baseline so the next run cannot silently lose it.
fn compare(expected: &str, actual: &str) -> Result<(), &'static str> {
    if expected.is_empty() || actual.len() != expected.len() {
        return Err("case count changed");
    }
    if !expected.bytes().all(|b| b"PART".contains(&b)) {
        return Err("invalid baseline");
    }
    if actual == expected {
        return Ok(());
    }
    if expected
        .bytes()
        .zip(actual.bytes())
        .any(|(old, new)| old == b'P' && new != b'P')
    {
        return Err("regression");
    }
    Err("stale baseline or changed failure")
}

#[test]
fn rejects_lost_passes_missing_results_and_stale_failures() {
    assert_eq!(compare("PA", "AP"), Err("regression"));
    assert_eq!(compare("PTP", "PP"), Err("case count changed"));
    assert_eq!(compare("T", "P"), Err("stale baseline or changed failure"));
    assert!(compare("T", "R").is_err());
    assert!(compare("?", "?").is_err());
    assert!(compare("", "").is_err());
    assert_eq!(compare("PAT", "PAT"), Ok(()));
}

fn pinned_source(relative: &str, sha256: &str) -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data/platform-wpt")
        .join(relative);
    let source = std::fs::read_to_string(path).unwrap();
    use std::fmt::Write;
    let mut digest = String::with_capacity(64);
    for byte in Sha256::digest(source.as_bytes()) {
        write!(digest, "{byte:02x}").unwrap();
    }
    assert_eq!(digest, sha256, "fixture changed: {}", relative);
    source
}

// SVG 2 §13.4.2. Native assertions only. Keep these separate from the
// two-engine DOM and native CSS baseline. No XML, script or URL is loaded.
#[test]
fn svg_fill_rule_wpt() {
    use lavacat_css::{DeclaredValue, PropertyId, PropertyValue, SvgFillRule, parse_inline_style};
    let valid = pinned_source(
        "svg/painting/parsing/fill-rule-valid.svg",
        "d859bc245189a7a66d1975f7eecf833b1208edd6d1ca67f5eb3ebd22b13269aa",
    );
    let invalid = pinned_source(
        "svg/painting/parsing/fill-rule-invalid.svg",
        "a7cb2c02235b2d10537ddee9759a0b67881dd580409ef4b54f78f561a01b1aff",
    );
    let computed = pinned_source(
        "svg/painting/parsing/fill-rule-computed.svg",
        "c30355b5d04165f91f1d169903d72f34e8fdaf2be98b0af7e3040e9f028111b9",
    );
    for (value, expected, other) in [
        ("nonzero", SvgFillRule::NonZero, "evenodd"),
        ("evenodd", SvgFillRule::EvenOdd, "nonzero"),
    ] {
        assert!(valid.contains(&format!(r#"test_valid_value("fill-rule", "{value}");"#)));
        let declarations = parse_inline_style(&format!("fill-rule: {value}"));
        assert_eq!(declarations.len(), 1);
        assert_eq!(declarations[0].property, PropertyId::FillRule);
        assert_eq!(
            declarations[0].value,
            DeclaredValue::Typed(PropertyValue::FillRule(expected))
        );
        assert!(computed.contains(&format!(r#"test_computed_value("fill-rule", "{value}");"#)));
        // An opposite inherited value catches silent fallback even for nonzero.
        let document = parse_document(
            &format!("<svg fill-rule='{other}'><g id='target' style='fill-rule:{value}'/></svg>"),
            Default::default(),
        );
        let target = find(&document, "id", "target");
        let styles = compute_document_styles(&document, &[], None);
        assert_eq!(styles[&target].svg.fill_rule, expected);
    }
    for value in ["auto", "nonzero evenodd"] {
        assert!(invalid.contains(&format!(r#"test_invalid_value("fill-rule", "{value}");"#)));
        assert!(parse_inline_style(&format!("fill-rule: {value}")).is_empty());
    }
    eprintln!("SVG fill-rule native 6/6");
}

// CSS Namespaces 3 §2. Use the original sheets and known element namespaces
// of these fixed reftests. The host parser handles HTML, not standalone XML.
#[test]
fn css_namespace_wpt() {
    use lavacat_dom::Namespace;
    let mut assertions = 0;
    for (name, sha256, tag, namespaces) in [
        (
            "scope-001",
            "b1fd473f3fc1fa7fa7956b1a77bb83ed7d91e6d631fcc5823c5ebfe0b92c7eaf",
            "test",
            &["test"][..],
        ),
        (
            "syntax-012",
            "5c7708a3479fab89e587238ceb371d6260988155f76778b57d3f3518de824aa5",
            "test",
            &["test-a", "test-b", "test-c"][..],
        ),
        (
            "prefix-003",
            "b71808717a3ba2ef159bdd7281825d37f98fc223dc0267af784e54cb2728416a",
            "t",
            &[""][..],
        ),
    ] {
        let source = pinned_source(&format!("css/css-namespaces/{name}.xml"), sha256);
        let mut doc = parse_document(&source, Default::default());
        let targets: Vec<_> = elements(&doc)
            .filter(|id| matches!(doc.node(*id), Some(NodeKind::Element(node)) if node.name == tag))
            .collect();
        assert_eq!(targets.len(), namespaces.len(), "{name}");
        for (&target, &namespace) in targets.iter().zip(namespaces) {
            let Some(NodeKind::Element(node)) = doc.node_mut(target) else {
                unreachable!()
            };
            let declared = node
                .attributes
                .iter()
                .find(|a| a.name == "xmlns")
                .map_or("", |a| a.value.as_str());
            assert_eq!(declared, namespace, "{name}");
            node.namespace = if namespace.is_empty() {
                Namespace::None
            } else {
                Namespace::Other(namespace.to_owned())
            };
        }
        let sheets: Vec<_> = collect_style_resources(&doc)
            .into_iter()
            .map(|item| {
                let StyleResource::Inline { css } = item else {
                    panic!("external sheet in {name}")
                };
                Stylesheet::parse(&css)
            })
            .collect();
        assert_eq!(sheets.len(), if name == "prefix-003" { 1 } else { 2 });
        let styles = compute_document_styles(&doc, &sheets.iter().collect::<Vec<_>>(), None);
        for target in targets {
            assert_eq!(
                styles[&target].background_color,
                Rgba::opaque(0, 255, 0),
                "{name}"
            );
            assertions += 1;
        }
    }
    assert_eq!(assertions, 5);
    eprintln!("CSS namespace native {assertions}/5");
}

#[test]
fn platform_wpt() {
    let baseline: Vec<Baseline> =
        serde_json::from_str(include_str!("data/platform-wpt/baseline.json")).unwrap();
    assert!(
        baseline
            .iter()
            .map(|r| r.path.as_str())
            .eq(FILES.iter().copied()),
        "the pinned corpus must match the manifest exactly"
    );
    let policy = if cfg!(target_os = "linux") {
        Isolation::Required
    } else {
        Isolation::Trusted
    };
    let mut engines = [
        ("quickjs-ng", env!("CARGO_BIN_EXE_lavacat-jsrunner-quickjs")),
        ("boa", env!("CARGO_BIN_EXE_lavacat-jsrunner-boa")),
    ]
    .map(|(name, binary)| {
        let runner =
            RunnerController::spawn_with_isolation(binary, Duration::from_secs(15), policy)
                .unwrap();
        assert_eq!(runner.engine(), name);
        assert_eq!(runner.is_isolated(), cfg!(target_os = "linux"));
        runner
    });
    let mut mismatches = vec![];
    let mut passed = 0;
    let mut total = 0;
    for row in &baseline {
        assert_eq!(
            row.expected.bytes().any(|b| b != b'P'),
            row.reason.as_ref().is_some_and(|r| !r.trim().is_empty()),
            "unexplained or stale exception: {}",
            row.path
        );
        let source = pinned_source(&row.path, &row.sha256);
        let mut record = |engine: &str, actual: String| {
            let count = actual.matches('P').count();
            eprintln!("{engine} {} {count}/{} {actual}", row.path, actual.len());
            total += actual.len();
            passed += count;
            if let Err(problem) = compare(&row.expected, &actual) {
                mismatches.push(format!(
                    "{} {engine} {problem}, expected {} found {actual}",
                    row.path, row.expected
                ));
            }
        };
        if row.path.starts_with("dom/") {
            for engine in &mut engines {
                let result = scripted(engine, &row.path, &source);
                record(engine.engine(), result);
            }
        } else {
            record("native", native(&row.path, &source));
        }
        if let Some(reason) = &row.reason {
            eprintln!("已知差异 {reason}");
        }
    }
    eprintln!("总计 {passed}/{total} 通过");
    assert!(mismatches.is_empty(), "{mismatches:#?}");
    assert_eq!(total, 63);
    assert!(passed >= 63, "minimum pinned results");
}

// CSS Sizing 3 §2.1, SVG 2 §8.12. Native layout checks against the
// original check-layout data. No remote scripts or testharness emulation.
#[cfg(feature = "svg")]
#[test]
fn svg_intrinsic_size_wpt() {
    use lavacat_layout::Fragment;
    use lavacat_page::pipeline::{layout_page, load_page};
    use lavacat_text::ParleyTextShaper;

    fn dimensions(fragment: &Fragment, node: NodeId) -> Option<(f32, f32)> {
        if !fragment.anonymous && fragment.node == node {
            // The SVG targets have no border or padding in these fixtures.
            return Some((fragment.border_box.width, fragment.border_box.height));
        }
        for line in &fragment.lines {
            if let Some(image) = line.images.iter().find(|image| image.node == node) {
                return Some((image.width, image.height));
            }
        }
        fragment
            .children
            .iter()
            .find_map(|child| dimensions(child, node))
    }

    let shaper = ParleyTextShaper::new();
    let mut assertions = 0;
    for (name, sha256) in [
        (
            "svg-intrinsic-size-001.html",
            "781448df0ad3181106ff4d323c36bdc5147ec9cb828a7e4a8331516b61c0040b",
        ),
        (
            "svg-intrinsic-size-002.html",
            "5a8e31473126191ca20e2bdde1407cd409adadf69e00ce2eb7c10bfba33e81ea",
        ),
    ] {
        let source = pinned_source(&format!("css/css-sizing/{name}"), sha256);
        let sheets = collect_style_resources(&parse_document(&source, Default::default()));
        let [StyleResource::Inline { css }] = sheets.as_slice() else {
            panic!("expected one inline sheet for {name}");
        };
        let page = load_page(&source, css);
        let root = layout_page(&page, &shaper, 900.).unwrap();
        let doc = page.document.borrow();
        let mut count = 0;
        for id in elements(&doc) {
            let Some(NodeKind::Element(e)) = doc.node(id) else {
                unreachable!()
            };
            if e.name != "svg" {
                continue;
            }
            let expected = |key: &str| {
                e.attributes
                    .iter()
                    .find(|a| a.name == key)
                    .unwrap()
                    .value
                    .parse::<f32>()
                    .unwrap()
            };
            let size = (
                expected("data-expected-client-width"),
                expected("data-expected-client-height"),
            );
            count += 1;
            assert_eq!(dimensions(&root, id), Some(size), "{name}, target {count}");
        }
        assert_eq!(count, 5, "{name}");
        assertions += count;
    }
    eprintln!("SVG sizing native {assertions}/10");
}

// SVG 2 §13.5.4–5. The pinned inputs use only two quoted arguments.
// Check every call and keep these results independent of scripted WPT.
#[test]
fn svg_stroke_geometry_wpt() {
    use lavacat_css::{DeclaredValue, PropertyValue, SvgLineCap, SvgLineJoin, parse_inline_style};
    let mut counts = [0; 3];
    for (name, sha256) in [
        (
            "stroke-linecap-computed",
            "a29e7d84b6d9d37981a90660adc5fcf3587baf2a65e7e72bbf571cb93f25b747",
        ),
        (
            "stroke-linecap-invalid",
            "6f0e134920049208538a5407b13e80a9837725c9e6812db25444aa881682d8e6",
        ),
        (
            "stroke-linecap-valid",
            "641ded047d034f1546ff150192ee4e3c0186fee89bca65945d34b32502cb7b4a",
        ),
        (
            "stroke-linejoin-computed",
            "45e0c6be9243e67baa8d54cd5925940ba036109931ea8ffe2526d2d0f407e3bc",
        ),
        (
            "stroke-linejoin-invalid",
            "051c2efedec54744641dadb37adf3643a3319de32ac751ab6705e82192931a65",
        ),
        (
            "stroke-linejoin-valid",
            "685a8e3e1aaaf9d0853c91633a2d556ade6f3bb98c843a95c5a8a8a65db71648",
        ),
        (
            "stroke-miterlimit-computed",
            "98abf2a9a3f602da1278911e90a0b6c16dc24f2f04411e42223e77980743304a",
        ),
        (
            "stroke-miterlimit-invalid",
            "cb6c5441dc4df6cb8ca2fa4ba4ac8b620fffb3668dfbda15feaba7663e2cba6b",
        ),
        (
            "stroke-miterlimit-valid",
            "45d42129fe00c33b117265c2bc83399d00279c767054fce9977554ab455107bb",
        ),
    ] {
        let source = pinned_source(&format!("svg/painting/parsing/{name}.svg"), sha256);
        let (property, kind) = name.rsplit_once('-').unwrap();
        let prefix = format!("test_{kind}_value(\"{property}\", \"");
        for call in source
            .lines()
            .map(str::trim)
            .filter(|s| s.starts_with("test_"))
        {
            let value = call
                .strip_prefix(&prefix)
                .unwrap()
                .strip_suffix("\");")
                .unwrap();
            let css = format!("{property}: {value}");
            let declarations = parse_inline_style(&css);
            if kind == "invalid" {
                assert!(declarations.is_empty(), "{call}");
                counts[0] += 1;
                continue;
            }
            assert_eq!(declarations.len(), 1, "{call}");
            assert_eq!(declarations[0].property.as_str(), property);
            let (expected, parent) = match (property, value) {
                ("stroke-linecap", "butt") => {
                    (PropertyValue::StrokeLinecap(SvgLineCap::Butt), "square")
                }
                ("stroke-linecap", "round") => {
                    (PropertyValue::StrokeLinecap(SvgLineCap::Round), "butt")
                }
                ("stroke-linecap", "square") => {
                    (PropertyValue::StrokeLinecap(SvgLineCap::Square), "butt")
                }
                ("stroke-linejoin", "miter") => {
                    (PropertyValue::StrokeLinejoin(SvgLineJoin::Miter), "bevel")
                }
                ("stroke-linejoin", "round") => {
                    (PropertyValue::StrokeLinejoin(SvgLineJoin::Round), "miter")
                }
                ("stroke-linejoin", "bevel") => {
                    (PropertyValue::StrokeLinejoin(SvgLineJoin::Bevel), "miter")
                }
                ("stroke-linejoin", "miter-clip") => (
                    PropertyValue::StrokeLinejoin(SvgLineJoin::MiterClip),
                    "round",
                ),
                ("stroke-linejoin", "arcs") => {
                    (PropertyValue::StrokeLinejoin(SvgLineJoin::Arcs), "round")
                }
                ("stroke-miterlimit", _) => {
                    (PropertyValue::StrokeMiterlimit(value.parse().unwrap()), "4")
                }
                _ => panic!("unexpected WPT input {call}"),
            };
            assert_eq!(
                declarations[0].value,
                DeclaredValue::Typed(expected.clone()),
                "{call}"
            );
            if kind == "valid" {
                counts[1] += 1;
                continue;
            }
            assert_eq!(kind, "computed");
            let document = parse_document(
                &format!("<svg {property}='{parent}'><g id='target' style='{css}'/></svg>"),
                Default::default(),
            );
            let target = find(&document, "id", "target");
            let svg = &compute_document_styles(&document, &[], None)[&target].svg;
            let actual = match property {
                "stroke-linecap" => PropertyValue::StrokeLinecap(svg.stroke_linecap),
                "stroke-linejoin" => PropertyValue::StrokeLinejoin(svg.stroke_linejoin),
                "stroke-miterlimit" => PropertyValue::StrokeMiterlimit(svg.stroke_miterlimit),
                _ => unreachable!(),
            };
            assert_eq!(actual, expected, "{call}");
            counts[2] += 1;
        }
    }
    assert_eq!(counts, [7, 12, 10]);
    eprintln!("SVG stroke geometry native 29/29");
}

// SVG 2 §13.5.6. Keep all upstream calls pinned, including the current calc() gaps.
// CSSOM serialization and script execution are outside these native checks.
#[test]
fn svg_css_dashes_wpt() {
    use lavacat_css::{SvgDashArray, SvgDashLength, parse_inline_style};
    fn check(length: SvgDashLength, expected: &str) {
        let (actual, number) = match length {
            SvgDashLength::Px(x) => (x, expected.strip_suffix("px").unwrap()),
            SvgDashLength::Percent(fraction) => {
                (fraction * 100.0, expected.strip_suffix('%').unwrap())
            }
            other => panic!("unresolved computed length {other:?}"),
        };
        let target = number.parse::<f32>().unwrap();
        assert!(
            (actual - target).abs() <= target.abs().max(1.0) * 1e-6,
            "{actual} != {expected}"
        );
    }
    let mut counts = [0; 4];
    for (name, sha256) in [
        (
            "stroke-dasharray-computed",
            "dc98252321f69fc9c5c5c680b3649cf6d22a0c700a5283aa2738c7ae1a3eb34e",
        ),
        (
            "stroke-dasharray-invalid",
            "7b07a1c1a3efb3c1da04bc4f697a0e94211e3c9e7e6e3e5762d43d8aa2fe0d2e",
        ),
        (
            "stroke-dasharray-valid",
            "8a870338440fef6501502fe5d3811dc604132500e4138a51394f21ea8d8a9406",
        ),
        (
            "stroke-dashoffset-computed",
            "757d4ae799df9ba960912907a182ff646f5d889bda9b7e9c50ba856a5e2b3a89",
        ),
        (
            "stroke-dashoffset-invalid",
            "09c3958bacc928138c562ede8cc4374fd1dd0bb43aee016919ae909bbab30f55",
        ),
        (
            "stroke-dashoffset-valid",
            "e8fb1ac187084c9815dd3fc851bfdacf37d8b855e3c6020a72a1089b46a5456e",
        ),
    ] {
        let source = pinned_source(&format!("svg/painting/parsing/{name}.svg"), sha256);
        let (property, kind) = name.rsplit_once('-').unwrap();
        let prefix = format!("test_{kind}_value(\"{property}\", \"");
        for call in source
            .lines()
            .map(str::trim)
            .filter(|s| s.starts_with("test_"))
        {
            let mut args = call.strip_prefix(&prefix).unwrap().split('"');
            let value = args.next().unwrap();
            let css = format!("{property}: {value}");
            let declarations = parse_inline_style(&css);
            if kind == "invalid" {
                assert!(declarations.is_empty(), "{call}");
                counts[0] += 1;
                continue;
            }
            if value.starts_with("calc(") {
                assert!(
                    declarations.is_empty(),
                    "update the calc() baseline for {call}"
                );
                counts[3] += 1;
                continue;
            }
            assert_eq!(declarations.len(), 1, "{call}");
            assert_eq!(declarations[0].property.as_str(), property);
            if kind == "valid" {
                counts[1] += 1;
                continue;
            }
            assert_eq!(kind, "computed");
            let expected = args.nth(1).unwrap_or(value);
            let document = parse_document(
                &format!("<svg {property}='7'><g id='target' style='font-size:40px;{css}'/></svg>"),
                Default::default(),
            );
            let target = find(&document, "id", "target");
            let svg = &compute_document_styles(&document, &[], None)[&target].svg;
            match property {
                "stroke-dashoffset" => check(svg.stroke_dashoffset, expected),
                "stroke-dasharray" if expected == "none" => {
                    assert_eq!(svg.stroke_dasharray, SvgDashArray::None)
                }
                "stroke-dasharray" => {
                    let SvgDashArray::Values(ref values) = svg.stroke_dasharray else {
                        panic!("{call}")
                    };
                    let tokens: Vec<_> = expected.split(", ").collect();
                    assert_eq!(values.len(), tokens.len(), "{call}");
                    for (&actual, token) in values.iter().zip(tokens) {
                        check(actual, token);
                    }
                }
                _ => unreachable!(),
            }
            counts[2] += 1;
        }
    }
    assert_eq!(counts, [14, 11, 14, 14]);
    eprintln!("SVG CSS dashes native 39/53 (14 unsupported calc() values)");
}
