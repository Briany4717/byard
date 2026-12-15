//! Where a platform view's OS host goes, as whole pixels (RFC-0069 §3, §9).
//!
//! Every function here is pure: a [`Placement`] and a scale in, the numbers the
//! platform takes out, so the arithmetic is tested without a compositor or a
//! display. The hosts only send what these return.

#[cfg(test)]
use byard_core::frame::Rect;
use byard_core::render::{PhysicalRect, Placement};

/// The position a hidden host is moved to: far outside any surface, so the
/// compositor draws nothing of it while the OS view is kept alive.
const HIDDEN: i32 = -100_000;

/// A scale that can be divided by: what a window with no scale reports is 1.
fn useful(scale: f64) -> f64 {
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

/// A float pixel edge as a whole number, rounded the way `PhysicalRect`
/// rounds edges.
#[allow(
    clippy::cast_possible_truncation,
    reason = "a screen coordinate times a scale is far inside i32"
)]
fn whole(v: f32) -> i32 {
    v.round() as i32
}

/// The `wl_subsurface` state of one placement (RFC-0069 §9).
///
/// `position` is in the parent surface's coordinate space, which is logical
/// pixels, so a fractional scale cannot be placed exactly: an odd physical
/// edge at scale 2 is half a logical pixel, and the protocol takes integers.
/// The position is the whole logical pixel nearest the snapped physical edge,
/// which is the closest a subsurface can get.
///
/// `source` and `destination` are the `wp_viewport` crop: `source` is in
/// buffer (physical) pixels, only when an ancestor clips the element, and
/// `destination` is the visible size in logical pixels. A buffer of the
/// element's physical size shown at its logical destination is what makes a
/// fractional scale exact, and the same pair at an integer scale changes
/// nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Subsurface {
    /// Where the visible part starts, in the parent's logical pixels.
    pub position: (i32, i32),
    /// The crop of the buffer, in physical pixels, when one is needed.
    pub source: Option<(i32, i32, i32, i32)>,
    /// The shown size, in logical pixels.
    pub destination: (i32, i32),
    /// The buffer scale to tell the surface: the whole scale, or 1 when it is
    /// fractional (the viewport does the rest).
    pub buffer_scale: i32,
    /// Whether the view is shown (controls input region as well as alpha).
    pub shown: bool,
    /// `wp_alpha_modifier_v1` multiplier (`0..=u32::MAX`), 0 when hidden.
    pub alpha_multiplier: u32,
}

/// The subsurface state for `placement` at `scale` (RFC-0069 §9).
pub(super) fn subsurface(placement: &Placement, scale: f64) -> Subsurface {
    let scale = useful(scale);
    let buffer_scale = if (scale - scale.round()).abs() < 1.0e-6 {
        #[allow(
            clippy::cast_possible_truncation,
            reason = "a display scale is a small whole number"
        )]
        let n = scale.round().max(1.0) as i32;
        n
    } else {
        1
    };
    if !placement.is_shown() {
        return Subsurface {
            position: (HIDDEN, HIDDEN),
            source: Some((0, 0, 1, 1)),
            destination: (1, 1),
            buffer_scale,
            shown: false,
            alpha_multiplier: 0,
        };
    }
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "clamped opacity in 0.0..=1.0 scaled to u32::MAX fits in u32"
    )]
    let alpha_multiplier =
        (f64::from(placement.opacity.clamp(0.0, 1.0)) * f64::from(u32::MAX)).round() as u32;
    let element = PhysicalRect::from_logical(placement.rect, scale);
    let visible = PhysicalRect::from_logical(placement.visible_rect(), scale);
    #[allow(
        clippy::cast_possible_truncation,
        reason = "a screen coordinate divided by a scale is far inside i32"
    )]
    let position = (
        (f64::from(visible.x) / scale).round() as i32,
        (f64::from(visible.y) / scale).round() as i32,
    );
    #[allow(
        clippy::cast_possible_truncation,
        reason = "a screen size divided by a scale is far inside i32"
    )]
    let destination = (
        (f64::from(visible.width) / scale).round().max(1.0) as i32,
        (f64::from(visible.height) / scale).round().max(1.0) as i32,
    );
    let clipped = placement.visible_rect() != placement.rect;
    let source = clipped.then(|| {
        (
            whole(visible.x - element.x),
            whole(visible.y - element.y),
            whole(visible.width).max(1),
            whole(visible.height).max(1),
        )
    });
    Subsurface {
        position,
        source,
        destination,
        buffer_scale,
        shown: true,
        alpha_multiplier,
    }
}

/// A rectangle of whole physical pixels, for X11.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Whole {
    /// Left edge.
    pub x: i32,
    /// Top edge.
    pub y: i32,
    /// Across.
    pub width: u32,
    /// Down.
    pub height: u32,
}

impl Whole {
    fn of(rect: PhysicalRect) -> Self {
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a rounded size is non-negative and far inside u32"
        )]
        Self {
            x: whole(rect.x),
            y: whole(rect.y),
            width: whole(rect.width).max(0) as u32,
            height: whole(rect.height).max(0) as u32,
        }
    }

    fn size(self) -> (u32, u32) {
        (self.width.max(1), self.height.max(1))
    }
}

