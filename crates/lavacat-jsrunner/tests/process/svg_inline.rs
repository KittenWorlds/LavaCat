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
