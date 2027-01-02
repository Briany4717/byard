//! What an element draws besides its box, where it is moved to, and the values
//! that go to others over time.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::rc::Rc;

use byard_core::frame::{MAX_STOPS, MotionCurve, RepeatMode, Shadow, even_place};

use super::expr::Kind;
use super::layout::{number, put_while, token};
use super::{Bindings, Failure, Lower, ScopeKind};
use crate::Span;
use crate::interp::anim::{
    Curve, Delay, EaseKind, MotionSpec, is_keyframes_call, resolve_keyframes_in, resolve_motion_in,
};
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
/// Where a value that goes to another comes from.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Start<'a> {
    /// The goal it had before.
    Before,
    /// A number, or the parts of a value that is several.
    Numbers(&'a [f32]),
    /// A color as the language packs it.
    Color(i64),
}
/// A value that goes over and over, waits before it goes or comes from
/// somewhere else than where it was.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plays<'a> {
    /// How many times it goes, or none when it never stops.
    pub times: Option<u32>,
    /// Whether every other time it goes back.
    pub back: bool,
    /// For how many milliseconds it waits first.
    pub wait: f32,
    /// Whether another goal has it wait again, as in a cascade.
    pub waits_again: bool,
    /// What has it begin again when it changes.
    pub again: Option<u64>,
    /// Where it comes from.
    pub from: Start<'a>,
    /// Whether its parts go as one, and not each for as long as it takes.
    pub whole: bool,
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
    /// Radius of the blur behind the element, in logical pixels.
    pub blur: f32,
    /// Distance the glass bends the image at its edge.
    pub refract: f32,
    /// Colour blended over the backdrop, in linear RGBA.
    pub backdrop_tint: Option<[f32; 4]>,
    /// Saturation of the blurred image.
    pub blur_saturation: f32,
    /// Resolution tier (0 automatic, 1 low, 2 high).
    pub blur_quality: u32,
    /// Pointer shape while over the element.
    pub cursor: Option<&'static str>,
    /// Ink captured at the start of a press.
    pub ripple: Option<[f32; 4]>,
    /// Whether a fresh press starts ink.
    pub ripple_active: bool,
    /// Final radius, or the farthest corner if absent.
    pub ripple_radius: Option<f32>,
    /// Time to expand and fade in milliseconds.
    pub ripple_duration: f32,
    /// Colour over the surface.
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
        blur: 0.0,
        refract: 0.0,
        backdrop_tint: None,
        blur_saturation: 1.8,
        blur_quality: 0,
        cursor: None,
        ripple: None,
        ripple_active: false,
        ripple_radius: None,
        ripple_duration: 300.0,
        overlay: None,
        veil: None,
        outline: None,
        outline_width: 2.0,
        outline_offset: 0.0,
    };
}
";

/// How many numbers a value on its way is made of.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Parts {
    One,
    /// One for each axis, which go as one.
    Pair,
    /// One for each side or corner, each on its own.
    Quad,
}

/// What moves a value: the number its motion goes by, and how.
pub(super) struct Mover<'a> {
    id: String,
    /// Whether what it moves changes where things are.
    laid: bool,
    curve: String,
    spec: MotionSpec<'a>,
    step: Option<String>,
}

