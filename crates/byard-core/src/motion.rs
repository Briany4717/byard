//! Values on their way to others (RFC-0010, RFC-0057, RFC-0059).
//!
//! A [`Motion`] carries one number. What is here is how every value a view can
//! write moves by it: where it leaves from when its goal changes on the way,
//! and when it has arrived. The interpreter and a compiled view keep these for
//! their own elements and move them by the same rules.

mod timeline;

pub use timeline::{Tick, Timeline, came_from, delay_ms, play};

use crate::color;
use crate::frame::{Gradient, MAX_STOPS, Motion, MotionCurve, Shadow, Stops};

/// How near its goal a value is when it has arrived. Nothing here knows whether
/// it moves a ratio, an angle or a length, so it is tight enough for a ratio.
pub const SETTLE_POSITION: f32 = 0.002;
/// How slow it is by then, so a spring is not stopped as it goes past.
pub const SETTLE_SPEED: f32 = 0.02;

/// How far apart two goals of a channel of a colour are when they are two.
const CHANNEL: f32 = 1e-5;

impl Motion {
    /// One that is at `value` and stays there.
    #[must_use]
    pub const fn at(value: f32, curve: MotionCurve, now_ms: u32) -> Self {
        Self {
            from: value,
            to: value,
            start_ms: now_ms,
            curve,
        }
    }

    /// Goes to `goal`, from where it is at `now_ms` when that is a new one.
    /// Gives where it is.
    pub fn head_for(&mut self, goal: f32, curve: MotionCurve, now_ms: u32) -> f32 {
        self.head_past(goal, curve, now_ms, f32::EPSILON)
    }

    fn head_past(&mut self, goal: f32, curve: MotionCurve, now_ms: u32, apart: f32) -> f32 {
        if (self.to - goal).abs() > apart {
            self.from = self.sample(now_ms);
            self.to = goal;
            self.start_ms = now_ms;
        }
        // A reload may have written another.
        self.curve = curve;
        self.sample(now_ms)
    }

    /// Whether it is at its goal at `now_ms`, to be drawn as if it were.
    #[must_use]
    pub fn has_arrived(&self, now_ms: u32) -> bool {
        self.is_settled_with_eps(now_ms, SETTLE_POSITION, SETTLE_SPEED)
    }
}

/// A colour on its way to another, through the colours a mix of the two is
/// ([`color::channels`]).
#[derive(Clone, Copy, Debug)]
pub struct ColorMotion([Motion; 4]);

impl ColorMotion {
    /// One that is at the packed colour `value` and stays there.
    #[must_use]
    pub fn at(value: i64, curve: MotionCurve, now_ms: u32) -> Self {
        Self(color::channels(value).map(|channel| Motion::at(channel, curve, now_ms)))
    }

    /// Goes to `goal`, from the colour it is at `now_ms` when that is a new
    /// one. Gives the colour it is.
    pub fn head_for(&mut self, goal: i64, curve: MotionCurve, now_ms: u32) -> i64 {
        let goals = color::channels(goal);
        let mut now = [0.0; 4];
        for ((motion, goal), now) in self.0.iter_mut().zip(goals).zip(&mut now) {
            *now = motion.head_past(goal, curve, now_ms, CHANNEL);
        }
        color::from_channels(now)
    }

    /// Whether it is at its goal at `now_ms`.
    #[must_use]
    pub fn has_arrived(&self, now_ms: u32) -> bool {
        self.0.iter().all(|motion| motion.has_arrived(now_ms))
    }
}

/// What can be part of the way between two of its kind.
pub trait Blend: PartialEq {
    /// `t` of the way from `self` to `to`, which a spring may go past.
    #[must_use]
    fn blend(&self, to: &Self, t: f32) -> Self;
}

/// A value that is more than a number, on its way to another by one progress.
#[derive(Clone, Copy, Debug)]
pub struct Journey<T> {
    /// Where it left from, when it did.
    from: Option<T>,
    to: T,
    progress: Motion,
}

impl<T: Blend> Journey<T> {
    /// One that is at `value` and stays there.
    #[must_use]
    pub const fn at(value: T, curve: MotionCurve, now_ms: u32) -> Self {
        Self {
            from: None,
            to: value,
            progress: Motion::at(1.0, curve, now_ms),
        }
    }

    /// Goes to `goal`, from what it is at `now_ms` when that is a new one.
    pub fn head_for(&mut self, goal: T, curve: MotionCurve, now_ms: u32) {
        if self.to != goal {
            let t = self.progress.sample(now_ms);
            let left = std::mem::replace(&mut self.to, goal);
            self.from = Some(match self.from.take() {
                Some(from) => from.blend(&left, t),
                None => left,
            });
            self.progress = Motion {
                from: 0.0,
                ..Motion::at(1.0, curve, now_ms)
            };
        }
        self.progress.curve = curve;
    }

