//! How a screen gives way to another (RFC-0026): where the two are on the way, how
//! long it takes, and what of it a finger does.

use crate::frame::MotionCurve;

/// How far a screen's parallax partner travels, as a fraction of the viewport
/// (RFC-0026 `slide`): the covered screen drifts rather than tracking the
/// incoming one one-for-one, which is what reads as depth.
const PARALLAX: f32 = 0.3;

/// Fraction of the viewport an edge-swipe must cross to complete a pop on
/// release (RFC-0026 §"Swipe-back gesture"); short of it, the screen snaps back.
pub const SWIPE_COMMIT: f32 = 0.5;

/// Width of the left-edge strip an interactive swipe-back may start in, in
/// logical px, the iOS convention, and narrow enough that a horizontally
/// scrolling child in the middle of the screen is never stolen from.
pub const SWIPE_EDGE: f32 = 24.0;

/// A built-in route transition (RFC-0026 §"Transitions").
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum NavTransition {
    /// Incoming slides in from the trailing edge, outgoing drifts out under it;
    /// reversed on a pop. The default, and the iOS/Material push idiom.
    #[default]
    Slide,
    /// Incoming rises from the bottom over a stationary outgoing, the
    /// modal-style push.
    SlideUp,
    /// Cross-fade.
    Fade,
    /// Instant swap: no second live screen, no frames requested.
    None,
}

/// Where one of a transition's two live screens sits at a given progress.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScreenMotion {
    /// Horizontal offset in logical px.
    pub dx: f32,
    /// Vertical offset in logical px.
    pub dy: f32,
    /// Opacity multiplier (`1.0` for the purely positional transitions).
    pub opacity: f32,
}

impl ScreenMotion {
    /// A screen at rest: on-screen, fully opaque.
    pub const REST: Self = Self {
        dx: 0.0,
        dy: 0.0,
        opacity: 1.0,
    };
}

impl NavTransition {
    /// Parses a `transition:` token; `None` for an unrecognized name (the
    /// checker's enum rule reports it).
    #[must_use]
    pub fn from_token(token: &str) -> Option<Self> {
        match token {
            "slide" => Some(Self::Slide),
            "slide_up" => Some(Self::SlideUp),
            "fade" => Some(Self::Fade),
            "none" => Some(Self::None),
            _ => None,
        }
    }

    /// How long one transition lasts, in ms, the duration of the fade, and the
    /// natural settling time budgeted for the positional springs.
    #[must_use]
    pub const fn duration_ms(self) -> u32 {
        match self {
            Self::Slide | Self::SlideUp => 320,
            Self::Fade => 200,
            Self::None => 0,
        }
    }

    /// Places one live screen for transition progress `p` (`0` at the start,
    /// `1` when settled).
    ///
    /// `incoming` is the screen being revealed, `pop` reverses the direction.
    /// Both screens are placed from the same `p`, so they move as one gesture:
    /// the screen on the *leading* side of the motion (the one entering on a
    /// push, leaving on a pop) travels the full viewport, its partner drifts by
    /// `PARALLAX` of it.
    #[must_use]
    pub fn screen_motion(
        self,
        p: f32,
        pop: bool,
        incoming: bool,
        width: f32,
        height: f32,
    ) -> ScreenMotion {
        // Distance from rest, in `0..=1`: an incoming screen closes it, an
        // outgoing screen opens it. One expression for both directions.
        let t = if incoming { 1.0 - p } else { p };
        // The screen on the moving edge: entering from it on a push, leaving
        // through it on a pop.
        let front = incoming != pop;
        match self {
            Self::None => ScreenMotion::REST,
            Self::Fade => ScreenMotion {
                opacity: (1.0 - t).clamp(0.0, 1.0),
                ..ScreenMotion::REST
            },
            Self::Slide => ScreenMotion {
                dx: if front {
                    width * t
                } else {
                    -width * PARALLAX * t
                },
                ..ScreenMotion::REST
            },
            // A modal push comes straight up over a screen that stays put, so
            // only the front screen moves.
            Self::SlideUp => ScreenMotion {
                dy: if front { height * t } else { 0.0 },
                ..ScreenMotion::REST
            },
        }
    }

