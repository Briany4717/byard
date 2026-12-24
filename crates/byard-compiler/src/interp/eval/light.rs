//! The light of an element's edge: what `light` holds at rest, and how
//! `hand_light` answers the pointer, the keyboard's focus and a press. And the
//! `aurora`, the light of the whole element while something works.
//!
//! Emitted right after the element's background, so it is over it and under the
//! element's children. An element that writes neither property costs one scan of
//! its attribute names, and one that writes `hand_light` alone paints nothing
//! until a hand is near.

use byard_core::frame::{RenderFrame, Transform};
use byard_core::light::{Light, LightLook};

use super::Interpreter;
use crate::interp::events::{StyleState, local_point};
use crate::interp::intrinsics::{Rect, color_rgba_auto};
use crate::parser::ast::Attr;

/// How near the pointer has to be for an edge to answer it, in logical pixels.
const HAND_REACH: f32 = 44.0;
/// What is left of the answer at that distance.
const HAND_FALL: f32 = 0.85;
/// How long the edge takes to follow, in milliseconds.
const HAND_MS: f32 = 240.0;
/// How long a press takes to run round the edge, in milliseconds.
const PRESS_MS: f32 = 820.0;
/// How far a press has already run on its first frame.
const PRESS_START: f32 = 0.22;
/// The moment a press starts to go out, as a part of its time.
const PRESS_FADE: f32 = 0.45;

/// The five colours a hand brings when the theme names none (`light_1` to
/// `light_5`): azure, green, amber, coral and violet, light scheme then dark.
const HAND_COLORS: [[i64; 5]; 2] = [
    [0x0A_7BF0, 0x00_A555, 0xC9_8600, 0xE5_284A, 0x8B_2EFF],
    [0x2E_9BFF, 0x1B_E67E, 0xFF_C02E, 0xFF_5169, 0xA4_5CFF],
];
const HAND_TOKENS: [&str; 5] = ["light1", "light2", "light3", "light4", "light5"];

/// The five colours of an aurora when the theme names none (`aurora_1` to
/// `aurora_5`), light scheme then dark: the lights again, more saturated.
const AURORA_COLORS: [[i64; 5]; 2] = [
    [0x7C_C4FF, 0x7B_E3B0, 0xFF_D07A, 0xFF_9C8A, 0xC0_A8FF],
    [0x00_50FF, 0x00_C26A, 0xFF_8A00, 0xFF_0F4B, 0x6A_00FF],
];
const AURORA_TOKENS: [&str; 5] = ["aurora1", "aurora2", "aurora3", "aurora4", "aurora5"];
/// How hard an aurora is pulled up, and how hard it is let go: the stiffness of
/// a spring that never overshoots.
const AURORA_UP: f32 = 22.0;
const AURORA_OUT: f32 = 9.0;
/// Where its lower edge is on its first frame, in seconds.
const AURORA_START: f32 = 3.0;
/// The power it is out at.
const AURORA_LEFT: f32 = 0.002;
/// How many may be remembered before those that are gone are let go.
const AURORAS_KEPT: usize = 8;

/// The aurora of one element. Kept only while it shows.
#[derive(Clone, Copy, Debug)]
pub(super) struct Aurora {
    on: bool,
    /// Its power and how fast that changed when it was last turned on or off.
    power: f32,
    speed: f32,
    /// The colour it was at then.
    hue: f32,
    turned_ms: u32,
    started_ms: u32,
    /// The frame it was last painted in.
    seen: u64,
}

impl Aurora {
    fn new(now: u32) -> Self {
        Self {
            on: true,
            power: 0.0,
            speed: 0.0,
            hue: 0.0,
            turned_ms: now,
            started_ms: now,
            seen: 0,
        }
    }

    /// The power now and how fast it changes, on a critically damped spring.
    fn at(&self, now: u32) -> (f32, f32) {
        let t = elapsed(self.turned_ms, now) / 1000.0;
        let (goal, pull) = if self.on {
            (1.0, AURORA_UP)
        } else {
            (0.0, AURORA_OUT)
        };
        let w = pull.sqrt();
        let a = self.power - goal;
        let b = self.speed + w * a;
        let left = (-w * t).exp();
        (goal + (a + b * t) * left, (b - w * (a + b * t)) * left)
    }

    /// The colour it is at: one more each second while it is up, and on to the
    /// next whole one while it goes out.
    fn hue_at(&self, now: u32) -> f32 {
        let t = elapsed(self.turned_ms, now) / 1000.0;
        if self.on {
            return self.hue + t;
        }
        let goal = (self.hue - 0.12).ceil();
        goal + (self.hue - goal) * (-3.0 * t).exp()
    }

