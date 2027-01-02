//! What an element draws besides its box, where it is moved to, and what moves.

use byard_core::color;
use byard_core::frame::{
    BoxInstance, DecoratedBox, Gradient, KeyframeCursor, MAX_KEYFRAME_STEPS, Motion, MotionCurve,
    RenderFrame, RepeatMode, Shadow, Transform, keyframe_cursor, loop_phase,
};
use byard_core::motion::{ColorMotion, Journey, Tick, Timeline, came_from, delay_ms, play};
use rustc_hash::FxHashMap;

/// What goes with an element that does more than fill its box, given right
/// before it. Lengths are logical pixels and colours are linear RGBA.
#[derive(Clone, Copy, Debug)]
pub struct Effects {
    /// How far it is drawn from where it is laid out.
    pub translate: [f32; 2],
    /// How much larger it is drawn.
    pub scale: [f32; 2],
    /// How far it is turned, in radians.
    pub rotate: f32,
    /// The point both are about, as parts of its box.
    pub origin: [f32; 2],
    /// Colours over its fill.
    pub gradient: Option<Gradient>,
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
    pub cursor: Option<byard_core::CursorIcon>,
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
    /// Colours there.
    pub veil: Option<Gradient>,
    /// The ring around it.
    pub outline: Option<[f32; 4]>,
    /// How thick that is.
    pub outline_width: f32,
    /// How far it is from the box.
    pub outline_offset: f32,
}

impl Default for Effects {
    fn default() -> Self {
        Self {
            translate: [0.0; 2],
            scale: [1.0; 2],
            rotate: 0.0,
            origin: [0.5; 2],
            gradient: None,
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
        }
    }
}

impl Effects {
    /// Where an element laid out in `rect` is drawn.
    pub(super) fn transform(&self, [x, y, w, h]: [f32; 4]) -> Transform {
        let [across, down] = self.origin;
        Transform {
            translate: self.translate,
            scale: self.scale,
            rotate: self.rotate,
            origin: [x + across * w, y + down * h],
            opacity: 1.0,
        }
    }

    /// Draws the backdrop, overlay and ring over the fill of `base`.
    pub(super) fn draw(&self, frame: &mut RenderFrame, base: BoxInstance, opacity: f32) {
        let blur = self.blur.clamp(0.0, byard_core::frame::BLUR_MAX_RADIUS);
        let tint = self.backdrop_tint.unwrap_or_default();
        let refract = self.refract.max(0.0);
        if blur > 0.0 || refract > 0.0 {
            frame.push_backdrop(byard_core::frame::BackdropInstance {
                rect: base.rect,
                radii: base.radii,
                smooth: base.smooth,
                transform: base.transform,
                opacity,
                blur,
                refract,
                tint,
                saturation: self.blur_saturation.max(0.0),
                quality: self.blur_quality,
                depth: 0.0,
            });
        } else if tint[3] > 0.0 {
            // A wash without blur needs no off-screen pass.
            frame.push_decorated(DecoratedBox {
                base: BoxInstance {
                    color: tint,
                    ..base
                },
                opacity,
                dirty: true,
                ..DecoratedBox::default()
            });
        }
        let veil = self.veil.filter(|veil| veil.stops.is_visible());
        let tint = self.overlay.filter(|tint| tint[3] > 0.0);
        if veil.is_some() || tint.is_some() {
            frame.push_decorated(DecoratedBox {
                base: BoxInstance {
                    color: tint.unwrap_or_default(),
                    ..base
                },
                opacity,
                gradient: veil,
                dirty: true,
                ..DecoratedBox::default()
            });
        }
        let Some(color) = self.outline.filter(|color| color[3] > 0.0) else {
            return;
        };
        let width = self.outline_width;
        let grow = self.outline_offset + width;
        let [x, y, w, h] = base.rect;
        let (w, h) = (w + 2.0 * grow, h + 2.0 * grow);
        if width <= 0.0 || w <= 0.0 || h <= 0.0 {
            return;
        }
        let rounder = |r: f32| if r > 0.0 { (r + grow).max(0.0) } else { 0.0 };
        frame.push_decorated(DecoratedBox {
            base: BoxInstance {
                rect: [x - grow, y - grow, w, h],
                color: [0.0; 4],
                radii: base.radii.map(rounder),
                ..base
            },
            border_width: width,
            border_color: color,
            opacity,
            dirty: true,
            ..DecoratedBox::default()
        });
    }
}