/// The two X11 child windows of one placement (RFC-0069 §3, §9).
///
/// X11 has no atomic commit, so a move is applied as two window moves the
/// server may show split across a frame; that is documented, not hidden.
/// `outer` is the clip: it is the visible part, and a child is clipped to its
/// parent, so it does the job a layer mask does on macOS. `inner` is the
/// element's whole rect, offset inside `outer`, and is what the platform view
/// fills: the OS view keeps its full size while only the visible part shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct X11 {
    /// The clipping child, relative to Byard's window.
    pub outer: Whole,
    /// The view's child, relative to `outer`.
    pub inner: Whole,
    /// Whether the pair is mapped.
    pub shown: bool,
}

/// The X11 windows for `placement` at `scale` (RFC-0069 §9).
pub(super) fn x11(placement: &Placement, scale: f64) -> X11 {
    let scale = useful(scale);
    let element = Whole::of(PhysicalRect::from_logical(placement.rect, scale));
    if !placement.is_shown() {
        let (width, height) = element.size();
        return X11 {
            outer: Whole {
                x: element.x,
                y: element.y,
                width,
                height,
            },
            inner: Whole {
                x: 0,
                y: 0,
                width,
                height,
            },
            shown: false,
        };
    }
    let visible = Whole::of(PhysicalRect::from_logical(placement.visible_rect(), scale));
    let (width, height) = visible.size();
    let (inner_width, inner_height) = element.size();
    X11 {
        outer: Whole {
            x: visible.x,
            y: visible.y,
            width,
            height,
        },
        inner: Whole {
            x: element.x - visible.x,
            y: element.y - visible.y,
            width: inner_width,
            height: inner_height,
        },
        shown: true,
    }
}

/// The X11 child window of a promoted overlay at `scale` (RFC-0069 §6): the
/// overlay's rect in whole physical pixels, never empty, since X refuses a
/// window of no size.
pub(super) fn overlay(rect: byard_core::frame::Rect, scale: f64) -> Whole {
    let whole = Whole::of(PhysicalRect::from_logical(rect, useful(scale)));
    let (width, height) = whole.size();
    Whole {
        x: whole.x,
        y: whole.y,
        width,
        height,
    }
}

