//! SVG 2 §13.5.6。先限定虚线转换成本，再交给 kurbo 做曲线分割。

use vello_cpu::kurbo::{self, Affine, BezPath, PathEl, Point};

use crate::svg::{SvgError, append, checked_point, geometry};

const MAX_DASH_VALUES: usize = 32;

/// SVG 2 §13.5.6。已在当前 SVG 用户坐标系中求值的有界虚线序列。
#[derive(Clone, Copy, Default)]
pub struct Dashes {
    lengths: [f64; MAX_DASH_VALUES],
    count: usize,
    offset: f64,
}

impl Dashes {
    /// SVG 2 §13.5.6。交替长度与有符号偏移。空列表或全零列表产生实线。
    ///
    /// # Errors
    /// 负长度返回 [`SvgError::Invalid`]，非有限值、超出坐标范围或多于 32 项
    /// 时返回 [`SvgError::Limit`]。
    pub fn from_lengths(
        lengths: impl IntoIterator<Item = f64>,
        offset: f64,
    ) -> Result<Self, SvgError> {
        let check = |value: f64| {
            if value.is_finite() && value.abs() <= crate::svg::MAX_COORD {
                Ok(value)
            } else {
                Err(SvgError::Limit)
            }
        };
        let mut result = Self {
            offset: check(offset)?,
            ..Self::default()
        };
        for length in lengths {
            let value = check(length)?;
            if value < 0.0 {
                return Err(SvgError::Invalid);
            }
            *result
                .lengths
                .get_mut(result.count)
                .ok_or(SvgError::Limit)? = value;
            result.count += 1;
        }
        Ok(result)
    }

    pub(in crate::svg) fn inherit(
        &mut self,
        array: Option<&str>,
        offset: Option<&str>,
    ) -> Result<(), SvgError> {
        if let Some(text) = array.map(str::trim)
            && text != "inherit"
        {
            self.count = 0;
            if text != "none" {
                for group in text.split(',') {
                    if group.trim().is_empty() {
                        return Err(SvgError::Invalid);
                    }
                    for token in group.split_ascii_whitespace() {
                        let value = geometry::length(token)?;
                        if value < 0.0 {
                            return Err(SvgError::Invalid);
                        }
                        *self.lengths.get_mut(self.count).ok_or(SvgError::Limit)? = value;
                        self.count += 1;
                    }
                }
            }
        }
        if let Some(text) = offset.map(str::trim)
            && text != "inherit"
        {
            self.offset = geometry::length(text)?;
        }
        Ok(())
    }

    pub(in crate::svg) fn expand(
        &self,
        path: &BezPath,
        transform: Affine,
        remaining: &mut usize,
    ) -> Result<Option<BezPath>, SvgError> {
        let values = &self.lengths[..self.count];
        let period: f64 = values.iter().sum();
        if period == 0.0 {
            return Ok(None);
        }
        let mut budget = *remaining;
        let mut output = BezPath::new();
        let mut steps = 0;
        for subpath in path.subpaths() {
            if subpath.len() < 2 {
                continue;
            }
            // 一次遍历最多跨过整段控制多边形，起点相位另留一轮。
            // 奇数列表第二轮交换空白和实线，步数仍以原始列表为单位。
            let length = control_length(subpath);
            let cycles = (length / period).ceil() + 1.0;
            let upper = cycles * self.count as f64;
            if !upper.is_finite() || upper > (*remaining - steps) as f64 {
                return Err(SvgError::Limit);
            }
            steps += upper as usize;
            // kurbo 0.13.1 对只有 MoveTo 和 ClosePath 的轮廓可能先返回 ClosePath。
            // 等价的零长直线保留起点、相位和线帽，避免构造无起点的路径。
            let Some(PathEl::MoveTo(origin)) = subpath.first() else {
                return Err(SvgError::Invalid);
            };
            let point = [PathEl::MoveTo(*origin), PathEl::LineTo(*origin)];
            let input = if length == 0.0 { &point[..] } else { subpath };
            for (i, element) in kurbo::dash(input.iter().copied(), self.offset, values).enumerate()
            {
                if i == 0 && !matches!(element, PathEl::MoveTo(_)) {
                    return Err(SvgError::Invalid);
                }
                match element {
                    PathEl::MoveTo(p) | PathEl::LineTo(p) => {
                        checked_point(p)?;
                    }
                    PathEl::QuadTo(a, b) => {
                        checked_point(a)?;
                        checked_point(b)?;
                    }
                    // append 检查三次曲线的端点与两个控制点。
                    PathEl::CurveTo(..) | PathEl::ClosePath => {}
                }
                append(&mut output, element, &mut budget)?;
            }
        }
        *remaining = budget.min(*remaining - steps);
        let bounds = output.control_box();
        for rect in [bounds, transform.transform_rect_bbox(bounds)] {
            checked_point(Point::new(rect.x0, rect.y0))?;
            checked_point(Point::new(rect.x1, rect.y1))?;
        }
        Ok(Some(output))
    }
}

// 二次和三次曲线的弧长均不超过控制多边形的长度。
fn control_length(path: &[PathEl]) -> f64 {
    let mut current = Point::ORIGIN;
    let mut start = current;
    let mut length = 0.;
    for el in path {
        let mut add = |p| {
            length += current.distance(p);
            current = p;
        };
        match *el {
            PathEl::MoveTo(p) => {
                current = p;
                start = p;
            }
            PathEl::LineTo(p) => add(p),
            PathEl::QuadTo(a, p) => {
                add(a);
                add(p);
            }
            PathEl::CurveTo(a, b, p) => {
                add(a);
                add(b);
                add(p);
            }
            PathEl::ClosePath => add(start),
        }
    }
    length
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_pattern_limits_match_document_geometry() {
        assert!(Dashes::from_lengths([0.0; 32], -16384.0).is_ok());
        assert!(matches!(
            Dashes::from_lengths(std::iter::repeat(0.0), 0.0),
            Err(SvgError::Limit)
        ));
        assert!(matches!(
            Dashes::from_lengths([-0.1], 0.0),
            Err(SvgError::Invalid)
        ));
        for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 16385.0] {
            assert!(matches!(
                Dashes::from_lengths([value], 0.0),
                Err(SvgError::Limit)
            ));
            assert!(matches!(
                Dashes::from_lengths([1.0], value),
                Err(SvgError::Limit)
            ));
        }
    }
}
