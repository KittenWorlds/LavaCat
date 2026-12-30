//! SVG 2 §10. 基本图形与路径共用一个预算，生成几何后再做变换边界检查。

use roxmltree::Node;
use svgtypes::{Length, LengthUnit, NumberListParser};
use vello_cpu::kurbo::{BezPath, Circle, Ellipse, Line, PathEl, Point, Rect, Shape};

use super::{MAX_COORD, SvgError, append, checked_point, parse_path};

pub(super) struct Geometry {
    pub path: BezPath,
    pub cost: usize,
    pub bytes: usize,
}

pub(super) fn length(text: &str) -> Result<f64, SvgError> {
    let value = text
        .trim()
        .parse::<Length>()
        .map_err(|_| SvgError::Invalid)?;
    if !matches!(value.unit, LengthUnit::None | LengthUnit::Px) {
        return Err(SvgError::Invalid);
    }
    if !value.number.is_finite() || value.number.abs() > MAX_COORD {
        return Err(SvgError::Limit);
    }
    Ok(value.number)
}

fn points(data: &str, close: bool, limit: usize) -> Result<BezPath, SvgError> {
    let mut path = BezPath::new();
    let mut remaining = limit;
    let mut coords = NumberListParser::from(data);
    while let Some(x) = coords.next() {
        let x = x.map_err(|_| SvgError::Invalid)?;
        let y = coords
            .next()
            .ok_or(SvgError::Invalid)?
            .map_err(|_| SvgError::Invalid)?;
        let p = checked_point(Point::new(x, y))?;
        // is_empty() 只检查是否含可绘制的段，首个 MoveTo 之后仍为真。
        let el = if path.elements().is_empty() {
            PathEl::MoveTo(p)
        } else {
            PathEl::LineTo(p)
        };
        append(&mut path, el, &mut remaining)?;
    }
    if close && !path.is_empty() {
        append(&mut path, PathEl::ClosePath, &mut remaining)?;
    }
    Ok(path)
}

pub(super) fn shape(
    node: Node<'_, '_>,
    limit: usize,
    bytes_left: usize,
) -> Result<Option<Geometry>, SvgError> {
    let attr = |name: &str| length(node.attribute(name).unwrap_or("0"));
    let dimension = |name| {
        let value = attr(name)?;
        if value < 0.0 {
            return Err(SvgError::Invalid);
        }
        Ok(value)
    };
    let mut bytes = 0;
    let mut cost = 0;
    let name = node.tag_name().name();
    let path = match name {
        "path" | "polyline" | "polygon" => {
            let data = node
                .attribute(if name == "path" { "d" } else { "points" })
                .unwrap_or("");
            bytes = data.len();
            if bytes > bytes_left {
                return Err(SvgError::Limit);
            }
            if data.trim().is_empty() {
                return Ok(None);
            }
            if name == "path" {
                let (path, charged) = parse_path(data, limit)?;
                cost = charged;
                path
            } else {
                points(data, name == "polygon", limit)?
            }
        }
        "rect" => {
            let (x, y) = (attr("x")?, attr("y")?);
            let (w, h) = (dimension("width")?, dimension("height")?);
            if w == 0.0 || h == 0.0 {
                return Ok(None);
            }
            let rect = Rect::new(x, y, x + w, y + h);
            let (rx, ry) = match (node.attribute("rx"), node.attribute("ry")) {
                (None, None) => (0.0, 0.0),
                (Some(_), None) => (dimension("rx")?, dimension("rx")?),
                (None, Some(_)) => (dimension("ry")?, dimension("ry")?),
                (Some(_), Some(_)) => (dimension("rx")?, dimension("ry")?),
            };
            if rx == 0.0 || ry == 0.0 {
                rect.to_path(0.1)
            } else {
                // kurbo 的圆角矩形使用单一半径。椭圆角暂不近似为圆角。
                let (rx, ry) = (rx.min(w / 2.0), ry.min(h / 2.0));
                if rx != ry {
                    return Err(SvgError::Invalid);
                }
                rect.to_rounded_rect(rx).to_path(0.1)
            }
        }
        "circle" => {
            let r = dimension("r")?;
            if r == 0.0 {
                return Ok(None);
            }
            Circle::new((attr("cx")?, attr("cy")?), r).to_path(0.1)
        }
        "ellipse" => {
            let (rx, ry) = (dimension("rx")?, dimension("ry")?);
            if rx == 0.0 || ry == 0.0 {
                return Ok(None);
            }
            Ellipse::new((attr("cx")?, attr("cy")?), (rx, ry), 0.0).to_path(0.1)
        }
        "line" => Line::new((attr("x1")?, attr("y1")?), (attr("x2")?, attr("y2")?)).to_path(0.1),
        _ => return Ok(None),
    };
    Ok(Some(Geometry {
        cost: cost.max(path.elements().len()),
        path,
        bytes,
    }))
}
