//! SVG 2 §13.5.3–5。描边使用值和 CPU 后端之间的转换。

mod caps;
mod dash;
pub(super) use dash::Dashes;

use vello_cpu::kurbo::{Cap, Join, Stroke};

use super::{Color, SvgError};

/// SVG 2 §13.5.4 的开放子路径端点。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineCap {
    /// 在端点处截断。
    Butt,
    /// 绘制半圆。
    Round,
    /// 延伸半个线宽。
    Square,
}

/// SVG 2 §13.5.5 的线段连接。只提供当前后端可绘制的三种形状。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineJoin {
    /// 超出斜接上限时改为斜切。
    Miter,
    /// 圆角。
    Round,
    /// 斜切。
    Bevel,
}

/// SVG 2 §13.5 的实线描边。颜色已包含描边不透明度。
#[derive(Clone, Copy, Debug)]
pub struct StrokePaint {
    /// 实际颜色。
    pub color: Color,
    /// 当前用户单位下的宽度。
    pub width: f32,
    /// 开放端点的形状。
    pub cap: LineCap,
    /// 路径转角的形状。
    pub join: LineJoin,
    /// 斜接长度与线宽之比的上限。
    pub miter_limit: f32,
}

impl StrokePaint {
    pub(super) fn new(color: Color, width: f32) -> Self {
        Self {
            color,
            width,
            cap: LineCap::Butt,
            join: LineJoin::Miter,
            miter_limit: 4.0,
        }
    }

    // 变换前后都要限制。沿用旧上限 1024 与初始斜接比 4 的最大乘积。
    pub(super) fn check(self, scale: f64) -> Result<(), SvgError> {
        if ![self.width, self.miter_limit]
            .iter()
            .all(|v| v.is_finite() && *v >= 0.0)
        {
            return Err(SvgError::Invalid);
        }
        let width = scale * f64::from(self.width);
        if width > 1024.0
            || (self.join == LineJoin::Miter && width * f64::from(self.miter_limit) > 4096.0)
        {
            return Err(SvgError::Limit);
        }
        Ok(())
    }

    pub(super) fn kurbo(self) -> Stroke {
        let cap = match self.cap {
            LineCap::Butt => Cap::Butt,
            LineCap::Round => Cap::Round,
            LineCap::Square => Cap::Square,
        };
        let join = match self.join {
            LineJoin::Miter => Join::Miter,
            LineJoin::Round => Join::Round,
            LineJoin::Bevel => Join::Bevel,
        };
        Stroke::new(f64::from(self.width))
            .with_caps(cap)
            .with_join(join)
            .with_miter_limit(f64::from(self.miter_limit))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boundary_rejects_non_finite_negative_and_over_limit_geometry() {
        let mut ink = StrokePaint::new(Color::opaque(1, 2, 3), 1.0);
        for value in [-1.0, f32::NAN, f32::INFINITY] {
            assert!(matches!(
                StrokePaint {
                    miter_limit: value,
                    ..ink
                }
                .check(1.0),
                Err(SvgError::Invalid)
            ));
            assert!(matches!(
                StrokePaint {
                    width: value,
                    ..ink
                }
                .check(1.0),
                Err(SvgError::Invalid)
            ));
        }
        assert!(ink.check(1024.0).is_ok());
        ink.miter_limit = 4.01;
        assert!(matches!(ink.check(1024.0), Err(SvgError::Limit)));
        ink.join = LineJoin::Bevel;
        assert!(ink.check(1024.0).is_ok());
        assert!(matches!(ink.check(1025.0), Err(SvgError::Limit)));
    }
}
