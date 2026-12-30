use super::*;

const NS: &str = "http://www.w3.org/2000/svg";
const SIZE: Size = Size {
    width: 40,
    height: 20,
};
const BLUE: [u8; 4] = [0, 51, 204, 255];
const RED: [u8; 4] = [255, 0, 0, 255];

fn xml(attrs: &str, body: &str) -> String {
    format!("<svg xmlns='{NS}' {attrs}>{body}</svg>")
}

fn draw(attrs: &str, body: &str) -> Result<Image, SvgError> {
    let input = xml(attrs, body);
    SvgDocument::parse(input.as_bytes())?.rasterize(SIZE)
}

#[test]
fn default_meet_preserves_ratio_and_offsets_the_view_box() {
    let img = draw(
        "viewBox='5 10 10 10'",
        "<path fill='#0033cc' d='M5 10h10v10H5Z'/>",
    )
    .unwrap();
    for x in [0, 9, 30, 39] {
        assert_eq!(img.pixel(x, 10), Some([0; 4]));
    }
    for x in [10, 17, 29] {
        assert_eq!(img.pixel(x, 10), Some(BLUE));
    }
}

#[test]
fn explicit_none_slice_and_alignment_change_real_pixels() {
    let body = "<rect x='0' y='0' width='10px' height='5' fill='red'/>";
    let render = |ratio| {
        draw(
            &format!("viewBox='0,0,10,10' preserveAspectRatio='{ratio}'"),
            body,
        )
        .unwrap()
    };
    assert_eq!(render("none").pixel(39, 8), Some(RED));
    assert_eq!(render("xMinYMin slice").pixel(3, 18), Some(RED));
    assert_eq!(render("xMaxYMax slice").pixel(3, 2), Some([0; 4]));
    assert_eq!(render("xMaxYMid meet").pixel(21, 1), Some(RED));
    assert_eq!(render("xMinYMid meet").pixel(21, 1), Some([0; 4]));
}

#[test]
fn inherited_paints_and_group_opacity_survive_a_transform() {
    let body = "<defs><path d='M0 0H40V20H0Z'/></defs><title>caption</title>
       <g transform='translate(10 4) scale(2)' color='red' fill='currentColor' opacity='.5'>
       <rect width='6' height='6'/><path color='#0033cc' d='M3 0H10V6H3Z'/></g>";
    let img = draw("", body).unwrap();
    assert_eq!(img.pixel(3, 3), Some([0; 4]));
    let red = img.pixel(12, 6).unwrap();
    assert_eq!(&red[..3], &[255, 0, 0]);
    let overlap = img.pixel(18, 6).unwrap();
    assert_eq!(overlap[0], 0);
    assert!((203..=205).contains(&overlap[2]));
    assert!((127..=128).contains(&overlap[3]));
    assert_eq!(overlap, img.pixel(26, 6).unwrap());
    assert_eq!(red[3], overlap[3], "opacity applies once to the group");
}

#[test]
fn basic_shapes_use_fill_stroke_and_geometry() {
    let scene = "<circle cx='4' cy='4' r='3' fill='red'/>
        <ellipse cx='13' cy='4' rx='4' ry='2' fill='#0033cc'/>
        <polygon points='20,1 28,1 24,9' fill='red'/>
        <g stroke='#0033cc' stroke-width='2' fill='none'>
          <line x1='1' y1='14' x2='9' y2='14'/>
          <polyline points='12 14 18 14 18 18'/>
        </g>
        <rect transform='rotate(90 34 10)' x='31' y='9' width='6' height='2' fill='red'/>";
    let img = draw("", scene).unwrap();
    for (x, y, p) in [
        (4, 4, RED),
        (13, 4, BLUE),
        (24, 3, RED),
        (4, 14, BLUE),
        (14, 14, BLUE),
        (34, 8, RED),
        (36, 10, [0; 4]),
    ] {
        assert_eq!(img.pixel(x, y), Some(p), "{x},{y}");
    }
}