    /// Turns it on or off from wherever it is.
    fn turn(&mut self, on: bool, now: u32) {
        if self.on != on {
            let hue = self.hue_at(now);
            (self.power, self.speed) = self.at(now);
            self.hue = hue;
            self.on = on;
            self.turned_ms = now;
        }
    }
}

/// How one element answers the hand. Kept only while it does.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct HandLight {
    /// The answer it is going from and to, and since when.
    from: f32,
    to: f32,
    since_ms: u32,
    /// Where the pointer last was, from the element's centre.
    at: [f32; 2],
    /// Whether it was held on the last frame, so that one press runs once.
    held: bool,
    /// The press that is running: where, from the centre, and since when.
    press: Option<([f32; 2], u32)>,
    /// The frame it was last painted in.
    seen: u64,
}

/// How many elements may be remembered before those that are gone are let go.
/// One hand is near a few at a time, so a program never gets here unless it
/// takes away elements while they are lit.
const HANDS_KEPT: usize = 64;

impl HandLight {
    fn heat(&self, now: u32) -> f32 {
        let t = elapsed(self.since_ms, now) / HAND_MS;
        self.from + (self.to - self.from) * bezier([0.25, 0.1, 0.25, 1.0], t)
    }

    fn settled(&self, now: u32) -> bool {
        (self.from - self.to).abs() < f32::EPSILON || elapsed(self.since_ms, now) >= HAND_MS
    }

    /// Goes to `to` from wherever it is.
    fn aim(&mut self, to: f32, now: u32) {
        if (self.to - to).abs() > 0.004 {
            self.from = self.heat(now);
            self.to = to;
            self.since_ms = now;
        }
    }

    /// Whether there is nothing left to show or to remember.
    fn is_out(&self, now: u32) -> bool {
        !self.held && self.press.is_none() && self.to <= 0.0 && self.settled(now)
    }
}

#[allow(clippy::cast_precision_loss)]
fn elapsed(since: u32, now: u32) -> f32 {
    now.saturating_sub(since) as f32
}

/// The height of a CSS `cubic-bezier` at `x`.
fn bezier([x1, y1, x2, y2]: [f32; 4], x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    let at = |a: f32, b: f32, t: f32| {
        let u = 1.0 - t;
        3.0 * u * u * t * a + 3.0 * u * t * t * b + t * t * t
    };
    // Halving is enough: 14 steps leave less than a 16,000th.
    let (mut low, mut high) = (0.0_f32, 1.0_f32);
    for _ in 0..14 {
        let mid = f32::midpoint(low, high);
        if at(x1, x2, mid) < x {
            low = mid;
        } else {
            high = mid;
        }
    }
    at(y1, y2, f32::midpoint(low, high))
}

/// `a` with `amount` of `b`, mixed as the design's values are written: in the
/// encoded colour, not in linear light.
fn mix_encoded(a: [f32; 4], b: [f32; 4], amount: f32) -> [f32; 4] {
    use byard_core::color::{linear_to_srgb, srgb_to_linear};
    let one = |i: usize| {
        let (x, y) = (linear_to_srgb(a[i]), linear_to_srgb(b[i]));
        srgb_to_linear(x + (y - x) * amount)
    };
    [one(0), one(1), one(2), 1.0]
}

/// The shape a light sits on: the element's own.
#[derive(Clone, Copy)]
pub(super) struct Piece {
    pub(super) rect: Rect,
    pub(super) radii: [f32; 4],
    pub(super) smooth: f32,
    pub(super) transform: Transform,
    pub(super) opacity: f32,
}

impl Interpreter {
    /// Paints the light of one element, if it writes any.
    pub(super) fn emit_light(
        &mut self,
        attrs: &[Attr],
        uid: u32,
        elem: Option<u32>,
        piece: Piece,
        frame: &mut RenderFrame,
    ) {
        let writes = |name: &str| attrs.iter().any(|a| a.name.as_str() == name);
        let holds = writes("light");
        let answers = writes("hand_light");
        let shines = writes("aurora");
        if !holds && !answers && !shines {
            return;
        }
        let (w, h) = (piece.rect.w, piece.rect.h);
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let dark = self.theme_is_dark();
        let shape = byard_core::BoxInstance {
            rect: [piece.rect.x, piece.rect.y, w, h],
            color: [0.0; 4],
            radii: piece.radii,
            transform: piece.transform,
            smooth: piece.smooth,
        };
        if shines {
            if let Some(light) = self.read_aurora(attrs, uid, dark) {
                frame.push_light(shape, piece.opacity, light);
            }
            if !holds && !answers {
                return;
            }
        }
        let mut light = Light {
            dark,
            ..Light::default()
        };
        if holds {
            self.read_held_light(attrs, (w, h), &mut light);
        }
        if answers && self.eval_bool_prop(attrs, "hand_light") == Some(true) {
            self.follow_hand(uid, elem, piece, &mut light);
        } else {
            self.hand_lights.remove(&uid);
        }
        frame.push_light(shape, piece.opacity, light);
    }

