//! The clock of a value that goes over and over, waits before it goes, or is
//! told where it comes from (RFC-0025).

use std::hash::Hasher as _;

use crate::frame::{LoopPhase, Motion, RepeatMode, loop_phase};

use super::SETTLE_POSITION;

/// The frame a [`Timeline`] is read in.
#[derive(Clone, Copy, Debug)]
pub struct Tick {
    /// The time of the engine, in milliseconds.
    pub now_ms: u32,
    /// How many frames there have been. A count and not a time, so whether
    /// something was drawn in the last one does not depend on how fast they
    /// come.
    pub seq: u64,
    /// The last frame in which an element arrived with an `on enter`, or 0.
    pub entering: u64,
    /// Whether the window was hidden until now, so that a frame that was not
    /// drawn is not one in which the element was away.
    pub revealing: bool,
}

/// The time of one repeating, delayed or keyframed value.
///
/// One that goes once needs none: its [`Motion`] says when it left, and it is a
/// function of the time since. One that repeats has to know where its
/// *sequence* began, whatever its ends are, and has to outlast the frames it is
/// not drawn in.
#[derive(Clone, Copy, Debug)]
pub struct Timeline {
    /// When it began, delay included.
    start_ms: u32,
    /// When it was last asked for, and in which frame.
    last_seen_ms: u32,
    last_seen_seq: u64,
    /// What its ends were when it began ([`ends`](Self::ends)).
    ends: u64,
    /// Whether it still waits for its delay (RFC-0025 §5): it does at first,
    /// and not after a new goal that cancels the delay.
    waits: bool,
    /// The frame it began in and whether it has had a new goal since, which
    /// tells the move off an `on enter` value from a change a person made.
    born_seq: u64,
    retargeted: bool,
}

impl Timeline {
    /// One that begins now, for these ends.
    #[must_use]
    pub const fn new(tick: Tick, ends: u64) -> Self {
        Self {
            start_ms: tick.now_ms,
            last_seen_ms: tick.now_ms,
            last_seen_seq: tick.seq,
            ends,
            waits: true,
            born_seq: tick.seq,
            retargeted: false,
        }
    }

    /// What tells the ends of `motions` from those of the last frame.
    #[must_use]
    pub fn ends(motions: &[Motion]) -> u64 {
        // For each of them at every frame, so a fast hash.
        let mut hasher = rustc_hash::FxHasher::default();
        for motion in motions {
            let ends = u64::from(motion.from.to_bits()) << 32 | u64::from(motion.to.to_bits());
            hasher.write_u64(ends);
        }
        hasher.finish()
    }

    /// How long it has gone on for, and whether its delay counts.
    ///
    /// It is held while its element is not drawn, so it goes on from where it
    /// was and not from where it would be. Other ends begin it again (§5): at
    /// once if they cancel the delay, which is `cancellable`, or after it, as in
    /// a cascade that plays again in order.
    pub fn elapsed(&mut self, tick: Tick, ends: u64, cancellable: bool) -> (u32, bool) {
        let Tick {
            now_ms,
            seq,
            entering,
            revealing,
        } = tick;
        if !revealing && seq.saturating_sub(self.last_seen_seq) > 1 {
            let away = now_ms.saturating_sub(self.last_seen_ms);
            self.start_ms = self.start_ms.saturating_add(away);
        }
        self.last_seen_seq = seq;
        if self.ends != ends {
            // The first new goal, in the frame after an element with an `on
            // enter` arrived, is the element leaving the values that block gave
            // it for its own, which is how it arrives and waits its turn.
            let arriving = !self.retargeted
                && entering != 0
                && self.born_seq == entering
                && seq == self.born_seq + 1;
            self.retargeted = true;
            self.ends = ends;
            self.start_ms = now_ms;
            self.waits = !cancellable || arriving;
        }
        self.last_seen_ms = now_ms;
        (now_ms.saturating_sub(self.start_ms), self.waits)
    }
}

/// Where in one play `motions` are, `since_ms` after they left. They play as
/// one, for as long as the longest of them takes.
#[must_use]
pub fn play(motions: &[Motion], since_ms: u32, repeat: RepeatMode, reverse: bool) -> LoopPhase {
    let period = motions
        .iter()
        .map(|motion| motion.natural_duration_ms(SETTLE_POSITION))
        .max()
        .unwrap_or(Motion::MIN_PERIOD_MS);
    loop_phase(period, since_ms, repeat, reverse)
}

/// Where a value that waits or repeats and does not say where it comes from
/// does come from: the goal it had before this one (RFC-0066 §3), kept in
/// `last`, or its goal while it has had no other.
pub fn came_from(last: &mut Motion, goal: f32) -> f32 {
    if (last.to - goal).abs() > f32::EPSILON {
        last.from = last.to;
        last.to = goal;
    }
    last.from
}

/// How long a delay of `ms` milliseconds is.
#[must_use]
pub fn delay_ms(ms: f32) -> u32 {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let ms = ms.max(0.0).min(f32::from(u16::MAX)) as u32;
    ms
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::MotionCurve;

    const fn tick(now_ms: u32, seq: u64) -> Tick {
        Tick {
            now_ms,
            seq,
            entering: 0,
            revealing: false,
        }
    }

    #[test]
    fn it_is_held_while_it_is_not_drawn() {
        let mut time = Timeline::new(tick(100, 1), 7);
        assert_eq!(time.elapsed(tick(150, 2), 7, true), (50, true));
        // Frames 3 to 9 went by without it.
        assert_eq!(time.elapsed(tick(900, 10), 7, true), (50, true));
        assert_eq!(time.elapsed(tick(920, 11), 7, true), (70, true));
    }

    #[test]
    fn a_new_goal_cancels_a_delay_and_not_a_place_in_a_cascade() {
        let mut time = Timeline::new(tick(0, 1), 7);
        assert_eq!(time.elapsed(tick(40, 2), 8, true), (0, false));
        let mut time = Timeline::new(tick(0, 1), 7);
        assert_eq!(time.elapsed(tick(40, 2), 8, false), (0, true));
    }

    #[test]
    fn it_comes_from_the_goal_before() {
        let linear = MotionCurve {
            kind: MotionCurve::LINEAR,
            params: [100.0, 0.0, 0.0],
        };
        let mut last = Motion::at(4.0, linear, 0);
        assert!((came_from(&mut last, 4.0) - 4.0).abs() < f32::EPSILON);
        assert!((came_from(&mut last, 9.0) - 4.0).abs() < f32::EPSILON);
        assert!((came_from(&mut last, 9.0) - 4.0).abs() < f32::EPSILON);
    }
}