#[test]
fn intrinsic_dimensions_do_not_allocate_pixels() {
    for (attrs, width, height) in [
        ("", 300, 150),
        ("viewBox='0 0 8 8'", 150, 150),
        ("viewBox='0 0 3 2' width='42px'", 42, 28),
        ("viewBox='0 0 2 1' height='21'", 42, 21),
        ("width='100%' height='18'", 300, 18),
        ("width='8.1' height='9'", 9, 9),
    ] {
        let input = xml(attrs, "");
        let doc = SvgDocument::parse(input.as_bytes()).unwrap();
        assert_eq!(doc.intrinsic_size(), Size { width, height }, "{attrs}");
    }
    for attrs in [
        "width='0'",
        "height='-1'",
        "width='1e99'",
        "width='4096' height='4096'",
        "viewBox='1 2 -3 4'",
        "viewBox='0 0 3 4 5'",
        "viewBox='0 0 0 1'",
        "viewBox='0 0 1e-50 1'",
    ] {
        assert!(
            SvgDocument::parse(xml(attrs, "").as_bytes()).is_err(),
            "{attrs}"
        );
    }
}

#[test]
fn static_input_never_accepts_active_features_or_indirect_loads() {
    for body in [
        "<script/>",
        "<style/>",
        "<g ONLOAD='x'/>",
        "<defs><g onclick='x'/></defs>",
        "<image href='ignored'/>",
        "<use href='#i'/>",
        "<path fill='url(#i)'/>",
        "<foreignObject/>",
        "<animate/>",
        "<svg/>",
        "<path style='fill:red'/>",
        "<path xmlns:x='urn:x' x:href='ignored'/>",
        "<path xmlns='urn:x'/>",
        "<?xml-stylesheet ignored?>",
    ] {
        let input = xml("", body);
        assert!(SvgDocument::parse(input.as_bytes()).is_err(), "{body}");
    }
    for prefix in [
        "<!DOCTYPE svg>",
        "<!DOCTYPE svg SYSTEM 'ignored'>",
        "<!DOCTYPE svg [<!ENTITY icon 'none'>]>",
        "<?xml-stylesheet href='ignored'?>",
    ] {
        assert!(
            SvgDocument::parse(format!("{prefix}{}", xml("", "")).as_bytes()).is_err(),
            "{prefix}"
        );
    }
    for input in [b"<svg/>".as_slice(), b"<svg", b"<html/>", b"\xff"] {
        assert!(SvgDocument::parse(input).is_err());
    }
    let good = format!(
        "<?xml version='1.0'?>{}",
        xml("", "<title>A &amp; B</title>")
    );
    assert!(SvgDocument::parse(good.as_bytes()).is_ok());
}

#[test]
fn structural_and_geometry_limits_reject_the_entire_image() {
    let over = |s: &str| {
        assert!(matches!(
            SvgDocument::parse(s.as_bytes()),
            Err(SvgError::Limit)
        ))
    };
    over(&" ".repeat(MAX_DOCUMENT_BYTES + 1));
    over(&xml("", &"<g/>".repeat(MAX_ELEMENTS)));
    over(&xml(
        "",
        &format!("{}{}", "<g>".repeat(MAX_DEPTH), "</g>".repeat(MAX_DEPTH)),
    ));
    over(&xml("", &"<!--x-->".repeat(MAX_NODES as usize)));
    for body in [
        "<path d='M0 0L4'/>",
        "<rect width='999999' height='2'/>",
        "<circle r='-2'/>",
        "<polygon points='1 2 3'/>",
        "<g transform='scale(1e90)'/>",
        "<path transform='scale(4096)' d='M0 0L10 4'/>",
        "<path d='M0 0L8 8' stroke='blue' stroke-width='2000'/>",
    ] {
        assert!(
            draw("", &format!("<circle r='5'/>{body}")).is_err(),
            "{body}"
        );
    }
}

