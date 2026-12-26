//! Layout and paint properties of native nodes, lowered to plain data.
//!
//! Every property is evaluated inside the generated visitor, so a property
//! that reads state follows it on the next visit. A property the interpreter
//! accepts but this module does not is rejected, never ignored.
use super::expr::Kind;
use super::{Bindings, Failure, Lower};
use crate::Span;
use crate::interp::intrinsics::draws_itself;
use crate::interp::theme::{ShapeToken, resolve_typo};
use crate::parser::ast::{Attr, AttrKind, ElementNode, Expr, Member, StrPart};
use crate::symbol::Symbol;
use byard_core::controls;
use byard_core::text::TypeSpacing;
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
    TextField,
    /// A control that is all its own drawing: a switch, a checkbox, a slider.
    Drawn,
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

/// The word of the generated enum each keyword of `name` stands for.
type Words = &'static [(&'static str, &'static str)];

const ALIGN: Words = &[
    ("start", "Align::Start"),
    ("center", "Align::Center"),
    ("end", "Align::End"),
    ("stretch", "Align::Stretch"),
];
const LINES: Words = &[
    ("start", "TextAlign::Start"),
    ("center", "TextAlign::Center"),
    ("end", "TextAlign::End"),
    ("stretch", "TextAlign::Start"),
    ("justify", "TextAlign::Justify"),
];
const JUSTIFY: Words = &[
    ("start", "Justify::Start"),
    ("center", "Justify::Center"),
    ("end", "Justify::End"),
    ("between", "Justify::Between"),
    ("around", "Justify::Around"),
    ("evenly", "Justify::Evenly"),
];
const PLACE: Words = &[
    ("center", "Place::Center"),
    ("top_start", "Place::TopStart"),
    ("top_end", "Place::TopEnd"),
    ("bottom_start", "Place::BottomStart"),
    ("bottom_end", "Place::BottomEnd"),
    ("top", "Place::Top"),
    ("bottom", "Place::Bottom"),
    ("start", "Place::Start"),
    ("end", "Place::End"),
];
const DIRECTION: Words = &[("row", "true"), ("column", "false")];
const OVERFLOW: Words = &[("clip", "true"), ("ellipsis", "false")];
const INDICATOR: Words = &[("line", "true"), ("none", "false")];
const WEIGHT: Words = &[
    ("thin", "100u16"),
    ("regular", "400u16"),
    ("medium", "500u16"),
    ("bold", "700u16"),
];

/// How a `typo` sets text, each part as an expression.
struct Type {
    size: String,
    weight: String,
    line: String,
    tracking: String,
}

impl Type {
    /// Text of `size` pixels in no style of the theme.
    fn plain(size: String) -> Self {
        let spacing = TypeSpacing::default();
        Self {
            size,
            weight: "400u16".to_owned(),
            line: number(spacing.line),
            tracking: number(spacing.tracking),
        }
    }
}

fn number(value: f32) -> String {
    format!("{value:?}f32")
}

