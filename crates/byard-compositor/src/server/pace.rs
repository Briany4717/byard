//! How often programs are asked for another picture: once for each time the screen
//! is drawn, however fast they give them and the app takes them.

use std::time::{Duration, Instant};

use crate::scene::SurfaceId;

/// What was drawn and has not been answered yet.
#[derive(Default)]
pub(super) struct Pace {
    /// The last time that programs were asked.
    last: Option<Instant>,
    due: Vec<SurfaceId>,
}

/// What to do with a surface that was drawn.
#[derive(Debug, PartialEq)]
pub(super) enum Turn {
    /// Ask for its next picture.
    Now,
    /// Ask at this moment, with [`Pace::take`].
    At(Instant),
    /// It goes with the ones that wait already.
    Waits,
}

impl Pace {
    /// Takes note that `id` was drawn at `now`, on a screen that is drawn once every
    /// `period`.
    pub(super) fn drawn(&mut self, id: SurfaceId, now: Instant, period: Duration) -> Turn {
        let next = self.last.map(|last| last + period);
        match next.filter(|next| *next > now) {
            None if self.due.is_empty() => {
                self.last = Some(now);
                Turn::Now
            }
            next => {
                let first = self.due.is_empty();
                if !self.due.contains(&id) {
                    self.due.push(id);
                }
                match next {
                    Some(next) if first => Turn::At(next),
                    _ => Turn::Waits,
                }
            }
        }
    }

    /// The ones whose moment, `now`, came. The next is counted from when it had to
    /// be, so that a clock that is a little late each time does not fall behind.
    pub(super) fn take(&mut self, now: Instant, period: Duration) -> Vec<SurfaceId> {
        self.last = Some(match self.last {
            Some(last) if now < last + period * 2 => last + period,
            _ => now,
        });
        std::mem::take(&mut self.due)
    }
}

#[cfg(test)]
mod tests {
    use super::{Pace, Turn};
    use std::time::{Duration, Instant};

    #[test]
    fn what_is_drawn_twice_in_a_turn_of_the_screen_waits_for_the_next() {
        let period = Duration::from_millis(10);
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut pace = Pace::default();
        assert_eq!(pace.drawn(1, at(0), period), Turn::Now);
        assert_eq!(pace.drawn(1, at(2), period), Turn::At(at(10)));
        assert_eq!(pace.drawn(2, at(3), period), Turn::Waits);
        assert_eq!(pace.drawn(1, at(4), period), Turn::Waits);
        // The clock was late, and with it what comes after the moment it had.
        assert_eq!(pace.drawn(3, at(11), period), Turn::Waits);
        assert_eq!(pace.take(at(12), period), [1, 2, 3]);
        assert_eq!(pace.drawn(1, at(13), period), Turn::At(at(20)));
        assert_eq!(pace.take(at(20), period), [1]);
        // One that had nothing to draw for a while does not wait at all.
        assert_eq!(pace.drawn(1, at(50), period), Turn::Now);
    }
}