#[test]
fn opacity_layers_and_geometry_are_charged_across_siblings() {
    let attrs = (0..=MAX_ATTRIBUTES)
        .map(|i| format!(" a{i}='x'"))
        .collect::<String>();
    for s in [
        xml(&attrs, ""),
        xml("", &format!("<title>{}</title>", "=".repeat(MAX_EQUALS))),
    ] {
        assert!(matches!(
            SvgDocument::parse(s.as_bytes()),
            Err(SvgError::Limit)
        ));
    }
    let oversized_layers = "<g opacity='.5'/>".repeat(MAX_LAYERS + 1);
    let too_many_points = format!("<polygon points='{}'/>", "1,2 ".repeat(MAX_SEGMENTS));
    let overflow = format!(
        "<polyline points='{}'/><path d='M0 0'/>",
        "1,2 ".repeat(MAX_SEGMENTS)
    );
    let long = format!(
        "<path d='M0 0{}'/><polyline points='1 1 2 2'/>",
        " ".repeat(MAX_PATH_BYTES - 4)
    );
    for body in [oversized_layers, too_many_points, overflow, long] {
        assert!(matches!(draw("", &body), Err(SvgError::Limit)));
    }
    let xml = xml("", &"<g opacity='.5'/>".repeat(9));
    let doc = SvgDocument::parse(xml.as_bytes()).unwrap();
    assert!(matches!(
        doc.rasterize(Size {
            width: 1024,
            height: 1024
        }),
        Err(SvgError::Limit)
    ));
}

#[test]
fn rounded_rect_opacity_fill_rule_and_invisible_subtrees() {
    let img = draw(
        "",
        "<rect width='12' height='12' rx='6' fill='red' fill-opacity='50%'/>
        <path d='M16 0h12v12h-12zM19 3h6v6h-6z' fill-rule='evenodd'/>
        <g transform='scale(0)'><rect width='40' height='20'/></g>
        <path/><circle/><ellipse/><rect/><g><symbol><rect width='40' height='20'/></symbol></g>",
    )
    .unwrap();
    assert_eq!(img.pixel(0, 0), Some([0; 4]));
    assert_eq!(img.pixel(5, 5), Some([255, 0, 0, 128]));
    assert_eq!(img.pixel(17, 5), Some([0, 0, 0, 255]));
    assert_eq!(img.pixel(22, 5), Some([0; 4]));
}

#[test]
fn invalid_dimensions_styles_and_transformed_strokes_fail_closed() {
    for attrs in [
        "width='12em'",
        "preserveAspectRatio='xMidYMid slice extra'",
        "viewBox='0 0 99999 8'",
    ] {
        assert!(draw(attrs, "").is_err());
    }
    for body in [
        "<rect width='10%' height='1'/>",
        "<rect width='4' height='8' rx='1' ry='2'/>",
        "<g fill-rule='bad'/>",
        "<g stroke-width='-1'/>",
        "<g opacity='bad'/>",
        "<g fill='context-fill'/>",
        "<circle r='4' stroke='red' stroke-width='9' transform='scale(200)'/>",
        "<g transform='scale(512)'><g transform='scale(256)'/></g>",
        "<path d='M0 0L4 4' fill='not-a-color'/>",
    ] {
        assert!(draw("", body).is_err(), "{body}");
    }
}

#[test]
fn html_view_box_reads_only_bounded_positive_dimensions() {
    assert_eq!(view_box_dimensions("-2,3, 10.5, 21"), Ok((10.5, 21.)));
    for value in ["", "0 0 0 2", "0 0 1 -4", "0 0 1 2 3", "0 0 10 bad"] {
        assert_eq!(view_box_dimensions(value), Err(SvgError::Invalid));
    }
    assert_eq!(view_box_dimensions("0 0 17000 2"), Err(SvgError::Limit));
    assert_eq!(
        view_box_dimensions(&" ".repeat(MAX_DOCUMENT_BYTES + 1)),
        Err(SvgError::Limit)
    );
}

#[test]
fn svg_stroke_geometry_square_cap_extends_by_half_the_line_width() {
    let img = draw(
        "stroke-linecap='square' stroke-width='8' stroke='red'",
        "<path d='M10 10H30'/>",
    )
    .unwrap();
    assert_eq!(img.pixel(6, 6), Some(RED));
    assert_eq!(img.pixel(5, 6), Some([0; 4]));
}

