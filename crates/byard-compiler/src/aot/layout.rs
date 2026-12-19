//! Literal layout properties, validated before emitting either artifact.
use super::Failure;
use crate::parser::ast::{Attr, AttrKind, ElementNode, Expr};

fn prop(attr: &Attr) -> Result<&Expr, Failure> {
    if let AttrKind::Prop { value } = &attr.kind
        && attr.axis.is_none()
    {
        Ok(value)
    } else {
        Err((attr.span, "expected a literal property"))
    }
}

fn dimension(attr: &Attr) -> Result<f32, Failure> {
    let value = match prop(attr)? {
        Expr::IntLit(n, _) => u16::try_from(*n).ok().map(f32::from),
        #[allow(clippy::cast_possible_truncation)]
        Expr::FloatLit(n, _) if (0.0..=65535.0).contains(n) => Some(*n as f32),
        _ => None,
    };
    value.ok_or((
        attr.span,
        "expected a finite nonnegative dimension up to 65535",
    ))
}

pub(super) fn column(el: &ElementNode) -> Result<(f32, f32), Failure> {
    let (mut padding, mut gap) = (20., 8.);
    for attr in &el.attrs {
        match attr.name.as_str() {
            "p" | "padding" => padding = dimension(attr)?,
            "gap" => gap = dimension(attr)?,
            _ => return Err((attr.span, "unsupported Column property")),
        }
    }
    Ok((padding, gap))
}

pub(super) fn style(el: &ElementNode) -> Result<String, Failure> {
    let (mut width, mut height, mut size, mut color) = (None, None, None, None);
    for attr in &el.attrs {
        match attr.name.as_str() {
            "width" | "w" => width = Some(dimension(attr)?),
            "height" | "h" => height = Some(dimension(attr)?),
            "size" => size = Some(dimension(attr)?),
            "color" => {
                let Expr::IntLit(n, _) = prop(attr)? else {
                    return Err((attr.span, "expected a literal color"));
                };
                color = Some(crate::interp::intrinsics::color_rgba_auto(*n));
            }
            _ => return Err((attr.span, "unsupported native row property")),
        }
    }
    Ok(format!("({width:?},{height:?},{size:?},{color:?})"))
}
