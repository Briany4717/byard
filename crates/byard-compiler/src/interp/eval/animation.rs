//! Animated values: `with`, keyframes and loops (RFC-0010, RFC-0025).
//!
//! A value written `target with anim.*(…)` is evaluated on the interpreter,
//! not lowered to a closure, because the motion it starts has to outlive the
//! closure that asked for it. Each animated node keeps its `Motion` in a map
//! keyed by its source span and the element instance running it (`AnimKey`),
//! retargets it when the endpoint moves, and drops it when the branch it sits
//! in goes away. Here are those evaluators, the loop clocks and keyframe
//! blending, and the colour mixing (in OKLab) that animated colours and the
//! theme cross-fade share.

use super::Interpreter;
use super::layout::collect_pools;
use super::props::spacing_value;
use crate::diagnostics::Span;
use crate::interp::env::{SignalId, Value};
use crate::parser::ast::Expr;
use crate::symbol::Symbol;
use byard_core::frame::{MAX_STOPS, RepeatMode, Stops};

/// Settling thresholds for the CPU-sampled animation path (RFC-0010).
///
/// `eval_pure` animates opacity, scale, rotate, and translate through one
/// generic path that doesn't carry the property's unit, so the epsilons must be
/// tight enough to be correct for the *tightest* unit (ratios, ~0..1), which is
/// simply conservative (settles a hair later) for pixels and radians. Position
/// is the final-value accuracy gate; a tight velocity gate keeps a spring's
/// overshoot alive rather than freezing it at the first crossing of the target.
const ANIM_SETTLE_EPS_POS: f32 = 0.002;

const ANIM_SETTLE_EPS_VEL: f32 = 0.02;

/// The private timeline of one repeating, delayed or keyframed animation
/// (RFC-0025), kept in [`Interpreter::anim_clocks`].
///
/// A one-shot `with` animation needs no clock of its own, its `Motion` carries
/// `start_ms` and the value is a function of `now − start_ms`. A repeating one
/// does: it has to know where its *sequence* began, independently of the
/// endpoints, and it has to survive frames on which it is not drawn at all.
#[derive(Clone, Copy)]
pub(super) struct LoopClock {
    /// Engine time (ms) the current timeline began, delay included.
    start_ms: u32,
    /// Engine time (ms) this animation was last sampled.
    last_seen_ms: u32,
    /// The render this animation was last sampled on, the offscreen probe. A
    /// *render* count, not a clock reading, so "was this drawn last frame?" is
    /// exact however fast or slow the host is pacing frames.
    last_seen_seq: u64,
    /// Fingerprint of the endpoints this timeline was started for
    /// ([`endpoint_key`]), so a retarget can restart it (RFC-0025 §5) without
    /// the endpoints themselves having to be persisted.
    endpoints: u64,
    /// Whether this timeline still waits out its `delay` (RFC-0025 §5): true on
    /// mount, and cleared by a retarget that cancels a `delay:`, never by one
    /// that restarts a stagger.
    honor_delay: bool,
    /// The render this timeline began on, and whether it has been retargeted
    /// since: what tells the move off an `on enter` value (the frame after
    /// the element arrived) from a change the user made.
    born_seq: u64,
    retargeted: bool,
}

/// The persisted state of one animated gradient (RFC-0057 §3): where it left
/// from, where it is going, and the one progress that carries it between.
///
/// `Copy` and fixed in size, so the first frame inserts it and every later
/// frame only rewrites it: no allocation while it runs. `offset` is not part
/// of either end, a `gradient_offset` has an animation of its own.
#[derive(Clone, Copy)]
pub(super) struct GradientAnim {
    from: byard_core::frame::Gradient,
    to: byard_core::frame::Gradient,
    /// How many colour stops both ends have (2, or 3 with a written `mid`).
    pub(super) stops: u8,
    /// `0 → 1`, restarted on every retarget.
    progress: byard_core::frame::Motion,
}

/// The persisted state of one animated shadow value (RFC-0059): the list it left
/// from, the list it is going to, and the one progress between. A list is not
/// `Copy`, so it allocates when a shadow retargets and not on the frames between.
pub(super) struct ShadowAnim {
    from: Vec<super::props::ShadowSpec>,
    to: Vec<super::props::ShadowSpec>,
    /// `0 -> 1`, restarted on every retarget.
    progress: byard_core::frame::Motion,
}

/// Where a keyframe sequence sits right now: the two step *values* surrounding
/// the current time and the eased factor between them (RFC-0025 §3).
///
/// Values stay as expressions until the caller needs them, which is what lets
/// one blend serve both the numeric and the colour path, a colour blends in
/// OKLab, a scalar numerically, and neither wants the other's interpretation.
struct KeyframeBlend<'a> {
    /// The step being interpolated from.
    lo: &'a Expr,
    /// The step being interpolated to (`lo` when parked on a step).
    hi: &'a Expr,
    /// Eased `0..=1` factor from `lo` to `hi`.
    t: f32,
}

/// The two halves of "which element instance is this", as the render walk
/// carries them: the `for` row it sits in, and the view instance it was
/// lowered inside.
///
/// They answer different questions. A `for` body is lowered once per pooled
/// slot, so `row` is the slot's own element signal, unique across the program
/// (a nested `for` is lowered once per *outer* slot and gets fresh signals).
/// `inst` is the interned call path of the user view that mounted the node
/// ([`Instances`]); a view called from three places is three paths, whatever it
/// does inside. Both are `0` at the top level, where the span was always enough.
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash, Debug)]
pub(crate) struct AnimSlot {
    /// The `for` row, or `0` outside any `for` body.
    pub(super) row: u32,
    /// The view instance, or `0` outside any user view.
    pub(super) inst: u32,
    /// The group of leaving elements the node is inside (RFC-0066 §3): `0` for
    /// one that is not leaving. Not part of an [`AnimKey`], so an element that
    /// starts to leave keeps the motions it had.
    pub(super) leave: u32,
}

/// What a persisted animation belongs to: the `with` node that wrote it, **and
/// the element instance it is running on** ([`AnimSlot`]).
///
/// The span alone is not an identity. A `for` body is written once, and a view
/// is written once however many times it is called, so ten rows (or three
/// calls) animating a property share one source span, and, before this key
/// carried the instance, one `Motion` and one `LoopClock`. Instances heading
/// for *different* targets fought over the same state: each retarget reseeded
/// the other's `from` and restarted its clock, or, with a `for` row's pool slot
/// missing, the last call simply won.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) struct AnimKey {
    /// Source range of the `with`/keyframes node.
    span: Span,
    /// The `for` row, or `0` outside any `for` body.
    slot: u32,
    /// The view instance, or `0` outside any user view.
    inst: u32,
    /// Which slot of a tuple this motion is (RFC-0061): `0` for a lone value,
    /// `1..=4` for the slots of a radius, padding or margin that moves slot by
    /// slot. The slots of one `with` retarget independently, so each needs a
    /// motion of its own.
    part: u8,
}

impl AnimKey {
    /// The key for `span` on the instance currently being rendered.
    const fn new(span: Span, at: AnimSlot) -> Self {
        Self {
            span,
            slot: at.row,
            inst: at.inst,
            part: 0,
        }
    }

    /// The key of slot `part` (`1..=4`) of the tuple this key names.
    const fn part(self, part: u8) -> Self {
        Self { part, ..self }
    }
}

