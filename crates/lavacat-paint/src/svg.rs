//! SVG 2 [路径数据](https://www.w3.org/TR/SVG2/paths.html#PathData) 到静态图标。
//! 调用者可提供路径或通过 [`SvgDocument`] 显式解析受限静态图标。
//! 无脚本、字体、网络或文件入口。输入不合法时不返回部分图像。
//! 限制和接入条件见 `docs/decisions/2026-12-30-static-svg.md`。

mod document;
mod geometry;
mod stroke;
pub use stroke::{Dashes as StrokeDashes, LineCap, LineJoin, StrokePaint};

pub use document::{InlineBatch, InlineNode, InlinePaint, SvgDocument, view_box_dimensions};

use std::sync::Arc;

use svgtypes::{PathParser, PathSegment};
use vello_cpu::kurbo::{self, BezPath, PathEl, Point};

use crate::{Color, Image, Size};

const MAX_PATH_BYTES: usize = 256 * 1024;
const MAX_SEGMENTS: usize = 4096;
const MAX_COORD: f64 = 16_384.0;
const MAX_SIDE: u32 = 4096;
const MAX_PIXELS: u64 = 1024 * 1024;

/// SVG 2 §13.4.2 的内部判定规则。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FillRule {
    /// 非零环绕数（初始值）。
    #[default]
    NonZero,
    /// 奇数次穿越。
    EvenOdd,
}

/// 静态图标错误，仅传递分类，不包含输入内容。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SvgError {
    /// 无效或不支持的 SVG 2 文档、路径或绘制参数。
    Invalid,
    /// 超出本实现的输入、几何或输出预算。
    Limit,
    /// 无法启动渲染线程或后端失败。
    Render,
}

#[derive(Debug)]
enum Command {
    FillPath(Arc<BezPath>, Color, FillRule),
    StrokePath(Arc<BezPath>, StrokePaint),
    Transform(kurbo::Affine),
    PushOpacity(f32),
    PopOpacity,
}

/// SVG 2 §13 的图标绘制顺序。指令仅在本地使用，不进入浏览器 IPC。
#[derive(Debug, Default)]
pub struct SvgScene {
    commands: Vec<Command>,
    bytes: usize,
    segments: usize,
}

fn validate_size(size: Size) -> Result<(), SvgError> {
    if !(1..=MAX_SIDE).contains(&size.width)
        || !(1..=MAX_SIDE).contains(&size.height)
        || u64::from(size.width) * u64::from(size.height) > MAX_PIXELS
    {
        return Err(SvgError::Limit);
    }
    Ok(())
}

impl SvgScene {
    /// 按 SVG 2 §13.8 先填充再描边。宽度以用户单位表示，零宽时不绘制。
    /// 写入前完整校验；失败不修改已有场景。
    ///
    /// # Errors
    /// 路径不合法、宽度不合法或总预算超限时返回错误。
    pub fn push_path(
        &mut self,
        data: &str,
        fill: Option<(Color, FillRule)>,
        stroke: Option<(Color, f32)>,
    ) -> Result<(), SvgError> {
        if data.len() > MAX_PATH_BYTES - self.bytes {
            return Err(SvgError::Limit);
        }
        let (path, cost) = parse_path(data, MAX_SEGMENTS - self.segments)?;
        self.push_geometry(
            geometry::Geometry {
                path,
                cost,
                bytes: data.len(),
            },
            fill,
            stroke.map(|(color, width)| StrokePaint::new(color, width)),
            None,
            None,
        )
    }

