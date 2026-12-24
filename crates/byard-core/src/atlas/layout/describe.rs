//! A node's layout inputs as text, for an inspect tool (RFC-0077 §3): what
//! the interpreter gave the layout engine, named as byld names it, and only
//! where it differs from the engine's default.

use taffy::{
    AlignContentKeyword, AlignItems, AlignItemsKeyword, CompactLength, Display, FlexDirection,
    FlexWrap, JustifyContent, LengthPercentage, LengthPercentageAuto, Overflow, Position, Style,
};

/// A length as byld writes it: `12`, `50%`, `auto`, or what sizes it to its
/// content.
fn length(raw: CompactLength) -> String {
    match raw.tag() {
        CompactLength::LENGTH_TAG => number(raw.value()),
        CompactLength::PERCENT_TAG => format!("{}%", number(raw.value() * 100.0)),
        CompactLength::AUTO_TAG => "auto".to_owned(),
        CompactLength::FR_TAG => format!("{}fr", number(raw.value())),
        CompactLength::MIN_CONTENT_TAG => "min content".to_owned(),
        CompactLength::MAX_CONTENT_TAG => "max content".to_owned(),
        _ => "computed".to_owned(),
    }
}

/// A number without a trailing `.0`.
fn number(value: f32) -> String {
    if value.fract() == 0.0 && value.abs() < 1e7 {
        format!("{value:.0}")
    } else {
        format!("{value:.2}")
    }
}

fn sides<T: Copy>(rect: taffy::Rect<T>, raw: impl Fn(T) -> CompactLength) -> Option<String> {
    let [top, right, bottom, left] = [rect.top, rect.right, rect.bottom, rect.left].map(raw);
    let zero = |l: CompactLength| l.tag() == CompactLength::LENGTH_TAG && l.value() == 0.0;
    if [top, right, bottom, left].into_iter().all(zero) {
        return None;
    }
    if top == right && right == bottom && bottom == left {
        return Some(length(top));
    }
    Some(format!(
        "top {}, right {}, bottom {}, left {}",
        length(top),
        length(right),
        length(bottom),
        length(left)
    ))
}

/// How items are aligned, none for as the engine does by default.
const fn align(a: AlignItems) -> Option<&'static str> {
    use AlignItemsKeyword as Keyword;
    Some(match a.keyword() {
        Keyword::Normal => return None,
        Keyword::Start | Keyword::FlexStart | Keyword::SelfStart => "start",
        Keyword::End | Keyword::FlexEnd | Keyword::SelfEnd => "end",
        Keyword::Center => "center",
        Keyword::Baseline => "baseline",
        Keyword::Stretch => "stretch",
    })
}

/// How the free room is shared out, none for as the engine does by default.
const fn justify(j: JustifyContent) -> Option<&'static str> {
    use AlignContentKeyword as Keyword;
    Some(match j.keyword() {
        Keyword::Normal => return None,
        Keyword::Start | Keyword::FlexStart => "start",
        Keyword::End | Keyword::FlexEnd => "end",
        Keyword::Center => "center",
        Keyword::Stretch => "stretch",
        Keyword::SpaceBetween => "space between",
        Keyword::SpaceAround => "space around",
        Keyword::SpaceEvenly => "space evenly",
    })
}