impl Mover<'_> {
    /// `value`, made of numbers, on its way.
    fn numbers(&self, parts: Parts, value: &str, plays: &str) -> String {
        let Self {
            id, laid, curve, ..
        } = self;
        let ty = match parts {
            Parts::One => "[f32; 1]",
            Parts::Pair => "[f32; 2]",
            Parts::Quad => "[f32; 4]",
        };
        format!(
            "{{ let mut v: {ty} = {value}; send(Node::Move {{ id: {id}, laid: {laid}, curve: {curve}, plays: {plays}, value: Moving::Numbers(&mut v) }}); v }}"
        )
    }

    fn color(&self, value: &str, plays: &str) -> String {
        let Self { id, curve, .. } = self;
        format!(
            "{{ let mut v: i64 = {value}; send(Node::Move {{ id: {id}, laid: false, curve: {curve}, plays: {plays}, value: Moving::Color(&mut v) }}); v }}"
        )
    }

    fn pair(&self) -> String {
        format!("Some(({}, {}))", self.id, self.curve)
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
pub(super) struct Course<'a> {
    /// What moves one that does not say how itself.
    shared: Option<Rc<Mover<'a>>>,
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
    if fields.iter().any(|(name, _)| *name == "refract")
        && !fields.iter().any(|(name, _)| *name == "blur_saturation")
    {
        // Clear glass has no blur to desaturate it. Evaluate any animated
        // blur once, before choosing the same default as the interpreter.
        literal = format!(
            "{{ let mut glass = {literal}; if glass.blur <= 0.0 {{ glass.blur_saturation = 1.0; }} glass }}"
        );
    }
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

/// Formats a resolved [`Curve`] as the generated AOT `Curve` expression.
pub(super) fn curve_code(curve: Curve) -> String {
    #[allow(clippy::cast_precision_loss)]
    let for_ms = |ms: u32| number(ms as f32);
    match curve {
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
    }
}

impl<'a> Lower<'a> {
    fn live_ms(&mut self, expr: &'a Expr, env: &Bindings<'a>) -> Result<Option<String>, Failure> {
        // A member accepted as a theme token has already been resolved.
        if matches!(
            expr,
            Expr::DurationLit(..) | Expr::IntLit(..) | Expr::FloatLit(..) | Expr::Member { .. }
        ) {
            return Ok(None);
        }
        let value = self.number(expr, env)?;
        Ok(Some(format!("(({value}).round() as u32)")))
    }

    // Resolution validates a curve before the view has values. Do not bake
    // its stand-ins into the native program when the arguments are reactive.
    pub(super) fn live_curve(
        &mut self,
        anim: &'a Expr,
        curve: Curve,
        env: &Bindings<'a>,
    ) -> Result<String, Failure> {
        let Expr::Call { args, .. } = anim else {
            return Ok(curve_code(curve));
        };
        if !matches!(curve, Curve::Spring { .. }) {
            let duration = args
                .iter()
                .find(|arg| arg.name.as_ref().is_none_or(|n| n.as_str() == "duration"));
            if let Some(arg) = duration
                && let Some(ms) = self.live_ms(&arg.value, env)?
            {
                let kind = match curve {
                    Curve::Linear { .. } => "Linear",
                    Curve::Ease {
                        kind: EaseKind::In, ..
                    } => "EaseIn",
                    Curve::Ease {
                        kind: EaseKind::Out,
                        ..
                    } => "EaseOut",
                    Curve::Ease {
                        kind: EaseKind::InOut,
                        ..
                    } => "EaseInOut",
                    Curve::Spring { .. } => unreachable!(),
                };
                return Ok(format!("Curve::{kind}({ms} as f32)"));
            }
            return Ok(curve_code(curve));
        }
        let Curve::Spring {
            stiffness,
            damping,
            v0,
        } = Curve::DEFAULT_SPRING
        else {
            unreachable!()
        };
        let mut k = number(stiffness);
        let mut d = number(damping);
        let mut v = number(v0);
        let mut live = false;
        for arg in args {
            let Some(name) = &arg.name else { continue };
            let (slot, fallback) = match name.as_str() {
                "stiffness" => (&mut k, stiffness),
                "damping" => (&mut d, damping),
                "damping_ratio" => (&mut d, 1.0),
                "initial_velocity" => (&mut v, v0),
                _ => continue,
            };
            let value = self.number(&arg.value, env)?;
            let held = if matches!(arg.value, Expr::IntLit(..) | Expr::FloatLit(..)) {
                value
            } else {
                live = true;
                format!(
                    "{{ let n = {value}; if n.is_finite() {{ n }} else {{ {} }} }}",
                    number(fallback)
                )
            };
            *slot = if name.as_str() == "damping_ratio" {
                format!("2.0f32 * ({held}) * k.sqrt()")
            } else {
                held
            };
        }
        if !live {
            return Ok(curve_code(curve));
        }
        Ok(format!(
            "{{ let k = ({k}).max(1.0f32); Curve::Spring {{ stiffness: k, damping: ({d}).max(0.1f32 * k.sqrt()), velocity: {v} }} }}"
        ))
    }

    /// What moves a value by `anim`, under a number of its own or `id`.
    fn mover(
        &mut self,
        anim: &'a Expr,
        id: Option<&str>,
        env: &Bindings<'a>,
    ) -> Result<Mover<'a>, Failure> {
        let span = anim.span();
        let theme = self.expressions.theme;
        let spec = resolve_motion_in(
            anim,
            crate::interp::anim::Known {
                theme: Some(theme),
                ..Default::default()
            },
        )
        .map_err(|_| (span, "this animation is not one of the language's"))?;
        let mut base = anim;
        let mut step = None;
        if matches!(spec.delay, Delay::Stagger { .. })
            && let Expr::Call { args, .. } = anim
        {
            for (i, arg) in args.iter().enumerate() {
                match (arg.name.as_ref().map(Symbol::as_str), i) {
                    (Some("base"), _) | (None, 0) => base = &arg.value,
                    (Some("step"), _) | (None, 1) => step = self.live_ms(&arg.value, env)?,
                    _ => {}
                }
            }
        }
        let curve = self.live_curve(base, spec.curve, env)?;
        let id = id.map_or_else(|| self.motion_id(), str::to_owned);
        let laid = self.laid;
        Ok(Mover {
            id,
            laid,
            curve,
            spec,
            step,
        })
    }

    /// `value`, made of `parts` numbers, on its way if it is on one.
    pub(super) fn moved(
        &mut self,
        mover: Option<&Mover<'a>>,
        parts: Parts,
        value: String,
        env: &Bindings<'a>,
    ) -> Result<String, Failure> {
        let Some(mover) = mover else {
            return Ok(value);
        };
        let from = match mover.spec.from {
            None => None,
            Some(from) => Some(match parts {
                Parts::One => format!("[{}]", self.number(from, env)?),
                Parts::Pair => self.pair(from, "0.0f32", env)?,
                Parts::Quad => format!("[{}; 4]", self.number(from, env)?),
            }),
        };
        let from = from.map(|from| format!("Start::Numbers(&{from})"));
        let plays = self.plays(mover, from.as_deref(), parts == Parts::Pair, env)?;
        Ok(mover.numbers(parts, &value, &plays))
    }

    /// A value that goes through several, written with `anim.keyframes`.
    /// Numbers are the parts of an array and a colour is one number, `None`.
    pub(super) fn steps(
        &mut self,
        expr: &'a Expr,
        parts: Option<Parts>,
        env: &Bindings<'a>,
    ) -> Result<String, Failure> {
        let theme = self.expressions.theme;
        let Some(Ok(track)) = resolve_keyframes_in(
            expr,
            crate::interp::anim::Known {
                theme: Some(theme),
                ..Default::default()
            },
        ) else {
            return Err((expr.span(), "this animation is not one of the language's"));
        };
        let mut steps = String::new();
        for step in &track.steps {
            let value = match parts {
                None => format!("Start::Color({})", self.packed(step.value, None, env)?),
                Some(Parts::Pair) => {
                    format!("Start::Numbers(&{})", self.pair(step.value, "0.0f32", env)?)
                }
                Some(_) => format!("Start::Numbers(&[{}])", self.number(step.value, env)?),
            };
            let ease = match step.easing {
                MotionCurve::EASE_IN => "EaseIn",
                MotionCurve::EASE_OUT => "EaseOut",
                MotionCurve::EASE_IN_OUT => "EaseInOut",
                _ => "Linear",
            };
            let at = number(step.percent);
            let _ = write!(steps, "({at}, Curve::{ease}(0.0), {value}), ");
        }
        let plays = self.said_plays(
            (track.repeat, track.reverse),
            (&track.delay, None),
            track.restart,
            "from: Start::Before, waits_again: true, whole: true",
            env,
        )?;
        let id = self.motion_id();
        let laid = self.laid;
        let mut over = track.duration_ms.to_string();
        if let Expr::Call { args, .. } = expr
            && let Some(arg) = args
                .iter()
                .find(|arg| arg.name.as_ref().is_some_and(|n| n.as_str() == "duration"))
            && let Some(ms) = self.live_ms(&arg.value, env)?
        {
            over = ms;
        }
        let (ty, how) = match parts {
            None => ("0i64", "Color"),
            Some(Parts::Pair) => ("[0.0f32; 2]", "Numbers"),
            Some(_) => ("[0.0f32; 1]", "Numbers"),
        };
        let made = format!(
            "{{ let mut v = {ty}; send(Node::Steps {{ id: {id}, laid: {laid}, over_ms: {over}, plays: &{plays}, steps: &[{steps}], value: Moving::{how}(&mut v) }}); v }}"
        );
        if steps.contains("send(") || plays.contains("send(") {
            return Err((expr.span(), "a step of an animation does not move itself"));
        }
        Ok(made)
    }

    /// The `Plays` of a motion, or none for one that goes once and at once.
    fn plays(
        &mut self,
        mover: &Mover<'a>,
        from: Option<&str>,
        whole: bool,
        env: &Bindings<'a>,
    ) -> Result<String, Failure> {
        let spec = &mover.spec;
        if spec.is_plain() {
            return Ok("None".to_owned());
        }
        let waits_again = !spec.delay.is_cancellable();
        let from = from.unwrap_or("Start::Before");
        let rest = format!("from: {from}, waits_again: {waits_again}, whole: {whole}");
        let how = (spec.repeat, spec.reverse);
        let plays = self.said_plays(
            how,
            (&spec.delay, mover.step.as_deref()),
            spec.restart,
            &rest,
            env,
        )?;
        Ok(format!("Some(&{plays})"))
    }

    /// The `Plays` that goes `repeat` times, back every other time if it is
    /// said to, with the fields of `rest`.
    fn said_plays(
        &mut self,
        (repeat, back): (RepeatMode, bool),
        (delay, step): (&Delay<'a>, Option<&str>),
        restart: Option<&'a Expr>,
        rest: &str,
        env: &Bindings<'a>,
    ) -> Result<String, Failure> {
        let times = match repeat {
            RepeatMode::Once => "Some(1)".to_owned(),
            RepeatMode::Count(times) => format!("Some({times})"),
            RepeatMode::Infinite => "None".to_owned(),
        };
        let wait = match *delay {
            Delay::None => "0.0f32".to_owned(),
            Delay::Offset(wait) => self.number(wait, env)?,
            #[allow(clippy::cast_precision_loss)]
            Delay::Stagger { step_ms, index } => {
                let ms = step.map_or_else(|| number(step_ms as f32), |ms| format!("({ms} as f32)"));
                format!("{} * {ms}", self.number(index, env)?)
            }
        };
        let again = match restart {
            None => "None".to_owned(),
            Some(expr) => format!("Some({})", self.witness(expr, env)?),
        };
        Ok(format!(
            "Plays {{ times: {times}, back: {back}, wait: {wait}, again: {again}, {rest} }}"
        ))
    }

    /// A number that is another when `expr` is.
    fn witness(&mut self, expr: &'a Expr, env: &Bindings<'a>) -> Result<String, Failure> {
        let value = self.expressions.compile_in(expr, &env.values, None)?;
        let code = self.expressions.code(value);
        let code = match value.kind {
            _ if value.optional => {
                return Err((expr.span(), "expected a value that is never none"));
            }
            Kind::Int | Kind::Bool | Kind::Str => format!("&({code})"),
            Kind::Float => format!("&({code}).to_bits()"),
            _ => {
                return Err((
                    expr.span(),
                    "an animation begins again with a number, a text or a boolean in native views",
                ));
            }
        };
        Ok(format!(
            "(std::hash::BuildHasher::hash_one(&std::hash::BuildHasherDefault::<std::hash::DefaultHasher>::default(), {code}) | 1)"
        ))
    }

    /// What moves a value that is a part of another.
    pub(super) fn alone(
        &mut self,
        expr: &'a Expr,
        env: &Bindings<'a>,
    ) -> Result<Option<Mover<'a>>, Failure> {
        let Expr::Animated { anim, .. } = expr else {
            return Ok(None);
        };
        self.mover(anim, None, env).map(Some)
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
        env: &Bindings<'a>,
    ) -> Result<Course<'a>, Failure> {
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
        let mover = self.mover(anim, None, env)?;
        if rest.is_some() && !mover.spec.is_plain() {
            return Err((
                anim.span(),
                "what only a state writes goes once and at once in native views",
            ));
        }
        course.rest = rest
            .zip(states.first())
            .map(|(rest, (_, attr))| match attr.name.as_str() {
                "overlay" => (
                    "overlay",
                    format!("Some(byld_color({}))", mover.color(rest, "None")),
                ),
                "outline" => (
                    "outline",
                    format!("Some(byld_color({}))", mover.color(rest, "None")),
                ),
                "outline_width" => {
                    let width = mover.numbers(Parts::One, rest, "None");
                    ("outline_width", format!("({width})[0]"))
                }
                _ => {
                    let offset = mover.numbers(Parts::One, rest, "None");
                    ("outline_offset", format!("({offset})[0]"))
                }
            });
        course.shared = Some(Rc::new(mover));
        Ok(course)
    }

    /// What `attr` writes, and what moves it.
    pub(super) fn said(
        &mut self,
        attr: &'a Attr,
        course: &Course<'a>,
        env: &Bindings<'a>,
    ) -> Result<(&'a Expr, Option<Rc<Mover<'a>>>), Failure> {
        let AttrKind::Prop { value } = &attr.kind else {
            return Err((attr.span, "expected a plain property"));
        };
        let Expr::Animated { value, anim, .. } = value else {
            return Ok((value, course.shared.as_ref().map(Rc::clone)));
        };
        let id = course.shared.as_ref().map(|shared| shared.id.as_str());
        Ok((value, Some(Rc::new(self.mover(anim, id, env)?))))
    }

    /// A packed colour, on its way if it is on one.
    pub(super) fn packed(
        &mut self,
        expr: &'a Expr,
        mover: Option<&Mover<'a>>,
        env: &Bindings<'a>,
    ) -> Result<String, Failure> {
        if let Expr::Animated { value, anim, .. } = expr {
            let mover = self.mover(anim, None, env)?;
            return self.packed(value, Some(&mover), env);
        }
        if is_keyframes_call(expr) {
            return self.steps(expr, None, env);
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
        let Some(mover) = mover else {
            return Ok(code);
        };
        // A colour that waits or repeats comes from its goal when it does not
        // say where from.
        let from = match mover.spec.from {
            Some(from) => Some(format!("Start::Color({})", self.packed(from, None, env)?)),
            None => None,
        };
        let plays = self.plays(mover, from.as_deref(), true, env)?;
        Ok(mover.color(&code, &plays))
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
            if is_keyframes_call(expr) {
                return this.steps(expr, Some(Parts::Pair), env);
            }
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
        mover: Option<&Mover<'a>>,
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
        mover: Option<&Mover<'a>>,
        env: &Bindings<'a>,
    ) -> Result<String, Failure> {
        self.choose(expr, env, &mut |this, expr| match expr {
            Expr::Tuple(args, span) => this.ramp((args, *span), mover, env),
            _ => Err((expr.span(), "expected a gradient")),
        })
    }

    /// Validate both branches and send only the chosen keyword to the host.
    pub(super) fn cursor_keyword(
        &mut self,
        value: &'a Expr,
        env: &Bindings<'a>,
    ) -> Result<String, Failure> {
        self.choose(value, env, &mut |_, leaf| {
            let word = token(leaf)
                .filter(|word| byard_core::CursorIcon::from_keyword(word).is_some())
                .ok_or((leaf.span(), "expected a cursor keyword"))?;
            Ok(format!("Some({word:?})"))
        })
    }

    /// A field of an element's `Effects`, if `attr` is one.
    pub(super) fn drawn_field(
        &mut self,
        attr: &'a Attr,
        course: &Course<'a>,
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
            "blur",
            "refract",
            "blur_saturation",
            "blur_quality",
            "backdrop_tint",
            "cursor",
            "ripple",
            "ripple_active",
            "ripple_radius",
            "ripple_duration",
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
        let mut put = |field: &'static str, body: String| {
            put_while(fields, field, body, cond, default_of(field));
        };
        if axis.is_none() {
            match name {
                "blur" | "refract" | "blur_saturation" | "ripple_duration" => {
                    put(name, self.amount_or(attr, course, env, &default_of(name))?);
                    return Ok(true);
                }
                "ripple_active" => {
                    put(name, self.switch(attr, env)?);
                    return Ok(true);
                }
                "backdrop_tint" | "ripple" => {
                    put(name, self.color(attr, course, env)?);
                    return Ok(true);
                }
                _ => {}
            }
        }
        let (value, mover) = self.said(attr, course, env)?;
        let mover = mover.as_deref();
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
                put(name, self.moved(mover, Parts::Pair, pair, env)?);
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
                put(name, self.moved(mover, Parts::Pair, origin, env)?);
            }
            ("gradient", None) => put(name, self.ramps(value, mover, env)?),
            ("overlay", None) if is_ramp(value) => {
                put("veil", self.ramps(value, mover, env)?);
                put("overlay", "None".to_owned());
            }
            ("ripple_radius", None) => {
                let radius = self.one(value, mover, env)?;
                put(name, format!("Some({radius})"));
            }
            ("cursor", None) => {
                let icon = self.cursor_keyword(value, env)?;
                put(name, icon);
            }
            ("blur_quality", None) => {
                let tiers = &[("auto", "0u32"), ("low", "1u32"), ("high", "2u32")];
                put(name, self.word(attr, tiers, env)?);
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
        mover: Option<&Mover<'a>>,
        env: &Bindings<'a>,
    ) -> Result<String, Failure> {
        let value = self.number(expr, env)?;
        if mover.is_none() {
            return Ok(value);
        }
        let one = self.moved(mover, Parts::One, format!("[{value}]"), env)?;
        Ok(format!("({one})[0]"))
    }

    /// The statements that send the shadows `expr` is.
    pub(super) fn shadows(
        &mut self,
        expr: &'a Expr,
        mover: Option<&Mover<'a>>,
        env: &Bindings<'a>,
    ) -> Result<String, Failure> {
        if let Expr::Ident(name, _) = expr
            && let Some(&bound) = env.shadows.get(name)
        {
            return self.shadows(bound, mover, env);
        }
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

/// Whether `expr` is a shadow literal or reference that cannot be compiled as
/// a normal native value: a tuple, a list of shadow tuples, a reference to an
/// existing shadow binding, or a conditional choosing between them.
pub(super) fn is_shadow_expr(expr: &Expr, shadows: &HashMap<&Symbol, &Expr>) -> bool {
    match expr {
        Expr::Tuple(args, _) => args.is_empty() || is_shadow_tuple(args),
        Expr::Array(items, _) => {
            !items.is_empty()
                && items
                    .iter()
                    .all(|item| matches!(item, Expr::Tuple(args, _) if is_shadow_tuple(args)))
        }
        Expr::Ident(name, _) => shadows.contains_key(name),
        Expr::Ternary { then, els, .. } => {
            is_shadow_expr(then, shadows) && is_shadow_expr(els, shadows)
        }
        _ => false,
    }
}

fn is_shadow_tuple(args: &[Arg]) -> bool {
    let named = args.iter().any(|arg| arg.name.is_some());
    args.iter()
        .enumerate()
        .all(|(at, arg)| match arg.name.as_ref().map(Symbol::as_str) {
            Some("x" | "dx" | "y" | "dy" | "blur" | "spread" | "color") => true,
            None => !named && at < 5,
            _ => false,
        })
}

/// Whether a colour is written as several.
fn is_ramp(expr: &Expr) -> bool {
    match expr {
        Expr::Tuple(..) => true,
        Expr::Ternary { then, els, .. } => is_ramp(then) || is_ramp(els),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::is_shadow_expr;
    use crate::Span;
    use crate::parser::ast::{Arg, Expr};
    use crate::symbol::Symbol;

    fn arg(name: Option<&str>, value: Expr) -> Arg {
        Arg {
            name: name.map(Symbol::intern),
            value,
            bind: false,
            span: Span::new(0, 0),
        }
    }

    fn shadow_tuple(named: bool) -> Expr {
        let args = if named {
            vec![
                arg(Some("y"), Expr::IntLit(1, Span::new(0, 0))),
                arg(Some("blur"), Expr::IntLit(3, Span::new(0, 0))),
                arg(Some("color"), Expr::IntLit(0x3300_0000, Span::new(0, 0))),
            ]
        } else {
            vec![
                arg(None, Expr::IntLit(0, Span::new(0, 0))),
                arg(None, Expr::IntLit(2, Span::new(0, 0))),
                arg(None, Expr::IntLit(4, Span::new(0, 0))),
            ]
        };
        Expr::Tuple(args, Span::new(0, 0))
    }

    #[test]
    fn is_shadow_expr_accepts_tuples_lists_bindings_and_ternaries() {
        let rest_name = Symbol::intern("rest");
        let raised_name = Symbol::intern("raised");
        let other_name = Symbol::intern("other");
        let rest = Expr::Array(vec![shadow_tuple(true)], Span::new(0, 0));
        let raised = Expr::Array(
            vec![shadow_tuple(true), shadow_tuple(false)],
            Span::new(0, 0),
        );
        let mut shadows = HashMap::new();
        assert!(is_shadow_expr(
            &Expr::Tuple(vec![], Span::new(0, 0)),
            &shadows
        ));
        assert!(is_shadow_expr(&shadow_tuple(true), &shadows));
        assert!(is_shadow_expr(&shadow_tuple(false), &shadows));
        assert!(is_shadow_expr(&rest, &shadows));
        assert!(is_shadow_expr(&raised, &shadows));

        shadows.insert(&rest_name, &rest);
        shadows.insert(&raised_name, &raised);
        let rest_ref = Expr::Ident(Symbol::intern("rest"), Span::new(0, 0));
        let raised_ref = Expr::Ident(Symbol::intern("raised"), Span::new(0, 0));
        let other_ref = Expr::Ident(other_name, Span::new(0, 0));
        assert!(is_shadow_expr(&rest_ref, &shadows));
        assert!(is_shadow_expr(
            &Expr::Ternary {
                cond: Box::new(Expr::Ident(Symbol::intern("lifted"), Span::new(0, 0))),
                then: Box::new(raised_ref),
                els: Box::new(rest_ref.clone()),
                span: Span::new(0, 0),
            },
            &shadows,
        ));
        assert!(!is_shadow_expr(&other_ref, &shadows));
        assert!(!is_shadow_expr(
            &Expr::Array(vec![], Span::new(0, 0)),
            &shadows
        ));
        assert!(!is_shadow_expr(
            &Expr::Tuple(
                vec![arg(Some("angle"), Expr::IntLit(90, Span::new(0, 0)))],
                Span::new(0, 0),
            ),
            &shadows,
        ));
        assert!(!is_shadow_expr(&Expr::IntLit(4, Span::new(0, 0)), &shadows));
        assert!(!is_shadow_expr(
            &Expr::Ternary {
                cond: Box::new(Expr::Ident(Symbol::intern("lifted"), Span::new(0, 0))),
                then: Box::new(rest_ref),
                els: Box::new(other_ref),
                span: Span::new(0, 0),
            },
            &shadows,
        ));
    }
}