    fn push_geometry(
        &mut self,
        shape: geometry::Geometry,
        fill: Option<(Color, FillRule)>,
        stroke: Option<StrokePaint>,
        dashed: Option<BezPath>,
        caps: Option<BezPath>,
    ) -> Result<(), SvgError> {
        let geometry::Geometry { path, cost, bytes } = shape;
        let cost = cost
            .checked_add(caps.as_ref().map_or(0, |path| path.elements().len()))
            .ok_or(SvgError::Limit)?;
        if cost > MAX_SEGMENTS - self.segments || bytes > MAX_PATH_BYTES - self.bytes {
            return Err(SvgError::Limit);
        }
        if let Some(ink) = stroke {
            ink.check(1.0)?;
        }
        let path = Arc::new(path);
        self.segments += cost;
        self.bytes += bytes;
        if let Some((color, rule)) = fill {
            self.commands
                .push(Command::FillPath(Arc::clone(&path), color, rule));
        }
        if let Some(mut ink) = stroke
            && ink.width > 0.0
        {
            // 一次描边只混合一次。盖住同一像素的线帽与普通线段共享透明层。
            let layer = caps.is_some() && ink.color.a < 255;
            if layer {
                self.commands
                    .push(Command::PushOpacity(f32::from(ink.color.a) / 255.0));
                ink.color.a = 255;
            }
            let stroke_path = dashed.map_or(path, Arc::new);
            self.commands.push(Command::StrokePath(stroke_path, ink));
            if let Some(dots) = caps {
                self.commands.push(Command::FillPath(
                    Arc::new(dots),
                    ink.color,
                    FillRule::NonZero,
                ));
            }
            if layer {
                self.commands.push(Command::PopOpacity);
            }
        }
        Ok(())
    }

    /// 在透明视口绘制静态图标，返回非预乘 RGBA8（SVG 2 §3 渲染模型）。
    /// 最长边 4096px，面积最多 1,048,576 像素。
    ///
    /// # Errors
    /// 尺寸为空、超过图标预算或独立绘制线程失败时返回错误。
    pub fn rasterize(self, size: Size) -> Result<Image, SvgError> {
        validate_size(size)?;
        std::thread::Builder::new()
            .name("svg-icon".into())
            .spawn(move || std::panic::catch_unwind(|| self.draw(size)))
            .map_err(|_| SvgError::Render)?
            .join()
            .map_err(|_| SvgError::Render)?
            .map_err(|_| SvgError::Render)
    }

    fn draw(self, size: Size) -> Image {
        let (width, height) = (size.width as u16, size.height as u16);
        let mut context = vello_cpu::RenderContext::new(width, height);
        let paint = |c: Color| vello_cpu::peniko::Color::from_rgba8(c.r, c.g, c.b, c.a);
        for command in self.commands {
            match command {
                Command::Transform(transform) => context.set_transform(transform),
                Command::PushOpacity(opacity) => context.push_opacity_layer(opacity),
                Command::PopOpacity => context.pop_layer(),
                Command::FillPath(path, color, rule) => {
                    context.set_paint(paint(color));
                    context.set_fill_rule(match rule {
                        FillRule::NonZero => vello_cpu::peniko::Fill::NonZero,
                        FillRule::EvenOdd => vello_cpu::peniko::Fill::EvenOdd,
                    });
                    context.fill_path(&path);
                }
                Command::StrokePath(path, ink) => {
                    context.set_paint(paint(ink.color));
                    context.set_stroke(ink.kurbo());
                    context.stroke_path(&path);
                }
            }
        }
        let mut target = vello_cpu::Pixmap::new(width, height);
        context.render(&mut target, &mut vello_cpu::Resources::new());
        Image::new(size.width, size.height, super::straight_rgba(target))
    }
}

