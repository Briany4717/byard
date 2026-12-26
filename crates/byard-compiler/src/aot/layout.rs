//! Layout and paint properties of native nodes, lowered to plain data.
//!
//! Every property is evaluated inside the generated visitor, so a property
//! that reads state follows it on the next visit. A property the interpreter
//! accepts but this module does not is rejected, never ignored.
use super::expr::Kind;
use super::{Bindings, Failure, Lower};
use crate::parser::ast::{Attr, AttrKind, ElementNode, Expr, StrPart};
use crate::symbol::Symbol;
use std::collections::HashSet;
use std::fmt::Write as _;

/// Validate that a style expression contains only attributes supported by the
/// native backend (no `on <state>` blocks or unresolved names).
pub(super) fn check_style_expr<'a>(
    expr: &'a Expr,
    env: &Bindings<'a>,
    seen: &mut HashSet<&'a Symbol>,
) -> Result<(), Failure> {
    match expr {
        Expr::StyleValue {
            attrs,
            states,
            span,
        } => {
            if !states.is_empty() {
                return Err((
                    *span,
                    "style state blocks are not supported in native views",
                ));
            }
            for attr in attrs {
                if let AttrKind::Spread { value } = &attr.kind {
                    check_style_expr(value, env, seen)?;
                }
            }
            Ok(())
        }
        Expr::Merge { left, right, .. } => {
            check_style_expr(left, env, seen)?;
            check_style_expr(right, env, seen)
        }
        Expr::Ident(name, span) => {
            let Some(&target) = env.styles.get(name) else {
                return Err((*span, "unsupported native style expression"));
            };
            if !seen.insert(name) {
                return Err((*span, "recursive style definition"));
            }
            let result = check_style_expr(target, env, seen);
            seen.remove(name);
            result
        }
        _ => Err((expr.span(), "unsupported native style expression")),
    }
}

fn expand_style_expr<'a>(
    expr: &'a Expr,
    env: &Bindings<'a>,
    out: &mut Vec<&'a Attr>,
    seen: &mut HashSet<&'a Symbol>,
) -> Result<(), Failure> {
    match expr {
        Expr::StyleValue {
            attrs,
            states,
            span,
        } => {
            if !states.is_empty() {
                return Err((
                    *span,
                    "style state blocks are not supported in native views",
                ));
            }
            expand_attrs(attrs, env, out, seen)
        }
        Expr::Merge { left, right, .. } => {
            expand_style_expr(left, env, out, seen)?;
            expand_style_expr(right, env, out, seen)
        }
        Expr::Ident(name, span) => {
            let Some(&target) = env.styles.get(name) else {
                return Err((*span, "unsupported native style expression"));
            };
            if !seen.insert(name) {
                return Err((*span, "recursive style definition"));
            }
            let result = expand_style_expr(target, env, out, seen);
            seen.remove(name);
            result
        }
        _ => Err((expr.span(), "unsupported native style expression")),
    }
}

fn expand_attrs<'a>(
    attrs: &'a [Attr],
    env: &Bindings<'a>,
    out: &mut Vec<&'a Attr>,
    seen: &mut HashSet<&'a Symbol>,
) -> Result<(), Failure> {
    for attr in attrs {
        if let AttrKind::Spread { value } = &attr.kind {
            expand_style_expr(value, env, out, seen)?;
        }
    }
    for attr in attrs {
        if !matches!(attr.kind, AttrKind::Spread { .. }) {
            out.push(attr);
        }
    }
    Ok(())
}

fn expand_attr_refs<'a>(
    attrs: &[&'a Attr],
    env: &Bindings<'a>,
    out: &mut Vec<&'a Attr>,
    seen: &mut HashSet<&'a Symbol>,
) -> Result<(), Failure> {
    for &attr in attrs {
        if let AttrKind::Spread { value } = &attr.kind {
            expand_style_expr(value, env, out, seen)?;
        }
    }
    for &attr in attrs {
        if !matches!(attr.kind, AttrKind::Spread { .. }) {
            out.push(attr);
        }
    }
    Ok(())
}

/// The element a property list belongs to.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Role {
    Container(&'static str),
    Text,
    Button,
    Spacer,
}

/// A literal keyword such as `center`, as the interpreter reads one.
pub(super) fn token(value: &Expr) -> Option<&str> {
    match value {
        Expr::Ident(name, _) | Expr::ClassRef(name, _) => Some(name.as_str()),
        Expr::StrLit(parts, _) => match parts.as_slice() {
            [StrPart::Text(text)] => Some(text.as_str()),
            _ => None,
        },
        _ => None,
    }
}

