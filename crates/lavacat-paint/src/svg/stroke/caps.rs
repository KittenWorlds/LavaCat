//! SVG 2 §13.5.1、§13.5.4。kurbo 的描边器略过完全没有长度的子路径。
//! 用同一后端的图形补齐线帽。只有 MoveTo 的子路径不产生线帽。

use vello_cpu::kurbo::{Affine, BezPath, Circle, PathEl, Point, Rect, Shape};

use super::{LineCap, StrokePaint, SvgError};
use crate::svg::{append, checked_point};

impl StrokePaint {
    pub(in crate::svg) fn zero_caps(
        self,
        path: &BezPath,
        transform: Affine,
        mut remaining: usize,
    ) -> Result<Option<BezPath>, SvgError> {
        if self.cap == LineCap::Butt || self.width == 0.0 || self.color.a == 0 {
            return Ok(None);
        }
        let r = f64::from(self.width) * 0.5;
        let mut out = BezPath::new();
        for subpath in path.subpaths() {
            let Some(center) = zero_center(subpath) else {
                continue;
            };
            let outline = match self.cap {
                LineCap::Round => Circle::new(center, r).to_path(0.1),
                LineCap::Square => Rect::from_center_size(center, (2.0 * r, 2.0 * r)).to_path(0.1),
                LineCap::Butt => continue,
            };
            for el in outline {
                append(&mut out, el, &mut remaining)?;
            }
        }
        if out.elements().is_empty() {
            return Ok(None);
        }
        let bounds = out.control_box();
        for rect in [bounds, transform.transform_rect_bbox(bounds)] {
            checked_point(Point::new(rect.x0, rect.y0))?;
            checked_point(Point::new(rect.x1, rect.y1))?;
        }
        Ok(Some(out))
    }
}

// 两端重合的曲线仍可有长度。必须连控制点也全部重合。
fn zero_center(path: &[PathEl]) -> Option<Point> {
    let [PathEl::MoveTo(p), rest @ ..] = path else {
        return None;
    };
    if rest.is_empty() {
        return None;
    }
    rest.iter()
        .all(|el| match el {
            PathEl::MoveTo(_) => false,
            PathEl::LineTo(a) => a == p,
            PathEl::QuadTo(a, b) => a == p && b == p,
            PathEl::CurveTo(a, b, c) => a == p && b == p && c == p,
            PathEl::ClosePath => true,
        })
        .then_some(*p)
}
