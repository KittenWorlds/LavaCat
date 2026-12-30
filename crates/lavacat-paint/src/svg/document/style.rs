//! SVG 2 §13：只解析表现属性。currentColor 在使用值阶段解析。

use crate::svg::stroke::Dashes;
use roxmltree::Node;
use svgtypes::Paint;
use vello_cpu::kurbo::Affine;

use super::{Color, FillRule, LineCap, LineJoin, MAX_COORD, StrokePaint, SvgError, geometry};

#[derive(Clone, Copy)]
enum Ink {
    Fixed(Color),
    Current,
}

impl Ink {
    fn resolve(self, current: Color, opacity: f32) -> Color {
        let mut color = match self {
            Self::Current => current,
            Self::Fixed(color) => color,
        };
        color.a = (f32::from(color.a) * opacity).round() as u8;
        color
    }
}

fn paint(value: Option<&str>, inherited: Option<Ink>) -> Result<Option<Ink>, SvgError> {
    let Some(value) = value else {
        return Ok(inherited);
    };
    match Paint::from_str(value).map_err(|_| SvgError::Invalid)? {
        Paint::None => Ok(None),
        Paint::Inherit => Ok(inherited),
        Paint::CurrentColor => Ok(Some(Ink::Current)),
        Paint::Color(c) => Ok(Some(Ink::Fixed(Color {
            r: c.red,
            g: c.green,
            b: c.blue,
            a: c.alpha,
        }))),
        _ => Err(SvgError::Invalid),
    }
}

pub(super) fn opacity(value: Option<&str>, default: f32) -> Result<f32, SvgError> {
    let Some(value) = value else {
        return Ok(default);
    };
    let value = value.trim();
    let (value, scale) = value.strip_suffix('%').map_or((value, 1.0), |v| (v, 0.01));
    let number = value
        .parse::<svgtypes::Number>()
        .map_err(|_| SvgError::Invalid)?
        .0;
    if !number.is_finite() {
        return Err(SvgError::Invalid);
    }
    Ok((number * scale).clamp(0.0, 1.0) as f32)
}

fn checked(transform: Affine) -> Result<Affine, SvgError> {
    if transform
        .as_coeffs()
        .iter()
        .any(|v| !v.is_finite() || v.abs() > MAX_COORD)
    {
        return Err(SvgError::Limit);
    }
    Ok(transform)
}

pub(super) fn transform(
    text: Option<&str>,
    root: bool,
    parent: Affine,
) -> Result<Affine, SvgError> {
    let Some(text) = text else {
        return checked(parent);
    };
    let t = text
        .parse::<svgtypes::Transform>()
        .map_err(|_| SvgError::Invalid)?;
    let local = checked(Affine::new([t.a, t.b, t.c, t.d, t.e, t.f]))?;
    // SVG 2 §8.5：最外层 svg 的 transform 在 viewBox 之外。
    checked(if root { local * parent } else { parent * local })
}

#[derive(Clone, Copy)]
pub(super) struct Style {
    color: Color,
    fill: Option<Ink>,
    fill_rule: FillRule,
    fill_opacity: f32,
    stroke: Option<Ink>,
    stroke_width: f32,
    pub(super) dashes: Dashes,
    cap: LineCap,
    join: LineJoin,
    miter_limit: f32,
    stroke_opacity: f32,
}

impl Default for Style {
    fn default() -> Self {
        let black = Color::opaque(0, 0, 0);
        Self {
            color: black,
            fill: Some(Ink::Fixed(black)),
            fill_rule: FillRule::NonZero,
            fill_opacity: 1.0,
            stroke: None,
            stroke_width: 1.0,
            dashes: Dashes::default(),
            cap: LineCap::Butt,
            join: LineJoin::Miter,
            miter_limit: 4.0,
            stroke_opacity: 1.0,
        }
    }
}

impl Style {
    pub fn inherit(mut self, node: Node<'_, '_>) -> Result<Self, SvgError> {
        if let Some(value) = node.attribute("color") {
            let color = paint(Some(value), Some(Ink::Current))?.ok_or(SvgError::Invalid)?;
            self.color = color.resolve(self.color, 1.0);
        }
        self.fill = paint(node.attribute("fill"), self.fill)?;
        self.stroke = paint(node.attribute("stroke"), self.stroke)?;
        self.fill_rule = match node.attribute("fill-rule") {
            Some("nonzero") => FillRule::NonZero,
            Some("evenodd") => FillRule::EvenOdd,
            Some("inherit") | None => self.fill_rule,
            _ => return Err(SvgError::Invalid),
        };
        if let Some(value) = node.attribute("stroke-width") {
            let width = geometry::length(value)?;
            if width < 0.0 {
                return Err(SvgError::Invalid);
            }
            if width > 1024.0 {
                return Err(SvgError::Limit);
            }
            self.stroke_width = width as f32;
        }
        self.cap = match node.attribute("stroke-linecap").map(str::trim) {
            None | Some("inherit") => self.cap,
            Some("butt") => LineCap::Butt,
            Some("round") => LineCap::Round,
            Some("square") => LineCap::Square,
            _ => return Err(SvgError::Invalid),
        };
        self.join = match node.attribute("stroke-linejoin").map(str::trim) {
            None | Some("inherit") => self.join,
            // kurbo 暂无 miter-clip 和 arcs，使用与内联页面相同的近似。
            Some("miter" | "miter-clip") => LineJoin::Miter,
            Some("round" | "arcs") => LineJoin::Round,
            Some("bevel") => LineJoin::Bevel,
            _ => return Err(SvgError::Invalid),
        };
        if let Some(value) = node.attribute("stroke-miterlimit").map(str::trim)
            && value != "inherit"
        {
            let limit = value
                .parse::<svgtypes::Number>()
                .map_err(|_| SvgError::Invalid)?
                .0;
            if limit < 0.0 || !(limit as f32).is_finite() {
                return Err(SvgError::Invalid);
            }
            self.miter_limit = limit as f32;
        }
        self.dashes.inherit(
            node.attribute("stroke-dasharray"),
            node.attribute("stroke-dashoffset"),
        )?;
        self.fill_opacity = opacity(node.attribute("fill-opacity"), self.fill_opacity)?;
        self.stroke_opacity = opacity(node.attribute("stroke-opacity"), self.stroke_opacity)?;
        Ok(self)
    }

    pub fn fill(self) -> Option<(Color, FillRule)> {
        self.fill
            .map(|ink| (ink.resolve(self.color, self.fill_opacity), self.fill_rule))
    }

    pub fn stroke(self) -> Option<StrokePaint> {
        self.stroke.map(|ink| StrokePaint {
            color: ink.resolve(self.color, self.stroke_opacity),
            width: self.stroke_width,
            cap: self.cap,
            join: self.join,
            miter_limit: self.miter_limit,
        })
    }
}
