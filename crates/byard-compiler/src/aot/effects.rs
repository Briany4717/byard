//! What an element draws besides its box, where it is moved to, and the values
//! that go to others over time.

use std::fmt::Write as _;
use std::rc::Rc;

use byard_core::frame::{MAX_STOPS, Shadow, even_place};

use super::expr::Kind;
use super::layout::{number, put_while, token};
use super::{Bindings, Failure, Lower, ScopeKind};
use crate::Span;
use crate::interp::anim::{Curve, EaseKind, resolve_motion_in};
use crate::parser::ast::{Arg, Attr, AttrKind, Expr};
use crate::symbol::Symbol;

pub(super) const EFFECTS: &str = r"/// How a value goes to another.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Curve {
    /// At one speed, for so many milliseconds.
    Linear(f32),
    /// Slow at first.
    EaseIn(f32),
    /// Slow at last.
    EaseOut(f32),
    /// Slow at both ends.
    EaseInOut(f32),
    /// As a spring does.
    Spring {
        /// How hard it pulls.
        stiffness: f32,
        /// How soon it stops.
        damping: f32,
        /// How fast it is at first.
        velocity: f32,
    },
}
/// A value that goes to another over time. Where it goes is in it; whoever
/// draws the view over time puts there where it is now.
#[allow(dead_code)]
#[derive(Debug, PartialEq)]
pub enum Moving<'a> {
    /// A number, or the parts of a value that is several.
    Numbers(&'a mut [f32]),
    /// A color as the language packs it.
    Color(&'a mut i64),
}
/// A shadow an element casts.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shadow {
    /// How far to the right it falls.
    pub x: f32,
    /// How far down.
    pub y: f32,
    /// How far its edge fades.
    pub blur: f32,
    /// How far it reaches past the element before that.
    pub spread: f32,
    /// Its color.
    pub color: [f32; 4],
}
/// The shape of a [`Ramp`].
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RampKind {
    /// Along a line.
    Linear,
    /// From a point out.
    Radial,
    /// Around a point.
    Conic,
}
/// Colors that go from one to the next over an element.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ramp {
    /// Its shape.
    pub kind: RampKind,
    /// Where the line goes, or where the turn begins, in radians.
    pub angle: f32,
    /// The point, as parts of the element.
    pub center: [f32; 2],
    /// How far out it goes, as a part of half the diagonal.
    pub radius: f32,
    /// How many of the colors there are.
    pub count: usize,
    /// Each color and where it is along the ramp.
    pub stops: [([f32; 4], f32); 8],
    /// The number of its motion and how it goes, when it does.
    pub moves: Option<(usize, Curve)>,
}
#[allow(dead_code)]
impl Ramp {
    const DEFAULT: Self = Self {
        kind: RampKind::Linear,
        angle: 0.0,
        center: [0.5; 2],
        radius: 0.5,
        count: 0,
        stops: [([0.0; 4], 1.0); 8],
        moves: None,
    };
}
/// What an element draws besides its box, and where. Lengths are logical
/// pixels, colors are linear RGBA.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Effects {
    /// How far it is drawn from where it is laid out.
    pub translate: [f32; 2],
    /// How much larger it is drawn.
    pub scale: [f32; 2],
    /// How far it is turned, in radians.
    pub rotate: f32,
    /// The point both are about, as parts of its box.
    pub origin: [f32; 2],
    /// Colors over its fill.
    pub gradient: Option<Ramp>,
    /// How far those have run.
    pub gradient_offset: f32,
    /// A color over all of its surface.
    pub overlay: Option<[f32; 4]>,
    /// Colors there.
    pub veil: Option<Ramp>,
    /// The ring around it.
    pub outline: Option<[f32; 4]>,
    /// How thick that is.
    pub outline_width: f32,
    /// How far it is from the box.
    pub outline_offset: f32,
}
#[allow(dead_code)]
impl Effects {
    const DEFAULT: Self = Self {
        translate: [0.0; 2],
        scale: [1.0; 2],
        rotate: 0.0,
        origin: [0.5; 2],
        gradient: None,
        gradient_offset: 0.0,
        overlay: None,
        veil: None,
        outline: None,
        outline_width: 2.0,
        outline_offset: 0.0,
    };
}
";