/// A logical rectangle as the placement of a test.
#[cfg(test)]
pub(super) fn at(rect: [f32; 4]) -> Placement {
    Placement::new(
        byard_core::render::PlatformViewId::new(1),
        Rect::new(rect[0], rect[1], rect[2], rect[3]),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use byard_core::render::PlatformClip;

    fn close(a: f64, b: f64, within: f64) -> bool {
        (a - b).abs() <= within
    }

    #[test]
    fn a_subsurface_is_the_elements_rect_in_logical_pixels() {
        let p = at([10.0, 20.0, 100.0, 50.0]);
        let plan = subsurface(&p, 1.0);
        assert_eq!(plan.position, (10, 20));
        assert_eq!(plan.destination, (100, 50));
        assert_eq!(plan.source, None, "nothing clips it");
        assert_eq!(plan.buffer_scale, 1);
        // A move and a resize: the position and the destination follow.
        let p = at([40.0, 100.0, 250.0, 80.0]);
        let plan = subsurface(&p, 1.0);
        assert_eq!(plan.position, (40, 100));
        assert_eq!(plan.destination, (250, 80));
    }

    #[test]
    fn a_clip_crops_the_buffer_and_keeps_the_view_whole() {
        let mut p = at([0.0, 0.0, 200.0, 100.0]);
        p.clip = Some(PlatformClip {
            rect: Rect::new(0.0, 25.0, 200.0, 50.0),
            radii: [8.0; 4],
        });
        let plan = subsurface(&p, 1.0);
        // The visible part is where it is shown...
        assert_eq!(plan.position, (0, 25));
        assert_eq!(plan.destination, (200, 50));
        // ...and the source is that part of the whole buffer.
        assert_eq!(plan.source, Some((0, 25, 200, 50)));
    }

    #[test]
    fn a_fractional_scale_is_a_physical_buffer_shown_at_its_logical_size() {
        let p = at([10.0, 20.0, 100.0, 50.0]);
        let plan = subsurface(&p, 1.5);
        // Buffer_scale is whole, the viewport is what makes 1.5:
        assert_eq!(plan.buffer_scale, 1);
        assert_eq!(plan.destination, (100, 50));
        let physical = PhysicalRect::from_logical(p.rect, 1.5);
        assert_eq!((physical.width, physical.height), (150.0, 75.0));
        let effective = f64::from(physical.width) / f64::from(plan.destination.0);
        assert!(close(effective, 1.5, 1.0e-6), "{effective}");
        // An integer scale uses the buffer scale, and the same destination.
        let plan = subsurface(&p, 2.0);
        assert_eq!(plan.buffer_scale, 2);
        assert_eq!(plan.destination, (100, 50));
    }

    #[test]
    fn a_fractional_clip_crops_in_physical_pixels() {
        let mut p = at([10.0, 10.0, 100.0, 100.0]);
        p.clip = Some(PlatformClip::rectangular(Rect::new(0.0, 35.0, 200.0, 40.0)));
        let plan = subsurface(&p, 1.5);
        // The element starts at physical (15, 15); the visible part at
        // (15, 53) rounded from 52.5, and is 60 high.
        assert_eq!(plan.source, Some((0, 38, 150, 60)), "{plan:?}");
    }

    #[test]
    fn a_hidden_host_is_moved_off_screen_and_keeps_a_valid_viewport() {
        let mut p = at([10.0, 20.0, 100.0, 50.0]);
        p.visible = false;
        let plan = subsurface(&p, 1.0);
        assert_eq!(plan.position, (HIDDEN, HIDDEN));
        assert_eq!(plan.destination, (1, 1), "a viewport is never zero");
        assert_eq!(plan.source, Some((0, 0, 1, 1)));
        // A fully clipped placement is hidden the same way.
        let mut p = at([10.0, 20.0, 100.0, 50.0]);
        p.clip = Some(PlatformClip::rectangular(Rect::new(0.0, 0.0, 5.0, 5.0)));
        let plan = subsurface(&p, 1.0);
        assert_eq!(plan.position, (HIDDEN, HIDDEN));
    }

    #[test]
    fn the_position_is_the_nearest_whole_logical_pixel_to_the_snapped_edge() {
        // 10.3 logical at scale 2 is physical edge 21, which no integer
        // logical position can hit exactly: 10 is 20 and 11 is 22. The
        // protocol takes integers, so the best is half a logical pixel out,
        // one physical pixel here, and this pins that it is the nearest.
        let p = at([10.3, 20.0, 100.0, 50.0]);
        let plan = subsurface(&p, 2.0);
        let physical = f64::from(plan.position.0) * 2.0;
        assert!(close(physical, 21.0, 1.0), "{physical}");
        assert_eq!(plan.position.0, 11);
    }

    #[test]
    fn x11_places_the_clip_window_and_offsets_the_view_window() {
        let mut p = at([10.0, 20.0, 100.0, 50.0]);
        let f = x11(&p, 1.0);
        assert_eq!(
            f.outer,
            Whole {
                x: 10,
                y: 20,
                width: 100,
                height: 50
            }
        );
        assert_eq!(
            f.inner,
            Whole {
                x: 0,
                y: 0,
                width: 100,
                height: 50
            }
        );
        assert!(f.shown);
        // A scroll: the outer is the visible strip, the inner keeps the
        // element's size and moves up inside it.
        p.clip = Some(PlatformClip::rectangular(Rect::new(0.0, 30.0, 200.0, 20.0)));
        let f = x11(&p, 1.0);
        assert_eq!(
            f.outer,
            Whole {
                x: 10,
                y: 30,
                width: 100,
                height: 20
            }
        );
        assert_eq!(
            f.inner,
            Whole {
                x: 0,
                y: -10,
                width: 100,
                height: 50
            }
        );
    }

    #[test]
    fn x11_is_in_physical_pixels() {
        let p = at([10.0, 20.0, 100.0, 50.0]);
        let f = x11(&p, 2.0);
        assert_eq!(
            f.outer,
            Whole {
                x: 20,
                y: 40,
                width: 200,
                height: 100
            }
        );
        assert_eq!(f.inner.width, 200);
    }

    #[test]
    fn a_hidden_x11_pair_is_unmapped() {
        let mut p = at([10.0, 20.0, 100.0, 50.0]);
        p.visible = false;
        let f = x11(&p, 1.0);
        assert!(!f.shown);
        assert_eq!(f.outer.x, 10);
    }

    #[test]
    fn subsurface_alpha_tracks_opacity_and_hiding() {
        let mut p = at([10.0, 20.0, 100.0, 50.0]);
        assert_eq!(subsurface(&p, 1.0).alpha_multiplier, u32::MAX);
        p.opacity = 0.5;
        let half = subsurface(&p, 1.0).alpha_multiplier;
        assert!(half > 2_000_000_000 && half < 2_300_000_000, "{half}");
        p.visible = false;
        assert_eq!(subsurface(&p, 1.0).alpha_multiplier, 0);
        assert!(!subsurface(&p, 1.0).shown);
    }

    #[test]
    fn an_overlay_window_is_its_rect_in_whole_physical_pixels_and_never_empty() {
        let rect = Rect::new(20.0, 30.0, 100.0, 50.0);
        assert_eq!(
            overlay(rect, 1.0),
            Whole {
                x: 20,
                y: 30,
                width: 100,
                height: 50
            }
        );
        assert_eq!(
            overlay(rect, 2.0),
            Whole {
                x: 40,
                y: 60,
                width: 200,
                height: 100
            }
        );
        let empty = overlay(Rect::new(5.0, 5.0, 0.0, 0.0), 1.0);
        assert_eq!((empty.width, empty.height), (1, 1));
        // A window with no scale is placed at 1, not at nothing.
        assert_eq!(overlay(rect, 0.0), overlay(rect, 1.0));
    }
}