/// The interned call paths of the user views, so a view instance has an id that
/// means the same thing from one lowering to the next.
///
/// An instance is a chain of call sites: `Main` calls `Card` at one span, which
/// calls `T` at another. Each distinct `(parent instance, call span)` is given
/// a small number the first time it is lowered, and is given the same one when
/// it is lowered again, which is why a hot reload (it lowers the tree again)
/// finds its animations where it left them. It is not a hash, so two instances
/// never share an id by accident.
///
/// Cost: one map lookup per user-view call when lowering, and 8 bytes of
/// `Vec` plus a map entry (about 24 bytes) per distinct call path, ever. Nothing
/// is touched while rendering: the id rides on the node.
#[derive(Default)]
pub(super) struct Instances {
    /// `(parent, call span)` -> id.
    ids: rustc_hash::FxHashMap<(u32, Span), u32>,
    /// `(parent, call span)` of instance `id + 1`, for walking a path upwards.
    paths: Vec<(u32, Span)>,
}

impl Instances {
    /// The id of `call` made from `parent` (`0` is the root), made if new.
    pub(super) fn enter(&mut self, parent: u32, call: Span) -> u32 {
        if let Some(&id) = self.ids.get(&(parent, call)) {
            return id;
        }
        self.paths.push((parent, call));
        let id = u32::try_from(self.paths.len()).unwrap_or(u32::MAX);
        self.ids.insert((parent, call), id);
        id
    }

    /// The call that made `inst`, and who made it. `inst` must not be `0`.
    pub(super) fn call(&self, inst: u32) -> (u32, Span) {
        self.paths[inst as usize - 1]
    }
}

/// A fingerprint of a repeating animation's endpoints, used to notice a
/// retarget (RFC-0025 §5).
///
/// Repeating animations recompute their endpoints every frame, so nothing needs
/// to be stored to *sample* them, only enough to answer "are these the same
/// endpoints as last frame?". A hash of the raw bits answers exactly that, for
/// one scalar or four colour channels alike.
fn endpoint_key(motions: &[byard_core::frame::Motion]) -> u64 {
    use std::hash::Hasher;
    // Runs for every repeating animation on every frame, and only has to tell
    // this frame's endpoints from last frame's, so a fast hash is enough.
    let mut hasher = rustc_hash::FxHasher::default();
    for motion in motions {
        hasher.write_u64(u64::from(motion.from.to_bits()) << 32 | u64::from(motion.to.to_bits()));
    }
    hasher.finish()
}

/// Interpolates between two evaluated keyframe values (RFC-0025 §3).
///
/// Scalars blend numerically; a tuple blends component-wise (keeping the left
/// operand's field names), which is what makes `translate: anim.keyframes(0%:
/// (-100, 0), …)` mean what it reads like. Anything else, mismatched shapes
/// included, snaps at the segment's midpoint rather than inventing a value.
fn lerp_value(a: &Value, b: &Value, t: f32) -> Value {
    let scalar = |v: &Value| match v {
        Value::Float(f) => Some(*f),
        #[allow(clippy::cast_precision_loss)]
        Value::Int(n) => Some(*n as f64),
        _ => None,
    };
    if let (Some(x), Some(y)) = (scalar(a), scalar(b)) {
        return Value::Float(x + (y - x) * f64::from(t));
    }
    if let (Value::Tuple(xs), Value::Tuple(ys)) = (a, b) {
        if xs.len() == ys.len() {
            return Value::Tuple(
                xs.iter()
                    .zip(ys)
                    .map(|((name, x), (_, y))| (name.clone(), lerp_value(x, y, t)))
                    .collect(),
            );
        }
    }
    if t < 0.5 { a.clone() } else { b.clone() }
}

/// Converts a packed `0xRRGGBB` colour to OKLab `[L, a, b]` for perceptually
/// uniform interpolation (RFC-0010 A3).
#[allow(clippy::cast_precision_loss)]
pub(super) fn oklab_from_hex(hex: i64) -> [f32; 3] {
    oklab_from_linear([
        srgb_to_linear(((hex >> 16) & 0xFF) as f32 / 255.0),
        srgb_to_linear(((hex >> 8) & 0xFF) as f32 / 255.0),
        srgb_to_linear((hex & 0xFF) as f32 / 255.0),
    ])
}

/// Converts linear-light sRGB `[r, g, b]` to OKLab `[L, a, b]`.
#[allow(clippy::many_single_char_names)] // standard colour-space notation
pub(super) fn oklab_from_linear([r, g, b]: [f32; 3]) -> [f32; 3] {
    // Björn Ottosson's linear-sRGB → OKLab.
    let l = 0.412_221_47 * r + 0.536_332_55 * g + 0.051_445_995 * b;
    let m = 0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b;
    let s = 0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b;
    let (l_, m_, s_) = (l.cbrt(), m.cbrt(), s.cbrt());
    [
        0.210_454_26 * l_ + 0.793_617_8 * m_ - 0.004_072_047 * s_,
        1.977_998_5 * l_ - 2.428_592_2 * m_ + 0.450_593_7 * s_,
        0.025_904_037 * l_ + 0.782_771_77 * m_ - 0.808_675_77 * s_,
    ]
}

/// Converts OKLab `[L, a, b]` back to linear-light sRGB, unclamped (a spring
/// can overshoot a channel out of gamut; the caller decides what to do).
#[allow(clippy::many_single_char_names)] // standard colour-space notation
pub(super) fn linear_from_oklab([big_l, a, b]: [f32; 3]) -> [f32; 3] {
    let l_ = big_l + 0.396_337_78 * a + 0.215_803_76 * b;
    let m_ = big_l - 0.105_561_346 * a - 0.063_854_17 * b;
    let s_ = big_l - 0.089_484_18 * a - 1.291_485_5 * b;
    let (l, m, s) = (l_ * l_ * l_, m_ * m_ * m_, s_ * s_ * s_);
    [
        4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_94 * s,
        -1.268_438 * l + 2.609_757_4 * m - 0.341_319_38 * s,
        -0.004_196_086_3 * l - 0.703_418_6 * m + 1.707_614_7 * s,
    ]
}

/// Converts OKLab `[L, a, b]` back to a packed `0xRRGGBB` colour, clamping any
/// out-of-gamut result (a spring can overshoot a channel).
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub(super) fn hex_from_oklab(lab: [f32; 3]) -> i64 {
    let [r, g, bl] = linear_from_oklab(lab);
    let to_byte = |c: f32| -> i64 { (linear_to_srgb(c).clamp(0.0, 1.0) * 255.0).round() as i64 };
    (to_byte(r) << 16) | (to_byte(g) << 8) | to_byte(bl)
}

/// Splits a packed colour into the four channels a colour animation drives:
/// OKLab `L`/`a`/`b` **premultiplied by alpha**, then alpha as `0..=1`
/// (RFC-0010 A3, RFC-0023's alpha ramp, RFC-0057 §2).
///
/// Premultiplied, so a fade from or to a translucent colour keeps the other
/// end's hue the whole way: halfway from `0x00000000` to `0xFF5B8DEF` is half
/// of the blue, not a darker colour that is turning blue.
///
/// Alpha is auto-detected exactly as every other colour consumer does it (the
/// lexer's 8-digit tag, else the magnitude heuristic), which is what lets
/// `0x00FFFFFF → 0x80FFFFFF` ramp instead of popping.
pub(super) fn color_channels(hex: i64) -> [f32; 4] {
    let lab = oklab_from_hex(hex);
    #[allow(clippy::cast_precision_loss)]
    let alpha = if super::intrinsics::color_has_alpha(hex) {
        ((hex >> 24) & 0xFF) as f32 / 255.0
    } else {
        1.0
    };
    [lab[0] * alpha, lab[1] * alpha, lab[2] * alpha, alpha]
}