/// What moves a value: the number its motion goes by, and how.
pub(super) struct Mover {
    id: String,
    curve: String,
}

impl Mover {
    /// `value`, a `ty` made of numbers, on its way.
    fn numbers(&self, ty: &str, value: &str) -> String {
        let Self { id, curve } = self;
        format!(
            "{{ let mut v: {ty} = {value}; send(Node::Move {{ id: {id}, curve: {curve}, value: Moving::Numbers(&mut v) }}); v }}"
        )
    }

    fn color(&self, value: &str) -> String {
        let Self { id, curve } = self;
        format!(
            "{{ let mut v: i64 = {value}; send(Node::Move {{ id: {id}, curve: {curve}, value: Moving::Color(&mut v) }}); v }}"
        )
    }

    fn pair(&self) -> String {
        format!("Some(({}, {}))", self.id, self.curve)
    }
}

/// `value`, which is `ty` made of numbers, on its way if it is on one.
pub(super) fn moved(mover: Option<&Mover>, ty: &str, value: String) -> String {
    match mover {
        Some(mover) => mover.numbers(ty, &value),
        None => value,
    }
}

/// The clause that says how what `attr` writes goes there.
fn clause(attr: &Attr) -> Option<&Expr> {
    match &attr.kind {
        AttrKind::Prop {
            value: Expr::Animated { anim, .. },
        } => Some(anim),
        _ => None,
    }
}

/// The two sides of `color.alpha(amount with …)`.
pub(super) fn fading(expr: &Expr) -> Option<(&Expr, &Expr)> {
    let Expr::Call { callee, args, .. } = expr else {
        return None;
    };
    match (callee.as_ref(), args.as_slice()) {
        (Expr::Member { base, field, .. }, [arg])
            if field.as_str() == "alpha" && matches!(arg.value, Expr::Animated { .. }) =>
        {
            Some((base, &arg.value))
        }
        _ => None,
    }
}

/// What an attribute that only a state writes is without it, when that is
/// something to come from (RFC-0059).
fn resting(name: &str) -> Option<&'static str> {
    Some(match name {
        "overlay" | "outline" => "0x1_0000_0000",
        "outline_width" | "outline_offset" => "[0.0f32]",
        _ => return None,
    })
}

