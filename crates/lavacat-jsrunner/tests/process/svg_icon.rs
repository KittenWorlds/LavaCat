//! The icon goes to a fresh browser-verified service, with no page or resource lanes.
use super::{executable, policy};
use lavacat_jsrunner::{Distribution, Mode};
use std::time::Duration;

fn distributions() -> [Distribution; 2] {
    [
        Distribution::development(executable().into(), "quickjs-ng", Mode::Interactive),
        Distribution::development(
            env!("CARGO_BIN_EXE_lavacat-jsrunner-boa").into(),
            "boa",
            Mode::Economy,
        ),
    ]
}

#[cfg(feature = "svg")]
#[test]
fn svg_icon_is_fixed_size_and_never_runs_active_content() {
    for package in distributions() {
        let decode = |bytes: &[u8]| {
            package
                .decode_svg_icon(bytes, Duration::from_secs(10), policy())
                .unwrap()
        };
        let valid = br#"<svg xmlns="http://www.w3.org/2000/svg" width="81" height="36" viewBox="0 0 8 4"><path fill="red" d="M0 0H8V4H0Z"/></svg>"#;
        let image = decode(valid).unwrap();
        assert_eq!(
            (image.width, image.height, image.data.len()),
            (16, 16, 1024)
        );
        assert_eq!(image.pixel(7, 1), Some([0; 4]));
        assert_eq!(image.pixel(7, 8), Some([255, 0, 0, 255]));
        for bad in [
            "<svg xmlns='http://www.w3.org/2000/svg'><script/></svg>",
            "<!DOCTYPE svg><svg xmlns='http://www.w3.org/2000/svg'/>",
            "<svg xmlns='http://www.w3.org/2000/svg'><image href='ignored'/></svg>",
            "<svg xmlns='http://www.w3.org/2000/svg'><path d='M3'/></svg>",
        ] {
            assert!(decode(bad.as_bytes()).is_none(), "{bad}");
        }
    }
}

#[test]
fn icon_budgets_apply_before_starting_a_service() {
    let missing =
        Distribution::development("missing-binary".into(), "quickjs-ng", Mode::Interactive);
    for bytes in [vec![], vec![b'<'; 512 * 1024 + 1], vec![0xff, 0xd8, 0xff]] {
        assert!(
            missing
                .decode_svg_icon(&bytes, Duration::from_secs(1), policy())
                .unwrap()
                .is_none()
        );
    }
    assert!(
        missing
            .decode_svg_icon(b"<svg/>", Duration::from_secs(1), policy())
            .is_err()
    );
}
#[cfg(not(feature = "svg"))]
#[test]
fn disabled_service_declines_svg() {
    for package in distributions() {
        let bytes = br#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><circle cx="8" cy="8" r="4"/></svg>"#;
        assert!(
            package
                .decode_svg_icon(bytes, Duration::from_secs(10), policy())
                .unwrap()
                .is_none()
        );
    }
}
