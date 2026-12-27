//! How the light of an element goes over time: an edge that follows the hand,
//! the press that runs round it, and an aurora that comes up and goes out.
//!
//! An element says what its light is with a [`Glow`], and [`Glows`] keeps what
//! is on its way for as long as it is. The interpreter and a compiled view draw
//! theirs with it, so both move alike.

use rustc_hash::FxHashMap;

use super::{Light, LightLook};
use crate::color::{linear_to_srgb, srgb_to_linear};
use crate::frame::{BoxInstance, RenderFrame};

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
/// How hard an aurora is pulled up, and how hard it is let go: the stiffness of
/// a spring that never overshoots.
const AURORA_UP: f32 = 22.0;
const AURORA_OUT: f32 = 9.0;
/// Where its lower edge is on its first frame, in seconds.
const AURORA_START: f32 = 3.0;
/// The power it is out at.
const AURORA_LEFT: f32 = 0.002;
/// How many may be remembered before those that are gone are let go. One hand is
/// near a few at a time, so a program never gets here unless it takes away
/// elements while they are lit.
const HANDS_KEPT: usize = 64;
const AURORAS_KEPT: usize = 8;

/// The five colours of one of the lights that have them.
pub type Colors = [[f32; 4]; 5];

/// The lights whose colours are the theme's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shine {
    /// What a hand brings: azure, green, amber, coral and violet.
    Hand,
    /// An aurora: the same again, more saturated.
    Aurora,
}

impl Shine {
    /// The theme's names for them.
    #[must_use]
    pub const fn tokens(self) -> [&'static str; 5] {
        match self {
            Self::Hand => ["light1", "light2", "light3", "light4", "light5"],
            Self::Aurora => ["aurora1", "aurora2", "aurora3", "aurora4", "aurora5"],
        }
    }

    /// What they are, as `0xRRGGBB`, when the theme names none.
    #[must_use]
    pub const fn colors(self, dark: bool) -> [i64; 5] {
        match (self, dark) {
            (Self::Hand, false) => [0x0A_7BF0, 0x00_A555, 0xC9_8600, 0xE5_284A, 0x8B_2EFF],
            (Self::Hand, true) => [0x2E_9BFF, 0x1B_E67E, 0xFF_C02E, 0xFF_5169, 0xA4_5CFF],
            (Self::Aurora, false) => [0x7C_C4FF, 0x7B_E3B0, 0xFF_D07A, 0xFF_9C8A, 0xC0_A8FF],
            (Self::Aurora, true) => [0x00_50FF, 0x00_C26A, 0xFF_8A00, 0xFF_0F4B, 0x6A_00FF],
        }
    }
}

/// What an element says of its light. Colours are linear RGBA, lengths are
/// logical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Glow {
    /// The light it holds at rest.
    pub color: Option<[f32; 4]>,
    /// The colour of the wide halo, when it is not that one.
    pub halo: Option<[f32; 4]>,
    /// How much of a clear edge shines away from its corners.
    pub rest: f32,
    /// Whether the edge is clear glass.
    pub clear: bool,
    /// Where the light gathers, as parts of the box, when it does.
    pub at: Option<[f32; 2]>,
    /// How far it reaches from there.
    pub reach: [f32; 2],
    /// What its answer to the hand is kept by, and whether it gives one.
    pub hand: Option<(usize, bool)>,
    /// What its aurora is kept by, and whether something works.
    pub aurora: Option<(usize, bool)>,
    /// The colour an aurora starts at, from 1 to 5.
    pub first: i64,
}

impl Glow {
    /// One that writes nothing.
    pub const DEFAULT: Self = Self {
        color: None,
        halo: None,
        rest: 0.0,
        clear: false,
        at: None,
        reach: [90.0, 60.0],
        hand: None,
        aurora: None,
        first: 1,
    };