/// The inputs of `style` that differ from the engine's defaults, as
/// `(name, value)`, in the order a reader looks for them: how it lays out
/// its children, how it sizes itself in its parent, then its spacing.
pub(super) fn inputs(style: &Style) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    let default = <Style>::default();
    match style.display {
        Display::Flex => {
            let direction = match style.flex_direction {
                FlexDirection::Row => "row",
                FlexDirection::Column => "column",
                FlexDirection::RowReverse => "row reverse",
                FlexDirection::ColumnReverse => "column reverse",
            };
            out.push(("direction", direction.to_owned()));
            if style.flex_wrap != FlexWrap::NoWrap {
                out.push(("wrap", "wrap".to_owned()));
            }
        }
        Display::Grid => out.push(("display", "grid".to_owned())),
        Display::None => out.push(("display", "none".to_owned())),
    }
    if style.position == Position::Absolute {
        out.push(("position", "absolute".to_owned()));
    }
    if let Some(a) = align(style.align_items) {
        out.push(("align", a.to_owned()));
    }
    if let Some(j) = justify(style.justify_content) {
        out.push(("justify", j.to_owned()));
    }
    if let Some(a) = style.align_self.and_then(align) {
        out.push(("align_self", a.to_owned()));
    }
    if style.flex_grow.to_bits() != default.flex_grow.to_bits() {
        out.push(("grow", number(style.flex_grow)));
    }
    if style.flex_shrink.to_bits() != default.flex_shrink.to_bits() {
        out.push(("shrink", number(style.flex_shrink)));
    }
    if style.flex_basis != default.flex_basis {
        out.push(("basis", length(style.flex_basis.into_raw())));
    }
    let sizes = [
        ("width", style.size.width.into_raw()),
        ("height", style.size.height.into_raw()),
        ("min_width", style.min_size.width.into_raw()),
        ("min_height", style.min_size.height.into_raw()),
        ("max_width", style.max_size.width.into_raw()),
        ("max_height", style.max_size.height.into_raw()),
    ];
    for (name, value) in sizes {
        if value.tag() != CompactLength::AUTO_TAG {
            out.push((name, length(value)));
        }
    }
    if let Some(ratio) = style.aspect_ratio {
        out.push(("aspect", number(ratio)));
    }
    if let Some(p) = sides(style.padding, LengthPercentage::into_raw) {
        out.push(("padding", p));
    }
    if let Some(m) = sides(style.margin, LengthPercentageAuto::into_raw) {
        out.push(("margin", m));
    }
    if let Some(b) = sides(style.border, LengthPercentage::into_raw) {
        out.push(("border", b));
    }
    let (column, row) = (style.gap.width.into_raw(), style.gap.height.into_raw());
    let none = |l: CompactLength| l.tag() == CompactLength::LENGTH_TAG && l.value() == 0.0;
    if !(none(column) && none(row)) {
        let gap = if column == row {
            length(column)
        } else {
            format!("{} by {}", length(column), length(row))
        };
        out.push(("gap", gap));
    }
    if style.overflow.x == Overflow::Scroll || style.overflow.y == Overflow::Scroll {
        let axes = match (style.overflow.x, style.overflow.y) {
            (Overflow::Scroll, Overflow::Scroll) => "both",
            (Overflow::Scroll, _) => "horizontal",
            _ => "vertical",
        };
        out.push(("scroll", axes.to_owned()));
    }
    out
}

#[cfg(test)]
mod tests {
    use taffy::Dimension;
    use taffy::prelude::{Size, percent};
    use taffy::style_helpers::length as px;

    use super::*;

    #[test]
    fn only_what_differs_from_the_default_is_listed() {
        let style = Style {
            flex_direction: FlexDirection::Column,
            flex_grow: 1.0,
            size: Size {
                width: px(120.0_f32),
                height: Dimension::auto(),
            },
            padding: taffy::Rect {
                top: px(8.0_f32),
                right: px(8.0_f32),
                bottom: px(8.0_f32),
                left: px(8.0_f32),
            },
            gap: Size {
                width: px(4.0_f32),
                height: px(4.0_f32),
            },
            align_items: AlignItems::CENTER,
            ..Style::default()
        };
        assert_eq!(
            inputs(&style),
            [
                ("direction", "column".to_owned()),
                ("align", "center".to_owned()),
                ("grow", "1".to_owned()),
                ("width", "120".to_owned()),
                ("padding", "8".to_owned()),
                ("gap", "4".to_owned()),
            ]
        );
    }

    #[test]
    fn sides_that_differ_are_named_one_by_one() {
        let rect = taffy::Rect {
            top: px(4.0_f32),
            right: px(0.0_f32),
            bottom: percent(0.5_f32),
            left: px(0.0_f32),
        };
        assert_eq!(
            sides(rect, LengthPercentage::into_raw).as_deref(),
            Some("top 4, right 0, bottom 50%, left 0")
        );
    }
}