    /// The element's aurora now: up while `aurora` is true, and going out after.
    #[allow(clippy::cast_precision_loss)]
    fn read_aurora(&mut self, attrs: &[Attr], uid: u32, dark: bool) -> Option<Light> {
        let on = self.eval_bool_prop(attrs, "aurora") == Some(true);
        let first = self.eval_int_prop(attrs, "aurora_light").unwrap_or(1);
        let now = self.now_ms;
        let (power, hue, seconds) = if self.moves() {
            let mut aurora = match self.auroras.get(&uid) {
                Some(known) => *known,
                None if on => Aurora::new(now),
                None => return None,
            };
            aurora.turn(on, now);
            let (power, _) = aurora.at(now);
            if !on && power < AURORA_LEFT {
                self.auroras.remove(&uid);
                return None;
            }
            aurora.seen = self.frame_seq;
            if self.auroras.len() > AURORAS_KEPT {
                let last = self.frame_seq.wrapping_sub(1);
                self.auroras.retain(|_, a| a.seen >= last);
            }
            self.auroras.insert(uid, aurora);
            if on {
                self.endless_seq = self.frame_seq;
            } else {
                self.any_active = true;
            }
            let seconds = AURORA_START + elapsed(aurora.started_ms, now) / 1000.0;
            (power, aurora.hue_at(now), seconds)
        } else {
            // With no clock, or for a person who asked for less motion, it is
            // there or it is not.
            self.auroras.remove(&uid);
            (f32::from(u8::from(on)), 0.0, AURORA_START)
        };
        let own = AURORA_COLORS[usize::from(dark)];
        let colors = std::array::from_fn(|i| {
            let named = self.theme.color(AURORA_TOKENS[i], dark);
            color_rgba_auto(named.unwrap_or(own[i]))
        });
        let first = (first.clamp(1, 5) - 1) as f32;
        Some(Light::aurora(colors, dark, power, first + hue, seconds))
    }

    /// The light at rest: `light`, `light_halo`, `light_look`, `light_rest`,
    /// `light_at` and `light_reach`.
    #[allow(clippy::cast_possible_truncation)]
    fn read_held_light(&mut self, attrs: &[Attr], (w, h): (f32, f32), light: &mut Light) {
        // Every property is read whether or not the light shows, so a `with` on
        // one keeps its place while the colour fades in.
        let color = self.eval_color_prop(attrs, "light");
        let halo = self.eval_color_prop(attrs, "light_halo");
        let rest = self.eval_float_prop(attrs, "light_rest");
        let Some(color) = color.map(color_rgba_auto) else {
            return;
        };
        light.color = color;
        light.halo = halo.map_or([color[0], color[1], color[2], 1.0], color_rgba_auto);
        light.hot = mix_encoded(color, [1.0; 4], if light.dark { 0.78 } else { 0.12 });
        light.rest = rest.map_or(0.0, |v| (v as f32).clamp(0.0, 1.0));
        if attrs.iter().any(|a| a.name.as_str() == "light_at") {
            let at = self.resolve_axis_pair(attrs, "light_at", (0.5, 0.5));
            let reach = self.resolve_axis_pair(attrs, "light_reach", (90.0, 60.0));
            light.look = LightLook::Gathered;
            light.at = [(at.0 - 0.5) * w, (at.1 - 0.5) * h];
            light.reach = [reach.0.max(0.0), reach.1.max(0.0)];
        } else if Self::enum_prop(attrs, "light_look") == Some("clear") {
            light.look = LightLook::Clear;
        }
    }