    /// Where it goes.
    pub const fn goal(&self) -> &T {
        &self.to
    }

    /// What it is at `now_ms`, or nothing when it is at its goal.
    #[must_use]
    pub fn on_the_way(&self, now_ms: u32) -> Option<T> {
        let from = self.from.as_ref()?;
        (!self.progress.has_arrived(now_ms))
            .then(|| from.blend(&self.to, self.progress.sample(now_ms)))
    }
}

fn lerp(from: f32, to: f32, t: f32) -> f32 {
    from + (to - from) * t
}

/// The stops mixed as colours, where they are as numbers. The offset is the
/// first one's: a ramp that runs has a motion of its own.
impl Blend for Gradient {
    fn blend(&self, to: &Self, t: f32) -> Self {
        Self {
            kind: to.kind,
            angle: lerp(self.angle, to.angle, t),
            center: [
                lerp(self.center[0], to.center[0], t),
                lerp(self.center[1], to.center[1], t),
            ],
            radius: lerp(self.radius, to.radius, t),
            stops: Stops::new(&std::array::from_fn::<_, MAX_STOPS, _>(|i| {
                (
                    color::mix_linear(self.stops.color(i), to.stops.color(i), t),
                    lerp(self.stops.place(i), to.stops.place(i), t),
                )
            })),
            offset: self.offset,
        }
    }
}

/// One by one. A shadow that only one side has fades where it is.
impl Blend for Vec<Shadow> {
    fn blend(&self, to: &Self, t: f32) -> Self {
        let faded = |shadow: &Shadow| Shadow {
            color: [shadow.color[0], shadow.color[1], shadow.color[2], 0.0],
            ..*shadow
        };
        let ends = |i: usize| match (self.get(i), to.get(i)) {
            (Some(start), Some(end)) => Some((*start, *end)),
            (Some(start), None) => Some((*start, faded(start))),
            (None, Some(end)) => Some((faded(end), *end)),
            (None, None) => None,
        };
        (0..self.len().max(to.len()))
            .filter_map(ends)
            .map(|(start, end)| Shadow {
                dx: lerp(start.dx, end.dx, t),
                dy: lerp(start.dy, end.dy, t),
                blur: lerp(start.blur, end.blur, t),
                spread: lerp(start.spread, end.spread, t),
                color: color::mix_linear(start.color, end.color, t),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINE: MotionCurve = MotionCurve {
        kind: MotionCurve::LINEAR,
        params: [100.0, 0.0, 0.0],
    };

    #[test]
    fn a_new_goal_on_the_way_is_left_for_from_where_it_is() {
        let mut motion = Motion::at(0.0, LINE, 0);
        assert!(motion.has_arrived(0));
        assert!(motion.head_for(10.0, LINE, 0).abs() < 1e-6);
        assert!((motion.head_for(10.0, LINE, 50) - 5.0).abs() < 1e-3);
        // Back, from 5.
        assert!((motion.head_for(0.0, LINE, 50) - 5.0).abs() < 1e-3);
        assert!((motion.head_for(0.0, LINE, 100) - 2.5).abs() < 1e-3);
        assert!(!motion.has_arrived(100));
        assert!(motion.has_arrived(200));
    }

    #[test]
    fn a_colour_goes_through_the_mix_of_its_ends() {
        let (from, to) = (0x00FF_0000, 0x0000_00FF);
        let mut motion = ColorMotion::at(from, LINE, 0);
        assert_eq!(motion.head_for(to, LINE, 0) & 0xFF_FFFF, from);
        assert_eq!(motion.head_for(to, LINE, 50), color::mix(from, to, 0.5));
        assert_eq!(motion.head_for(to, LINE, 100) & 0xFF_FFFF, to);
        assert!(motion.has_arrived(100));
    }

    #[test]
    fn a_shadow_that_goes_fades_where_it_is() {
        let shadow = Shadow {
            dy: 4.0,
            blur: 8.0,
            color: [0.0, 0.0, 0.0, 0.5],
            ..Shadow::default()
        };
        let mut journey = Journey::at(vec![shadow], LINE, 0);
        assert!(journey.on_the_way(0).is_none());
        journey.head_for(Vec::new(), LINE, 0);
        let half = journey.on_the_way(50).unwrap_or_default();
        assert_eq!(half.len(), 1);
        assert!((half[0].dy - 4.0).abs() < 1e-6);
        assert!((half[0].color[3] - 0.25).abs() < 1e-3);
        assert!(journey.on_the_way(100).is_none());
        assert_eq!(journey.goal().len(), 0);
    }
}