    /// The light at rest on a box of `size`.
    fn held(&self, size: [f32; 2], dark: bool) -> Light {
        let mut light = Light {
            dark,
            ..Light::default()
        };
        let Some(color) = self.color else {
            return light;
        };
        light.color = color;
        light.halo = self.halo.unwrap_or([color[0], color[1], color[2], 1.0]);
        light.hot = mix_encoded(color, [1.0; 4], if dark { 0.78 } else { 0.12 });
        light.rest = self.rest.clamp(0.0, 1.0);
        if let Some(at) = self.at {
            light.look = LightLook::Gathered;
            light.at = [0, 1].map(|i| (at[i] - 0.5) * size[i]);
            light.reach = self.reach.map(|r| r.max(0.0));
        } else if self.clear {
            light.look = LightLook::Clear;
        }
        light
    }
}

impl Default for Glow {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// What a person does to an element, for its edge to answer. Places are the
/// window's, in logical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Hand {
    /// Where the pointer is, when the element may answer it.
    pub pointer: Option<(f32, f32)>,
    /// Whether the element is pressed.
    pub held: bool,
    /// Where it was, when that was with the pointer.
    pub from: Option<(f32, f32)>,
    /// Whether it shows that it has the keyboard.
    pub focus: bool,
}

/// The aurora of one element. Kept only while it shows.
#[derive(Clone, Copy, Debug)]
struct Aurora {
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
    const fn new(now: u32) -> Self {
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
struct Answer {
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

impl Answer {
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
    let one = |i: usize| {
        let (x, y) = (linear_to_srgb(a[i]), linear_to_srgb(b[i]));
        srgb_to_linear(x + (y - x) * amount)
    };
    [one(0), one(1), one(2), 1.0]
}

/// How near the edge of a box of `size` a point `p` from its centre is: `1` in
/// it, and nothing out of reach.
fn heat_at(p: [f32; 2], size: [f32; 2]) -> f32 {
    let out = |i: usize| (p[i].abs() - size[i] * 0.5).max(0.0);
    let d = out(0).hypot(out(1));
    if d > HAND_REACH {
        0.0
    } else {
        1.0 - d / HAND_REACH * HAND_FALL
    }
}

/// A place of the window from the centre of `shape`, which is what the shader
/// measures from. The transform carries the scroll too.
fn from_centre(shape: &BoxInstance, (x, y): (f32, f32)) -> [f32; 2] {
    let [px, py] = shape.transform.undo_point([x, y]);
    let [left, top, w, h] = shape.rect;
    [px - left - w * 0.5, py - top - h * 0.5]
}

/// The colours a light is drawn in.
#[derive(Clone, Copy, Debug)]
pub struct Scheme<F> {
    /// Whether they are on a dark ground.
    pub dark: bool,
    /// The theme's, only asked for those that are used.
    pub colors: F,
}

/// The lights of a view that are on their way.
#[derive(Debug, Default)]
pub struct Glows {
    /// The time, when there is a clock to move by.
    now: Option<u32>,
    /// Whether the person asked for less motion.
    calm: bool,
    frame: u64,
    /// The one before it.
    last: u64,
    /// Whether one of them is going to where it stays, and whether one never
    /// stays anywhere.
    travels: bool,
    endless: bool,
    answers: FxHashMap<usize, Answer>,
    auroras: FxHashMap<usize, Aurora>,
    /// The edges the last frame drew that would answer a pointer near them.
    edges: Vec<BoxInstance>,
}

impl Glows {
    /// Starts a picture of the frame `frame`, which several may be of when a
    /// program has several windows. Without a clock everything is where it
    /// settles.
    pub fn begin(&mut self, frame: u64, now: Option<u32>, calm: bool) {
        self.now = now;
        self.calm = calm;
        if self.frame != frame {
            self.last = std::mem::replace(&mut self.frame, frame);
        }
        self.travels = false;
        self.endless = false;
        self.edges.clear();
    }

    /// Whether one of this frame's is on its way to where it stays.
    #[must_use]
    pub const fn travels(&self) -> bool {
        self.travels
    }

    /// Whether one of this frame's goes on for as long as it is there.
    #[must_use]
    pub const fn is_endless(&self) -> bool {
        self.endless
    }

    /// Whether none is remembered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.answers.is_empty() && self.auroras.is_empty()
    }

    /// Whether the last frame drew an edge that answers a hand.
    #[must_use]
    pub fn answers(&self) -> bool {
        !self.edges.is_empty()
    }

    /// Whether a pointer at `to` changes what the last frame drew.
    #[must_use]
    pub fn stirs(&self, to: (f32, f32)) -> bool {
        let near = |edge: &BoxInstance| {
            let [_, _, w, h] = edge.rect;
            heat_at(from_centre(edge, to), [w, h]) > 0.0
        };
        self.answers.values().any(|answer| answer.to > 0.0) || self.edges.iter().any(near)
    }

    /// Paints the light of the element whose box is `shape`.
    pub fn paint(
        &mut self,
        glow: &Glow,
        shape: BoxInstance,
        opacity: f32,
        hand: &Hand,
        scheme: &Scheme<impl Fn(Shine) -> Colors>,
        frame: &mut RenderFrame,
    ) {
        let Scheme { dark, colors } = scheme;
        let dark = *dark;
        let [_, _, w, h] = shape.rect;
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let shape = BoxInstance {
            color: [0.0; 4],
            ..shape
        };
        if let Some((id, on)) = glow.aurora
            && let Some((power, hue, seconds)) = self.shine(id, on)
        {
            #[allow(clippy::cast_precision_loss)]
            let first = (glow.first.clamp(1, 5) - 1) as f32;
            let light = Light::aurora(colors(Shine::Aurora), dark, power, first + hue, seconds);
            frame.push_light(shape, opacity, light);
        }
        if glow.color.is_none() && glow.hand.is_none() {
            return;
        }
        let mut light = glow.held([w, h], dark);
        match glow.hand {
            Some((id, true)) => {
                self.edges.push(shape);
                self.answer(id, &shape, hand, &mut light, colors);
            }
            Some((id, false)) => {
                self.answers.remove(&id);
            }
            None => {}
        }
        frame.push_light(shape, opacity, light);
    }

    /// An aurora now, by its power, its colour and its seconds: up while `on`,
    /// and going out after.
    fn shine(&mut self, id: usize, on: bool) -> Option<(f32, f32, f32)> {
        let Some(now) = self.now.filter(|_| !self.calm) else {
            // With no clock, or for a person who asked for less motion, it is
            // there or it is not.
            self.auroras.remove(&id);
            return Some((f32::from(u8::from(on)), 0.0, AURORA_START));
        };
        let mut aurora = match self.auroras.get(&id) {
            Some(known) => *known,
            None if on => Aurora::new(now),
            None => return None,
        };
        aurora.turn(on, now);
        let (power, _) = aurora.at(now);
        if !on && power < AURORA_LEFT {
            self.auroras.remove(&id);
            return None;
        }
        aurora.seen = self.frame;
        if self.auroras.len() > AURORAS_KEPT {
            let last = self.last;
            self.auroras.retain(|_, a| a.seen >= last);
        }
        self.auroras.insert(id, aurora);
        if on {
            self.endless = true;
        } else {
            self.travels = true;
        }
        let seconds = AURORA_START + elapsed(aurora.started_ms, now) / 1000.0;
        Some((power, aurora.hue_at(now), seconds))
    }

    /// The hand's part: the pointer near the edge, the keyboard's focus and the
    /// press that is running.
    fn answer(
        &mut self,
        id: usize,
        shape: &BoxInstance,
        hand: &Hand,
        light: &mut Light,
        colors: impl Fn(Shine) -> Colors,
    ) {
        let now = self.now.unwrap_or_default();
        let [_, _, w, h] = shape.rect;
        let near = hand.pointer.map(|p| from_centre(shape, p));
        let target = near.map_or(0.0, |p| heat_at(p, [w, h]));
        let known = self.answers.get(&id).copied();
        if target <= 0.0 && !hand.held && known.is_none() && !hand.focus {
            return;
        }
        let mut answer = known.unwrap_or_default();
        if target > 0.0 {
            // The light starts where the pointer comes in, not where it was.
            answer.at = near.unwrap_or(answer.at);
        }
        if self.now.is_some() {
            answer.aim(target, now);
            // The light of a press runs, so it stays out of a program that is
            // asked for less motion. The edge under the hand does not travel.
            if hand.held && !answer.held && !self.calm {
                let from = hand.from.map_or([0.0; 2], |p| from_centre(shape, p));
                answer.press = Some((from, now));
            }
        } else {
            // A picture with no clock shows where everything settles.
            answer.from = target;
            answer.to = target;
        }
        answer.held = hand.held;
        answer
            .press
            .take_if(|&mut (_, since)| elapsed(since, now) >= PRESS_MS);

        light.hand_colors = colors(Shine::Hand);
        if light.color[3] <= 0.0 {
            light.color = light.hand_colors[0];
            light.color[3] = 0.0;
        }
        light.hand = answer.at;
        light.heat = answer.heat(now);
        light.ring = f32::from(u8::from(hand.focus));
        if let Some((at, since)) = answer.press {
            let t = elapsed(since, now) / PRESS_MS;
            let ease = |x| bezier([0.16, 0.7, 0.3, 1.0], x);
            light.press = at;
            light.run = PRESS_START + (1.0 - PRESS_START) * ease(t);
            light.press_alpha = 1.0 - ease((t - PRESS_FADE) / (1.0 - PRESS_FADE));
        }
        self.travels |= answer.press.is_some() || !answer.settled(now);
        if answer.is_out(now) {
            self.answers.remove(&id);
            return;
        }
        answer.seen = self.frame;
        if self.answers.len() > HANDS_KEPT {
            let last = self.last;
            self.answers.retain(|_, a| a.seen >= last);
        }
        self.answers.insert(id, answer);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::Transform;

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
        let mut hand = Answer::default();
        hand.aim(1.0, 0);
        let half = hand.heat(120);
        assert!(half > 0.5 && half < 1.0);
        hand.aim(0.0, 120);
        assert!((hand.heat(120) - half).abs() < 1e-3, "no jump");
        assert!(!hand.is_out(200));
        assert!(hand.is_out(360));
    }

    #[test]
    fn a_pointer_far_from_every_edge_changes_nothing() {
        let mut glows = Glows::default();
        let glow = Glow {
            hand: Some((3, true)),
            ..Glow::DEFAULT
        };
        let shape = BoxInstance {
            rect: [100.0, 100.0, 50.0, 20.0],
            color: [0.0; 4],
            radii: [0.0; 4],
            transform: Transform::IDENTITY,
            smooth: 0.0,
        };
        let mut draw = |pointer, now| {
            let mut frame = RenderFrame::new();
            let hand = Hand {
                pointer,
                ..Hand::default()
            };
            glows.begin(u64::from(now), Some(now), false);
            let scheme = Scheme {
                dark: true,
                colors: |_| [[1.0; 4]; 5],
            };
            glows.paint(&glow, shape, 1.0, &hand, &scheme, &mut frame);
            (
                frame.lights().len(),
                glows.stirs((300.0, 300.0)),
                glows.stirs((90.0, 110.0)),
            )
        };
        assert_eq!(draw(None, 0), (0, false, true));
        // One that is lit has to go out, wherever the pointer goes.
        assert_eq!(draw(Some((90.0, 110.0)), 10), (1, true, true));
        assert_eq!(draw(Some((90.0, 110.0)), 300), (1, true, true));
        assert_eq!(draw(Some((300.0, 300.0)), 310).0, 1);
        assert_eq!(draw(Some((300.0, 300.0)), 900), (0, false, true));
    }
}
