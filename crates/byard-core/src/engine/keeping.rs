//! When a surface lets go of the GPU memory it draws into (RFC-0072 §3).
//!
//! The redraw target is a picture as large as the window that the next frame
//! changes in part. A surface nobody sees has no next frame, and one that has
//! been still for a while may not have one either, so both give theirs back.
//! What is on the screen is the compositor's own copy, so nothing changes there,
//! and the next frame makes the target again and is drawn whole.

use crate::surface::{HIDDEN_GRACE, REST_GRACE};
use crate::time::Instant;

/// What decides whether a surface keeps its redraw target.
#[derive(Debug, Default)]
pub(super) struct Keeping {
    /// When it was last drawn.
    drawn: Option<Instant>,
    /// When it stopped being visible, and `None` while it is.
    hidden: Option<Instant>,
    /// Whether it has given its target back since it was last drawn.
    released: bool,
}

impl Keeping {
    /// It was drawn at `now`, so it has a target again.
    pub(super) const fn drew(&mut self, now: Instant) {
        self.drawn = Some(now);
        self.released = false;
    }

    /// It stopped being visible at `now`, or changed how it is not.
    pub(super) fn hid(&mut self, now: Instant) {
        self.hidden.get_or_insert(now);
    }

    /// It can be seen again.
    pub(super) const fn showed(&mut self) {
        self.hidden = None;
    }

    /// It gave its target back.
    pub(super) const fn release(&mut self) {
        self.released = true;
    }

    /// Whether it has given its target back.
    pub(super) const fn is_released(&self) -> bool {
        self.released
    }

    /// Whether it cannot be seen.
    pub(super) const fn is_hidden(&self) -> bool {
        self.hidden.is_some()
    }

    /// When the grace of a surface that cannot be seen ends.
    pub(super) fn hidden_until(&self) -> Option<Instant> {
        self.hidden.map(|since| since + HIDDEN_GRACE)
    }

    /// When it gives its target back, unless it is drawn or shown before.
    pub(super) fn due(&self) -> Option<Instant> {
        if self.released {
            return None;
        }
        self.hidden_until()
            .or_else(|| self.drawn.map(|at| at + REST_GRACE))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_surface_at_rest_gives_its_target_back_once() {
        let start = Instant::now();
        let mut keeping = Keeping::default();
        assert_eq!(keeping.due(), None, "nothing was drawn yet");
        keeping.drew(start);
        assert_eq!(keeping.due(), Some(start + REST_GRACE));
        keeping.release();
        assert_eq!(keeping.due(), None, "there is no more to give back");
    }

    #[test]
    fn a_frame_starts_the_wait_again() {
        let start = Instant::now();
        let later = start + Duration::from_secs(3);
        let mut keeping = Keeping::default();
        keeping.drew(start);
        keeping.drew(later);
        assert_eq!(keeping.due(), Some(later + REST_GRACE));
        keeping.release();
        keeping.drew(later);
        assert!(!keeping.is_released(), "the frame made a target");
    }

    #[test]
    fn a_hidden_surface_waits_from_when_it_was_hidden() {
        let start = Instant::now();
        let hidden = start + Duration::from_secs(1);
        let mut keeping = Keeping::default();
        keeping.drew(start);
        keeping.hid(hidden);
        keeping.hid(hidden + Duration::from_secs(1));
        assert_eq!(keeping.due(), Some(hidden + HIDDEN_GRACE));
        keeping.showed();
        assert_eq!(keeping.due(), Some(start + REST_GRACE));
    }

    #[test]
    fn a_surface_that_was_at_rest_still_has_its_grace_when_it_is_hidden() {
        let start = Instant::now();
        let mut keeping = Keeping::default();
        keeping.drew(start);
        keeping.release();
        let hidden = start + REST_GRACE + Duration::from_secs(9);
        keeping.hid(hidden);
        assert_eq!(keeping.due(), None);
        assert_eq!(keeping.hidden_until(), Some(hidden + HIDDEN_GRACE));
    }
}
