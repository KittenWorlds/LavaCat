//! One HTML §4.6.6 icon. No user scripts, URL, broker, layout or system fonts.

use crate::protocol::IconPixels;

#[cfg(feature = "svg")]
pub(super) fn rasterize(bytes: &[u8]) -> Option<Box<IconPixels>> {
    use crate::{MAX_ICON_BYTES, protocol::ICON_SIDE};
    use lavacat_paint::{Size, svg::SvgDocument};

    if bytes.len() > MAX_ICON_BYTES {
        return None;
    }
    let side = ICON_SIDE as u32;
    let image = SvgDocument::parse(bytes)
        .ok()?
        .rasterize(Size {
            width: side,
            height: side,
        })
        .ok()?;
    let mut rows = Box::new([[[0; 4]; ICON_SIDE]; ICON_SIDE]);
    rows.as_flattened_mut()
        .as_flattened_mut()
        .copy_from_slice(&image.data);
    Some(rows)
}

#[cfg(not(feature = "svg"))]
pub(super) fn rasterize(_: &[u8]) -> Option<Box<IconPixels>> {
    None
}

#[cfg(all(test, feature = "svg"))]
mod tests {
    use super::*;
    use crate::MAX_ICON_BYTES;

    #[test]
    fn fixed_icon_payload_is_straight_rgba_and_validates_its_own_limit() {
        let valid = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1 1"><rect width="1" height="1" fill="blue" opacity=".5"/></svg>"#;
        let pixels = rasterize(valid).unwrap();
        assert_eq!(&pixels[8][8][..3], &[0, 0, 255]);
        assert!((127..=128).contains(&pixels[8][8][3]));
        let mut bytes = valid.to_vec();
        bytes.resize(MAX_ICON_BYTES, b' ');
        assert!(rasterize(&bytes).is_some());
        bytes.push(b' ');
        assert!(rasterize(&bytes).is_none());
        assert!(rasterize(b"<html/>").is_none());
        assert!(
            rasterize(br#"<svg xmlns="http://www.w3.org/2000/svg"><path d="M"/></svg>"#).is_none()
        );
    }
}