#[test]
fn cap_and_join_pixels_inherit_and_do_not_leak_to_siblings() {
    let body = "<g stroke='red' stroke-width='8'>
      <path d='M10 5H30' stroke-linecap='round'/>
      <path d='M10 15H30' stroke-linecap='inherit'/>
    </g>";
    let img = draw("", body).unwrap();
    assert_eq!(img.pixel(7, 5), Some(RED));
    assert_eq!(img.pixel(6, 1), Some([0; 4]));
    assert_eq!(img.pixel(32, 5), Some(RED));
    assert_eq!(img.pixel(7, 15), Some([0; 4]));
    assert_eq!(
        draw("stroke-linecap=' square '", body)
            .unwrap()
            .pixel(6, 11),
        Some(RED)
    );
    let sample = |join, limit| {
        let img = draw(
            &format!("stroke='red' fill='none' stroke-width='12' stroke-linejoin='{join}' stroke-miterlimit='{limit}'"),
            "<path d='M12 23L20 13L28 23' stroke-linejoin='inherit' stroke-miterlimit='inherit'/>",
        ).unwrap();
        (img.pixel(20, 5), img.pixel(20, 7), img.pixel(20, 12))
    };
    let clear = Some([0; 4]);
    let red = Some(RED);
    let bevel = sample("bevel", "4");
    assert_eq!(bevel, (clear, clear, red));
    let round = sample("round", "4");
    assert_eq!(round.0, clear);
    assert!(round.1.unwrap()[3] > 220);
    assert_eq!(round.2, red);
    let miter = sample("miter", "4");
    assert_eq!(miter, (red, red, red));
    for low in ["0", ".5", "1"] {
        assert_eq!(sample("miter", low), bevel);
    }
    assert_eq!(sample("arcs", "4"), round);
    assert_eq!(sample("miter-clip", "4"), miter);
}

#[test]
fn invalid_stroke_geometry_and_oversize_miters_discard_the_whole_image() {
    let test = |attrs| {
        draw(
            "",
            &format!(
                "<rect width='40' height='20' fill='red'/><path stroke='red' d='M4 9L8 1L12 9' {attrs}/>"
            ),
        )
    };
    for attrs in [
        "stroke-linecap='auto'",
        "stroke-linejoin='bevel round'",
        "stroke-miterlimit='-1'",
        "stroke-miterlimit='4px'",
        "stroke-miterlimit='1e90'",
    ] {
        assert!(matches!(test(attrs), Err(SvgError::Invalid)), "{attrs}");
    }
    for attrs in [
        "stroke-miterlimit='4097'",
        "stroke-width='4' stroke-miterlimit='513' transform='scale(2)'",
        "stroke-width='10' stroke-miterlimit='420' transform='scale(.1)'",
    ] {
        assert!(matches!(test(attrs), Err(SvgError::Limit)), "{attrs}");
    }
    assert!(test("stroke-miterlimit='4096'").is_ok());
    assert!(test("stroke-linejoin='round' stroke-miterlimit='5000'").is_ok());
}

#[test]
fn zero_length_caps_distinguish_moveto_omitted_arcs_and_real_segments() {
    let image = draw(
        "stroke='red' stroke-width='8' stroke-linecap='round' fill='none'",
        "<path d='M5 5 M15 5H15 M25 5ZM35 5A2 2 0 0 0 35 5'/><line x1='5' x2='5' y1='15' y2='15'/>
         <path d='M15 15q0 0 0 0M25 15c0 0 0 0 0 0'/><path d='M35 15v0' stroke-linecap='butt'/>",
    )
    .unwrap();
    for (x, y) in [(5, 5), (35, 5), (35, 15), (11, 1)] {
        assert_eq!(image.pixel(x, y), Some([0; 4]), "{x} {y}");
    }
    for (x, y) in [(15, 5), (25, 5), (5, 15), (15, 15), (25, 15), (12, 5)] {
        assert_eq!(image.pixel(x, y), Some(RED), "{x} {y}");
    }
}