/// Packs the four animated channels back into `0xAARRGGBB`, tagged like an
/// 8-digit literal so a downstream consumer honours a mid-ramp alpha of exactly
/// zero instead of reading it as opaque.
pub(super) fn color_from_channels(ch: [f32; 4]) -> i64 {
    #[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
    let alpha_byte = (ch[3].clamp(0.0, 1.0) * 255.0).round() as u8;
    // Nothing is visible below half a step of alpha, and the colour of
    // nothing is undefined (the division below would amplify noise).
    let rgb = if alpha_byte == 0 {
        0
    } else {
        let a = ch[3];
        hex_from_oklab([ch[0] / a, ch[1] / a, ch[2] / a])
    };
    crate::lexer::COLOR_HAS_ALPHA_TAG | (i64::from(alpha_byte) << 24) | rgb
}

/// Mixes two packed colours in premultiplied OKLab at factor `t` (RFC-0025 §3
/// keyframes).
pub(super) fn mix_hex_oklab(a: i64, b: i64, t: f32) -> i64 {
    let (from, to) = (color_channels(a), color_channels(b));
    color_from_channels(std::array::from_fn(|i| from[i] + (to[i] - from[i]) * t))
}

/// Mixes two linear straight-alpha RGBA colours (a gradient's stops, a shape's
/// colour) in premultiplied OKLab at factor `t`, the same mixing a `with` on a
/// colour does (RFC-0057 §2), without packing through bytes. Out-of-gamut
/// results of an overshooting spring are clamped.
pub(super) fn mix_linear_rgba(a: [f32; 4], b: [f32; 4], t: f32) -> [f32; 4] {
    if t <= 0.0 {
        return a;
    }
    if (t - 1.0).abs() < f32::EPSILON {
        return b;
    }
    let premultiplied = |c: [f32; 4]| {
        let lab = oklab_from_linear([c[0], c[1], c[2]]);
        [lab[0] * c[3], lab[1] * c[3], lab[2] * c[3], c[3]]
    };
    let (pa, pb) = (premultiplied(a), premultiplied(b));
    let ch: [f32; 4] = std::array::from_fn(|i| pa[i] + (pb[i] - pa[i]) * t);
    let alpha = ch[3].clamp(0.0, 1.0);
    if ch[3] <= 1e-6 {
        return [0.0; 4];
    }
    let rgb = linear_from_oklab([ch[0] / ch[3], ch[1] / ch[3], ch[2] / ch[3]]);
    [
        rgb[0].clamp(0.0, 1.0),
        rgb[1].clamp(0.0, 1.0),
        rgb[2].clamp(0.0, 1.0),
        alpha,
    ]
}

