//! Layout and paint properties of native nodes, lowered to plain data.
//!
//! Every property is evaluated inside the generated visitor, so a property
//! that reads state follows it on the next visit. A property the interpreter
//! accepts but this module does not is rejected, never ignored.
use super::area::State;
use super::effects::{self, Course, Parts};
use super::expr::Kind;
use super::{Bindings, Failure, Lower};
use crate::interp::anim::is_keyframes_call;
use crate::interp::intrinsics::{draws_itself, is_measured};
use crate::interp::theme::{ShapeToken, resolve_typo};
use crate::parser::ast::{Arg, Attr, AttrKind, ElementNode, Expr, Member, StateBlock, StrPart};
use crate::symbol::Symbol;
use byard_core::controls;
use byard_core::text::TypeSpacing;
use std::collections::HashSet;
use std::fmt::Write as _;
use std::rc::Rc;

type Given<'a> = (&'a Attr, Rc<Bindings<'a>>);

/// Attributes evaluated in the caller's scope, only for the roots of the call.
pub(super) struct Call<'a> {
    roots: Vec<&'a ElementNode>,
    aliases: Vec<(usize, &'a Symbol)>,
    given: Vec<Given<'a>>,
}

fn roots<'a>(members: &'a [Member], out: &mut Vec<&'a ElementNode>) {
    for member in members {
        match member {
            Member::Element(el) => out.push(el),
            Member::When { then, els, .. } => {
                roots(then, out);
                if let Some(other) = els {
                    roots(other, out);
                }
            }
            Member::For { body, .. } => roots(body, out),
            _ => {}
        }
    }
}

impl<'a> Lower<'a> {
    pub(super) fn anchor_aliases(&self, el: &ElementNode) -> &[(usize, &'a Symbol)] {
        self.layouts
            .iter()
            .rev()
            .find(|call| call.roots.iter().any(|&root| std::ptr::eq(root, el)))
            .map_or(&[], |call| &call.aliases)
    }

    pub(super) fn given_layout(&self, el: &ElementNode) -> Vec<Given<'a>> {
        self.layouts
            .iter()
            .rev()
            .find(|call| call.roots.iter().any(|&root| std::ptr::eq(root, el)))
            .map(|call| {
                call.given
                    .iter()
                    .map(|(attr, env)| (*attr, Rc::clone(env)))
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(super) fn call_layout(
        &mut self,
        el: &'a ElementNode,
        view: &'a super::ViewDecl,
        parent: &Bindings<'a>,
    ) -> Result<(), Failure> {
        let inherited = self.given_layout(el);
        let mut aliases = self.anchor_aliases(el).to_vec();
        if let Some(name) = el.anchor_name.as_ref() {
            aliases.push((self.stack.len() - 1, name));
        }
        if inherited.is_empty() && el.attrs.is_empty() && aliases.is_empty() {
            return Ok(());
        }
        let mut given: Vec<Given<'a>> = Vec::new();
        let mut caller = None;
        for attr in &el.attrs {
            if !crate::interp::intrinsics::VIEW_CALL_LAYOUT.contains(&attr.name.as_str())
                || attr.axis.is_some()
                || !matches!(attr.kind, AttrKind::Prop { .. })
            {
                return Err((
                    attr.span,
                    "expected a layout property on the component call",
                ));
            }
            if inherited.iter().any(|(outer, _)| outer.name == attr.name) {
                continue;
            }
            if given.iter().any(|(had, _)| had.name == attr.name) {
                return Err((attr.span, "repeated layout property"));
            }
            let env = caller.get_or_insert_with(|| Rc::new(parent.snapshot()));
            given.push((attr, Rc::clone(env)));
        }
        given.extend(inherited);
        for (attr, _) in &given {
            if view.params.iter().any(|p| p.name == attr.name) {
                return Err((attr.span, "pass the component parameter in parentheses"));
            }
        }
        let mut call = Call {
            roots: Vec::new(),
            aliases,
            given,
        };
        roots(&view.body, &mut call.roots);
        if !call.aliases.is_empty() {
            let [root] = call.roots.as_slice() else {
                return Err((el.span, "a named component needs a single layout root"));
            };
            if !view
                .body
                .iter()
                .any(|member| matches!(member, Member::Element(node) if std::ptr::eq(node, *root)))
                || !(matches!(
                    root.name.as_str(),
                    "Text"
                        | "TextField"
                        | "Button"
                        | "Box"
                        | "Column"
                        | "Row"
                        | "ZStack"
                        | "Grid"
                        | "Clip"
                        | "ScrollView"
                ) || self.program.views.iter().any(|v| v.name == root.name))
            {
                return Err((el.span, "unsupported layout root for a named component"));
            }
        }
        self.layouts.push(call);
        Ok(())
    }
}

/// The style `expr` is the name of.
fn named<'a>(expr: &Expr, env: &Bindings<'a>) -> Result<(&'a Symbol, &'a Expr), Failure> {
    let known = match expr {
        Expr::Ident(name, _) => env.styles.get_key_value(name),
        _ => None,
    };
    let known = known.map(|(&name, &style)| (name, style));
    known.ok_or((expr.span(), "unsupported native style expression"))
}

/// Whether a style is written in full, or by the name of one that is.
pub(super) fn check_style_expr<'a>(
    expr: &'a Expr,
    env: &Bindings<'a>,
    seen: &mut HashSet<&'a Symbol>,
) -> Result<(), Failure> {
    match expr {
        Expr::StyleValue { attrs, .. } => {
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
        _ => {
            let (name, target) = named(expr, env)?;
            if !seen.insert(name) {
                return Err((expr.span(), "recursive style definition"));
            }
            let result = check_style_expr(target, env, seen);
            seen.remove(name);
            result
        }
    }
}

/// The attributes of an element with those of its styles among them.
#[derive(Default)]
pub(super) struct Written<'a> {
    pub attrs: Vec<&'a Attr>,
    pub blocks: Vec<&'a StateBlock>,
}

impl<'a> Written<'a> {
    /// Takes an attribute, in the place of an earlier one of its name.
    fn put(&mut self, attr: &'a Attr) {
        let same = |had: &&mut &'a Attr| had.name == attr.name && had.axis == attr.axis;
        match self.attrs.iter_mut().find(same) {
            Some(had) => *had = attr,
            None => self.attrs.push(attr),
        }
    }

