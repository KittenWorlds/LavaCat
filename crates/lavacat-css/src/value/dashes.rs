//! SVG 2 §13.5.6。声明阶段只保存有界列表，百分比留给 SVG 视口求使用值。

use std::sync::Arc;

use super::{
    Parser, Token, ViewportUnit, length_to_px, sanitize_number, try_parse_ident, viewport_length,
};

const MAX_VALUES: usize = 32;

/// SVG 2 §13.5.6 的虚线长度。数值与 px 等价，百分比为小数。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SvgDashLength {
    /// 当前用户坐标系的长度。
    Px(f32),
    /// 相对 SVG 视口的归一化对角线。
    Percent(f32),
    /// 相对声明元素的字号。
    Em(f32),
    /// 相对根字号。
    Rem(f32),
    /// 相对 x 高度，缺少指标时按半个 em 计算。
    Ex(f32),
    /// 相对 CSS 初始包含块。
    Viewport(f32, ViewportUnit),
}

/// SVG 2 §13.5.6 的虚线序列。奇数项在绘制时重复。
#[derive(Clone, Debug, Default, PartialEq)]
pub enum SvgDashArray {
    /// 实线。
    #[default]
    None,
    /// 非空的交替实段与间隔。继承时共享不可变数组。
    Values(Arc<[SvgDashLength]>),
    /// 语法合法但超过绘制预算，保留层叠优先级并让使用该值的图像回退。
    OverLimit,
}

fn length(input: &mut Parser<'_>, signed: bool) -> Result<SvgDashLength, ()> {
    use SvgDashLength as L;
    let number = |v| sanitize_number(v).filter(|n| signed || *n >= 0.0).ok_or(());
    match input.next().map_err(|_| ())? {
        Token::Number { value, .. } => number(*value).map(L::Px),
        Token::Percentage { unit_value, .. } => number(*unit_value).map(L::Percent),
        Token::Dimension { value, unit, .. } => {
            let n = number(*value)?;
            if unit.eq_ignore_ascii_case("em") {
                Ok(L::Em(n))
            } else if unit.eq_ignore_ascii_case("rem") {
                Ok(L::Rem(n))
            } else if unit.eq_ignore_ascii_case("ex") {
                Ok(L::Ex(n))
            } else if let Some((n, unit)) = viewport_length(n, unit) {
                Ok(L::Viewport(n, unit))
            } else {
                length_to_px(n, unit).map(L::Px).ok_or(())
            }
        }
        _ => Err(()),
    }
}

pub(super) fn offset(input: &mut Parser<'_>) -> Result<SvgDashLength, ()> {
    length(input, true)
}

pub(super) fn array(input: &mut Parser<'_>) -> Result<SvgDashArray, ()> {
    if try_parse_ident(input, "none") {
        return Ok(SvgDashArray::None);
    }
    let mut values = Vec::new();
    let mut over_limit = false;
    loop {
        let value = length(input, false)?;
        if values.len() < MAX_VALUES {
            values.push(value);
        } else {
            // 后续非法项仍须使整个声明无效。超限之后不再扩充列表。
            over_limit = true;
        }
        let state = input.state();
        let space = matches!(input.next_including_whitespace(), Ok(Token::WhiteSpace(_)));
        input.reset(&state);
        if input.try_parse(|p| p.expect_comma()).is_ok() {
            continue;
        }
        if input.is_exhausted() || input.try_parse(|p| p.expect_delim('!')).is_ok() {
            input.reset(&state);
            break;
        }
        if !space {
            return Err(());
        }
    }
    Ok(if over_limit {
        SvgDashArray::OverLimit
    } else {
        SvgDashArray::Values(values.into())
    })
}
