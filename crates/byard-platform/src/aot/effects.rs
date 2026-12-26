//! What an element draws besides its box, where it is moved to, and what moves.

use byard_core::frame::{
    BoxInstance, DecoratedBox, Gradient, Motion, MotionCurve, RenderFrame, Shadow, Transform,
};
use byard_core::motion::{ColorMotion, Journey};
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
    /// A colour over all of its surface.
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

    /// Draws the overlay and the ring of a box of the shape of `base`.
    pub(super) fn draw(&self, frame: &mut RenderFrame, base: BoxInstance, opacity: f32) {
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
    /// Whether any is on its way.
    active: bool,
    numbers: FxHashMap<(usize, u8), Seen<Motion>>,
    colors: FxHashMap<usize, Seen<ColorMotion>>,
    ramps: FxHashMap<usize, Seen<Ramp>>,
    shadows: FxHashMap<usize, Seen<Journey<Vec<Shadow>>>>,
}

impl Motions {
    pub fn begin(&mut self, now_ms: u64, calm: bool) {
        self.now_ms = u32::try_from(now_ms).unwrap_or(u32::MAX);
        self.calm = calm;
        self.visit += 1;
        self.active = false;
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
    }

    /// Forgets what the visit did not ask for.
    pub fn end(&mut self) {
        let visit = self.visit;
        self.numbers.retain(|_, seen| seen.at == visit);
        self.colors.retain(|_, seen| seen.at == visit);
        self.ramps.retain(|_, seen| seen.at == visit);
        self.shadows.retain(|_, seen| seen.at == visit);
    }

    pub const fn active(&self) -> bool {
        self.active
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
                    self.active |= !motion.has_arrived(now);
                }
            }
            // A colour that fades does not travel, so one who asked for less
            // motion has it all the same.
            Moving::Color(color) => {
                let new = || Seen::new(ColorMotion::at(*color, curve, now));
                let motion = self.colors.entry(id).or_insert_with(new).at(visit);
                *color = motion.head_for(*color, curve, now);
                self.active |= !motion.has_arrived(now);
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
                    self.active = true;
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
        self.active |= here.is_some();
        here
    }
}