    fn style(
        &mut self,
        expr: &'a Expr,
        env: &Bindings<'a>,
        seen: &mut HashSet<&'a Symbol>,
    ) -> Result<(), Failure> {
        match expr {
            Expr::StyleValue { attrs, states, .. } => {
                self.all(&attrs.iter().collect::<Vec<_>>(), env, seen)?;
                self.blocks.extend(states);
                Ok(())
            }
            Expr::Merge { left, right, .. } => {
                self.style(left, env, seen)?;
                self.style(right, env, seen)
            }
            _ => {
                let (name, target) = named(expr, env)?;
                if !seen.insert(name) {
                    return Err((expr.span(), "recursive style definition"));
                }
                let result = self.style(target, env, seen);
                seen.remove(name);
                result
            }
        }
    }

    /// The styles first, in the order they are written, and what the element
    /// says itself over them.
    pub(super) fn all(
        &mut self,
        attrs: &[&'a Attr],
        env: &Bindings<'a>,
        seen: &mut HashSet<&'a Symbol>,
    ) -> Result<(), Failure> {
        for attr in attrs {
            if let AttrKind::Spread { value } = &attr.kind {
                self.style(value, env, seen)?;
            }
        }
        for attr in attrs {
            if !matches!(attr.kind, AttrKind::Spread { .. }) {
                self.put(attr);
            }
        }
        Ok(())
    }
}

/// What an element is drawn by, as code.
pub(super) struct Drawn {
    /// The statements that go before it.
    before: String,
    /// Its `Props`.
    props: String,
}

impl Drawn {
    /// The statements that send `node`, which is given a reference to its
    /// `Props`.
    pub(super) fn sent(self, node: impl FnOnce(&str) -> String) -> String {
        let mut out = self.before;
        out.push_str(&effects::apart(&self.props, node));
        out
    }
}

/// What is not a field of its `Props`, or not one yet.
#[derive(Default)]
struct Drawing {
    /// The steps that make its padding and its margin.
    spacing: [Vec<String>; 2],
    /// The fields of its `Effects`.
    effects: Vec<(&'static str, String)>,
    /// The statements that send its shadows.
    shadows: String,
    lit: super::light::Lit,
}

/// The element a property list belongs to.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Role {
    Container(&'static str),
    Text,
    Button,
    Image,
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
const LAYOUT_DIR: Words = &[("ltr", "Some(false)"), ("rtl", "Some(true)")];
const OVERFLOW: Words = &[("clip", "true"), ("ellipsis", "false")];
const INDICATOR: Words = &[("line", "true"), ("none", "false")];
const FIT: Words = &[
    ("fill", "ImageFit::Fill"),
    ("contain", "ImageFit::Contain"),
    ("cover", "ImageFit::Cover"),
    ("none", "ImageFit::None"),
];
const WEIGHT: Words = &[
    ("thin", "100u16"),
    ("regular", "400u16"),
    ("medium", "500u16"),
    ("bold", "700u16"),
];

/// How a `typo` sets text, each part as an expression.
pub(super) struct Type {
    pub(super) family: String,
    pub(super) size: String,
    pub(super) weight: String,
    pub(super) line: String,
    pub(super) tracking: String,
}

impl Type {
    /// Text of `size` pixels in no style of the theme.
    fn plain(size: String) -> Self {
        let spacing = TypeSpacing::default();
        Self {
            size,
            family: "None".into(),
            weight: "400u16".to_owned(),
            line: number(spacing.line),
            tracking: number(spacing.tracking),
        }
    }
}

pub(super) fn number(value: f32) -> String {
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

/// Whether `attr` gives a font its axes, and one is the weight.
fn weighs(attr: &Attr) -> bool {
    let AttrKind::Prop {
        value: Expr::Tuple(axes, _),
    } = &attr.kind
    else {
        return false;
    };
    let weight = |axis: &Arg| {
        axis.name
            .as_ref()
            .is_some_and(|name| name.as_str() == "wght")
    };
    attr.name.as_str() == "variations" && axes.iter().any(weight)
}

/// [`put`], while `cond` is so: what was there stands for when it is not, or
/// `default` when nothing was.
pub(super) fn put_while(
    fields: &mut Vec<(&'static str, String)>,
    name: &'static str,
    body: String,
    cond: Option<&str>,
    default: String,
) {
    let body = match cond {
        None => body,
        Some(cond) => {
            let had = fields.iter().find(|(have, _)| *have == name);
            let had = had.map_or(default, |(_, had)| had.to_owned());
            format!("(if {cond} {{ {body} }} else {{ {had} }})")
        }
    };
    put(fields, name, body);
}

/// Whether `expr` is, or may turn out to be, more than one value.
fn is_quad(expr: &Expr) -> bool {
    match expr {
        Expr::Tuple(..) => true,
        Expr::Ternary { then, els, .. } => is_quad(then) || is_quad(els),
        _ => false,
    }
}

/// Whether an element is only around the one element in it, so that how faded
/// it is can be left to that one while it draws nothing itself.
fn only_carries(el: &ElementNode, env: &Bindings<'_>) -> bool {
    // A slot occupies one position in the source but can expand to siblings.
    let children = match el.children.as_slice() {
        [Member::Element(child)] if env.slots.contains_key(&child.name) => env
            .slots
            .get(&child.name)
            .copied()
            .flatten()
            .map_or(&[][..], |(members, _)| members),
        children => children,
    };
    matches!(el.name.as_str(), "Box" | "Row" | "Column" | "ZStack")
        && matches!(children, [Member::Element(el)] if el.name.as_str() != "Spacer")
}

impl<'a> Lower<'a> {
    /// The expression `leaf` makes of `expr`, or of each side of a `?:`.
    pub(super) fn choose(
        &mut self,
        expr: &'a Expr,
        env: &Bindings<'a>,
        leaf: &mut dyn FnMut(&mut Self, &'a Expr) -> Result<String, Failure>,
    ) -> Result<String, Failure> {
        let Expr::Ternary {
            cond,
            then,
            els,
            span,
        } = expr
        else {
            return leaf(self, expr);
        };
        let exhaustive = self.expressions.is_exhaustive_match(*span)
            && matches!(els.as_ref(), Expr::Ident(name, at) if name.as_str() == "none" && at == span);
        if exhaustive {
            return self.choose(then, env, leaf);
        }
        let cond = self.choice(cond, env)?;
        let then = self.choose(then, env, leaf)?;
        let els = self.choose(els, env, leaf)?;
        Ok(format!("(if {cond} {{ {then} }} else {{ {els} }})"))
    }

    pub(super) fn choice(&mut self, cond: &'a Expr, env: &Bindings<'a>) -> Result<String, Failure> {
        let value = self.expressions.compile_in(cond, &env.values, None)?;
        if value.optional || value.kind != Kind::Bool {
            return Err((cond.span(), "expected a condition"));
        }
        Ok(self.expressions.code(value).to_owned())
    }

    /// A keyword property, by the words it may be.
    pub(super) fn word(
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
    pub(super) fn number(&mut self, expr: &'a Expr, env: &Bindings<'a>) -> Result<String, Failure> {
        self.number_or(expr, None, env)
    }

    /// Like [`number`](Self::number), falling back to `unsaid` when an optional
    /// numeric expression (such as `Float.round()`) evaluates to `none`.
    pub(super) fn number_or(
        &mut self,
        expr: &'a Expr,
        unsaid: Option<&str>,
        env: &Bindings<'a>,
    ) -> Result<String, Failure> {
        if let Expr::Animated { value, .. } = expr {
            let mover = self.alone(expr, env)?;
            return self.one(value, mover.as_ref(), env);
        }
        if is_keyframes_call(expr) {
            return Ok(format!("({})[0]", self.steps(expr, Some(Parts::One), env)?));
        }
        let value = self.expressions.compile_in(expr, &env.values, None)?;
        if !matches!(value.kind, Kind::Int | Kind::Float) {
            return Err((expr.span(), "expected a numeric property"));
        }
        if value.optional {
            let Some(fallback) = unsaid else {
                return Err((expr.span(), "expected a numeric property"));
            };
            return Ok(format!(
                "(({}).map_or({fallback}, |_v| _v as f32))",
                self.expressions.code(value)
            ));
        }
        Ok(format!("(({}) as f32)", self.expressions.code(value)))
    }

    /// A number of an element, on its way if it is on one.
    fn amount(
        &mut self,
        attr: &'a Attr,
        course: &Course<'a>,
        env: &Bindings<'a>,
    ) -> Result<String, Failure> {
        let (value, mover) = self.said(attr, course, env)?;
        self.one(value, mover.as_deref(), env)
    }

    /// An [`amount`](Self::amount) that is as if it was not written, `unsaid`, when
    /// what it reads is nothing.
    pub(super) fn amount_or(
        &mut self,
        attr: &'a Attr,
        course: &Course<'a>,
        env: &Bindings<'a>,
        unsaid: &str,
    ) -> Result<String, Failure> {
        let (value, mover) = self.said(attr, course, env)?;
        if mover.is_none() && !is_keyframes_call(value) {
            let read = self.expressions.compile_in(value, &env.values, None)?;
            if read.optional && matches!(read.kind, Kind::Int | Kind::Float) {
                let read = self.expressions.code(read);
                return Ok(format!("({read}).map_or({unsaid}, |v| v as f32)"));
            }
        }
        self.one(value, mover.as_deref(), env)
    }

    /// A property that an element may leave unsaid.
    fn length(
        &mut self,
        attr: &'a Attr,
        course: &Course<'a>,
        env: &Bindings<'a>,
    ) -> Result<String, Failure> {
        let (value, mover) = self.said(attr, course, env)?;
        if mover.is_none() {
            return self.choose(value, env, &mut |this, value| match token(value) {
                Some("none") => Ok("None".to_owned()),
                _ => match this.maybe(value, env)? {
                    Some(code) => Ok(format!("({code}).map(|v| v as f32)")),
                    None => Ok(format!("Some({})", this.number(value, env)?)),
                },
            });
        }
        Ok(format!("Some({})", self.one(value, mover.as_deref(), env)?))
    }

    pub(super) fn color(
        &mut self,
        attr: &'a Attr,
        course: &Course<'a>,
        env: &Bindings<'a>,
    ) -> Result<String, Failure> {
        let (value, mover) = self.said(attr, course, env)?;
        if mover.is_none()
            && let Some(code) = self.maybe(value, env)?
        {
            return Ok(format!("({code}).map(byld_color)"));
        }
        let color = self.packed(value, mover.as_deref(), env)?;
        Ok(format!("Some(byld_color({color}))"))
    }

    /// The code of a number that may be none, as one read from a list is: the
    /// property is as if it was not written then.
    fn maybe(&mut self, expr: &'a Expr, env: &Bindings<'a>) -> Result<Option<String>, Failure> {
        if !matches!(
            expr,
            Expr::Index { .. } | Expr::Ident(..) | Expr::Member { .. }
        ) {
            return Ok(None);
        }
        let value = self.expressions.compile_in(expr, &env.values, None)?;
        let number = matches!(value.kind, Kind::Int | Kind::Float);
        Ok((value.optional && number).then(|| self.expressions.code(value).to_owned()))
    }

    fn rounded(
        &mut self,
        attr: &'a Attr,
        course: &Course<'a>,
        env: &Bindings<'a>,
    ) -> Result<String, Failure> {
        let (value, mover) = self.said(attr, course, env)?;
        let corners = self.corners(value, env)?;
        self.moved(mover.as_deref(), Parts::Quad, corners, env)
    }

    pub(super) fn switch(&mut self, attr: &'a Attr, env: &Bindings<'a>) -> Result<String, Failure> {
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

    /// Keep just the families the emitted view uses. Aliases of one face share its byte string.
    pub(super) fn font_slot(&mut self, family: &str) -> Option<usize> {
        let theme = self.expressions.theme;
        let font = theme.font(family)?;
        let fonts = &mut self.model.fonts;
        if let Some(slot) = fonts.iter().position(|name| {
            theme
                .font(name)
                .is_some_and(|known| known.resolved == font.resolved && known.bytes == font.bytes)
        }) {
            return Some(slot);
        }
        fonts.push(family.to_owned());
        Some(fonts.len() - 1)
    }

    /// How a `typo` sets text: a style of the theme, by its name or through
    /// the theme, or a size.
    pub(super) fn typo(&mut self, expr: &'a Expr, env: &Bindings<'a>) -> Result<Type, Failure> {
        if let Expr::Ternary {
            cond, then, els, ..
        } = expr
        {
            let cond = self.choice(cond, env)?;
            let (then, els) = (self.typo(then, env)?, self.typo(els, env)?);
            let either = |then, els| format!("(if {cond} {{ {then} }} else {{ {els} }})");
            return Ok(Type {
                family: either(then.family, els.family),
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
        let family = style
            .family
            .as_deref()
            .or_else(|| theme.typo("body")?.family.as_deref())
            .and_then(|name| self.font_slot(name));
        let spacing = style.spacing();
        Ok(Type {
            family: format!("{family:?}"),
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
            let value = this.number_or(expr, Some("400.0"), env)?;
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
    ) -> Result<Drawn, Failure> {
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
    ) -> Result<Drawn, Failure> {
        let mut out = Written::default();
        out.all(attrs, env, &mut HashSet::new())?;
        if let Some(block) = out.blocks.first() {
            return Err((
                block.span,
                "style state blocks are not supported on this element in native views",
            ));
        }
        self.props_in(&out.attrs, &[], role, el, env)
    }

    /// The `Props` literal of `attrs`, with what each of `states` says over
    /// them while it is so.
    pub(super) fn props_in(
        &mut self,
        attrs: &[&'a Attr],
        states: &[State<'a>],
        role: Role,
        el: &ElementNode,
        env: &Bindings<'a>,
    ) -> Result<Drawn, Failure> {
        let mut fields: Vec<(&'static str, String)> = Vec::new();
        let mut drawing = Drawing::default();
        let theme = self.expressions.theme;
        let given = self.given_layout(el);
        let around = match role {
            Role::Button => {
                let (tall, wide) = theme.button_padding;
                Some([tall, wide, tall, wide])
            }
            Role::TextField => {
                let multi = el.attrs.iter().any(|a| {
                    matches!(a.name.as_str(), "lines" | "min_lines" | "max_lines")
                        && !matches!(
                            &a.kind,
                            AttrKind::Prop {
                                value: Expr::IntLit(1, _),
                            }
                        )
                });
                let pad_y = if multi { 8.0 } else { 0.0 };
                Some([pad_y, 0.0, pad_y, controls::PAD])
            }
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
                if shape == "ScrollView" {
                    let axes = super::scroll::axes(attrs)?;
                    put(&mut fields, "scrolls", format!("{axes:?}"));
                    // What is scrolled to sideways is as wide as it is.
                    if axes[0] {
                        put(&mut fields, "align", "Align::Start".to_owned());
                    }
                }
                let draws = |attr: &Attr| draws_itself(attr.name.as_str());
                if only_carries(el, env) && !attrs.iter().any(|attr| draws(attr)) {
                    let mut carries = "true".to_owned();
                    for state in states.iter().filter(|s| s.attrs.iter().any(draws)) {
                        let _ = write!(carries, " && !({})", state.cond);
                    }
                    put(&mut fields, "carries", carries);
                }
            }
            Role::Button => {
                put(&mut fields, "shape", "Shape::Button".to_owned());
                put(&mut fields, "align", "Align::Center".to_owned());
                put(&mut fields, "justify", "Justify::Center".to_owned());
                let sized = states.iter().flat_map(|state| state.attrs);
                let mut sized = sized.filter(|a| matches!(a.name.as_str(), "width" | "height"));
                if let Some(attr) = sized.find(|a| attrs.iter().all(|had| had.name != a.name)) {
                    return Err((
                        attr.span,
                        "a button that is sized in a state is sized out of it too in native views",
                    ));
                }
                let mut said = states.iter().flat_map(|state| state.attrs);
                let letters = |a: &&Attr| {
                    matches!(
                        a.name.as_str(),
                        "size" | "typo" | "weight" | "tracking" | "line_height"
                    )
                };
                if let Some(attr) = said.find(letters) {
                    return Err((
                        attr.span,
                        "a state of a button changes its colours and its box, not its lettering",
                    ));
                }
                let min = ["width", "height"].map(|axis| {
                    if attrs.iter().any(|a| a.name.as_str() == axis)
                        || given.iter().any(|(a, _)| a.name.as_str() == axis)
                    {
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
            Role::Drawn if el.name.as_str() == "VectorIcon" => {
                put(&mut fields, "size", "24.0".to_owned());
            }
            Role::Text | Role::TextField | Role::Drawn | Role::Image => {}
        }
        if matches!(role, Role::Text | Role::Button | Role::TextField) {
            self.lettering(attrs, states, role, env, &mut fields)?;
        }
        let mut done: Vec<(&Symbol, Option<&Symbol>)> = Vec::new();
        for attr in attrs
            .iter()
            .copied()
            .chain(states.iter().flat_map(|state| state.attrs))
        {
            if attr.axis.is_none() && given.iter().any(|(outer, _)| outer.name == attr.name) {
                if states
                    .iter()
                    .any(|s| s.attrs.iter().any(|a| a.name == attr.name))
                {
                    return Err((attr.span, "a layout override conflicts with a state"));
                }
                continue;
            }
            let called = (&attr.name, attr.axis.as_ref());
            if done.contains(&called) {
                continue;
            }
            done.push(called);
            let same = |had: &&'a Attr| (&had.name, had.axis.as_ref()) == called;
            let base = attrs.iter().copied().find(same);
            let over: Vec<(&str, &'a Attr)> = states
                .iter()
                .filter_map(|state| Some((state.cond.as_str(), state.attrs.iter().find(same)?)))
                .collect();
            self.lay(
                base,
                &over,
                role,
                el.name.as_str(),
                env,
                (&mut fields, &mut drawing),
            )?;
        }
        for (attr, caller) in given {
            self.lay(
                Some(attr),
                &[],
                role,
                el.name.as_str(),
                &caller,
                (&mut fields, &mut drawing),
            )?;
        }
        let mut literal = String::from("Props { ");
        for (steps, field, from) in [
            (&drawing.spacing[0], "padding", around),
            (&drawing.spacing[1], "margin", None),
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
        let mut before = drawing.shadows;
        before.push_str(&effects::sent(drawing.effects));
        before.push_str(&drawing.lit.sent());
        Ok(Drawn {
            before,
            props: literal,
        })
    }

    /// Writes down one attribute: what the element says of it, and what each of
    /// its states that is so says over that.
    fn lay(
        &mut self,
        base: Option<&'a Attr>,
        over: &[(&str, &'a Attr)],
        role: Role,
        el_name: &str,
        env: &Bindings<'a>,
        (fields, drawing): (&mut Vec<(&'static str, String)>, &mut Drawing),
    ) -> Result<(), Failure> {
        let written = base.or_else(|| over.first().map(|&(_, attr)| attr));
        self.laid = written.is_some_and(|attr| is_measured(attr.name.as_str()));
        let course = self.course(base, over, env)?;
        let mut step: Option<(bool, String)> = None;
        let all = base.map(|attr| (None, attr)).into_iter();
        let all = all.chain(over.iter().map(|&(cond, attr)| (Some(cond), attr)));
        for (cond, attr) in all {
            let name = attr.name.as_str();
            if role != Role::Spacer
                && self.drawn_field(attr, &course, env, &mut drawing.effects, cond)?
            {
                continue;
            }
            if !matches!(role, Role::Spacer | Role::Text)
                && self.lit_field(attr, &course, env, &mut drawing.lit, cond)?
            {
                continue;
            }
            if el_name == "Canvas" && matches!(name, "fuse" | "morph") {
                let mode = if name == "fuse" { "1u8" } else { "2u8" };
                let param = self.amount(attr, &course, env)?;
                let param = if name == "fuse" {
                    format!("{param}.max(0.0)")
                } else {
                    param
                };
                put_while(
                    fields,
                    "group_mode",
                    mode.to_owned(),
                    cond,
                    "Props::DEFAULT.group_mode".to_owned(),
                );
                put_while(
                    fields,
                    "group_param",
                    param,
                    cond,
                    "Props::DEFAULT.group_param".to_owned(),
                );
                continue;
            }
            if matches!(el_name, "Box" | "Column" | "Row") && name == "fuse" {
                let param = self.amount(attr, &course, env)?;
                put_while(
                    fields,
                    "group_mode",
                    "3u8".to_owned(),
                    cond,
                    "Props::DEFAULT.group_mode".to_owned(),
                );
                put_while(
                    fields,
                    "group_param",
                    param,
                    cond,
                    "Props::DEFAULT.group_param".to_owned(),
                );
                continue;
            }
            if name == "shadow"
                && matches!(role, Role::Container(_) | Role::Button | Role::TextField)
            {
                let (value, mover) = self.said(attr, &course, env)?;
                let cast = self.shadows(value, mover.as_deref(), env)?;
                drawing.shadows = match cond {
                    None => cast,
                    Some(cond) => {
                        let had = std::mem::take(&mut drawing.shadows);
                        format!("if {cond} {{ {cast} }} else {{ {had} }}\n")
                    }
                };
                continue;
            }
            let Some((margin, mask)) = sides(name) else {
                let mut said = Vec::new();
                self.property(attr, &course, role, env, &mut said)?;
                for (name, body) in said {
                    let default = format!("Props::DEFAULT.{name}");
                    put_while(fields, name, body, cond, default);
                }
                continue;
            };
            let now = if mask == [true; 4] {
                let (value, mover) = self.said(attr, &course, env)?;
                let sides = self.spacing(value, env)?;
                let sides = self.moved(mover.as_deref(), Parts::Quad, sides, env)?;
                format!("s = {sides};")
            } else {
                let mut text = format!("{{ let v = {};", self.amount(attr, &course, env)?);
                for (side, on) in mask.iter().enumerate() {
                    if *on {
                        let _ = write!(text, " s[{side}] = v;");
                    }
                }
                text.push_str(" }");
                text
            };
            step = Some((
                margin,
                match (cond, step) {
                    (None, _) => now,
                    (Some(cond), None) => format!("if {cond} {{ {now} }}"),
                    // Only one of the two is said, as a motion has one goal.
                    (Some(cond), Some((_, had))) => {
                        format!("if {cond} {{ {now} }} else {{ {had} }}")
                    }
                },
            ));
        }
        if let Some((margin, step)) = step {
            drawing.spacing[usize::from(margin)].push(step);
        }
        self.laid = false;
        Ok(())
    }

    /// The font size, the weight and the spacing of an element with text.
    fn lettering(
        &mut self,
        attrs: &[&'a Attr],
        states: &[State<'a>],
        role: Role,
        env: &Bindings<'a>,
        fields: &mut Vec<(&'static str, String)>,
    ) -> Result<(), Failure> {
        let theme = self.expressions.theme;
        let typo = |attr: &&Attr| attr.name.as_str() == "typo";
        if let Some(&attr) = attrs.iter().find(|attr| typo(attr)) {
            self.typed(attr, None, env, fields)?;
        } else {
            // What names no font is in the one the theme gives its body.
            let body = theme.typo("body").and_then(|style| style.family.as_deref());
            if let Some(slot) = body.and_then(|name| self.font_slot(name)) {
                put(fields, "family", format!("Some({slot})"));
            }
            if role != Role::TextField {
                put(fields, "size", number(theme.font_size));
            }
        }
        for state in states {
            if let Some(attr) = state.attrs.iter().find(typo) {
                self.typed(attr, Some(&state.cond), env, fields)?;
            }
        }
        // A weight among the axes is the weight, but for one that is written.
        if attrs.iter().any(|attr| weighs(attr)) {
            if let Some(both) = attrs.iter().find(|attr| attr.name.as_str() == "weight") {
                return Err((
                    both.span,
                    "`weight:` and a `wght` among the variations both set the weight",
                ));
            }
            put(fields, "weight", "0".to_owned());
        }
        for state in states {
            if state.attrs.iter().any(weighs) {
                let default = "Props::DEFAULT.weight".to_owned();
                put_while(fields, "weight", "0".to_owned(), Some(&state.cond), default);
            }
        }
        Ok(())
    }

    /// The fields a `typo` is.
    fn typed(
        &mut self,
        attr: &'a Attr,
        cond: Option<&str>,
        env: &Bindings<'a>,
        fields: &mut Vec<(&'static str, String)>,
    ) -> Result<(), Failure> {
        let set = self.typo(prop(attr)?, env)?;
        for (name, body) in [
            ("family", set.family),
            ("size", set.size),
            ("weight", set.weight),
            ("line", set.line),
            ("tracking", set.tracking),
        ] {
            put_while(fields, name, body, cond, format!("Props::DEFAULT.{name}"));
        }
        Ok(())
    }

    /// Any property but a spacing.
    fn property(
        &mut self,
        attr: &'a Attr,
        course: &Course<'a>,
        role: Role,
        env: &Bindings<'a>,
        fields: &mut Vec<(&'static str, String)>,
    ) -> Result<(), Failure> {
        let mut set = |name, body| put(fields, name, body);
        let labelled = matches!(role, Role::Text | Role::Button);
        match attr.name.as_str() {
            "width" => set("width", self.length(attr, course, env)?),
            "height" => set("height", self.length(attr, course, env)?),
            "min_width" => set("min_width", self.length(attr, course, env)?),
            "min_height" => set("min_height", self.length(attr, course, env)?),
            "max_width" => set("max_width", self.length(attr, course, env)?),
            "max_height" => set("max_height", self.length(attr, course, env)?),
            // It is read before the rest.
            "axis" if role == Role::Container("ScrollView") => {}
            "gap" => {
                let gap = self.amount_or(attr, course, env, "Props::DEFAULT.gap")?;
                set("gap", gap);
            }
            "row_gap" => set("row_gap", self.length(attr, course, env)?),
            "col_gap" if role == Role::Container("Grid") => {
                set("col_gap", self.length(attr, course, env)?);
            }
            "columns" | "rows" if role == Role::Container("Grid") => {
                let expr = prop(attr)?;
                if let Expr::StrLit(parts, _) = expr
                    && parts.iter().all(|p| matches!(p, StrPart::Text(_)))
                    && token(expr)
                        .and_then(byard_core::atlas::layout::parse_grid_template)
                        .is_none()
                {
                    return Err((attr.span, "invalid grid template"));
                }
                let value = self.expressions.compile_plain(expr, &env.values)?;
                if value.optional || value.kind != Kind::Str {
                    return Err((attr.span, "expected a grid template string"));
                }
                let field = if attr.name.as_str() == "columns" {
                    "columns"
                } else {
                    "rows"
                };
                set(field, format!("&*({})", self.expressions.code(value)));
            }
            "col" | "row" | "col_span" | "row_span" if matches!(role, Role::Container(_)) => {
                let value = self
                    .expressions
                    .compile_in(prop(attr)?, &env.values, None)?;
                if value.optional || value.kind != Kind::Int {
                    return Err((attr.span, "expected an integer grid position or span"));
                }
                let field = match attr.name.as_str() {
                    "col" => "grid_col",
                    "row" => "grid_row",
                    "col_span" => "col_span",
                    _ => "row_span",
                };
                set(field, format!("Some({})", self.expressions.code(value)));
            }
            "grow" if role == Role::Spacer => set("grow", self.amount(attr, course, env)?),
            "grow" => {
                let grow = self.amount_or(attr, course, env, "Props::DEFAULT.grow")?;
                set("grow", grow);
            }
            "basis" => set("basis", self.length(attr, course, env)?),
            "shrink" => set("shrink", self.length(attr, course, env)?),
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
            "layout_dir" => set("rtl", self.word(attr, LAYOUT_DIR, env)?),
            "alignment" => set("place", self.word(attr, PLACE, env)?),
            "wrap" => {
                let on = self.switch(attr, env)?;
                set(if labelled { "text_wrap" } else { "wrap" }, on);
            }
            "bg" => set("bg", self.color(attr, course, env)?),
            "radius" => set("radius", self.rounded(attr, course, env)?),
            "rrect" => {
                let corners = self.rounded(attr, course, env)?;
                set("cut", format!("Some({corners})"));
            }
            "smooth" => set("smooth", self.amount(attr, course, env)?),
            "border" => set("border", self.color(attr, course, env)?),
            "border_width" => set("border_width", self.amount(attr, course, env)?),
            "border_gap" => {
                let Expr::Tuple(args, _) = prop(attr)? else {
                    return Err((attr.span, "expected a border gap pair"));
                };
                let [a, b] = args.as_slice() else {
                    return Err((attr.span, "expected a border gap pair"));
                };
                let start = self.number(&a.value, env)?;
                let len = self.number(&b.value, env)?;
                set(
                    "border_gap",
                    format!(
                        "{{ let _l = {len}; if _l > 0.0 {{ [{start}, _l] }} else {{ [0.0; 2] }} }}"
                    ),
                );
            }
            "opacity" => {
                let opacity = self.amount_or(attr, course, env, "Props::DEFAULT.opacity")?;
                set("opacity", opacity);
            }
            "color" => set("color", self.color(attr, course, env)?),
            "size" => set("size", self.amount(attr, course, env)?),
            "weight" => set("weight", self.weight(attr, env)?),
            "max_lines" => {
                let most = self.number(prop(attr)?, env)?;
                set("max_lines", format!("({most}.max(1.0) as u16)"));
            }
            "overflow" => set("clip", self.word(attr, OVERFLOW, env)?),
            "text_align" => set("text_align", self.word(attr, LINES, env)?),
            "placeholder_color" => set("hint", self.color(attr, course, env)?),
            "selection" => set("selection", self.color(attr, course, env)?),
            "indicator" => set("indicator", self.word(attr, INDICATOR, env)?),
            "fit" if role == Role::Image => set("fit", self.word(attr, FIT, env)?),
            "typo" => {}
            "font" => {
                let expr = prop(attr)?;
                let name = token(expr)
                    .filter(|_| !matches!(expr,Expr::Ident(id,_) if env.values.get(id).is_some()));
                let slot = name
                    .and_then(|n| self.font_slot(n))
                    .ok_or((attr.span, FONTS))?;
                set("family", format!("Some({slot})"));
            }
            "variations" if matches!(role, Role::Text | Role::Button | Role::TextField) => {
                let Expr::Tuple(args, _) = prop(attr)? else {
                    return Err((attr.span, "expected font axes"));
                };
                if args.len() > 6 {
                    return Err((attr.span, "expected at most six font axes"));
                }
                let mut axes: Vec<([u8; 4], &'a Expr)> = Vec::with_capacity(args.len());
                for axis in args {
                    let Some(name) = axis.name.as_ref() else {
                        return Err((axis.span, "expected a named font axis"));
                    };
                    let Ok(tag): Result<[u8; 4], _> = name.as_str().as_bytes().try_into() else {
                        return Err((axis.span, "expected a four-letter font axis"));
                    };
                    axes.push((tag, &axis.value));
                }
                axes.sort_by_key(|(tag, _)| *tag);
                let mut list = String::from("[");
                for i in 0..6 {
                    if i > 0 {
                        list.push_str(", ");
                    }
                    if let Some((tag, expr)) = axes.get(i) {
                        let num = self.number(expr, env)?;
                        let _ = write!(list, "({tag:?}, {num})");
                    } else {
                        list.push_str("([0; 4], 0.0)");
                    }
                }
                list.push(']');
                set("variations", list);
            }
            _ => return Err((attr.span, "unsupported native property")),
        }
        Ok(())
    }
}

const FONTS: &str = "expected a declared project font";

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