/// How the values of one attribute move, whichever of them is the one.
pub(super) struct Course {
    /// What moves one that does not say how itself.
    shared: Option<Rc<Mover>>,
    /// The field a state leaves, when only states write it.
    pub rest: Option<(&'static str, String)>,
}

/// What [`Lower::drawn_field`] says a field without a value is.
pub(super) fn default_of(field: &str) -> String {
    match field {
        "translate.x" | "scale.x" => "v[0]".to_owned(),
        "translate.y" | "scale.y" => "v[1]".to_owned(),
        _ => format!("Effects::DEFAULT.{field}"),
    }
}

/// The statement that sends the fields of an `Effects`.
pub(super) fn sent(mut fields: Vec<(&'static str, String)>) -> String {
    for pair in ["translate", "scale"] {
        let mut steps = String::new();
        for (at, name) in [".x", ".y"].into_iter().enumerate() {
            let part = fields
                .iter()
                .position(|(have, _)| have.strip_prefix(pair).is_some_and(|axis| axis == name));
            if let Some(part) = part {
                let (_, body) = fields.remove(part);
                let _ = write!(steps, "v[{at}] = {body}; ");
            }
        }
        if !steps.is_empty() {
            let whole = fields.iter().position(|(have, _)| *have == pair);
            let from = match whole {
                Some(whole) => fields.remove(whole).1,
                None => default_of(pair),
            };
            let name = if pair == "scale" {
                "scale"
            } else {
                "translate"
            };
            let body = format!("{{ let mut v: [f32; 2] = {from}; {steps}v }}");
            fields.push((name, body));
        }
    }
    if fields.is_empty() {
        return String::new();
    }
    let mut literal = String::from("Effects { ");
    for (name, body) in &fields {
        let _ = write!(literal, "{name}: {body}, ");
    }
    literal.push_str("..Effects::DEFAULT }");
    apart(&literal, |effects| {
        format!("send(Node::Effects({effects}));")
    })
}

/// The statements that send a node with a reference to `literal`. One that
/// sends what moves in it is made first.
pub(super) fn apart(literal: &str, node: impl FnOnce(&str) -> String) -> String {
    if literal.contains("send(") {
        format!("{{ let made = {literal};\n{} }}\n", node("&made"))
    } else {
        let mut out = node(&format!("&{literal}"));
        out.push('\n');
        out
    }
}

impl<'a> Lower<'a> {
    /// What moves a value by `anim`, under a number of its own or `id`.
    fn mover(&mut self, anim: &'a Expr, id: Option<&str>) -> Result<Mover, Failure> {
        let span = anim.span();
        let theme = self.expressions.theme;
        let spec = resolve_motion_in(anim, Some(theme))
            .map_err(|_| (span, "this animation is not one of the language's"))?;
        if !spec.is_plain() {
            return Err((
                span,
                "animations that repeat, wait or say where they start are not supported in native views",
            ));
        }
        #[allow(clippy::cast_precision_loss)]
        let for_ms = |ms: u32| number(ms as f32);
        let curve = match spec.curve {
            Curve::Linear { ms } => format!("Curve::Linear({})", for_ms(ms)),
            Curve::Ease { ms, kind } => {
                let kind = match kind {
                    EaseKind::In => "EaseIn",
                    EaseKind::Out => "EaseOut",
                    EaseKind::InOut => "EaseInOut",
                };
                format!("Curve::{kind}({})", for_ms(ms))
            }
            Curve::Spring {
                stiffness,
                damping,
                v0,
            } => format!(
                "Curve::Spring {{ stiffness: {}, damping: {}, velocity: {} }}",
                number(stiffness),
                number(damping),
                number(v0)
            ),
        };
        let id = id.map_or_else(|| self.motion_id(), str::to_owned);
        Ok(Mover { id, curve })
    }

    /// What moves a value that is a part of another.
    pub(super) fn alone(&mut self, expr: &'a Expr) -> Result<Option<Mover>, Failure> {
        let Expr::Animated { anim, .. } = expr else {
            return Ok(None);
        };
        self.mover(anim, None).map(Some)
    }

    /// A number no other motion in the view has.
    pub(super) fn motion_id(&mut self) -> String {
        let id = self.motions;
        self.motions += 1;
        let cur = self.cur_scope;
        match self.scopes[cur].kind {
            ScopeKind::Root => format!("{id}"),
            ScopeKind::Row { .. } => format!("{id} + _tok_{cur} * MOTION_COUNT"),
            ScopeKind::Branch | ScopeKind::NavCase { .. } => {
                format!("{id} + _s{cur}.token * MOTION_COUNT")
            }
        }
    }

    /// How an attribute moves that `base` writes and `states` write over it: by
    /// one motion, so that going from one state to another is not to begin
    /// again, and coming back is as going was (RFC-0059).
    pub(super) fn course(
        &mut self,
        base: Option<&'a Attr>,
        states: &[(&str, &'a Attr)],
    ) -> Result<Course, Failure> {
        let mut course = Course {
            shared: None,
            rest: None,
        };
        let how = base.and_then(clause);
        let first = states.iter().find_map(|(_, attr)| clause(attr));
        let Some(anim) = how.or(first) else {
            return Ok(course);
        };
        let rest = match (base, states.first()) {
            (None, Some((_, attr))) if attr.axis.is_none() => resting(attr.name.as_str()),
            _ => None,
        };
        if base.is_none() && rest.is_none() {
            return Ok(course);
        }
        let mover = self.mover(anim, None)?;
        course.rest = rest
            .zip(states.first())
            .map(|(rest, (_, attr))| match attr.name.as_str() {
                "overlay" => (
                    "overlay",
                    format!("Some(byld_color({}))", mover.color(rest)),
                ),
                "outline" => (
                    "outline",
                    format!("Some(byld_color({}))", mover.color(rest)),
                ),
                "outline_width" => {
                    let width = mover.numbers("[f32; 1]", rest);
                    ("outline_width", format!("{width}[0]"))
                }
                _ => {
                    let offset = mover.numbers("[f32; 1]", rest);
                    ("outline_offset", format!("{offset}[0]"))
                }
            });
        course.shared = Some(Rc::new(mover));
        Ok(course)
    }

    /// What `attr` writes, and what moves it.
    pub(super) fn said(
        &mut self,
        attr: &'a Attr,
        course: &Course,
    ) -> Result<(&'a Expr, Option<Rc<Mover>>), Failure> {
        let AttrKind::Prop { value } = &attr.kind else {
            return Err((attr.span, "expected a plain property"));
        };
        let Expr::Animated { value, anim, .. } = value else {
            return Ok((value, course.shared.as_ref().map(Rc::clone)));
        };
        let id = course.shared.as_ref().map(|shared| shared.id.as_str());
        Ok((value, Some(Rc::new(self.mover(anim, id)?))))
    }

    /// A packed colour, on its way if it is on one.
    pub(super) fn packed(
        &mut self,
        expr: &'a Expr,
        mover: Option<&Mover>,
        env: &Bindings<'a>,
    ) -> Result<String, Failure> {
        if let Expr::Animated { value, anim, .. } = expr {
            let mover = self.mover(anim, None)?;
            return self.packed(value, Some(&mover), env);
        }
        let code = if let Some((color, amount)) = fading(expr) {
            // Its amount is a number on its way, and not the colour.
            let color = self.packed(color, None, env)?;
            let amount = self.number(amount, env)?;
            self.expressions.colors.alpha = true;
            format!("byld_alpha({color}, f64::from({amount}))")
        } else {
            let value = self.expressions.compile_in(expr, &env.values, None)?;
            if value.optional || value.kind != Kind::Int {
                return Err((expr.span(), "expected a color"));
            }
            self.expressions.code(value).to_owned()
        };
        Ok(match mover {
            Some(mover) => mover.color(&code),
            None => code,
        })
    }

    /// A colour as it is painted.
    fn paint(&mut self, expr: &'a Expr, env: &Bindings<'a>) -> Result<String, Failure> {
        Ok(format!("byld_color({})", self.packed(expr, None, env)?))
    }

    /// Two numbers, one for each axis: one for both, both, or the ones named.
    pub(super) fn pair(
        &mut self,
        expr: &'a Expr,
        default: &str,
        env: &Bindings<'a>,
    ) -> Result<String, Failure> {
        self.choose(expr, env, &mut |this, expr| {
            let Expr::Tuple(args, span) = expr else {
                return Ok(format!("[{}; 2]", this.number(expr, env)?));
            };
            let mut sides = [const { None }; 2];
            for (at, arg) in args.iter().enumerate() {
                let axis = match arg.name.as_ref().map(Symbol::as_str) {
                    Some("x") => 0,
                    Some("y") => 1,
                    None if args.len() == 2 => at,
                    _ => return Err((*span, "expected a number for each axis, or their names")),
                };
                sides[axis] = Some(this.number(&arg.value, env)?);
            }
            let [x, y] = sides.map(|side| side.unwrap_or_else(|| default.to_owned()));
            Ok(format!("[{x}, {y}]"))
        })
    }

    /// The point of the box it is turned about.
    fn origin(&mut self, expr: &'a Expr, env: &Bindings<'a>) -> Result<String, Failure> {
        self.choose(expr, env, &mut |this, expr| {
            let bound = matches!(expr, Expr::Ident(name, _) if env.values.contains_key(name));
            let Some(word) = token(expr).filter(|_| !bound) else {
                return this.pair(expr, "0.5f32", env);
            };
            let at = match word {
                "center" => [0.5, 0.5],
                "top_left" => [0.0, 0.0],
                "top_right" => [1.0, 0.0],
                "bottom_left" => [0.0, 1.0],
                "bottom_right" => [1.0, 1.0],
                "top" => [0.5, 0.0],
                "bottom" => [0.5, 1.0],
                "left" => [0.0, 0.5],
                "right" => [1.0, 0.5],
                _ => return Err((expr.span(), "expected a corner, an edge or the center")),
            };
            Ok(format!("{at:?}"))
        })
    }

    /// The `Ramp` a tuple of colours is.
    fn ramp(
        &mut self,
        (args, span): (&'a [Arg], Span),
        mover: Option<&Mover>,
        env: &Bindings<'a>,
    ) -> Result<String, Failure> {
        let wrong = (span, "expected the colors of a gradient");
        let (mut from, mut mid, mut to, mut mid_pos) = (None, None, None, None);
        let (mut stops, mut places) = (None, None);
        let mut angle = None;
        let mut kind = "Linear";
        let mut fields = String::new();
        for arg in args {
            let Some(name) = &arg.name else {
                return Err(wrong);
            };
            let value = &arg.value;
            match name.as_str() {
                "angle" | "start" => angle = Some(self.number(value, env)?),
                "from" => from = Some(self.paint(value, env)?),
                "mid" => mid = Some(self.paint(value, env)?),
                "to" => to = Some(self.paint(value, env)?),
                "mid_pos" => mid_pos = Some(self.number(value, env)?),
                "stops" | "at" => {
                    let Expr::Array(items, _) = value else {
                        return Err((
                            value.span(),
                            "the stops of a gradient are written out in native views",
                        ));
                    };
                    let list = if name.as_str() == "at" {
                        &mut places
                    } else {
                        &mut stops
                    };
                    let list = list.insert(Vec::with_capacity(items.len()));
                    for item in items {
                        list.push(if name.as_str() == "at" {
                            self.number(item, env)?
                        } else {
                            self.paint(item, env)?
                        });
                    }
                }
                "kind" => {
                    kind = match token(value) {
                        Some("linear") => "Linear",
                        Some("radial") => "Radial",
                        Some("conic") => "Conic",
                        _ => return Err((value.span(), "expected a kind of gradient")),
                    }
                }
                "center" => {
                    let center = self.pair(value, "0.5f32", env)?;
                    let _ = write!(fields, "center: {center}, ");
                }
                "radius" => {
                    let radius = self.number(value, env)?;
                    let _ = write!(fields, "radius: {radius}, ");
                }
                _ => return Err(wrong),
            }
        }
        if let Some(angle) = angle {
            // A turn that begins past a whole one begins where that ends.
            let turn = if kind == "Conic" {
                ".rem_euclid(std::f32::consts::TAU)"
            } else {
                ""
            };
            let _ = write!(fields, "angle: {angle}{turn}, ");
        }
        let named = from.is_some() || mid.is_some() || to.is_some() || mid_pos.is_some();
        let list: Vec<(String, String)> = match (stops, places) {
            (Some(stops), places) if !named && (2..=MAX_STOPS).contains(&stops.len()) => {
                let count = stops.len();
                let places = places
                    .unwrap_or_else(|| (0..count).map(|i| number(even_place(i, count))).collect());
                if places.len() != count {
                    return Err(wrong);
                }
                stops.into_iter().zip(places).collect()
            }
            (None, None) => {
                let (Some(from), Some(to)) = (from, to) else {
                    return Err(wrong);
                };
                let mut list = vec![(from, "0.0f32".to_owned()), (to, "1.0f32".to_owned())];
                match (mid, mid_pos) {
                    (Some(mid), at) => {
                        let at = at.unwrap_or_else(|| "0.5f32".to_owned());
                        list.insert(1, (mid, at));
                    }
                    (None, Some(_)) => {
                        return Err((
                            span,
                            "a gradient with `mid_pos` has a `mid` in native views",
                        ));
                    }
                    (None, None) => {}
                }
                list
            }
            _ => return Err(wrong),
        };
        let count = list.len();
        let mut out = format!("Some(Ramp {{ kind: RampKind::{kind}, {fields}count: {count}, ");
        out.push_str("stops: [");
        for (color, at) in list {
            let _ = write!(out, "({color}, {at}), ");
        }
        for _ in count..MAX_STOPS {
            out.push_str("([0.0; 4], 1.0), ");
        }
        out.push_str("], ");
        if let Some(mover) = mover {
            let _ = write!(out, "moves: {}, ", mover.pair());
        }
        out.push_str("..Ramp::DEFAULT })");
        Ok(out)
    }

    /// The colours of a whole gradient, or of each side of a `?:`.
    pub(super) fn ramps(
        &mut self,
        expr: &'a Expr,
        mover: Option<&Mover>,
        env: &Bindings<'a>,
    ) -> Result<String, Failure> {
        self.choose(expr, env, &mut |this, expr| match expr {
            Expr::Tuple(args, span) => this.ramp((args, *span), mover, env),
            _ => Err((expr.span(), "expected a gradient")),
        })
    }

    /// A field of an element's `Effects`, if `attr` is one.
    pub(super) fn drawn_field(
        &mut self,
        attr: &'a Attr,
        course: &Course,
        env: &Bindings<'a>,
        fields: &mut Vec<(&'static str, String)>,
        cond: Option<&str>,
    ) -> Result<bool, Failure> {
        let name = attr.name.as_str();
        let axis = attr.axis.as_ref().map(Symbol::as_str);
        let known = [
            "translate",
            "scale",
            "rotate",
            "origin",
            "gradient",
            "gradient_offset",
            "overlay",
            "outline",
            "outline_width",
            "outline_offset",
        ];
        let Some(&name) = known.iter().find(|known| **known == name) else {
            return Ok(false);
        };
        if let Some((field, rest)) = &course.rest {
            if fields.iter().all(|(have, _)| have != field) {
                fields.push((field, rest.to_owned()));
            }
        }
        let (value, mover) = self.said(attr, course)?;
        let mover = mover.as_deref();
        let mut put = |field: &'static str, body: String| {
            put_while(fields, field, body, cond, default_of(field));
        };
        match (name, axis) {
            ("translate" | "scale", Some(axis @ ("x" | "y"))) => {
                let field = match (name, axis) {
                    ("translate", "x") => "translate.x",
                    ("translate", _) => "translate.y",
                    (_, "x") => "scale.x",
                    _ => "scale.y",
                };
                put(field, self.one(value, mover, env)?);
            }
            (_, Some(_)) => return Err((attr.span, "expected a plain property")),
            ("translate" | "scale", None) => {
                let default = if name == "scale" { "1.0f32" } else { "0.0f32" };
                let pair = self.pair(value, default, env)?;
                put(name, moved(mover, "[f32; 2]", pair));
            }
            ("rotate", None) => {
                let value = match value {
                    Expr::Tuple(args, _) => match args.as_slice() {
                        [arg] if arg.name.as_ref().is_some_and(|n| n.as_str() == "angle") => {
                            &arg.value
                        }
                        _ => return Err((attr.span, "expected an angle")),
                    },
                    other => other,
                };
                if matches!(value, Expr::IntLit(..) | Expr::FloatLit(..)) {
                    return Err((value.span(), "expected an angle, such as 90deg"));
                }
                put(name, self.one(value, mover, env)?);
            }
            ("origin", None) => {
                let origin = self.origin(value, env)?;
                put(name, moved(mover, "[f32; 2]", origin));
            }
            ("gradient", None) => put(name, self.ramps(value, mover, env)?),
            ("overlay", None) if is_ramp(value) => {
                put("veil", self.ramps(value, mover, env)?);
                put("overlay", "None".to_owned());
            }
            ("overlay" | "outline", None) => {
                let color = self.packed(value, mover, env)?;
                put(name, format!("Some(byld_color({color}))"));
                if name == "overlay" && cond.is_some() {
                    put("veil", "None".to_owned());
                }
            }
            _ => put(name, self.one(value, mover, env)?),
        }
        Ok(true)
    }

    /// One number, on its way if it is on one.
    pub(super) fn one(
        &mut self,
        expr: &'a Expr,
        mover: Option<&Mover>,
        env: &Bindings<'a>,
    ) -> Result<String, Failure> {
        let value = self.number(expr, env)?;
        Ok(match mover {
            Some(mover) => format!("{}[0]", mover.numbers("[f32; 1]", &format!("[{value}]"))),
            None => value,
        })
    }

    /// The statements that send the shadows `expr` is.
    pub(super) fn shadows(
        &mut self,
        expr: &'a Expr,
        mover: Option<&Mover>,
        env: &Bindings<'a>,
    ) -> Result<String, Failure> {
        if let Expr::Ternary {
            cond, then, els, ..
        } = expr
        {
            let cond = self.choice(cond, env)?;
            let then = self.shadows(then, mover, env)?;
            let els = self.shadows(els, mover, env)?;
            return Ok(format!("if {cond} {{ {then} }} else {{ {els} }}\n"));
        }
        let mut cast = String::from("[");
        match expr {
            Expr::Tuple(args, _) if args.is_empty() => {}
            Expr::Tuple(args, span) => self.shadow((args, *span), env, &mut cast)?,
            Expr::Array(items, _) => {
                for item in items {
                    let Expr::Tuple(args, span) = item else {
                        return Err((item.span(), "expected a shadow"));
                    };
                    self.shadow((args, *span), env, &mut cast)?;
                }
            }
            _ => {
                let level = match token(expr) {
                    Some("none" | "") => None,
                    Some("sm") => Some(1),
                    Some("md") => Some(2),
                    Some("lg") => Some(3),
                    Some("xl") => Some(4),
                    Some("2xl") => Some(5),
                    _ => return Err((expr.span(), "expected a shadow")),
                };
                for shadow in level.map(Shadow::elevation).into_iter().flatten() {
                    let Shadow {
                        dx,
                        dy,
                        blur,
                        spread,
                        color,
                    } = shadow;
                    let _ = write!(
                        cast,
                        "Shadow {{ x: {dx:?}, y: {dy:?}, blur: {blur:?}, spread: {spread:?}, color: {color:?} }}, "
                    );
                }
            }
        }
        cast.push(']');
        let how = mover.map_or_else(|| "None".to_owned(), Mover::pair);
        Ok(apart(&cast, |cast| {
            format!("send(Node::Shadows {{ cast: {cast}, moves: {how} }});")
        }))
    }

    fn shadow(
        &mut self,
        (args, span): (&'a [Arg], Span),
        env: &Bindings<'a>,
        out: &mut String,
    ) -> Result<(), Failure> {
        let named = args.iter().any(|arg| arg.name.is_some());
        let mut parts = [const { None }; 4];
        let mut color = None;
        for (at, arg) in args.iter().enumerate() {
            let at = match arg.name.as_ref().map(Symbol::as_str) {
                Some("x" | "dx") => 0,
                Some("y" | "dy") => 1,
                Some("blur") => 2,
                Some("spread") => 3,
                Some("color") => 4,
                None if !named && at < 5 => at,
                _ => return Err((span, "expected the parts of a shadow")),
            };
            if at == 4 {
                color = Some(self.paint(&arg.value, env)?);
            } else {
                parts[at] = Some(self.number(&arg.value, env)?);
            }
        }
        let [x, y, blur, spread] = parts.map(|part| part.unwrap_or_else(|| "0.0f32".to_owned()));
        let color = color.unwrap_or_else(|| format!("byld_color({:#x})", Shadow::COLOR));
        let _ = write!(
            out,
            "Shadow {{ x: {x}, y: {y}, blur: {blur}, spread: {spread}, color: {color} }}, "
        );
        Ok(())
    }
}

/// Whether a colour is written as several.
fn is_ramp(expr: &Expr) -> bool {
    match expr {
        Expr::Tuple(..) => true,
        Expr::Ternary { then, els, .. } => is_ramp(then) || is_ramp(els),
        _ => false,
    }
}