#[test]
fn zero_length_caps_in_a_translucent_stroke_do_not_double_blend() {
    let img = draw("", "<path d='M10 10L10 10M10 10H28M29 10Z' stroke='red' stroke-linecap='square' stroke-width='8' stroke-opacity='.5'/>").unwrap();
    for (x, y) in [(6, 6), (10, 10), (23, 10), (32, 6)] {
        assert_eq!(img.pixel(x, y), Some([255, 0, 0, 128]), "{x} {y}");
    }
    assert_eq!(img.pixel(33, 6), Some([0; 4]));
}

#[test]
fn zero_length_caps_are_charged_with_segments_layers_and_transform_bounds() {
    let dots = "M10 10Z".repeat(800);
    let repeated = format!("<path d='{dots}'/>");
    let base = "stroke='red' fill='none' stroke-width='8'";
    let round = format!("{base} stroke-linecap='round'");
    assert!(draw(base, &repeated).is_ok());
    assert!(matches!(draw(&round, &repeated), Err(SvgError::Limit)));
    for path in [
        "<path d='M16384 0Z'/>",
        "<path d='M8191 0Z' transform='scale(2)'/>",
    ] {
        assert!(matches!(draw(&round, path), Err(SvgError::Limit)), "{path}");
    }
    let translucent = format!("{round} stroke-opacity='.4'");
    let spot = "<path d='M8 8Z'/>";
    assert!(draw(&translucent, &spot.repeat(MAX_LAYERS)).is_ok());
    assert!(matches!(
        draw(&translucent, &spot.repeat(MAX_LAYERS + 1)),
        Err(SvgError::Limit)
    ));
    assert!(draw(&round, &spot.repeat(MAX_LAYERS + 1)).is_ok());
}

#[test]
fn an_open_curve_returning_to_its_origin_is_not_a_zero_length_subpath() {
    use vello_cpu::kurbo::BezPath;
    let ink = StrokePaint {
        cap: LineCap::Square,
        ..StrokePaint::new(Color::opaque(1, 2, 3), 8.0)
    };
    let mut path = BezPath::new();
    path.move_to((5., 5.));
    path.quad_to((6., 5.), (5., 5.));
    path.move_to((5., 5.));
    path.curve_to((5., 5.), (5., 6.), (5., 5.));
    path.move_to((5., 5.));
    assert!(ink.zero_caps(&path, Affine::IDENTITY, 0).unwrap().is_none());
    path.close_path();
    assert!(matches!(
        ink.zero_caps(&path, Affine::IDENTITY, 0),
        Err(SvgError::Limit)
    ));
    let img = draw(
        "stroke='red' fill='none' stroke-width='4' stroke-linecap='square'",
        "<path d='M0 0ZM10 0Z' transform='translate(10 10) scale(2)'/>",
    )
    .unwrap();
    for x in [6, 13, 26, 33] {
        assert_eq!(img.pixel(x, 6), Some(RED));
    }
    assert_eq!(img.pixel(14, 6), Some([0; 4]));
}

#[test]
fn dash_intervals_are_inherited_restarted_and_independent_of_the_fill() {
    let image = draw(
        "stroke='red' stroke-width='2' stroke-dasharray='4 4'",
        "<path d='M2 2H38 M2 6H38'/><rect x='2' y='10' width='36' height='8' fill='#0033cc'/>",
    )
    .unwrap();
    for y in [2, 6] {
        for x in 2..38 {
            assert_eq!(
                image.pixel(x, y),
                Some(if (x - 2) % 8 < 4 { RED } else { [0; 4] }),
                "{x} {y}"
            );
        }
    }
    assert_eq!(image.pixel(8, 14), Some(BLUE));
    assert_eq!(image.pixel(3, 10), Some(RED));
    assert_eq!(image.pixel(8, 10), Some(BLUE));
}

#[test]
fn dash_expansion_cannot_evade_the_shared_path_budget() {
    let data = "<path d='M0 1H1000' stroke='red' stroke-dasharray='.01 .01'/>";
    assert!(matches!(draw("", data), Err(SvgError::Limit)));
}