    /// The hand's part: the pointer near the edge, the keyboard's focus and the
    /// press that is running.
    fn follow_hand(&mut self, uid: u32, elem: Option<u32>, piece: Piece, light: &mut Light) {
        let now = self.now_ms;
        let state = elem.map_or_else(StyleState::empty, |e| self.router.style_state(e));
        // Screen to layout (the transform carries the scroll too), then from
        // the centre, which is what the shader measures from.
        let from_centre = |p: (f32, f32)| {
            let p = local_point(Some(piece.transform), p);
            [
                p.0 - piece.rect.x - piece.rect.w * 0.5,
                p.1 - piece.rect.y - piece.rect.h * 0.5,
            ]
        };
        let near = if state.contains(StyleState::DISABLED) {
            None
        } else {
            self.router.hand_position().map(from_centre)
        };
        let heat_at = |p: [f32; 2]| {
            let dx = (p[0].abs() - piece.rect.w * 0.5).max(0.0);
            let dy = (p[1].abs() - piece.rect.h * 0.5).max(0.0);
            let d = dx.hypot(dy);
            if d > HAND_REACH {
                0.0
            } else {
                1.0 - d / HAND_REACH * HAND_FALL
            }
        };
        let target = near.map_or(0.0, heat_at);
        let held = state.contains(StyleState::PRESSED);
        let known = self.hand_lights.get(&uid).copied();
        if target <= 0.0 && !held && known.is_none() && !state.contains(StyleState::FOCUS_VISIBLE) {
            return;
        }
        let mut hand = known.unwrap_or_default();
        if target > 0.0 {
            // The light starts where the pointer comes in, not where it was.
            hand.at = near.unwrap_or(hand.at);
        }
        if self.clock_set {
            hand.aim(target, now);
            // The light of a press runs, so it stays out of a program that is
            // asked for less motion. The edge under the hand does not travel.
            if held && !hand.held && !self.reduced_motion {
                let from = elem
                    .and_then(|e| self.router.press_gesture(e))
                    .map_or([0.0; 2], |(pos, _)| from_centre(pos));
                hand.press = Some((from, now));
            }
        } else {
            // A picture with no clock shows where everything settles.
            hand.from = target;
            hand.to = target;
        }
        hand.held = held;
        if hand
            .press
            .is_some_and(|(_, since)| elapsed(since, now) >= PRESS_MS)
        {
            hand.press = None;
        }

        let tokens = HAND_COLORS[usize::from(light.dark)];
        for (slot, (token, own)) in light
            .hand_colors
            .iter_mut()
            .zip(HAND_TOKENS.iter().zip(tokens))
        {
            *slot = color_rgba_auto(self.theme.color(token, light.dark).unwrap_or(own));
        }
        if light.color[3] <= 0.0 {
            let [r, g, b, _] = light.hand_colors[0];
            light.color = [r, g, b, 0.0];
        }
        light.hand = hand.at;
        light.heat = hand.heat(now);
        light.ring = if state.contains(StyleState::FOCUS_VISIBLE) {
            1.0
        } else {
            0.0
        };
        if let Some((at, since)) = hand.press {
            let t = elapsed(since, now) / PRESS_MS;
            let ease = |x| bezier([0.16, 0.7, 0.3, 1.0], x);
            light.press = at;
            light.run = PRESS_START + (1.0 - PRESS_START) * ease(t);
            light.press_alpha = 1.0 - ease((t - PRESS_FADE) / (1.0 - PRESS_FADE));
        }
        if hand.press.is_some() || !hand.settled(now) {
            self.any_active = true;
        }
        if hand.is_out(now) {
            self.hand_lights.remove(&uid);
        } else {
            hand.seen = self.frame_seq;
            if self.hand_lights.len() > HANDS_KEPT {
                let last = self.frame_seq.wrapping_sub(1);
                self.hand_lights.retain(|_, h| h.seen >= last);
            }
            self.hand_lights.insert(uid, hand);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bezier_starts_and_ends_where_css_says() {
        let ease = |x| bezier([0.25, 0.1, 0.25, 1.0], x);
        assert!(ease(0.0).abs() < 1e-3);
        assert!((ease(1.0) - 1.0).abs() < 1e-3);
        // The height a browser gives `ease` half way.
        assert!((ease(0.5) - 0.8024).abs() < 2e-3, "{}", ease(0.5));
    }

    #[test]
    fn an_aurora_comes_up_and_goes_out_without_a_jump() {
        let mut sky = Aurora::new(1000);
        assert!(sky.at(1000).0.abs() < 1e-6);
        assert!(sky.at(3000).0 > 0.99);
        // Turned off half way up, it goes on from where it is, at its speed.
        let (power, speed) = sky.at(1300);
        assert!((0.2..0.8).contains(&power), "{power}");
        let hue = sky.hue_at(1300);
        sky.turn(false, 1300);
        assert_eq!(sky.at(1300), (power, speed));
        assert!((sky.hue_at(1300) - hue).abs() < 1e-6);
        assert!(sky.at(6000).0 < AURORA_LEFT);
        // And its colour ends on a whole one.
        assert!(
            (sky.hue_at(9000) - 1.0).abs() < 1e-3,
            "{}",
            sky.hue_at(9000)
        );
    }

    #[test]
    fn an_edge_follows_the_hand_from_where_it_is() {
        let mut hand = HandLight::default();
        hand.aim(1.0, 0);
        let half = hand.heat(120);
        assert!(half > 0.5 && half < 1.0);
        hand.aim(0.0, 120);
        assert!((hand.heat(120) - half).abs() < 1e-3, "no jump");
        assert!(!hand.is_out(200));
        assert!(hand.is_out(360));
    }
}
