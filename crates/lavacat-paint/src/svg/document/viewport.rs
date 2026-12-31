//! SVG 2 §8.2：从 viewBox 与 preserveAspectRatio 推导视口变换。

use roxmltree::Node;
use svgtypes::{Align, AspectRatio, Length, LengthUnit, NumberListParser};
use vello_cpu::kurbo::Affine;

use super::{MAX_COORD, Size, SvgError, validate_size};

pub(super) struct Viewport {
    pub intrinsic: Size,
    view_box: Option<[f64; 4]>,
    aspect: AspectRatio,
}

fn dimension(value: Option<&str>) -> Result<Option<f64>, SvgError> {
    let Some(text) = value else { return Ok(None) };
    let length = text
        .trim()
        .parse::<Length>()
        .map_err(|_| SvgError::Invalid)?;
    if !length.number.is_finite() || length.number <= 0.0 {
        return Err(SvgError::Invalid);
    }
    match length.unit {
        LengthUnit::Percent => Ok(None),
        LengthUnit::None | LengthUnit::Px => Ok(Some(length.number)),
        _ => Err(SvgError::Invalid),
    }
}

pub(super) fn view_box(text: &str) -> Result<[f64; 4], SvgError> {
    let mut numbers = NumberListParser::from(text);
    let mut values = [0.0; 4];
    for value in &mut values {
        *value = numbers
            .next()
            .ok_or(SvgError::Invalid)?
            .map_err(|_| SvgError::Invalid)?;
        if !value.is_finite() || value.abs() > MAX_COORD {
            return Err(SvgError::Limit);
        }
    }
    if numbers.next().is_some() || values[2] < 1e-6 || values[3] < 1e-6 {
        return Err(SvgError::Invalid);
    }
    Ok(values)
}

fn aspect_ratio(text: &str) -> Result<AspectRatio, SvgError> {
    let ratio = text.parse::<AspectRatio>().map_err(|_| SvgError::Invalid)?;
    // svgtypes 兼容 SVG 1.1 的 defer 且可能忽略尾随字符。
    let mut words = text.split_ascii_whitespace();
    let align = words.next().ok_or(SvgError::Invalid)?;
    if ratio.defer
        || !align.bytes().all(|b| b.is_ascii_alphabetic())
        || !matches!(words.next(), None | Some("meet" | "slice"))
        || words.next().is_some()
    {
        return Err(SvgError::Invalid);
    }
    Ok(ratio)
}

impl Viewport {
    // The containing block already supplied a concrete size. Geometry hints
    // may have been overridden by CSS and must not be read a second time.
    pub(super) fn inline(
        size: Size,
        bounds: Option<&str>,
        alignment: Option<&str>,
    ) -> Result<Self, SvgError> {
        Ok(Self {
            intrinsic: size,
            view_box: bounds.map(view_box).transpose()?,
            aspect: alignment.map(aspect_ratio).transpose()?.unwrap_or_default(),
        })
    }

    pub fn parse(root: Node<'_, '_>) -> Result<Self, SvgError> {
        let view_box = root.attribute("viewBox").map(view_box).transpose()?;
        let aspect = root
            .attribute("preserveAspectRatio")
            .map(aspect_ratio)
            .transpose()?
            .unwrap_or_default();
        let width = dimension(root.attribute("width"))?;
        let height = dimension(root.attribute("height"))?;
        let ratio = view_box.map(|[_, _, w, h]| w / h);
        // CSS Images §4.3.1，缺失的固有维度由比例或默认对象尺寸决定。
        let (width, height) = match (width, height, ratio) {
            (Some(w), None, Some(r)) => (w, w / r),
            (None, Some(h), Some(r)) => (h * r, h),
            (None, None, Some(r)) if r > 2.0 => (300.0, 300.0 / r),
            (None, None, Some(r)) => (150.0 * r, 150.0),
            _ => (width.unwrap_or(300.0), height.unwrap_or(150.0)),
        };
        let intrinsic = Size {
            width: width.ceil() as u32,
            height: height.ceil() as u32,
        };
        validate_size(intrinsic)?;
        Ok(Self {
            intrinsic,
            view_box,
            aspect,
        })
    }

    // SVG 2 §8.9。使用当前用户坐标系，之后的 viewBox 变换仅作用一次。
    pub(super) fn normalized_diagonal(&self, size: Size) -> f64 {
        let [_, _, width, height] =
            self.view_box
                .unwrap_or([0.0, 0.0, f64::from(size.width), f64::from(size.height)]);
        width.hypot(height) * std::f64::consts::FRAC_1_SQRT_2
    }

    pub fn transform(&self, size: Size) -> Affine {
        // 未设置 viewBox 时，用户单位等于传入的具体视口中的 CSS px。
        let Some([x, y, w, h]) = self.view_box else {
            return Affine::IDENTITY;
        };
        let (width, height) = (f64::from(size.width), f64::from(size.height));
        let (mut sx, mut sy) = (width / w, height / h);
        let align = self.aspect.align;
        if align != Align::None {
            sx = if self.aspect.slice {
                sx.max(sy)
            } else {
                sx.min(sy)
            };
            sy = sx;
        }
        let ax = match align {
            Align::XMidYMin | Align::XMidYMid | Align::XMidYMax => 0.5,
            Align::XMaxYMin | Align::XMaxYMid | Align::XMaxYMax => 1.0,
            _ => 0.0,
        };
        let ay = match align {
            Align::XMinYMid | Align::XMidYMid | Align::XMaxYMid => 0.5,
            Align::XMinYMax | Align::XMidYMax | Align::XMaxYMax => 1.0,
            _ => 0.0,
        };
        Affine::new([
            sx,
            0.0,
            0.0,
            sy,
            (width - w * sx) * ax - x * sx,
            (height - h * sy) * ay - y * sy,
        ])
    }
}