/// A value that goes to another over time. What is in it is where it goes, and
/// becomes where it is.
#[derive(Debug)]
pub enum Moving<'a> {
    /// A number, or the parts of a value that is several.
    Numbers(&'a mut [f32]),
    /// A colour as the language packs it.
    Color(&'a mut i64),
    /// Colours over a box, and of how many they were written.
    Gradient(&'a mut Gradient, usize),
}

/// Where a value that goes to another comes from.
#[derive(Clone, Copy, Debug)]
pub enum Start<'a> {
    /// The goal it had before.
    Before,
    /// A number, or the parts of a value that is several.
    Numbers(&'a [f32]),
    /// A colour as the language packs it.
    Color(i64),
}

/// A value that goes over and over, waits before it goes or comes from
/// somewhere else than where it was (RFC-0025).
#[derive(Clone, Copy, Debug)]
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

impl Plays<'_> {
    const fn repeat(&self) -> RepeatMode {
        match self.times {
            None => RepeatMode::Infinite,
            Some(1) => RepeatMode::Once,
            Some(times) => RepeatMode::Count(times),
        }
    }
}

/// One, and the last visit that asked for it.
struct Seen<T> {
    value: T,
    at: u64,
    /// The visit that asked for it first.
    born: u64,
}

impl<T> Seen<T> {
    const fn new(value: T) -> Self {
        Self {
            value,
            at: 0,
            born: 0,
        }
    }

    fn at(&mut self, visit: u64) -> &mut T {
        self.at = visit;
        if self.born == 0 {
            self.born = visit;
        }
        &mut self.value
    }
}

struct Ramp {
    stops: usize,
    journey: Journey<Gradient>,
}

/// What is on its way in a visit.
#[derive(Default)]
struct Stirs {
    /// Whether anything is that counts.
    active: bool,
    /// Whether anything of the element that comes next is that only changes how
    /// it is drawn.
    drawn: bool,
    /// Whether the one that is asked for now changes where things are.
    laid: bool,
}

/// What moves in a view, by the number the generated view gives each. One that
/// a visit does not ask for goes with its element.
#[derive(Default)]
pub(super) struct Motions {
    now_ms: u32,
    /// Whether what moves is to be where it goes at once.
    calm: bool,
    visit: u64,
    /// The last visit of the frames before this one.
    shown: u64,
    /// Whether what has not moved yet is put where it goes, as where it was is
    /// only where it was before something was measured: all of it, or what no
    /// frame before this one had.
    settles: Option<bool>,
    stirs: Stirs,
    numbers: FxHashMap<(usize, u8), Seen<Motion>>,
    colors: FxHashMap<usize, Seen<ColorMotion>>,
    ramps: FxHashMap<usize, Seen<Ramp>>,
    shadows: FxHashMap<usize, Seen<Journey<Vec<Shadow>>>>,
    /// The time of each that repeats or waits.
    times: FxHashMap<(usize, u8), Seen<Timeline>>,
    /// How many frames there have been, and the last one that an element which says
    /// how it arrives was new in.
    frame: u64,
    entering: u64,
    /// The first frame of each of those, and the visit that asked last.
    entered: FxHashMap<usize, (u64, u64)>,
    /// What is visited now is on its way out in, or 0 when it is there.
    pub leaves: u32,
    /// What of that still moves.
    keeps: Vec<u32>,
}

impl Motions {
    pub fn begin(&mut self, now_ms: u64, calm: bool) {
        self.now_ms = u32::try_from(now_ms).unwrap_or(u32::MAX);
        self.calm = calm;
        self.leaves = 0;
        self.keeps.clear();
        self.visit += 1;
        self.stirs = Stirs::default();
    }

    /// Says whether the ones asked for from now on change where things are.
    pub const fn laid(&mut self, laid: bool) {
        self.stirs.laid = laid;
    }

    /// Says that one is on its way.
    fn note(&mut self, moves: bool) {
        if self.stirs.laid {
            self.stirs.active |= moves;
            if moves {
                self.keep_drawn(self.leaves);
            }
        } else {
            self.stirs.drawn |= moves;
        }
    }

    /// Whether anything only drawn was on its way since the last time this was
    /// asked. It counts for nothing until it is [`seen`](Self::seen).
    pub const fn take_drawn(&mut self) -> bool {
        std::mem::replace(&mut self.stirs.drawn, false)
    }

    /// Says that what is on its way is in sight, in what `leaves` if it does.
    pub fn seen(&mut self, leaves: u32) {
        self.stirs.active = true;
        self.keep_drawn(leaves);
    }

    fn keep_drawn(&mut self, leaves: u32) {
        if leaves != 0 && !self.keeps.contains(&leaves) {
            self.keeps.push(leaves);
        }
    }

    /// Whether what leaves by this number still moves.
    pub fn keeps(&self, leaves: u32) -> bool {
        self.keeps.contains(&leaves)
    }

    /// Whether the element was not in the last frame. The next one is where it has
    /// its own values, so there is one.
    pub fn enter(&mut self, id: usize) -> bool {
        let (frame, visit) = (self.frame + 1, self.visit);
        let (born, seen) = self.entered.entry(id).or_insert((frame, visit));
        *seen = visit;
        let first = *born == frame;
        if first {
            self.entering = frame;
            self.stirs.drawn = true;
        }
        first
    }

    /// Says that what the visits from now on change was only waiting to be
    /// measured (RFC-0038): `all` of it, or what no frame has shown yet.
    pub const fn settle(&mut self, all: bool) {
        self.settles = Some(all);
    }

    /// Ends the frame that the visits so far were for.
    pub const fn show(&mut self) {
        self.settles = None;
        self.shown = self.visit;
        self.frame += 1;
    }

    /// Forgets what the visit did not ask for.
    pub fn end(&mut self) {
        let visit = self.visit;
        self.numbers.retain(|_, seen| seen.at == visit);
        self.colors.retain(|_, seen| seen.at == visit);
        self.ramps.retain(|_, seen| seen.at == visit);
        self.shadows.retain(|_, seen| seen.at == visit);
        self.times.retain(|_, seen| seen.at == visit);
        self.entered.retain(|_, (_, seen)| *seen == visit);
    }

    pub const fn active(&self) -> bool {
        self.stirs.active
    }

    /// [`go`](Self::go), for one that does as `plays` says.
    pub fn play(&mut self, id: usize, curve: MotionCurve, plays: &Plays<'_>, value: Moving<'_>) {
        // One who asked for less motion has it where it goes. Its time is kept,
        // and goes on from where it was when they do not ask any more.
        if self.calm {
            for part in 0..4 {
                self.keep((id, part));
            }
            return;
        }
        let now = self.now_ms;
        let motion = |from: f32, to: f32| Motion {
            from,
            to,
            start_ms: now,
            curve,
        };
        match value {
            Moving::Numbers(parts) => {
                let mut motions = [motion(0.0, 0.0); 4];
                let count = parts.len().min(motions.len());
                for (at, (part, to)) in (0..).zip(&*parts).enumerate().take(count) {
                    let from = match plays.from {
                        Start::Numbers(from) => from.get(at).copied().unwrap_or(*to),
                        _ => self.before(id, part, *to, curve),
                    };
                    motions[at] = motion(from, *to);
                }
                let run = if plays.whole { count } else { 1 };
                let runs = motions[..count].chunks(run).zip(parts.chunks_mut(run));
                for (slot, (motions, parts)) in (0..).zip(runs) {
                    let at = self.phase((id, slot), motions, plays);
                    for (motion, part) in motions.iter().zip(parts) {
                        *part = at.map_or(motion.from, |at| motion.sample_secs(at));
                    }
                }
            }
            Moving::Color(color) => {
                let from = match plays.from {
                    Start::Color(from) => from,
                    _ => *color,
                };
                let (from, to) = (color::channels(from), color::channels(*color));
                let motions: [Motion; 4] = std::array::from_fn(|i| motion(from[i], to[i]));
                *color = color::from_channels(match self.phase((id, 0), &motions, plays) {
                    Some(at) => motions.map(|motion| motion.sample_secs(at)),
                    None => from,
                });
            }
            // Its colours go by one progress, once.
            Moving::Gradient(..) => self.go(id, curve, value),
        }
    }

    /// Keeps the time `of` one that does not move in this visit.
    fn keep(&mut self, of: (usize, u8)) {
        if let Some(seen) = self.times.get_mut(&of) {
            seen.at = self.visit;
        }
    }

    /// Puts in `value` what it is now, on its way through `steps`, each a part
    /// of the whole, the ease of the way to it and what it is there. One time
    /// through all of them takes `over_ms`.
    pub fn steps(
        &mut self,
        id: usize,
        over_ms: u32,
        plays: &Plays<'_>,
        steps: &[(f32, u32, Start<'_>)],
        value: Moving<'_>,
    ) {
        let steps = &steps[..steps.len().min(MAX_KEYFRAME_STEPS)];
        let repeat = plays.repeat();
        let cursor = if self.calm {
            self.keep((id, 0));
            // One that ends has ended, and one that does not is where it starts.
            let phase = loop_phase(over_ms, u32::MAX, repeat, plays.back);
            let ended = phase.finished && phase.t_secs > 0.0;
            let at = if ended { steps.len().max(1) - 1 } else { 0 };
            KeyframeCursor {
                lo: at,
                hi: at,
                t: 0.0,
            }
        } else {
            let since = self.since((id, 0), 0, plays);
            let mut places = [0.0; MAX_KEYFRAME_STEPS];
            let mut eases = [MotionCurve::LINEAR; MAX_KEYFRAME_STEPS];
            for ((place, ease), step) in places.iter_mut().zip(&mut eases).zip(steps) {
                (*place, *ease) = (step.0, step.1);
            }
            match since {
                None => keyframe_cursor(&[], &[], 0.0),
                Some(since) => {
                    let phase = loop_phase(over_ms, since, repeat, plays.back);
                    self.note(!phase.finished);
                    #[allow(clippy::cast_precision_loss)]
                    let progress = phase.t_secs / (over_ms as f32 / 1000.0);
                    let count = steps.len();
                    keyframe_cursor(&places[..count], &eases[..count], progress)
                }
            }
        };
        let (Some(lo), Some(hi)) = (steps.get(cursor.lo), steps.get(cursor.hi)) else {
            return;
        };
        match (value, lo.2, hi.2) {
            (Moving::Numbers(parts), Start::Numbers(lo), Start::Numbers(hi)) => {
                for (part, (lo, hi)) in parts.iter_mut().zip(lo.iter().zip(hi)) {
                    *part = lo + (hi - lo) * cursor.t;
                }
            }
            (Moving::Color(color), Start::Color(lo), Start::Color(hi)) => {
                *color = if cursor.t <= 0.0 {
                    lo
                } else {
                    color::mix(lo, hi, cursor.t)
                };
            }
            _ => {}
        }
    }

    /// The goal a part had before the one it has.
    fn before(&mut self, id: usize, part: u8, goal: f32, curve: MotionCurve) -> f32 {
        let (now, visit) = (self.now_ms, self.visit);
        let new = || Seen::new(Motion::at(goal, curve, now));
        let last = self.numbers.entry((id, part)).or_insert_with(new);
        came_from(last.at(visit), goal)
    }

    /// How long the time `of` one has gone on for, or none while it waits.
    fn since(&mut self, of: (usize, u8), ends: u64, plays: &Plays<'_>) -> Option<u32> {
        let tick = Tick {
            now_ms: self.now_ms,
            seq: self.frame + 1,
            entering: self.entering,
            revealing: false,
        };
        let ends = ends ^ plays.again.unwrap_or(0);
        let new = || Seen::new(Timeline::new(tick, ends));
        let time = self.times.entry(of).or_insert_with(new).at(self.visit);
        let cancellable = !plays.waits_again && plays.again.is_none();
        let (since, waits) = time.elapsed(tick, ends, cancellable);
        let wait = if waits { delay_ms(plays.wait) } else { 0 };
        self.note(since < wait);
        since.checked_sub(wait)
    }

    /// Where in one play of `motions` the time `of` them is, or none while it
    /// waits.
    fn phase(&mut self, of: (usize, u8), motions: &[Motion], plays: &Plays<'_>) -> Option<f32> {
        let since = self.since(of, Timeline::ends(motions), plays)?;
        let phase = play(motions, since, plays.repeat(), plays.back);
        self.note(!phase.finished);
        Some(phase.t_secs)
    }

    /// Puts in `value` what it is now, on its way by `curve` to what it is.
    pub fn go(&mut self, id: usize, curve: MotionCurve, value: Moving<'_>) {
        let (now, visit) = (self.now_ms, self.visit);
        match value {
            Moving::Numbers(parts) => {
                if self.calm {
                    return;
                }
                for (part, value) in (0..).zip(parts) {
                    let new = || Seen::new(Motion::at(*value, curve, now));
                    let seen = self.numbers.entry((id, part)).or_insert_with(new);
                    let settles = self
                        .settles
                        .is_some_and(|all| all || seen.born > self.shown);
                    let motion = seen.at(visit);
                    if settles && (motion.from - motion.to).abs() <= f32::EPSILON {
                        *motion = Motion::at(*value, curve, now);
                    }
                    *value = motion.head_for(*value, curve, now);
                    let moves = !motion.has_arrived(now);
                    self.note(moves);
                }
            }
            // A colour that fades does not travel, so one who asked for less
            // motion has it all the same.
            Moving::Color(color) => {
                let new = || Seen::new(ColorMotion::at(*color, curve, now));
                let motion = self.colors.entry(id).or_insert_with(new).at(visit);
                *color = motion.head_for(*color, curve, now);
                let moves = !motion.has_arrived(now);
                self.note(moves);
            }
            Moving::Gradient(ramp, stops) => {
                // Where it runs from has a motion of its own.
                let offset = std::mem::take(&mut ramp.offset);
                let goal = *ramp;
                let new = || Ramp {
                    stops,
                    journey: Journey::at(goal, curve, now),
                };
                let entry = self.ramps.entry(id);
                let had = entry.or_insert_with(|| Seen::new(new())).at(visit);
                if had.stops != stops || had.journey.goal().kind != goal.kind {
                    *had = new();
                }
                had.journey.head_for(goal, curve, now);
                if let Some(here) = had.journey.on_the_way(now) {
                    self.note(true);
                    *ramp = if self.calm {
                        Gradient {
                            stops: here.stops,
                            ..goal
                        }
                    } else {
                        here
                    };
                }
                ramp.offset = offset;
            }
        }
    }

    /// What the shadows `goal` are on their way to be are now, or none when
    /// they are those.
    pub fn shadows(
        &mut self,
        id: usize,
        curve: MotionCurve,
        goal: &[Shadow],
    ) -> Option<Vec<Shadow>> {
        let (now, visit) = (self.now_ms, self.visit);
        let new = || Seen::new(Journey::at(goal.to_vec(), curve, now));
        let journey = self.shadows.entry(id).or_insert_with(new).at(visit);
        if journey.goal() != goal {
            journey.head_for(goal.to_vec(), curve, now);
        }
        let here = journey.on_the_way(now);
        self.note(here.is_some());
        here
    }
}
