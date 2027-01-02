//! A pointer that stays where it is and tells how far the hand went, which is what a
//! game looks around with, and one that does not leave a part of a window.

use smithay::input::pointer::{PointerHandle, RelativeMotionEvent};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point, Rectangle};
use smithay::wayland::compositor::RegionAttributes;
use smithay::wayland::pointer_constraints::{
    PointerConstraint, PointerConstraintsHandler, with_pointer_constraint,
};
use smithay::wayland::seat::WaylandFocus as _;

use super::State;
use crate::scene::{Grip, Motion};

impl PointerConstraintsHandler for State {
    fn new_constraint(&mut self, _: &WlSurface, _: &PointerHandle<Self>) {
        self.mind_grip();
    }

    fn cursor_position_hint(
        &mut self,
        surface: &WlSurface,
        pointer: &PointerHandle<Self>,
        location: Point<f64, Logical>,
    ) {
        let locked = with_pointer_constraint(surface, pointer, |constraint| {
            constraint.is_some_and(|constraint| constraint.is_active())
        });
        // Where the game drew its own pointer, for ours to be there when it lets go.
        if locked && let Some((_, corner)) = &self.under_pointer {
            self.scene.leave_pointer_at(*corner + location);
        }
    }
}

impl State {
    /// Holds the pointer as the surface under it asks, or lets it go.
    pub(super) fn mind_grip(&mut self) {
        let grip = self.asked_grip().unwrap_or(Grip::Free);
        self.scene.set_grip(grip);
    }

    fn asked_grip(&self) -> Option<Grip> {
        let (under, corner) = self.under_pointer.as_ref()?;
        let surface = under.wl_surface()?;
        // Only of the window in use: one behind it does not take the pointer.
        let keyboard = self.seat.get_keyboard()?;
        let has = keyboard.current_focus()?.wl_surface()?.into_owned();
        if self.root_of(&surface) != self.root_of(&has) {
            return None;
        }
        let pointer = self.seat.get_pointer()?;
        let whole = smithay::desktop::utils::bbox_from_surface_tree(&surface, (0, 0));
        with_pointer_constraint(&surface, &pointer, |constraint| {
            let constraint = constraint?;
            let within = bounds(constraint.region(), whole);
            let at = pointer.current_location() - *corner;
            if !constraint.is_active() {
                if !within.to_f64().contains(at) {
                    return None;
                }
                constraint.activate();
            }
            Some(match &*constraint {
                PointerConstraint::Locked(_) => Grip::Still,
                PointerConstraint::Confined(_) => {
                    let corner = corner.to_i32_round();
                    Grip::Within(Rectangle::new(corner + within.loc, within.size))
                }
            })
        })
    }

    /// Tells how far the hand went, wherever the pointer is.
    pub(super) fn moved(&mut self, motion: Motion) {
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        self.stirred();
        pointer.relative_motion(
            self,
            Option::clone(&self.under_pointer),
            &RelativeMotionEvent {
                delta: motion.by.into(),
                delta_unaccel: motion.raw.into(),
                utime: motion.micros,
            },
        );
        if self.scene.grip() == Grip::Still {
            // Nothing else tells that this one ended.
            pointer.frame(self);
        }
    }
}

/// The part of a surface that the pointer is kept in, as one rectangle.
fn bounds(
    region: Option<&RegionAttributes>,
    whole: Rectangle<i32, Logical>,
) -> Rectangle<i32, Logical> {
    let Some(region) = region else { return whole };
    region
        .rects
        .iter()
        .filter(|(kind, _)| matches!(kind, smithay::wayland::compositor::RectangleKind::Add))
        .map(|(_, rect)| *rect)
        .reduce(Rectangle::merge)
        .and_then(|rect| rect.intersection(whole))
        .unwrap_or(whole)
}

smithay::delegate_pointer_constraints!(State);
smithay::delegate_relative_pointer!(State);
smithay::delegate_pointer_gestures!(State);