// SVG 2 §9.3. Relative endpoints and control points share the same start.
// Keep the previous *source* command's control point: a converted arc does
// not participate in reflection for a subsequent smooth cubic.
fn parse_path(data: &str, limit: usize) -> Result<(BezPath, usize), SvgError> {
    use PathSegment::*;
    let mut remaining = limit;
    let mut path = BezPath::new();
    let mut current = Point::ORIGIN;
    let mut start = current;
    let mut cubic = None;
    let mut quadratic = None;
    for segment in PathParser::from(data) {
        if remaining == 0 {
            return Err(SvgError::Limit);
        }
        let segment = segment.map_err(|_| SvgError::Invalid)?;
        let base = if segment.is_abs() {
            Point::ORIGIN
        } else {
            current
        };
        let point = |x, y| checked_point(Point::new(base.x + x, base.y + y));
        let prev_cubic = cubic.take();
        let prev_quadratic = quadratic.take();
        if matches!(path.elements().last(), Some(PathEl::ClosePath))
            && !matches!(segment, MoveTo { .. } | ClosePath { .. })
        {
            append(&mut path, PathEl::MoveTo(current), &mut remaining)?;
        }
        let element = match segment {
            MoveTo { x, y, .. } => {
                start = point(x, y)?;
                PathEl::MoveTo(start)
            }
            LineTo { x, y, .. } => PathEl::LineTo(point(x, y)?),
            HorizontalLineTo { x, .. } => {
                PathEl::LineTo(checked_point(Point::new(base.x + x, current.y))?)
            }
            VerticalLineTo { y, .. } => {
                PathEl::LineTo(checked_point(Point::new(current.x, base.y + y))?)
            }
            CurveTo {
                x1,
                y1,
                x2,
                y2,
                x,
                y,
                ..
            } => {
                let control = point(x2, y2)?;
                cubic = Some(control);
                PathEl::CurveTo(point(x1, y1)?, control, point(x, y)?)
            }
            SmoothCurveTo { x2, y2, x, y, .. } => {
                let control = point(x2, y2)?;
                cubic = Some(control);
                PathEl::CurveTo(reflect(current, prev_cubic)?, control, point(x, y)?)
            }
            Quadratic { x1, y1, x, y, .. } => {
                let control = point(x1, y1)?;
                quadratic = Some(control);
                PathEl::QuadTo(control, point(x, y)?)
            }
            SmoothQuadratic { x, y, .. } => {
                let control = reflect(current, prev_quadratic)?;
                quadratic = Some(control);
                PathEl::QuadTo(control, point(x, y)?)
            }
            EllipticalArc {
                rx,
                ry,
                x_axis_rotation,
                large_arc,
                sweep,
                x,
                y,
                ..
            } => {
                let to = point(x, y)?;
                checked_point(Point::new(rx, ry))?;
                if !x_axis_rotation.is_finite() {
                    return Err(SvgError::Invalid);
                }
                if to == current {
                    // SVG 2 §9.5.1 omits this arc. Parsing it still consumes one unit.
                    charge(&mut remaining)?;
                    continue;
                }
                let svg_arc = kurbo::SvgArc {
                    from: current,
                    to,
                    radii: kurbo::Vec2::new(rx.abs(), ry.abs()),
                    x_rotation: x_axis_rotation.rem_euclid(360.0).to_radians(),
                    large_arc,
                    sweep,
                };
                if let Some(arc) = kurbo::Arc::from_svg_arc(&svg_arc) {
                    checked_point(arc.radii.to_point())?;
                    let before = remaining;
                    for piece in arc.append_iter(0.1) {
                        append(&mut path, piece, &mut remaining)?;
                    }
                    if remaining < before {
                        current = to;
                        continue;
                    }
                }
                PathEl::LineTo(to)
            }
            ClosePath { .. } => PathEl::ClosePath,
        };
        current = match element {
            PathEl::MoveTo(p)
            | PathEl::LineTo(p)
            | PathEl::QuadTo(_, p)
            | PathEl::CurveTo(_, _, p) => p,
            PathEl::ClosePath => start,
        };
        append(&mut path, element, &mut remaining)?;
    }
    if path.elements().is_empty() {
        return Err(SvgError::Invalid);
    }
    Ok((path, limit - remaining))
}

fn reflect(current: Point, previous: Option<Point>) -> Result<Point, SvgError> {
    checked_point(current + (current - previous.unwrap_or(current)))
}

fn checked_point(p: Point) -> Result<Point, SvgError> {
    if p.is_finite() && p.x.abs() <= MAX_COORD && p.y.abs() <= MAX_COORD {
        Ok(p)
    } else {
        Err(SvgError::Limit)
    }
}

fn charge(remaining: &mut usize) -> Result<(), SvgError> {
    *remaining = remaining.checked_sub(1).ok_or(SvgError::Limit)?;
    Ok(())
}