#[test]
fn dash_offsets_and_odd_lists_restart_in_user_units() {
    let body = "<path d='M0 2H40M0 6H40'/><path d='M0 10H40' stroke-dashoffset='-4'/><path d='M0 14H40' stroke-dasharray='none'/><path d='M0 18H40' stroke-dasharray='0 0'/>";
    let img = draw(
        "stroke='red' stroke-width='2' stroke-dasharray='4px' stroke-dashoffset='inherit'",
        body,
    )
    .unwrap();
    for x in 0..40 {
        for (y, on) in [
            (2, x % 8 < 4),
            (6, x % 8 < 4),
            (10, x % 8 >= 4),
            (14, true),
            (18, true),
        ] {
            assert_eq!(
                img.pixel(x, y),
                Some(if on { RED } else { [0; 4] }),
                "{x} {y}"
            );
        }
    }
    let offset = draw(
        "stroke='red' stroke-width='2' stroke-dasharray='2,2 4' stroke-dashoffset='34'",
        "<path d='M0 1H40' stroke-dasharray='inherit'/>",
    )
    .unwrap();
    for x in 0..40 {
        let on = matches!((x+2)%16,0..=1|4..=7|10..=11);
        assert_eq!(
            offset.pixel(x, 1),
            Some(if on { RED } else { [0; 4] }),
            "x={x}"
        );
    }
}

#[test]
fn dash_rejects_invalid_lengths_and_limits_work_across_the_document() {
    for pattern in [
        "", ",4", "1,", "1,,2", "1, ,2", "1% 3", "-1 2", "auto", "1 3px2", "1 none",
    ] {
        let attrs = format!("stroke='red' stroke-dasharray='{pattern}'");
        assert!(
            matches!(draw(&attrs, "<path d='M0 1H40'/>"), Err(SvgError::Invalid)),
            "{pattern}"
        );
    }
    let limit = |pattern: &str, body: &str| {
        let attrs = format!("stroke='red' stroke-dasharray='{pattern}'");
        assert!(
            matches!(draw(&attrs, body), Err(SvgError::Limit)),
            "{pattern}"
        );
    };
    limit(&"1 ".repeat(33), "<path d='M0 1H40'/>");
    limit("1e-200", "<path d='M0 1H40'/>");
    limit("1 1", "<path d='M0 1Q5000 0 0 1'/>");
    limit("1 1", "<path d='M0 1C0 5000 100 5000 0 1'/>");
    limit("1 1", "<path d='M0 1L3000 1Z'/>");
    limit("1 1", "<path d='M0 1H2400'/><path d='M0 3H2400'/>");
    limit("0 1", "<path d='M0 1H1600' stroke-linecap='round'/>");
    assert!(
        draw(
            "stroke='red' stroke-dasharray='4 2'",
            "<path d='M0 2Q8 8 14 5C24 5 28 6 36 2Z'/>"
        )
        .is_ok()
    );
}

#[test]
fn dash_zero_length_pieces_obey_the_phase_and_line_cap() {
    let img = draw(
        "stroke='red' stroke-width='4' stroke-linecap='round' stroke-dasharray='0,8'",
        "<path d='M4 4H36 M4 12H36'/>",
    )
    .unwrap();
    for y in [4, 12] {
        assert_eq!(img.pixel(4, y), Some(RED));
        assert_eq!(img.pixel(8, y), Some([0; 4]));
        assert_eq!(img.pixel(12, y), Some(RED));
    }
    let img = draw(
        "stroke='red' stroke-width='4' stroke-linecap='square' stroke-dasharray='4,4'",
        "<path d='M6 5Z M12 5H12 M18 5'/><path d='M24 5H24' stroke-dashoffset='5'/>",
    )
    .unwrap();
    for x in [6, 12] {
        assert_eq!(img.pixel(x, 5), Some(RED), "{x}");
    }
    for x in [18, 24] {
        assert_eq!(img.pixel(x, 5), Some([0; 4]), "{x}");
    }
    assert_eq!(img.pixel(0, 0), Some([0; 4]));
}
