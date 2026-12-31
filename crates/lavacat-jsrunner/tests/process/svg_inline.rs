//! SVG 2 §§6, 8, 13 at the real DOM, page and frame boundaries.

use super::{PointerPhase, executable, launch, nav, pointer};
use lavacat_jsrunner::LayoutFrame;
use lavacat_paint::Command;

const PAGE: &str = include_str!("../../../../tools/acceptance/pages/platform/svg-inline.html");
const GREEN: [u8; 4] = [20, 119, 107, 255];
const PURPLE: [u8; 4] = [123, 61, 156, 255];
const ORANGE: [u8; 4] = [249, 172, 53, 255];

fn check(frame: &LayoutFrame, color: [u8; 4]) {
    let scene = frame.scene_for_band(0., 900., |_| None);
    let images: Vec<_> = scene
        .commands
        .iter()
        .filter_map(|cmd| match cmd {
            Command::DrawImage { image, .. } => Some(&scene.images[*image]),
            _ => None,
        })
        .collect();
    // The fourth SVG must fail atomically after its malformed path.
    assert_eq!(images.len(), 3);
    for image in &images {
        assert_eq!((image.width, image.height), (120, 80));
        assert_eq!(image.pixel(26, 4), Some(color));
    }
    assert_eq!(images[0].pixel(15, 4), Some([0; 4]));
    assert_eq!(images[0].pixel(60, 34), Some([255; 4]));
    assert_eq!(images[0].pixel(50, 40), Some(color));
    assert_eq!(images[1].pixel(60, 15), Some(color));
    assert_eq!(images[2].pixel(60, 15), Some(ORANGE));
    assert_eq!(images[1].pixel(60, 40), Some(ORANGE));
}

#[test]
fn inline_svg_repaints_after_click_and_restores_without_fetching() {
    for engine in [executable(), env!("CARGO_BIN_EXE_lavacat-jsrunner-boa")] {
        let mut runner = launch(engine, 15);
        let opened = runner.open_page(nav(PAGE)).unwrap();
        assert_eq!(opened.effects.title.as_deref(), Some("SVG 内联图标"));
        assert_eq!(opened.effects.script_errors, 0);
        let initial = opened.frame.unwrap();
        check(&initial, GREEN);
        let click = runner
            .turn(vec![pointer(PointerPhase::Down), pointer(PointerPhase::Up)])
            .unwrap();
        assert_eq!(click.effects.script_errors, 0);
        check(&click.frame.unwrap(), PURPLE);
        check(&initial, GREEN);
        runner.terminate();
        check(&runner.recover_page().unwrap().frame.unwrap(), PURPLE);
        runner.terminate();
    }
}

fn check_strokes(frame: &LayoutFrame, trimmed: bool) {
    let scene = frame.scene_for_band(0., 900., |_| None);
    let mut images = scene.commands.iter().filter_map(|cmd| match cmd {
        Command::DrawImage { image, .. } => Some(&scene.images[*image]),
        _ => None,
    });
    let image = images.next().unwrap();
    assert!(images.next().is_none());
    assert_eq!((image.width, image.height), (192, 156));
    let pale = [226, 234, 242, 255];
    for (x, y, expected) in [
        (24, 12, if trimmed { GREEN } else { pale }),
        (12, 20, pale),
        (12, 48, GREEN),
        (6, 42, pale),
        (174, 70, GREEN),
        (185, 81, GREEN),
        (24, 40, pale),
        (25, 48, GREEN),
        (24, 68, GREEN),
        (167, 83, GREEN),
        (32, 100, if trimmed { pale } else { PURPLE }),
        (32, 106, if trimmed { pale } else { PURPLE }),
        (96, 100, pale),
        (96, 106, PURPLE),
        (160, 106, pale),
        (160, 112, PURPLE),
    ] {
        assert_eq!(
            image.pixel(x, y),
            Some(expected),
            "({x}, {y}) trimmed={trimmed}"
        );
    }
}

#[test]
fn stroke_geometry_restyles_and_recovers_with_both_engines() {
    let html = include_str!("../../../../tools/acceptance/pages/platform/svg-stroke.html");
    for engine in [executable(), env!("CARGO_BIN_EXE_lavacat-jsrunner-boa")] {
        let mut runner = launch(engine, 15);
        let opened = runner.open_page(nav(html)).unwrap();
        assert_eq!(opened.effects.title.as_deref(), Some("SVG 描边样式"));
        assert_eq!(opened.effects.script_errors, 0);
        let initial = opened.frame.unwrap();
        check_strokes(&initial, false);
        let click = runner
            .turn(vec![pointer(PointerPhase::Down), pointer(PointerPhase::Up)])
            .unwrap();
        assert_eq!(click.effects.script_errors, 0);
        check_strokes(&click.frame.unwrap(), true);
        check_strokes(&initial, false);
        runner.terminate();
        check_strokes(&runner.recover_page().unwrap().frame.unwrap(), true);
        runner.terminate();
    }
}

fn check_dashes(frame: &LayoutFrame, trimmed: bool) {
    let scene = frame.scene_for_band(0., 900., |_| None);
    let mut images = scene.commands.iter().filter_map(|cmd| match cmd {
        Command::DrawImage { image, .. } => Some(&scene.images[*image]),
        _ => None,
    });
    let image = images.next().unwrap();
    assert!(images.next().is_none());
    assert_eq!((image.width, image.height), (160, 96));
    let pale = [226, 234, 242, 255];
    for x in 8..152 {
        let phase = (x - 8) % 16;
        for (y, on) in [
            (16, (phase + if trimmed { 8 } else { 0 }) % 16 < 12),
            (36, (phase + 8) % 16 < 12),
            (56, phase < if trimmed { 4 } else { 8 }),
        ] {
            assert_eq!(
                image.pixel(x, y),
                Some(if on { GREEN } else { pale }),
                "({x},{y}) trimmed={trimmed}"
            );
        }
    }
    for (x, expected) in [
        (8, PURPLE),
        (16, pale),
        (24, PURPLE),
        (136, PURPLE),
        (144, pale),
    ] {
        assert_eq!(image.pixel(x, 76), Some(expected), "x={x}");
    }
}

#[test]
fn css_dashes_restyle_and_recover_with_both_engines() {
    let html = include_str!("../../../../tools/acceptance/pages/platform/svg-dashes-inline.html");
    for engine in [executable(), env!("CARGO_BIN_EXE_lavacat-jsrunner-boa")] {
        let mut runner = launch(engine, 15);
        let opened = runner.open_page(nav(html)).unwrap();
        assert_eq!(opened.effects.title.as_deref(), Some("SVG 内联虚线"));
        assert_eq!(opened.effects.script_errors, 0);
        let initial = opened.frame.unwrap();
        check_dashes(&initial, false);
        let click = runner
            .turn(vec![pointer(PointerPhase::Down), pointer(PointerPhase::Up)])
            .unwrap();
        assert_eq!(click.effects.script_errors, 0);
        check_dashes(&click.frame.unwrap(), true);
        check_dashes(&initial, false);
        runner.terminate();
        check_dashes(&runner.recover_page().unwrap().frame.unwrap(), true);
        runner.terminate();
    }
}