pub(super) fn prop(attr: &Attr) -> Result<&Expr, Failure> {
    match &attr.kind {
        AttrKind::Prop { value } if attr.axis.is_none() => match value {
            Expr::Animated { .. } => Err((attr.span, "animated properties are not supported")),
            _ => Ok(value),
        },
        _ => Err((attr.span, "expected a plain property")),
    }
}

/// Which sides a spacing property writes (top, right, bottom, left), and
/// whether it is margin.
fn sides(name: &str) -> Option<(bool, [bool; 4])> {
    Some(match name {
        "p" => (false, [true; 4]),
        "pt" => (false, [true, false, false, false]),
        "pr" => (false, [false, true, false, false]),
        "pb" => (false, [false, false, true, false]),
        "pl" => (false, [false, false, false, true]),
        "m" => (true, [true; 4]),
        "mt" => (true, [true, false, false, false]),
        "mr" => (true, [false, true, false, false]),
        "mb" => (true, [false, false, true, false]),
        "ml" => (true, [false, false, false, true]),
        "mx" => (true, [false, true, false, true]),
        "my" => (true, [true, false, true, false]),
        _ => return None,
    })
}

/// Record a field, replacing an earlier write of the same property.
pub(super) fn put(fields: &mut Vec<(&'static str, String)>, name: &'static str, body: String) {
    if let Some(slot) = fields.iter_mut().find(|(have, _)| *have == name) {
        slot.1 = body;
    } else {
        fields.push((name, body));
    }
}

impl<'a> Lower<'a> {
    /// A numeric property as an `f32` expression, converted like the
    /// interpreter converts an integer or float length.
    pub(super) fn length(&mut self, attr: &'a Attr, env: &Bindings<'a>) -> Result<String, Failure> {
        let expr = prop(attr)?;
        let value = self.expressions.compile_in(expr, &env.values, None)?;
        if value.optional || !matches!(value.kind, Kind::Int | Kind::Float) {
            return Err((attr.span, "expected a numeric property"));
        }
        Ok(format!("({}) as f32", self.expressions.code(value)))
    }

    pub(super) fn color(&mut self, attr: &'a Attr, env: &Bindings<'a>) -> Result<String, Failure> {
        let expr = prop(attr)?;
        let value = self.expressions.compile_in(expr, &env.values, None)?;
        if value.optional || value.kind != Kind::Int {
            return Err((attr.span, "expected a color"));
        }
        self.model.colors = true;
        Ok(format!("byld_color({})", self.expressions.code(value)))
    }

    /// The `Props` literal of an element, built from its written properties
    /// in written order, so a later property overrides an earlier one exactly
    /// as it does in the interpreter.
    pub(super) fn props(
        &mut self,
        el: &'a ElementNode,
        role: Role,
        env: &Bindings<'a>,
    ) -> Result<String, Failure> {
        let refs: Vec<&'a Attr> = el.attrs.iter().collect();
        self.props_from(&refs, role, env)
    }

    pub(super) fn props_from(
        &mut self,
        attrs: &[&'a Attr],
        role: Role,
        env: &Bindings<'a>,
    ) -> Result<String, Failure> {
        let mut expanded = Vec::with_capacity(attrs.len());
        let mut seen = HashSet::new();
        expand_attr_refs(attrs, env, &mut expanded, &mut seen)?;
        let attrs = expanded.as_slice();
        let mut fields: Vec<(&'static str, String)> = Vec::new();
        let mut spacing: [Vec<String>; 2] = [Vec::new(), Vec::new()];
        let mut row = matches!(role, Role::Container("Row"));
        let mut has = [false; 2];
        for &attr in attrs {
            let name = attr.name.as_str();
            let unsupported = (attr.span, "unsupported native property");
            if let Some((margin, mask)) = sides(name) {
                if !matches!(role, Role::Container(_)) {
                    return Err(unsupported);
                }
                let value = self.length(attr, env)?;
                let step = if mask == [true; 4] {
                    format!("s = [{value}; 4];")
                } else {
                    let mut text = format!("{{ let v = {value};");
                    for (side, on) in mask.iter().enumerate() {
                        if *on {
                            let _ = write!(text, " s[{side}] = v;");
                        }
                    }
                    text.push_str(" }");
                    text
                };
                spacing[usize::from(margin)].push(step);
                continue;
            }
            match (name, role) {
                ("width", _) => {
                    let value = self.length(attr, env)?;
                    put(&mut fields, "width", format!("Some({value})"));
                }
                ("height", _) => {
                    let value = self.length(attr, env)?;
                    put(&mut fields, "height", format!("Some({value})"));
                }
                ("gap", Role::Container(_)) => {
                    let value = self.length(attr, env)?;
                    put(&mut fields, "gap", format!("Some({value})"));
                }
                ("grow", Role::Container(_) | Role::Spacer) => {
                    let value = self.length(attr, env)?;
                    put(&mut fields, "grow", value);
                    has[0] = true;
                }
                ("basis", Role::Container(_) | Role::Spacer) => {
                    let value = self.length(attr, env)?;
                    put(&mut fields, "basis", format!("Some({value})"));
                    has[1] = true;
                }
                ("align", Role::Container(_)) => {
                    let word = match token(prop(attr)?) {
                        Some("start") => "Start",
                        Some("center") => "Center",
                        Some("end") => "End",
                        Some("stretch") => "Stretch",
                        _ => return Err((attr.span, "expected start, center, end or stretch")),
                    };
                    put(&mut fields, "align", format!("Align::{word}"));
                }
                ("justify", Role::Container(_)) => {
                    let word = match token(prop(attr)?) {
                        Some("start") => "Start",
                        Some("center") => "Center",
                        Some("end") => "End",
                        Some("between") => "Between",
                        Some("around") => "Around",
                        Some("evenly") => "Evenly",
                        _ => {
                            return Err((
                                attr.span,
                                "expected start, center, end, between, around or evenly",
                            ));
                        }
                    };
                    put(&mut fields, "justify", format!("Justify::{word}"));
                }
                ("direction", Role::Container(_)) => {
                    row = match token(prop(attr)?) {
                        Some("row") => true,
                        Some("column") => false,
                        _ => return Err((attr.span, "expected row or column")),
                    };
                }
                ("bg", Role::Container(_) | Role::Button) => {
                    let value = self.color(attr, env)?;
                    put(&mut fields, "bg", format!("Some({value})"));
                }
                ("radius", Role::Container(_) | Role::Button) => {
                    let value = self.length(attr, env)?;
                    put(&mut fields, "radius", format!("[{value}; 4]"));
                }
                ("color", Role::Text | Role::Button) => {
                    let value = self.color(attr, env)?;
                    put(&mut fields, "color", format!("Some({value})"));
                }
                ("size", Role::Text | Role::Button) => {
                    let value = self.length(attr, env)?;
                    put(&mut fields, "size", format!("Some({value})"));
                }
                _ => return Err(unsupported),
            }
        }
        let mut literal = String::from("Props { ");
        if let Role::Container(shape) = role {
            let _ = write!(literal, "shape: Shape::{shape}, row: {row}, ");
        }
        if role == Role::Button && !fields.iter().any(|(name, _)| *name == "radius") {
            literal.push_str("radius: [10.0; 4], ");
        }
        if role == Role::Spacer {
            if !has[0] {
                literal.push_str("grow: 1.0, ");
            }
            if !has[1] {
                literal.push_str("basis: Some(0.0), ");
            }
        }
        for (margin, steps) in spacing.iter().enumerate() {
            if steps.is_empty() {
                continue;
            }
            let field = if margin == 0 {
                "padding: Some"
            } else {
                "margin: "
            };
            let _ = write!(literal, "{field}({{ let mut s = [0f32; 4]; ");
            for step in steps {
                let _ = write!(literal, "{step} ");
            }
            literal.push_str("s }), ");
        }
        for (name, body) in &fields {
            let _ = write!(literal, "{name}: {body}, ");
        }
        literal.push_str("..Props::DEFAULT }");
        Ok(literal)
    }
}

#[cfg(test)]
mod tests {
    use super::sides;

    #[test]
    fn sides_matches_supported_names() {
        for name in [
            "p", "pt", "pr", "pb", "pl", "m", "mt", "mr", "mb", "ml", "mx", "my",
        ] {
            assert!(sides(name).is_some(), "{name}");
        }
        for name in [
            "padding",
            "margin",
            "padding_top",
            "padding-top",
            "margin_x",
            "margin-vertical",
        ] {
            assert!(sides(name).is_none(), "{name}");
        }
    }
}