    /// The `0 → 1` progress curve driving a route transition (RFC-0026
    /// §"Transitions"): a **fixed-duration, monotone** ramp, decelerating into
    /// place for the positional transitions, symmetric for the cross-fade.
    ///
    /// Deliberately *not* a spring, even though a spring drives every other
    /// animation in the engine. A spring is the right primitive for a value that
    /// may be retargeted mid-flight; it is the wrong one for normalized progress.
    /// RFC-0010's default spring is underdamped (`ζ ≈ 0.69`), and a screen's
    /// arrival must not overshoot: past `p = 1` the incoming screen would slide off
    /// its own leading edge, and the undershoot that follows would walk it visibly
    /// back out again, a wobble at the exact moment the transition is meant to be
    /// over. Clamping `p` hides the overshoot but not the undershoot, and it makes
    /// the settle test (which reads the *unclamped* curve) disagree with what is on
    /// screen, so the engine keeps asking for frames long after the motion looks
    /// finished and can park with the screen a few pixels out of place.
    ///
    /// A duration ramp has none of those problems: bounded to `0..=1` by
    /// construction, monotone, and landing on exactly `1.0` at exactly
    /// [`duration_ms`](Self::duration_ms). The
    /// decelerating cubic is the shape a *critically damped* spring traces, the
    /// feel RFC-0026 asks for, without the asymptotic tail that never ends.
    #[must_use]
    pub const fn curve(self) -> MotionCurve {
        let kind = match self {
            // Decelerate into place: fast off the mark, easing to a stop.
            Self::Slide | Self::SlideUp => MotionCurve::EASE_OUT,
            // A cross-fade has no direction to decelerate along.
            Self::Fade | Self::None => MotionCurve::EASE_IN_OUT,
        };
        MotionCurve {
            kind,
            #[allow(clippy::cast_precision_loss)]
            params: [self.duration_ms() as f32, 0.0, 0.0],
        }
    }

    /// The progress curve for the *remaining* `fraction` of a transition, what a
    /// released swipe-back hands over to (RFC-0026): the same ramp, shortened to the
    /// distance still to travel, with a floor so a hand-off at the very end is still
    /// a frame or two of motion rather than a snap.
    #[must_use]
    pub fn tail(self, fraction: f32) -> MotionCurve {
        /// Shortest tail worth animating: one 60 Hz frame.
        const MIN_TAIL_MS: f32 = 16.0;
        let mut curve = self.curve();
        curve.params[0] = (curve.params[0] * fraction.clamp(0.0, 1.0)).max(MIN_TAIL_MS);
        curve
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_push_slides_the_incoming_screen_in_from_the_right() {
        let t = NavTransition::Slide;
        let start = t.screen_motion(0.0, false, true, 400.0, 800.0);
        let mid = t.screen_motion(0.5, false, true, 400.0, 800.0);
        let end = t.screen_motion(1.0, false, true, 400.0, 800.0);
        assert!((start.dx - 400.0).abs() < 1e-3);
        assert!((mid.dx - 200.0).abs() < 1e-3);
        assert!(end.dx.abs() < 1e-3);
    }

    #[test]
    fn the_covered_screen_drifts_the_other_way_by_the_parallax_fraction() {
        let m = NavTransition::Slide.screen_motion(1.0, false, false, 400.0, 800.0);
        assert!((m.dx + 400.0 * PARALLAX).abs() < 1e-3);
    }

    #[test]
    fn a_pop_mirrors_the_push() {
        let t = NavTransition::Slide;
        // The screen being popped leaves through the right edge…
        let leaving = t.screen_motion(1.0, true, false, 400.0, 800.0);
        assert!((leaving.dx - 400.0).abs() < 1e-3);
        // …revealing the one underneath, which arrives from its parallax offset.
        let revealed_start = t.screen_motion(0.0, true, true, 400.0, 800.0);
        let revealed_end = t.screen_motion(1.0, true, true, 400.0, 800.0);
        assert!((revealed_start.dx + 400.0 * PARALLAX).abs() < 1e-3);
        assert!(revealed_end.dx.abs() < 1e-3);
    }

    #[test]
    fn a_fade_crosses_the_two_opacities() {
        let t = NavTransition::Fade;
        let inc = t.screen_motion(0.25, false, true, 400.0, 800.0);
        let out = t.screen_motion(0.25, false, false, 400.0, 800.0);
        assert!((inc.opacity - 0.25).abs() < 1e-3);
        assert!((out.opacity - 0.75).abs() < 1e-3);
        assert!(inc.dx.abs() < 1e-3 && inc.dy.abs() < 1e-3);
    }

    #[test]
    fn slide_up_leaves_the_covered_screen_where_it_is() {
        let t = NavTransition::SlideUp;
        assert!((t.screen_motion(0.0, false, true, 400.0, 800.0).dy - 800.0).abs() < 1e-3);
        assert!(t.screen_motion(0.5, false, false, 400.0, 800.0).dy.abs() < 1e-3);
    }

    #[test]
    fn none_never_moves_anything() {
        let m = NavTransition::None.screen_motion(0.5, false, true, 400.0, 800.0);
        assert_eq!(m, ScreenMotion::REST);
        assert_eq!(NavTransition::None.duration_ms(), 0);
    }
}