/// sRGB gamma → linear (per channel).
fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.040_45 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// Linear → sRGB gamma (per channel).
pub(super) fn linear_to_srgb(c: f32) -> f32 {
    if c <= 0.003_130_8 {
        12.92 * c
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

/// How many colour stops a gradient tuple writes: the colours of `stops`, or
/// `from` and `to`, and `mid` when it has one (`mid_pos` is a position, not a
/// stop). RFC-0057 §3. Zero for a list that is not written out, whose length
/// only the running program knows.
pub(crate) fn gradient_stop_count(leaf: &Expr) -> u8 {
    let Expr::Tuple(args, _) = leaf else {
        return 2;
    };
    let field = |name: &str| {
        args.iter()
            .find(|a| a.name.as_ref().is_some_and(|n| n.as_str() == name))
    };
    if let Some(list) = field("stops") {
        return match &list.value {
            Expr::Array(items, _) => u8::try_from(items.len()).unwrap_or(u8::MAX),
            _ => 0,
        };
    }
    if field("mid").is_some() { 3 } else { 2 }
}

/// Blends two shadow lists at progress `t` (RFC-0059): geometry as numbers, the
/// colour in premultiplied OKLab. The shorter list is padded with copies of the
/// other's shadows at zero alpha, so a shadow that appears or goes fades in
/// place instead of jumping.
fn blend_shadows(
    from: &[super::props::ShadowSpec],
    to: &[super::props::ShadowSpec],
    t: f32,
) -> Vec<super::props::ShadowSpec> {
    use super::props::ShadowSpec;
    let lerp = |p: f32, q: f32| p + (q - p) * t;
    let faded = |s: &ShadowSpec| ShadowSpec {
        color: [s.color[0], s.color[1], s.color[2], 0.0],
        ..*s
    };
    (0..from.len().max(to.len()))
        .map(|i| {
            let (start, end) = match (from.get(i), to.get(i)) {
                (Some(start), Some(end)) => (*start, *end),
                (Some(start), None) => (*start, faded(start)),
                (None, Some(end)) => (faded(end), *end),
                (None, None) => unreachable!("i is below the longer length"),
            };
            ShadowSpec {
                dx: lerp(start.dx, end.dx),
                dy: lerp(start.dy, end.dy),
                blur: lerp(start.blur, end.blur),
                spread: lerp(start.spread, end.spread),
                color: mix_linear_rgba(start.color, end.color, t),
            }
        })
        .collect()
}

/// Blends two gradients of the same kind at progress `t` (RFC-0057 §3): the
/// stops in premultiplied OKLab, the geometry as numbers. `offset` is `a`'s.
fn blend_gradients(
    a: &byard_core::frame::Gradient,
    b: &byard_core::frame::Gradient,
    t: f32,
) -> byard_core::frame::Gradient {
    let lerp = |x: f32, y: f32| x + (y - x) * t;
    byard_core::frame::Gradient {
        kind: b.kind,
        angle: lerp(a.angle, b.angle),
        center: [
            lerp(a.center[0], b.center[0]),
            lerp(a.center[1], b.center[1]),
        ],
        radius: lerp(a.radius, b.radius),
        stops: Stops::new(&std::array::from_fn::<_, MAX_STOPS, _>(|i| {
            (
                mix_linear_rgba(a.stops.color(i), b.stops.color(i), t),
                lerp(a.stops.place(i), b.stops.place(i)),
            )
        })),
        offset: a.offset,
    }
}

/// Packs the compiler's typed [`Curve`](crate::interp::anim::Curve) into the
/// engine's POD [`MotionCurve`](byard_core::frame::MotionCurve) (RFC-0010), so
/// a resolved curve crosses the frame boundary as plain data.
pub(super) fn pack_curve(curve: crate::interp::anim::Curve) -> byard_core::frame::MotionCurve {
    use crate::interp::anim::{Curve, EaseKind};
    use byard_core::frame::MotionCurve;
    #[allow(clippy::cast_precision_loss)]
    match curve {
        Curve::Linear { ms } => MotionCurve {
            kind: MotionCurve::LINEAR,
            params: [ms as f32, 0.0, 0.0],
        },
        Curve::Ease { ms, kind } => MotionCurve {
            kind: match kind {
                EaseKind::In => MotionCurve::EASE_IN,
                EaseKind::Out => MotionCurve::EASE_OUT,
                EaseKind::InOut => MotionCurve::EASE_IN_OUT,
            },
            params: [ms as f32, 0.0, 0.0],
        },
        Curve::Spring {
            stiffness,
            damping,
            v0,
        } => MotionCurve {
            kind: MotionCurve::SPRING,
            params: [stiffness, damping, v0],
        },
    }
}

/// The numbers of a curve that were worked out, by where they are written.
type CurveValues = smallvec::SmallVec<[(Span, f64); 4]>;

impl Interpreter {
    /// What the curve `anim` is now: its words, the theme's tokens and the
    /// numbers the program works out, which may be others than last frame.
    pub(super) fn motion_spec<'e>(
        &mut self,
        anim: &'e Expr,
    ) -> Result<crate::interp::anim::MotionSpec<'e>, crate::diagnostics::CompileError> {
        let values = self.curve_values(anim);
        crate::interp::anim::resolve_motion_in(anim, self.known(&values))
    }

    /// Works out the numbers of `anim` that are not written out. Nothing is
    /// evaluated, or allocated, for a curve of literals.
    fn curve_values(&mut self, anim: &Expr) -> CurveValues {
        let mut unwritten: smallvec::SmallVec<[&Expr; 4]> = smallvec::SmallVec::new();
        crate::interp::anim::unwritten_numbers(anim, &self.env, &mut |e| unwritten.push(e));
        let mut values = CurveValues::new();
        for expr in unwritten {
            #[allow(clippy::cast_precision_loss)]
            let value = match self.eval_pure(expr) {
                Value::Int(n) => n as f64,
                Value::Float(f) => f,
                _ => continue,
            };
            values.push((expr.span(), value));
        }
        values
    }

    /// What a curve is resolved with while the program runs.
    fn known<'a>(&'a self, values: &'a CurveValues) -> crate::interp::anim::Known<'a> {
        crate::interp::anim::Known {
            values: Some(values),
            ..self.known_to_checks()
        }
    }

    /// What a curve is checked with before its numbers are known.
    pub(super) fn known_to_checks(&self) -> crate::interp::anim::Known<'_> {
        crate::interp::anim::Known {
            theme: Some(&self.theme),
            scope: Some(&self.env),
            values: None,
        }
    }

    /// Samples a keyframed colour sequence (RFC-0025 §3 × RFC-0010 A3): the two
    /// steps surrounding "now", mixed in OKLab so the sweep has no muddy
    /// mid-points. Returns `None` only if the sequence is malformed (already
    /// reported) or its steps are not colours.
    pub(super) fn eval_keyframe_color(&mut self, expr: &Expr) -> Option<i64> {
        let blend = self.keyframe_blend(expr)?;
        let lo = self.eval_pure(blend.lo).as_int()?;
        if blend.t <= 0.0 {
            return Some(lo);
        }
        let hi = self.eval_pure(blend.hi).as_int()?;
        Some(mix_hex_oklab(lo, hi, blend.t))
    }

    /// Drives one colour `with` animation (RFC-0010 A3): interpolates from the
    /// current colour to the target in OKLab (one [`Motion`] per channel, plus
    /// a fourth for the alpha byte, a translucent `backdrop_tint`/`bg` fades
    /// in and out rather than popping, RFC-0023), so the transition is
    /// perceptually uniform and interruptible. Returns the current colour
    /// packed as `0xAARRGGBB`, opaque targets carry `AA = 0xFF`, which every
    /// consumer's alpha auto-detect reads as the same opaque colour.
    ///
    /// [`Motion`]: byard_core::frame::Motion
    pub(super) fn eval_animated_color(&mut self, target: &Expr, anim: &Expr, key: AnimKey) -> i64 {
        let target_int = self.eval_pure(target).as_int().unwrap_or(0);
        // Without an advancing clock, jump straight to the target (mirrors the
        // scalar path, never latch `has_active_animations` on t=0).
        if !self.clock_set {
            return target_int;
        }
        let Ok(spec) = self.motion_spec(anim) else {
            return target_int;
        };
        let packed = pack_curve(spec.curve);
        let now = self.now_ms;
        // RFC-0025: a repeating/delayed colour runs on its own timeline. Its
        // endpoints are two *colours*, so the channels are driven together off
        // one shared phase rather than each settling on its own.
        if !spec.is_plain() {
            // A colour that comes and goes is motion too; one fade is not.
            if self.reduced_motion {
                return target_int;
            }
            return self.eval_looped_color(target_int, &spec, key);
        }
        let target_ch = color_channels(target_int);
        let motions = self.color_animations.entry(key).or_insert_with(|| {
            [0, 1, 2, 3].map(|i| byard_core::frame::Motion {
                from: target_ch[i],
                to: target_ch[i],
                start_ms: now,
                curve: packed,
            })
        });
        let mut current = [0.0_f32; 4];
        let mut all_settled = true;
        for (i, m) in motions.iter_mut().enumerate() {
            if (m.to - target_ch[i]).abs() > 1e-5 {
                let here = m.sample(now);
                m.from = here;
                m.to = target_ch[i];
                m.start_ms = now;
            }
            m.curve = packed;
            current[i] = m.sample(now);
            if !m.is_settled_with_eps(now, ANIM_SETTLE_EPS_POS, ANIM_SETTLE_EPS_VEL) {
                all_settled = false;
            }
        }
        if !all_settled {
            self.note_active();
        }
        color_from_channels(current)
    }

    /// Drives a `with` after a whole gradient (RFC-0057 §3): `target` is a
    /// gradient tuple or a conditional of them, `anim` the curve.
    ///
    /// The chosen leaf is the goal. The persisted [`GradientAnim`] moves the
    /// gradient toward it with one progress `Motion`, blending the stops in
    /// premultiplied OKLab and the geometry as numbers. A goal of another kind
    /// or with another number of stops cannot be blended, so it is jumped to
    /// (the checker reports the cases a program can show, `GradientShapeMismatch`).
    pub(super) fn eval_animated_gradient(
        &mut self,
        target: &Expr,
        anim: &Expr,
        key: AnimKey,
        offset: f32,
    ) -> Option<byard_core::frame::Gradient> {
        let leaf = self.pick_gradient_leaf(target);
        let mut goal = self.resolve_gradient_expr(leaf, offset)?;
        if !self.clock_set {
            return Some(goal);
        }
        let Ok(spec) = self.motion_spec(anim) else {
            return Some(goal);
        };
        let stops = gradient_stop_count(leaf);
        // The ends are compared and stored without the offset, which the
        // gradient's own `gradient_offset` owns.
        goal.offset = 0.0;
        let (now, curve) = (self.now_ms, pack_curve(spec.curve));
        let rest = |to| GradientAnim {
            from: to,
            to,
            stops,
            progress: byard_core::frame::Motion {
                from: 1.0,
                to: 1.0,
                start_ms: now,
                curve,
            },
        };
        let record = self
            .gradient_animations
            .entry(key)
            .or_insert_with(|| rest(goal));
        if record.stops != stops || record.to.kind != goal.kind {
            *record = rest(goal);
        } else if record.to != goal {
            let here = blend_gradients(&record.from, &record.to, record.progress.sample(now));
            record.from = here;
            record.to = goal;
            record.progress = byard_core::frame::Motion {
                from: 0.0,
                to: 1.0,
                start_ms: now,
                curve,
            };
        }
        record.progress.curve = curve;
        let settled =
            record
                .progress
                .is_settled_with_eps(now, ANIM_SETTLE_EPS_POS, ANIM_SETTLE_EPS_VEL);
        let mut shown = if settled {
            record.to
        } else {
            blend_gradients(&record.from, &record.to, record.progress.sample(now))
        };
        if self.reduced_motion {
            // The colours fade; where they are does not travel.
            shown = byard_core::frame::Gradient {
                stops: shown.stops,
                ..record.to
            };
        }
        shown.offset = offset;
        if !settled {
            self.note_active();
        }
        Some(shown)
    }

    /// RFC-0059: a `with` after a whole `shadow:` value. The chosen shadows are
    /// the goal; the persisted [`ShadowAnim`] moves the list toward it with one
    /// progress, every offset, blur and spread as a number and every colour in
    /// premultiplied OKLab (RFC-0057). A list that grows or shrinks fades its
    /// extra shadows in or out where they stand.
    pub(super) fn eval_animated_shadows(
        &mut self,
        target: &Expr,
        anim: &Expr,
        key: AnimKey,
    ) -> Vec<super::props::ShadowSpec> {
        let goal = self.shadows_of(target);
        if !self.clock_set {
            return goal;
        }
        let Ok(spec) = self.motion_spec(anim) else {
            return goal;
        };
        let (now, curve) = (self.now_ms, pack_curve(spec.curve));
        let record = self
            .shadow_animations
            .entry(key)
            .or_insert_with(|| ShadowAnim {
                from: goal.clone(),
                to: goal.clone(),
                progress: byard_core::frame::Motion {
                    from: 1.0,
                    to: 1.0,
                    start_ms: now,
                    curve,
                },
            });
        if record.to != goal {
            let t = record.progress.sample(now);
            record.from = blend_shadows(&record.from, &record.to, t);
            record.to = goal;
            record.progress = byard_core::frame::Motion {
                from: 0.0,
                to: 1.0,
                start_ms: now,
                curve,
            };
        }
        record.progress.curve = curve;
        let settled =
            record
                .progress
                .is_settled_with_eps(now, ANIM_SETTLE_EPS_POS, ANIM_SETTLE_EPS_VEL);
        let shown = if settled {
            record.to.clone()
        } else {
            blend_shadows(&record.from, &record.to, record.progress.sample(now))
        };
        if !settled {
            self.note_active();
        }
        shown
    }

    /// The gradient tuple a gradient value stands for: the value itself, or the
    /// branch of a conditional its condition picks, to any depth.
    pub(super) fn pick_gradient_leaf<'e>(&mut self, mut expr: &'e Expr) -> &'e Expr {
        while let Expr::Ternary {
            cond, then, els, ..
        } = expr
        {
            expr = if self.eval_pure(cond).as_bool() == Some(true) {
                then
            } else {
                els
            };
        }
        expr
    }

    /// Drives one repeating / delayed colour animation (RFC-0025 × RFC-0010 A3).
    ///
    /// The four channels are two *colours* apart, not four independent scalars,
    /// so they share one period (the longest channel's) and one phase: the whole
    /// colour arrives together, and an alternating loop reverses as one.
    fn eval_looped_color(
        &mut self,
        target_int: i64,
        spec: &crate::interp::anim::MotionSpec<'_>,
        key: AnimKey,
    ) -> i64 {
        let from_int = spec.from.map_or(target_int, |expr| {
            self.eval_pure(expr).as_int().unwrap_or(target_int)
        });
        let now = self.now_ms;
        let curve = pack_curve(spec.curve);
        let (from_ch, to_ch) = (color_channels(from_int), color_channels(target_int));
        let motions: [byard_core::frame::Motion; 4] =
            std::array::from_fn(|i| byard_core::frame::Motion {
                from: from_ch[i],
                to: to_ch[i],
                start_ms: now,
                curve,
            });
        match self.loop_at(&motions, spec, key) {
            Some(t_secs) => {
                color_from_channels(std::array::from_fn(|i| motions[i].sample_secs(t_secs)))
            }
            None => color_from_channels(from_ch),
        }
    }

    /// Drives one `with` animation (RFC-0010): resolves the target and curve,
    /// advances (or seeds) the persisted [`Motion`](byard_core::frame::Motion)
    /// keyed by `key`, and returns the value sampled at the current engine time.
    /// A target change reseeds `from` to the current on-screen value so a
    /// mid-flight reversal is continuous.
    pub(super) fn eval_animated(&mut self, target: &Expr, anim: &Expr, key: AnimKey) -> Value {
        let probing = self.first_measure_pending();
        if probing {
            self.ctx.start_read_log();
        }
        let target_value = self.eval_pure(target);
        self.snap_seq = if probing && self.read_first_measure() {
            self.frame_seq
        } else {
            0
        };
        // No advancing clock (a host that never calls `set_now_ms`, e.g. a
        // non-animating test path): resolve straight to the target so an
        // animation can never latch `has_active_animations` on `t = 0` forever.
        // The same for a person who asked for less motion.
        if !self.moves() {
            return target_value;
        }
        let Ok(spec) = self.motion_spec(anim) else {
            // The checker already reported this; render the target inertly.
            return target_value;
        };
        let target_val = match target_value {
            #[allow(clippy::cast_possible_truncation)]
            Value::Float(f) => f as f32,
            #[allow(clippy::cast_precision_loss)]
            Value::Int(n) => n as f32,
            // A coordinate pair animates component-wise off one shared clock, so
            // `translate: (0, 0) with anim.spring(delay: i * 50ms)` (RFC-0025's
            // stagger shape) moves as one. Only the RFC-0025 paths handle a pair;
            // a plain `with` keeps its historical pass-through.
            Value::Tuple(items) if !spec.is_plain() => {
                return self.eval_looped_pair(items, &spec, key);
            }
            // RFC-0066: a pair moves on a plain curve too, each axis on a motion
            // of its own, so `translate: (0, 0) with t.springSpatialFast` and the
            // `on enter` and `on leave` that start and end it are motion and not
            // a jump.
            Value::Tuple(mut items) => {
                if items.iter().any(|(_, v)| spacing_value(v).is_none()) {
                    return Value::Tuple(items);
                }
                for (axis, (_, v)) in items.iter_mut().enumerate() {
                    let to = spacing_value(v).unwrap_or_default();
                    let part = u8::try_from(axis + 1).unwrap_or(4).min(4);
                    *v = Value::Float(f64::from(self.animate_f32(to, &spec, key.part(part))));
                }
                return Value::Tuple(items);
            }
            // Anything else can't be interpolated, pass it through untouched
            // (the checker already restricts `with` to numeric props).
            other => return other,
        };
        Value::Float(f64::from(self.animate_f32(target_val, &spec, key)))
    }

    /// Whether the frame before this one was an element's first measurement
    /// and its handler wrote something: only then is a read log of the
    /// target worth taking.
    fn first_measure_pending(&self) -> bool {
        self.first_measure_seq != 0
            && self.frame_seq == self.first_measure_seq + 1
            && !self.first_measure_written.is_empty()
    }

    /// Whether the target, as it was just evaluated, read something an
    /// element's first `on measure` wrote: only that value is where the
    /// element *is*. A change the same frame made for another reason, a
    /// branch of the target that did not read it, is still a change.
    fn read_first_measure(&mut self) -> bool {
        let (signals, memos) = self.ctx.take_read_log();
        let written = &self.first_measure_written;
        signals.iter().any(|s| written.contains(s))
            || memos.iter().any(|m| self.ctx.memo_reads_any(*m, written))
    }

    /// Moves one number towards `target_val` on the motion `spec` names, under
    /// `key`, and returns where it is now (RFC-0010, RFC-0025). Marks the frame
    /// active until the motion settles. The scalar `with` and each slot of an
    /// animated tuple ([`Self::animate_quad`]) go through here.
    fn animate_f32(
        &mut self,
        target_val: f32,
        spec: &crate::interp::anim::MotionSpec<'_>,
        key: AnimKey,
    ) -> f32 {
        // RFC-0025: a repeating, delayed or explicitly-started animation runs on
        // its own timeline; everything else keeps the original single-shot path
        // below, byte for byte.
        if !spec.is_plain() {
            return self.eval_looped(target_val, spec, key);
        }
        let packed = pack_curve(spec.curve);
        let now = self.now_ms;
        // The frame after an element is measured for the first time: what it
        // wrote is where the element is, so an animation still on its first
        // value starts from there and does not travel from the placeholder.
        let measured = self.snap_seq != 0 && self.snap_seq == self.frame_seq;
        let motion = self
            .animations
            .entry(key)
            .or_insert_with(|| byard_core::frame::Motion {
                from: target_val,
                to: target_val,
                start_ms: now,
                curve: packed,
            });
        // Retarget on a goal change: reseed `from` to where the property
        // actually is right now (interruptible spring), restart the clock.
        if (motion.to - target_val).abs() > f32::EPSILON {
            let current = if measured && (motion.from - motion.to).abs() <= f32::EPSILON {
                target_val
            } else {
                motion.sample(now)
            };
            motion.from = current;
            motion.to = target_val;
            motion.start_ms = now;
        }
        // Keep the curve in sync (a hot-reload may have edited it).
        motion.curve = packed;
        let sampled = motion.sample(now);
        // `Motion::DEFAULT_EPS_*` are pixel-scaled (0.5), far too loose for the
        // ratio/opacity/radian props that also animate through this one generic
        // path, with them an ease-out could read "settled" while still visibly
        // short of the target. Use tight, unit-agnostic epsilons: position is
        // the final-value accuracy gate; the velocity gate keeps a spring's
        // overshoot alive instead of freezing it at the first target crossing.
        let settled = motion.is_settled_with_eps(now, ANIM_SETTLE_EPS_POS, ANIM_SETTLE_EPS_VEL);
        if !settled {
            self.note_active();
        }
        sampled
    }

    /// Moves the four slots of a radius, a padding or a margin towards
    /// `target` on the motion `anim` names, each on a motion of its own
    /// (RFC-0061), and returns where they are now.
    ///
    /// The slots are keyed by the `with` node's `span` and their index, so a
    /// `?:` between `(4, 4, 0, 0)` and `4` retargets only the slots whose goal
    /// changed, and an interrupted slot continues from where it is. With no
    /// clock, or a curve the checker already rejected, the target is returned
    /// as is.
    pub(super) fn animate_quad(&mut self, target: [f32; 4], anim: &Expr, span: Span) -> [f32; 4] {
        if !self.moves() {
            return target;
        }
        let Ok(spec) = self.motion_spec(anim) else {
            return target;
        };
        let key = self.anim_key(span);
        let mut out = target;
        for (part, slot) in (1_u8..).zip(out.iter_mut()) {
            *slot = self.animate_f32(*slot, &spec, key.part(part));
        }
        out
    }

    /// Drives one repeating / delayed / explicitly-started `with` animation
    /// (RFC-0025 §1, §5) and returns the value sampled at the current engine
    /// time.
    ///
    /// A repeating animation needs no persisted endpoints, it is fully
    /// determined by `from`, `to`, the curve and its own timeline, all of which
    /// are recomputed each frame. What *is* persisted is the timeline
    /// ([`LoopClock`]), which the RFC-0025 clock reduces to an offset inside one
    /// iteration ([`loop_phase`](byard_core::frame::loop_phase)) for the curve to
    /// be sampled at. A finite repeat that has played out holds its final value
    /// and leaves the active set; an infinite one never does, which is what keeps
    /// frames flowing for a spinner.
    fn eval_looped(
        &mut self,
        target_val: f32,
        spec: &crate::interp::anim::MotionSpec<'_>,
        key: AnimKey,
    ) -> f32 {
        let from_val = match spec.from {
            Some(expr) => self.eval_number(expr, target_val),
            None => self.remembered_start(key, target_val, pack_curve(spec.curve)),
        };
        let motion = byard_core::frame::Motion {
            from: from_val,
            to: target_val,
            start_ms: self.now_ms,
            curve: pack_curve(spec.curve),
        };
        match self.loop_at(&[motion], spec, key) {
            Some(phase) => motion.sample_secs(phase),
            None => from_val,
        }
    }

    /// Where a delayed, staggered or repeating animation with no `from:` starts
    /// (RFC-0066 §3): the target it had before this one, so an element that
    /// arrives at a value (`on enter` gave it the first) moves from that value
    /// to its own, whatever the curve's delay or stagger. The target itself while
    /// it has not changed, which is what an animation with no `from:` always did.
    fn remembered_start(
        &mut self,
        key: AnimKey,
        target: f32,
        curve: byard_core::frame::MotionCurve,
    ) -> f32 {
        let now = self.now_ms;
        let m = self
            .animations
            .entry(key)
            .or_insert_with(|| byard_core::frame::Motion {
                from: target,
                to: target,
                start_ms: now,
                curve,
            });
        if (m.to - target).abs() > f32::EPSILON {
            m.from = m.to;
            m.to = target;
        }
        m.from
    }

    /// The pair form of [`Self::eval_looped`]: each component gets its own
    /// endpoints, all sampled off one shared phase so the axes stay in lockstep
    /// (a diagonal entrance must not arrive one axis at a time). A `from:` may be
    /// a pair or a scalar broadcast to both axes.
    fn eval_looped_pair(
        &mut self,
        mut items: Vec<(Option<Symbol>, Value)>,
        spec: &crate::interp::anim::MotionSpec<'_>,
        key: AnimKey,
    ) -> Value {
        // A non-numeric component can't be interpolated; pass the pair through
        // as written.
        if items.iter().any(|(_, v)| spacing_value(v).is_none()) {
            return Value::Tuple(items);
        }
        let from_value = spec.from.map(|expr| self.eval_pure(expr));
        let curve = pack_curve(spec.curve);
        let now = self.now_ms;
        // A pair has two components, so this only reaches the heap for a wider
        // tuple.
        let mut starts: smallvec::SmallVec<[f32; 2]> = smallvec::SmallVec::new();
        if from_value.is_none() {
            for (axis, (_, v)) in items.iter().enumerate() {
                let to = spacing_value(v).unwrap_or_default();
                let part = u8::try_from(axis + 1).unwrap_or(4).min(4);
                starts.push(self.remembered_start(key.part(part), to, curve));
            }
        }
        let motions: smallvec::SmallVec<[byard_core::frame::Motion; 2]> = items
            .iter()
            .enumerate()
            .map(|(axis, (_, v))| {
                let to = spacing_value(v).unwrap_or_default();
                let from = match &from_value {
                    Some(Value::Tuple(from_items)) => from_items
                        .get(axis)
                        .and_then(|(_, v)| spacing_value(v))
                        .unwrap_or(to),
                    Some(scalar) => spacing_value(scalar).unwrap_or(to),
                    None => starts.get(axis).copied().unwrap_or(to),
                };
                byard_core::frame::Motion {
                    from,
                    to,
                    start_ms: now,
                    curve,
                }
            })
            .collect();
        let phase = self.loop_at(&motions, spec, key);
        // The sampled pair keeps the target's field names, so it is written
        // over the target's own components rather than into a fresh tuple.
        for ((_, value), motion) in items.iter_mut().zip(&motions) {
            let sampled = match phase {
                Some(t_secs) => motion.sample_secs(t_secs),
                None => motion.from,
            };
            *value = Value::Float(f64::from(sampled));
        }
        Value::Tuple(items)
    }

    /// The shared body of every repeating animation (RFC-0025 §1, §5): advances
    /// the timeline for `key`, applies the delay, and returns the offset *inside
    /// one iteration* at which `motions` should be sampled, or `None` while the
    /// delay is still holding the start value.
    ///
    /// All components share one period (the longest), so a multi-channel
    /// animation, a pair of axes, a colour's four channels, completes each play
    /// as a unit and alternates as a unit.
    fn loop_at(
        &mut self,
        motions: &[byard_core::frame::Motion],
        spec: &crate::interp::anim::MotionSpec<'_>,
        key: AnimKey,
    ) -> Option<f32> {
        use byard_core::frame::{Motion, loop_phase};

        // A goal change restarts the sequence from its own start value, an
        // oscillation has two fixed endpoints, so there is nothing to reseed
        // `from` from (unlike the interruptible one-shot spring).
        // A `restart:` witness joins the endpoints in the fingerprint, so a
        // change to it restarts the timeline exactly as a retarget would, the
        // reference-free "play that again" (RFC-0025 §5's replay case). It is
        // never *cancellable*: a replay is meant to run its delays again.
        let restart = spec.restart.map(|expr| self.restart_key(expr));
        let fingerprint = endpoint_key(motions) ^ restart.unwrap_or(0);
        let cancellable = spec.delay.is_cancellable() && restart.is_none();
        let (elapsed, honor_delay) = self.loop_elapsed(key, fingerprint, cancellable);
        // §5: on a *retarget* a `delay:` is cancelled, the animation heads for
        // the new target at once, so a delayed transition can never overwrite a
        // more recent interaction, while a stagger's offset is honoured again
        // and the cascade replays in order. On the first mount both wait.
        let delay_ms = if honor_delay {
            self.eval_delay(&spec.delay)
        } else {
            0
        };
        // Still inside the delay: hold the start value, and stay in the active
        // set so the frames that will start the motion keep coming.
        if elapsed < delay_ms {
            self.note_active();
            return None;
        }
        let period = motions
            .iter()
            .map(|m| m.natural_duration_ms(ANIM_SETTLE_EPS_POS))
            .max()
            .unwrap_or(Motion::MIN_PERIOD_MS);
        let phase = loop_phase(period, elapsed - delay_ms, spec.repeat, spec.reverse);
        if !phase.finished {
            // A loop that never ends does not keep a leaving element drawn.
            if matches!(spec.repeat, RepeatMode::Infinite) {
                self.endless_seq = self.frame_seq;
            } else {
                self.note_active();
            }
        }
        Some(phase.t_secs)
    }

    /// Samples an `anim.keyframes(…)` value at the current engine time
    /// (RFC-0025 §3). Scalars interpolate numerically; a coordinate pair
    /// interpolates component-wise, so `translate` keyframes work.
    pub(super) fn eval_keyframes(&mut self, expr: &Expr) -> Value {
        let Some(blend) = self.keyframe_blend(expr) else {
            return Value::Unit;
        };
        let lo = self.eval_pure(blend.lo);
        if blend.t <= 0.0 {
            return lo;
        }
        let hi = self.eval_pure(blend.hi);
        lerp_value(&lo, &hi, blend.t)
    }

    /// Positions a keyframe sequence on the engine clock: which two steps
    /// surround "now" and how far between them the value sits (RFC-0025 §3).
    ///
    /// Returns `None` when the sequence is malformed (reported, once, here or
    /// by the attribute checker) or the host never advanced the clock. Marks the animation
    /// active unless a finite sequence has played out, the settling contract
    /// the whole animation system shares.
    fn keyframe_blend<'a>(&mut self, expr: &'a Expr) -> Option<KeyframeBlend<'a>> {
        use byard_core::frame::{MAX_KEYFRAME_STEPS, MotionCurve, keyframe_cursor, loop_phase};

        let values = self.curve_values(expr);
        let known = self.known(&values);
        let track = match crate::interp::anim::resolve_keyframes_in(expr, known)? {
            Ok(track) => track,
            // A sequence the attribute checker never sees (a coordinate in a
            // path body, an argument of a shape) is reported here, once, so it
            // is never a value that is silently flat.
            Err(err) => {
                if !self.errors.contains(&err) {
                    self.errors.push(err);
                }
                return None;
            }
        };
        let key = self.anim_key(expr.span());
        // Without an advancing clock, resolve to the sequence's first value,
        // mirrors the `with` path, and never latches the active set at `t = 0`.
        if !self.clock_set {
            let first = track.steps.first()?.value;
            return Some(KeyframeBlend {
                lo: first,
                hi: first,
                t: 0.0,
            });
        }
        // With less motion a sequence that ends has ended, and one that does not
        // rests where it starts.
        if self.reduced_motion {
            let phase = loop_phase(track.duration_ms, u32::MAX, track.repeat, track.reverse);
            let at_start = !phase.finished || phase.t_secs <= 0.0;
            let step = if at_start {
                track.steps.first()?
            } else {
                track.steps.last()?
            };
            return Some(KeyframeBlend {
                lo: step.value,
                hi: step.value,
                t: 0.0,
            });
        }
        let delay_ms = self.eval_delay(&track.delay);
        // A keyframe track has no endpoints to retarget: its steps *are* the
        // values, so a reactive step just re-blends where the sequence already
        // is rather than restarting it. An explicit `restart:` witness is the one
        // thing that does start it over.
        let fingerprint = track.restart.map_or(0, |expr| self.restart_key(expr));
        let (elapsed, _) = self.loop_elapsed(key, fingerprint, false);
        if elapsed < delay_ms {
            self.note_active();
            let first = track.steps.first()?.value;
            return Some(KeyframeBlend {
                lo: first,
                hi: first,
                t: 0.0,
            });
        }
        let phase = loop_phase(
            track.duration_ms,
            elapsed - delay_ms,
            track.repeat,
            track.reverse,
        );
        if !phase.finished {
            if matches!(track.repeat, RepeatMode::Infinite) {
                self.endless_seq = self.frame_seq;
            } else {
                self.note_active();
            }
        }
        // The step table is capped by the RFC (and validated on resolution), so
        // the timing lookup runs on the stack with no allocation.
        let mut percents = [0.0_f32; MAX_KEYFRAME_STEPS];
        let mut easings = [MotionCurve::LINEAR; MAX_KEYFRAME_STEPS];
        let len = track.steps.len().min(MAX_KEYFRAME_STEPS);
        for (slot, step) in track.steps.iter().enumerate().take(len) {
            percents[slot] = step.percent;
            easings[slot] = step.easing;
        }
        #[allow(clippy::cast_precision_loss)]
        let progress = phase.t_secs / (track.duration_ms as f32 / 1000.0);
        let cursor = keyframe_cursor(&percents[..len], &easings[..len], progress);
        Some(KeyframeBlend {
            lo: track.steps[cursor.lo].value,
            hi: track.steps[cursor.hi].value,
            t: cursor.t,
        })
    }

    /// Evaluates an animation's start offset in milliseconds (RFC-0025 §5).
    /// `anim.stagger(…)` multiplies its per-item step by the loop index, which
    /// is why the offset stays an expression until here.
    fn eval_delay(&mut self, delay: &crate::interp::anim::Delay<'_>) -> u32 {
        use crate::interp::anim::Delay;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let ms = |v: f32| v.max(0.0).min(f32::from(u16::MAX)) as u32;
        match delay {
            Delay::None => 0,
            Delay::Offset(expr) => ms(self.eval_number(expr, 0.0)),
            #[allow(clippy::cast_precision_loss)]
            Delay::Stagger { step_ms, index } => ms(self.eval_number(index, 0.0) * *step_ms as f32),
        }
    }

    /// Hashes a `restart:` witness value (RFC-0025 §5's replay case).
    ///
    /// Only *change* matters, never order or magnitude, so any value the language
    /// can produce is usable as a replay trigger, a counter, a bool, a selected
    /// id, a route name.
    fn restart_key(&mut self, expr: &Expr) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        match self.eval_pure(expr) {
            Value::Int(n) => n.hash(&mut hasher),
            Value::Float(f) => f.to_bits().hash(&mut hasher),
            Value::Bool(b) => b.hash(&mut hasher),
            Value::Str(s) => s.hash(&mut hasher),
            // A structural value hashes through its rendering, coarse, but a
            // replay trigger only needs "is this the same as last frame?".
            other => format!("{other:?}").hash(&mut hasher),
        }
        // Never 0: that is the "no witness" sentinel the keyframe path uses.
        hasher.finish() | 1
    }

    /// Forgets the animation state of the rows `from..to` of `pool`, and of
    /// everything nested inside them (RFC-0025).
    ///
    /// A nested `for` is lowered once per *outer* row, so the pools inside a
    /// vanished row belong to that row alone: walking its lowered nodes for
    /// them, and dropping their slots too, is exact rather than approximate.
    /// Doing it any other way would either leave a nested row's timeline behind
    /// (it resumes mid-flight under whatever takes its place) or drop a live
    /// sibling's (it restarts for no reason the author can see).
    pub(super) fn drop_slot_state(&mut self, pool: usize, from: usize, to: usize) {
        let mut dead: Vec<SignalId> = Vec::new();
        let mut queue: Vec<(usize, usize, usize)> = vec![(pool, from, to)];
        while let Some((p, lo, hi)) = queue.pop() {
            let Some(entry) = self.for_pools.get(p) else {
                continue;
            };
            let hi = hi.min(entry.bodies.len()).min(entry.item_slots.len());
            for i in lo..hi {
                dead.push(entry.item_slots[i]);
                // Descend into the row's own nested pools, whole: every one of
                // their rows is going away with it.
                let mut nested = Vec::new();
                collect_pools(&entry.bodies[i], &mut nested);
                for q in nested {
                    let len = self.for_pools.get(q).map_or(0, |n| n.bodies.len());
                    queue.push((q, 0, len));
                }
            }
        }
        if dead.is_empty() {
            return;
        }
        self.forget_rows(&dead);
        // The rows are gone, but their element signals stay in the pool for the
        // next occupant of the index. What they hold goes once the rows' `on
        // unmount` has read it.
        self.retired.items.append(&mut dead);
    }

    /// Forgets the calls and the animations of the rows whose element signals
    /// are `dead`: both are kept by the slot of that signal, which the next row
    /// may have.
    pub(super) fn forget_rows(&mut self, dead: &[SignalId]) {
        let dead: std::collections::HashSet<u32> = dead.iter().map(|sig| sig.index).collect();
        self.cancel_for_slots(&dead);
        self.animations.retain(|k, _| !dead.contains(&k.slot));
        self.color_animations.retain(|k, _| !dead.contains(&k.slot));
        self.gradient_animations
            .retain(|k, _| !dead.contains(&k.slot));
        self.shadow_animations
            .retain(|k, _| !dead.contains(&k.slot));
        self.anim_clocks.retain(|k, _| !dead.contains(&k.slot));
    }

    /// Records that a motion sampled this frame has not settled: frames must
    /// keep coming, and, for an element that is leaving, it is not gone yet
    /// (RFC-0066 §3).
    pub(super) fn note_active(&mut self) {
        self.any_active = true;
        let group = self.anim_slot.leave;
        if group != 0 && !self.leave_busy.contains(&group) {
            self.leave_busy.push(group);
        }
    }

    /// The animation key for `span` on the instance currently being rendered.
    pub(super) const fn anim_key(&self, span: Span) -> AnimKey {
        AnimKey::new(span, self.anim_slot)
    }

    /// Forgets the animations of the part of instance `owner` that lies inside
    /// `range`, what an unmounted `when` branch (or a popped route) takes with
    /// it (RFC-0025: "no separate stop animation API, the animation lives and
    /// dies with its element").
    ///
    /// `range` is a source range inside the view `owner` is an instance of, and
    /// that view may have other instances whose branch is still showing, so
    /// "inside the range" is not enough: an animation goes only if it belongs to
    /// `owner` itself and its node is in the range, or to a view `owner` called
    /// from a call site that is. Rare (branch flips only), so a linear sweep of
    /// the three maps is the right trade against paying for a reverse index.
    pub(super) fn drop_animation_state(&mut self, range: Span, owner: u32) {
        self.cancel_in_range(range, owner);
        if range.end <= range.start {
            return;
        }
        let inside = |span: Span| span.start >= range.start && span.end <= range.end;
        let instances = &self.instances;
        let goes = |key: &AnimKey| {
            // Climb from the key's instance to the call `owner` made.
            let (mut at, mut call) = (key.inst, None);
            while at != owner {
                if at == 0 {
                    return false;
                }
                let (parent, span) = instances.call(at);
                (at, call) = (parent, Some(span));
            }
            inside(call.unwrap_or(key.span))
        };
        self.animations.retain(|key, _| !goes(key));
        self.color_animations.retain(|key, _| !goes(key));
        self.gradient_animations.retain(|key, _| !goes(key));
        self.shadow_animations.retain(|key, _| !goes(key));
        self.anim_clocks.retain(|key, _| !goes(key));
    }

    /// Advances the RFC-0025 timeline keyed by `key`, returning the milliseconds
    /// elapsed on it and whether its `delay` still applies.
    ///
    /// Three jobs, all of them about *when* rather than *what*:
    /// - seeds the timeline the first time the animation is seen (delay honoured, an entrance is meant to wait);
    /// - implements §2's offscreen pause, missing a whole render means the
    ///   element was not drawn (it left the viewport, or its `when` branch
    ///   collapsed), so the timeline is shifted forward by the time it was away
    ///   instead of counting it as motion: the animation resumes where it
    ///   stopped and costs nothing while it is gone;
    /// - restarts the timeline when the endpoints change (§5). A restart drops a
    ///   `cancellable` delay so the property heads for its new target at once,
    ///   and keeps a stagger's, so the cascade replays in order.
    fn loop_elapsed(&mut self, key: AnimKey, endpoints: u64, cancellable: bool) -> (u32, bool) {
        let (now, seq) = (self.now_ms, self.frame_seq);
        let clock = self.anim_clocks.entry(key).or_insert(LoopClock {
            start_ms: now,
            last_seen_ms: now,
            last_seen_seq: seq,
            endpoints,
            honor_delay: true,
            born_seq: seq,
            retargeted: false,
        });
        if !self.surface_revealing && seq.saturating_sub(clock.last_seen_seq) > 1 {
            clock.start_ms = clock
                .start_ms
                .saturating_add(now.saturating_sub(clock.last_seen_ms));
        }
        clock.last_seen_seq = seq;
        if clock.endpoints != endpoints {
            // The first retarget, on the frame after an element with an `on
            // enter` arrived, is the element leaving the values that block
            // gave it for its own: a mount, whose delay is waited out.
            let arriving = !clock.retargeted
                && self.entering_seq != 0
                && clock.born_seq == self.entering_seq
                && seq == clock.born_seq + 1;
            clock.retargeted = true;
            clock.endpoints = endpoints;
            clock.start_ms = now;
            clock.honor_delay = !cancellable || arriving;
        }
        clock.last_seen_ms = now;
        (now.saturating_sub(clock.start_ms), clock.honor_delay)
    }
}

/// `a` mixed with `b`, `t` of the way from one to the other (`0` is `a`,
/// `1` is `b`), in the same premultiplied OKLab space a colour animation runs
/// through, so a mix is the colour the animation would pass.
pub(super) fn mix_colors(from: i64, to: i64, amount: f64) -> i64 {
    #[allow(clippy::cast_possible_truncation)]
    let amount = amount.clamp(0.0, 1.0) as f32;
    let (start, end) = (color_channels(from), color_channels(to));
    let mut channels = [0.0; 4];
    for (i, channel) in channels.iter_mut().enumerate() {
        *channel = start[i] + (end[i] - start[i]) * amount;
    }
    let mixed = color_from_channels(channels);
    // An opaque result is written as an opaque colour is, `0xRRGGBB`.
    if (mixed >> 24) & 0xFF == 0xFF {
        mixed & 0x00FF_FFFF
    } else {
        mixed
    }
}