fn append(path: &mut BezPath, element: PathEl, remaining: &mut usize) -> Result<(), SvgError> {
    charge(remaining)?;
    // Arc conversion also produces intermediate control points.
    if let PathEl::CurveTo(a, b, p) = element {
        checked_point(a)?;
        checked_point(b)?;
        checked_point(p)?;
    }
    path.push(element);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const INK: Color = Color::opaque(21, 38, 67);
    const EDGE: Color = Color::opaque(212, 56, 12);
    const SIZE: Size = Size {
        width: 32,
        height: 32,
    };

    #[test]
    fn winding_rules_and_strokes_are_applied_in_paint_order() {
        for (rule, center) in [
            (FillRule::NonZero, [21, 38, 67, 255]),
            (FillRule::EvenOdd, [0, 0, 0, 0]),
        ] {
            let mut icon = SvgScene::default();
            icon.push_path(
                "M4 4h24v24H4z M10 10 22 10 22 22 10 22Z",
                Some((INK, rule)),
                Some((EDGE, 2.0)),
            )
            .unwrap();
            let image = icon.rasterize(SIZE).unwrap();
            assert_eq!(image.pixel(0, 0), Some([0; 4]));
            assert_eq!(image.pixel(4, 8), Some([212, 56, 12, 255]));
            assert_eq!(image.pixel(7, 8), Some([21, 38, 67, 255]));
            assert_eq!(image.pixel(16, 16), Some(center));
        }
    }

    #[test]
    fn relative_and_smooth_commands_use_the_right_previous_points() {
        let path = |data: &str| parse_path(data, MAX_SEGMENTS).unwrap().0;
        assert_eq!(
            path("m2 3 q2 4 4 0t4 0z l1 2"),
            path("M2 3Q4 7 6 3Q8 -1 10 3Z M2 3L3 5")
        );
        assert_eq!(
            path("M2 3c1 1 2 2 3 3s2 3 4 5"),
            path("M2 3 C3 4 4 5 5 6 C6 7 7 9 9 11")
        );
        assert_eq!(
            path("M1 1h4s1 2 3 4t5 6"),
            path("M1 1L5 1C5 1 6 3 8 5Q8 5 13 11")
        );
        assert_eq!(path("M1 1A0 4 0 0 1 9 9"), path("M1 1L9 9"));
        assert_eq!(path("M1 1A2 3 0 1 1 1 1L3 4"), path("M1 1L3 4"));
    }

    #[test]
    fn arcs_and_opacity_survive_rasterization() {
        let mut icon = SvgScene::default();
        let half = Color {
            r: 0,
            g: 0,
            b: 255,
            a: 128,
        };
        icon.push_path(
            "M4 16a12 12 0 1 1 24 0a12 12 0 1 1 -24 0z",
            Some((half, FillRule::NonZero)),
            None,
        )
        .unwrap();
        let image = icon.rasterize(SIZE).unwrap();
        assert_eq!(image.pixel(16, 16), Some([0, 0, 255, 128]));
        assert_eq!(image.pixel(4, 4), Some([0; 4]));
    }

    #[test]
    fn invalid_input_cannot_commit_a_partial_path() {
        let mut icon = SvgScene::default();
        for data in [
            "",
            "L1 1",
            "M0 0L3",
            "M0 0L1e999 4",
            "M0 0L9999999 0",
            "M1 1 A999999 4 0 1 0 7 8",
        ] {
            assert!(
                icon.push_path(data, Some((EDGE, FillRule::NonZero)), None)
                    .is_err(),
                "{data}"
            );
        }
        for width in [-1.0, f32::NAN, f32::INFINITY] {
            assert!(
                icon.push_path("M0 0L24 24", None, Some((INK, width)))
                    .is_err()
            );
        }
        assert_eq!(icon.segments, 0);
        assert!(icon.commands.is_empty());
        icon.push_path("M4 8H18", None, Some((INK, 4.0))).unwrap();
        let image = icon.rasterize(SIZE).unwrap();
        assert_eq!(image.pixel(7, 8), Some([21, 38, 67, 255]));
        assert_eq!(image.pixel(3, 8), Some([0; 4]), "SVG starts with butt caps");
    }

    #[test]
    fn omitted_arcs_still_count_toward_the_scene_budget() {
        let mut icon = SvgScene::default();
        icon.push_path("M1 1A1 1 0 0 0 1 1", None, None).unwrap();
        assert_eq!(icon.segments, 2);
        assert_eq!(
            icon.push_path("M0 0L1 1", None, Some((INK, 1025.0))),
            Err(SvgError::Limit)
        );
        assert_eq!(icon.push_path("M0 0L1 1", None, Some((INK, 0.0))), Ok(()));
        assert!(icon.commands.is_empty());
    }

    #[test]
    fn omitted_and_expanded_arcs_share_one_budget() {
        let arc = "M2 12A10 10 0 0 1 22 12";
        let mixed = "M2 12A10 10 0 0 1 2 12A10 10 0 0 1 22 12";
        let (path, cost) = parse_path(arc, MAX_SEGMENTS).unwrap();
        assert!(cost > 2);
        assert_eq!(parse_path(mixed, cost), Err(SvgError::Limit));
        assert_eq!(parse_path(mixed, cost + 1), Ok((path, cost + 1)));
    }

    #[test]
    fn invalid_geometry_and_oversize_paths_leave_existing_pixels_intact() {
        let mut icon = SvgScene::default();
        let fill = Some((INK, FillRule::NonZero));
        icon.push_path("M4 4h24v24H4Z", fill, None).unwrap();
        let committed = (icon.bytes, icon.segments, icon.commands.len());
        for data in [
            "M0 0A99999 1 0 0 0 0 0",
            "M16384 0l1 0",
            "M0 0Q-16384 0 100 0T0 0",
            "M0 0C0 0 -16384 0 100 0S0 0 0 0",
            "M0 0A1 4096 0 0 0 100 0",
        ] {
            assert_eq!(
                icon.push_path(data, fill, None),
                Err(SvgError::Limit),
                "{data}"
            );
        }
        let more = format!("M0 0{}", " ".repeat(MAX_PATH_BYTES - icon.bytes - 3));
        assert!(more.len() <= MAX_PATH_BYTES);
        assert_eq!(icon.push_path(&more, fill, None), Err(SvgError::Limit));
        assert_eq!((icon.bytes, icon.segments, icon.commands.len()), committed);
        assert_eq!(
            icon.rasterize(SIZE).unwrap().pixel(16, 16),
            Some([21, 38, 67, 255])
        );
    }

    #[test]
    fn viewport_edges_and_area_have_distinct_limits() {
        let render = |width, height| SvgScene::default().rasterize(Size { width, height });
        assert_eq!(render(MAX_SIDE + 1, 1), Err(SvgError::Limit));
        assert_eq!(render(1, MAX_SIDE + 1), Err(SvgError::Limit));
        assert_eq!(render(MAX_SIDE, 257), Err(SvgError::Limit));
        assert_eq!(
            render(MAX_SIDE, 256).unwrap().data.len(),
            4 * MAX_PIXELS as usize
        );
    }

    #[test]
    fn original_and_expanded_segments_and_output_size_are_bounded() {
        assert!(parse_path("M0 0L1 2", 2).is_ok());
        assert_eq!(parse_path("M0 0L1 2", 1), Err(SvgError::Limit));
        assert_eq!(
            parse_path("M2 12A10 10 0 0 1 22 12", 2),
            Err(SvgError::Limit)
        );
        let mut icon = SvgScene::default();
        let long = format!("M0 0{}", "l0 1".repeat(MAX_SEGMENTS - 1));
        icon.push_path(&long, None, Some((INK, 1.0))).unwrap();
        assert_eq!(
            icon.push_path("M0 0L1 2", None, Some((INK, 1.0))),
            Err(SvgError::Limit)
        );
        assert_eq!(icon.segments, MAX_SEGMENTS);
        assert_eq!(
            SvgScene::default().push_path(&" ".repeat(MAX_PATH_BYTES + 1), None, None),
            Err(SvgError::Limit)
        );
        for (width, height) in [(0, 1), (1, 0), (u32::MAX, u32::MAX), (2048, 2048)] {
            assert_eq!(
                SvgScene::default().rasterize(Size { width, height }),
                Err(SvgError::Limit)
            );
        }
    }
}