/// Record a field, replacing an earlier write of the same property.
fn put(fields: &mut Vec<(&'static str, String)>, name: &'static str, body: String) {
    if let Some(slot) = fields.iter_mut().find(|(have, _)| *have == name) {
        slot.1 = body;
    } else {
        fields.push((name, body));
    }
}

/// Whether `expr` is, or may turn out to be, more than one value.
fn is_quad(expr: &Expr) -> bool {
    match expr {
        Expr::Tuple(..) => true,
        Expr::Ternary { then, els, .. } => is_quad(then) || is_quad(els),
        _ => false,
    }
}

/// Whether an element draws nothing but the one element in it, so that how
/// faded it is can be left to that one.
fn only_carries(el: &ElementNode, attrs: &[&Attr]) -> bool {
    matches!(el.name.as_str(), "Box" | "Row" | "Column" | "ZStack")
        && matches!(el.children.as_slice(), [Member::Element(el)] if el.name.as_str() != "Spacer")
        && !attrs.iter().any(|a| draws_itself(a.name.as_str()))
}

impl<'a> Lower<'a> {
    /// The expression `leaf` makes of `expr`, or of each side of a `?:`.
    fn choose(
        &mut self,
        expr: &'a Expr,
        env: &Bindings<'a>,
        leaf: &mut dyn FnMut(&mut Self, &'a Expr) -> Result<String, Failure>,
    ) -> Result<String, Failure> {
        let Expr::Ternary {
            cond, then, els, ..
        } = expr
        else {
            return leaf(self, expr);
        };
        let cond = self.choice(cond, env)?;
        let then = self.choose(then, env, leaf)?;
        let els = self.choose(els, env, leaf)?;
        Ok(format!("(if {cond} {{ {then} }} else {{ {els} }})"))
    }

    fn choice(&mut self, cond: &'a Expr, env: &Bindings<'a>) -> Result<String, Failure> {
        let value = self.expressions.compile_in(cond, &env.values, None)?;
        if value.optional || value.kind != Kind::Bool {
            return Err((cond.span(), "expected a condition"));
        }
        Ok(self.expressions.code(value).to_owned())
    }

    /// A keyword property, by the words it may be.
    fn word(
        &mut self,
        attr: &'a Attr,
        words: Words,
        env: &Bindings<'a>,
    ) -> Result<String, Failure> {
        let span = attr.span;
        self.choose(prop(attr)?, env, &mut |_, expr| {
            let said = token(expr).and_then(|said| words.iter().find(|(word, _)| *word == said));
            let (_, meant) = said.ok_or((span, "expected one of the words of this property"))?;
            Ok((*meant).to_owned())
        })
    }

    /// A number as an `f32`, converted like the interpreter converts an
    /// integer or float length.
    fn number(&mut self, expr: &'a Expr, env: &Bindings<'a>) -> Result<String, Failure> {
        let value = self.expressions.compile_in(expr, &env.values, None)?;
        if value.optional || !matches!(value.kind, Kind::Int | Kind::Float) {
            return Err((expr.span(), "expected a numeric property"));
        }
        Ok(format!("(({}) as f32)", self.expressions.code(value)))
    }

    /// A property that an element may leave unsaid.
    fn length(&mut self, attr: &'a Attr, env: &Bindings<'a>) -> Result<String, Failure> {
        Ok(format!("Some({})", self.number(prop(attr)?, env)?))
    }

    fn color(&mut self, attr: &'a Attr, env: &Bindings<'a>) -> Result<String, Failure> {
        let value = self
            .expressions
            .compile_in(prop(attr)?, &env.values, None)?;
        if value.optional || value.kind != Kind::Int {
            return Err((attr.span, "expected a color"));
        }
        let code = self.expressions.code(value);
        Ok(format!("Some(byld_color({code}))"))
    }

    fn switch(&mut self, attr: &'a Attr, env: &Bindings<'a>) -> Result<String, Failure> {
        let value = self
            .expressions
            .compile_in(prop(attr)?, &env.values, None)?;
        if value.optional || value.kind != Kind::Bool {
            return Err((attr.span, "expected a boolean property"));
        }
        Ok(self.expressions.code(value).to_owned())
    }

    /// The four sides a `p` or an `m` stands for: one length for all, the
    /// vertical and the horizontal one, all four, or the ones it names.
    fn spacing(&mut self, expr: &'a Expr, env: &Bindings<'a>) -> Result<String, Failure> {
        if !is_quad(expr) {
            return Ok(format!("[{}; 4]", self.number(expr, env)?));
        }
        self.choose(expr, env, &mut |this, expr| {
            let Expr::Tuple(args, span) = expr else {
                return Ok(format!("[{}; 4]", this.number(expr, env)?));
            };
            let mut sides = [None; 4];
            let mut values = Vec::with_capacity(4);
            for (at, arg) in args.iter().enumerate() {
                let on: &[usize] = match (arg.name.as_ref().map(Symbol::as_str), args.len()) {
                    (Some("top"), _) => &[0],
                    (Some("right"), _) => &[1],
                    (Some("bottom"), _) => &[2],
                    (Some("left"), _) => &[3],
                    (Some("vertical"), _) => &[0, 2],
                    (Some("horizontal"), _) => &[1, 3],
                    (None, 2) => &[[0, 2], [1, 3]][at],
                    (None, 4) => &[[0], [1], [2], [3]][at],
                    _ => return Err((*span, "expected two or four sides, or their names")),
                };
                values.push(this.number(&arg.value, env)?);
                for &side in on {
                    sides[side] = Some(at);
                }
            }
            let side = |at: Option<usize>| at.map_or("0.0f32", |at| values[at].as_str());
            let [top, right, bottom, left] = sides.map(side);
            Ok(format!("[{top}, {right}, {bottom}, {left}]"))
        })
    }

    /// The four corners a `radius` stands for.
    fn corners(&mut self, expr: &'a Expr, env: &Bindings<'a>) -> Result<String, Failure> {
        self.choose(expr, env, &mut |this, expr| {
            if let Some(ShapeToken::Corners(radii)) = this
                .theme_token(expr, env)
                .and_then(|token| this.expressions.theme.shape(token))
            {
                return Ok(format!("{radii:?}"));
            }
            let Expr::Tuple(args, span) = expr else {
                return Ok(format!("[{}; 4]", this.number(expr, env)?));
            };
            if args.len() != 4 || args.iter().any(|arg| arg.name.is_some()) {
                return Err((*span, "expected a radius for each of the four corners"));
            }
            let mut out = String::from("[");
            for arg in args {
                let _ = write!(out, "{}, ", this.number(&arg.value, env)?);
            }
            out.push(']');
            Ok(out)
        })
    }

    /// The name in `t.name`, for `t` the theme.
    fn theme_token<'e>(&self, expr: &'e Expr, env: &Bindings<'a>) -> Option<&'e str> {
        let Expr::Member { base, field, .. } = expr else {
            return None;
        };
        let Expr::Ident(name, _) = base.as_ref() else {
            return None;
        };
        let theme = env.values.get(name)?;
        (theme.kind == Kind::Theme).then(|| field.as_str())
    }

    /// How a `typo` sets text: a style of the theme, by its name or through
    /// the theme, or a size.
    fn typo(&mut self, expr: &'a Expr, env: &Bindings<'a>) -> Result<Type, Failure> {
        if let Expr::Ternary {
            cond, then, els, ..
        } = expr
        {
            let cond = self.choice(cond, env)?;
            let (then, els) = (self.typo(then, env)?, self.typo(els, env)?);
            let either = |then, els| format!("(if {cond} {{ {then} }} else {{ {els} }})");
            return Ok(Type {
                size: either(then.size, els.size),
                weight: either(then.weight, els.weight),
                line: either(then.line, els.line),
                tracking: either(then.tracking, els.tracking),
            });
        }
        let token = match expr {
            Expr::Ident(name, _) if env.values.get(name).is_none() => Some(name.as_str()),
            _ => self.theme_token(expr, env),
        };
        let Some(token) = token else {
            return Ok(Type::plain(self.number(expr, env)?));
        };
        let theme = self.expressions.theme;
        let Some(style) = theme.typo(token) else {
            let size = resolve_typo(token)
                .ok_or((expr.span(), "the theme has no text style of this name"))?;
            return Ok(Type::plain(number(size.trunc())));
        };
        if style.family.as_deref().is_some_and(|f| theme.has_font(f)) {
            return Err((expr.span(), FONTS));
        }
        let spacing = style.spacing();
        Ok(Type {
            size: number(style.size.trunc()),
            weight: format!("{}u16", style.weight.axis()),
            line: number(spacing.line),
            tracking: number(spacing.tracking),
        })
    }

    fn weight(&mut self, attr: &'a Attr, env: &Bindings<'a>) -> Result<String, Failure> {
        self.choose(prop(attr)?, env, &mut |this, expr| {
            let bound = matches!(expr, Expr::Ident(name, _) if env.values.get(name).is_some());
            let said = token(expr).filter(|_| !bound);
            if let Some((_, axis)) = WEIGHT.iter().find(|(word, _)| said == Some(*word)) {
                return Ok((*axis).to_owned());
            }
            let value = this.number(expr, env)?;
            Ok(format!("({value}.round().clamp(100.0, 900.0) as u16)"))
        })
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
        self.props_from(&refs, role, el, env)
    }

    /// [`props`](Self::props) of the attributes that are not the element's
    /// own business.
    pub(super) fn props_from(
        &mut self,
        attrs: &[&'a Attr],
        role: Role,
        el: &ElementNode,
        env: &Bindings<'a>,
    ) -> Result<String, Failure> {
        let mut expanded = Vec::with_capacity(attrs.len());
        let mut seen = HashSet::new();
        expand_attr_refs(attrs, env, &mut expanded, &mut seen)?;
        let attrs = expanded.as_slice();
        let mut fields: Vec<(&'static str, String)> = Vec::new();
        let mut spacing: [Vec<String>; 2] = [Vec::new(), Vec::new()];
        let theme = self.expressions.theme;
        let around = match role {
            Role::Button => {
                let (tall, wide) = theme.button_padding;
                Some([tall, wide, tall, wide])
            }
            Role::TextField => Some([0.0, 0.0, 0.0, controls::PAD]),
            _ => None,
        };
        match role {
            Role::Container(shape) => {
                put(&mut fields, "shape", format!("Shape::{shape}"));
                if shape == "Row" {
                    put(&mut fields, "row", "true".to_owned());
                }
                if matches!(el.name.as_str(), "Clip" | "NavStack" | "NavHost") {
                    put(&mut fields, "cut", "Some([0.0; 4])".to_owned());
                }
                if el.name.as_str() == "Clip" {
                    put(&mut fields, "align", "Align::Start".to_owned());
                }
                if only_carries(el, attrs) {
                    put(&mut fields, "carries", "true".to_owned());
                }
            }
            Role::Button => {
                put(&mut fields, "align", "Align::Center".to_owned());
                put(&mut fields, "justify", "Justify::Center".to_owned());
                let min = ["width", "height"].map(|axis| {
                    if attrs.iter().any(|a| a.name.as_str() == axis) {
                        "None".to_owned()
                    } else {
                        format!("Some({})", number(theme.button_min_size))
                    }
                });
                for (field, least) in ["min_width", "min_height"].into_iter().zip(min) {
                    put(&mut fields, field, least);
                }
            }
            Role::Spacer => {
                put(&mut fields, "grow", "1.0".to_owned());
                put(&mut fields, "basis", "Some(0.0)".to_owned());
            }
            Role::Text | Role::TextField | Role::Drawn => {}
        }
        if matches!(role, Role::Text | Role::Button | Role::TextField) {
            self.lettering(attrs, role, el.span, env, &mut fields)?;
        }
        for &attr in attrs {
            let name = attr.name.as_str();
            if let Some((margin, mask)) = sides(name) {
                let step = if mask == [true; 4] {
                    format!("s = {};", self.spacing(prop(attr)?, env)?)
                } else {
                    let mut text = format!("{{ let v = {};", self.number(prop(attr)?, env)?);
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
            self.property(attr, role, env, &mut fields)?;
        }
        let mut literal = String::from("Props { ");
        for (steps, field, from) in [
            (&spacing[0], "padding", around),
            (&spacing[1], "margin", None),
        ] {
            if steps.is_empty() {
                if let Some(from) = from {
                    let _ = write!(literal, "{field}: {from:?}, ");
                }
                continue;
            }
            // One that says all four needs nothing from before it.
            if let [only] = steps.as_slice()
                && let Some(all) = only.strip_prefix("s = ").and_then(|s| s.strip_suffix(';'))
            {
                let _ = write!(literal, "{field}: {all}, ");
                continue;
            }
            let from = from.unwrap_or_default();
            let _ = write!(
                literal,
                "{field}: {{ let mut s: [f32; 4] = {from:?}; {} s }}, ",
                steps.join(" ")
            );
        }
        for (name, body) in &fields {
            let _ = write!(literal, "{name}: {body}, ");
        }
        literal.push_str("..Props::DEFAULT }");
        Ok(literal)
    }

    /// The font size, the weight and the spacing of an element with text.
    fn lettering(
        &mut self,
        attrs: &[&'a Attr],
        role: Role,
        span: Span,
        env: &Bindings<'a>,
        fields: &mut Vec<(&'static str, String)>,
    ) -> Result<(), Failure> {
        let theme = self.expressions.theme;
        let written = attrs.iter().find(|a| a.name.as_str() == "typo");
        let Some(&typo) = written else {
            // What names no font is in the one the theme gives its body.
            let body = theme.typo("body").and_then(|style| style.family.as_deref());
            if body.is_some_and(|family| theme.has_font(family)) {
                return Err((span, FONTS));
            }
            if role != Role::TextField {
                put(fields, "size", number(theme.font_size));
            }
            return Ok(());
        };
        let set = self.typo(prop(typo)?, env)?;
        put(fields, "size", set.size);
        put(fields, "weight", set.weight);
        put(fields, "line", set.line);
        put(fields, "tracking", set.tracking);
        Ok(())
    }

    /// Any property but a spacing.
    fn property(
        &mut self,
        attr: &'a Attr,
        role: Role,
        env: &Bindings<'a>,
        fields: &mut Vec<(&'static str, String)>,
    ) -> Result<(), Failure> {
        let mut set = |name, body| put(fields, name, body);
        let labelled = matches!(role, Role::Text | Role::Button);
        match attr.name.as_str() {
            "width" => set("width", self.length(attr, env)?),
            "height" => set("height", self.length(attr, env)?),
            "min_width" => set("min_width", self.length(attr, env)?),
            "min_height" => set("min_height", self.length(attr, env)?),
            "max_width" => set("max_width", self.length(attr, env)?),
            "max_height" => set("max_height", self.length(attr, env)?),
            "gap" => set("gap", self.number(prop(attr)?, env)?),
            "row_gap" => set("row_gap", self.length(attr, env)?),
            "grow" => set("grow", self.number(prop(attr)?, env)?),
            "basis" => set("basis", self.length(attr, env)?),
            "shrink" => set("shrink", self.length(attr, env)?),
            "align" => {
                if labelled {
                    set("text_align", self.word(attr, LINES, env)?);
                }
                if role != Role::Text {
                    set("align", self.word(attr, ALIGN, env)?);
                }
            }
            "align_self" => {
                let word = self.word(attr, ALIGN, env)?;
                set("align_self", format!("Some({word})"));
            }
            "justify" => set("justify", self.word(attr, JUSTIFY, env)?),
            "direction" => set("row", self.word(attr, DIRECTION, env)?),
            "alignment" => set("place", self.word(attr, PLACE, env)?),
            "wrap" => {
                let on = self.switch(attr, env)?;
                set(if labelled { "text_wrap" } else { "wrap" }, on);
            }
            "bg" => set("bg", self.color(attr, env)?),
            "radius" => set("radius", self.corners(prop(attr)?, env)?),
            "rrect" => {
                let corners = self.corners(prop(attr)?, env)?;
                set("cut", format!("Some({corners})"));
            }
            "smooth" => set("smooth", self.number(prop(attr)?, env)?),
            "border" => set("border", self.color(attr, env)?),
            "border_width" => set("border_width", self.number(prop(attr)?, env)?),
            "opacity" => set("opacity", self.number(prop(attr)?, env)?),
            "color" => set("color", self.color(attr, env)?),
            "size" => set("size", self.number(prop(attr)?, env)?),
            "weight" => set("weight", self.weight(attr, env)?),
            "max_lines" => {
                let most = self.number(prop(attr)?, env)?;
                set("max_lines", format!("({most}.max(1.0) as u16)"));
            }
            "overflow" => set("clip", self.word(attr, OVERFLOW, env)?),
            "text_align" => set("text_align", self.word(attr, LINES, env)?),
            "placeholder_color" => set("hint", self.color(attr, env)?),
            "selection" => set("selection", self.color(attr, env)?),
            "indicator" => set("indicator", self.word(attr, INDICATOR, env)?),
            "typo" => {}
            "font" => return Err((attr.span, FONTS)),
            _ => return Err((attr.span, "unsupported native property")),
        }
        Ok(())
    }
}

const FONTS: &str = "the project's own fonts are not supported in native views";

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
