//! Popups (RFC-0068 §7): an `xdg_popup` for each `SurfaceKind::Popup`, whose
//! parent is a panel's layer surface, a window, or another popup.
//!
//! The interpreter says what the popup wants as plain data ([`PopupSpec`]);
//! this is where it becomes an `xdg_positioner`. The compositor, which knows
//! the screen, places the popup, flips it and slides it, and answers with the
//! size it gave it in the popup's `configure`.

use byard_core::surface::PopupSpec;
use byard_core::surface::positioner::{Anchor, ConstraintAdjustment};
use smithay_client_toolkit::reexports::client::Proxy;
use smithay_client_toolkit::reexports::protocols::xdg::shell::client::xdg_positioner;
use smithay_client_toolkit::shell::xdg::{XdgPositioner, XdgShell};

/// The `xdg_positioner` version that has `set_reactive` and
/// `xdg_popup.reposition`.
pub(crate) const REPOSITION_SINCE: u32 = 3;

/// The positioner of a popup of `size` logical pixels placed by `popup`.
pub(crate) fn positioner(
    xdg: &XdgShell,
    popup: &PopupSpec,
    size: (f32, f32),
) -> Result<XdgPositioner, String> {
    let positioner = XdgPositioner::new(xdg)
        .map_err(|e| format!("this compositor's xdg_wm_base cannot make a positioner: {e}"))?;
    let (width, height) = popup_size(size);
    positioner.set_size(width, height);
    let r = popup.anchor_rect;
    // A zero-sized anchor is a point, which the protocol allows; a negative
    // one is an error it does not.
    positioner.set_anchor_rect(r.x, r.y, r.width.max(0), r.height.max(0));
    positioner.set_anchor(anchor(popup.anchor));
    positioner.set_gravity(gravity(popup.gravity));
    positioner.set_offset(popup.offset.0, popup.offset.1);
    positioner.set_constraint_adjustment(adjustment(popup.adjustment));
    if positioner.version() >= REPOSITION_SINCE {
        // Placed again when the parent moves or changes size, as a bar's
        // popup has to when the bar is reconfigured.
        positioner.set_reactive();
    }
    Ok(positioner)
}

/// The size a popup asks for: what its content measured, at least a pixel on
/// each axis, since `set_size` refuses zero.
#[allow(
    clippy::cast_possible_truncation,
    reason = "a popup's size is far inside i32's range"
)]
pub(crate) fn popup_size(size: (f32, f32)) -> (i32, i32) {
    let whole = |v: f32| (v.ceil() as i32).max(1);
    (whole(size.0), whole(size.1))
}

/// The size a popup was configured to: what the compositor said, or what it
/// asked for when the compositor left it to the client (zero).
pub(crate) fn configured_size(said: (i32, i32), asked: (f32, f32)) -> (u32, u32) {
    let asked = popup_size(asked);
    let pick =
        |said: i32, asked: i32| u32::try_from(if said > 0 { said } else { asked }).unwrap_or(1);
    (pick(said.0, asked.0), pick(said.1, asked.1))
}

fn anchor(a: Anchor) -> xdg_positioner::Anchor {
    use xdg_positioner::Anchor as A;
    match a {
        Anchor::None => A::None,
        Anchor::Top => A::Top,
        Anchor::Bottom => A::Bottom,
        Anchor::Left => A::Left,
        Anchor::Right => A::Right,
        Anchor::TopLeft => A::TopLeft,
        Anchor::BottomLeft => A::BottomLeft,
        Anchor::TopRight => A::TopRight,
        Anchor::BottomRight => A::BottomRight,
    }
}

fn gravity(g: Anchor) -> xdg_positioner::Gravity {
    use xdg_positioner::Gravity as G;
    match g {
        Anchor::None => G::None,
        Anchor::Top => G::Top,
        Anchor::Bottom => G::Bottom,
        Anchor::Left => G::Left,
        Anchor::Right => G::Right,
        Anchor::TopLeft => G::TopLeft,
        Anchor::BottomLeft => G::BottomLeft,
        Anchor::TopRight => G::TopRight,
        Anchor::BottomRight => G::BottomRight,
    }
}

fn adjustment(a: ConstraintAdjustment) -> xdg_positioner::ConstraintAdjustment {
    use xdg_positioner::ConstraintAdjustment as C;
    [
        (ConstraintAdjustment::SLIDE_X, C::SlideX),
        (ConstraintAdjustment::SLIDE_Y, C::SlideY),
        (ConstraintAdjustment::FLIP_X, C::FlipX),
        (ConstraintAdjustment::FLIP_Y, C::FlipY),
        (ConstraintAdjustment::RESIZE_X, C::ResizeX),
        (ConstraintAdjustment::RESIZE_Y, C::ResizeY),
    ]
    .into_iter()
    .filter(|(ours, _)| a.contains(*ours))
    .fold(C::None, |all, (_, theirs)| all | theirs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use byard_core::SurfaceId;
    use byard_core::surface::Rect;
    use byard_core::surface::popup::{Align, Side};

    #[test]
    fn a_menu_under_a_button_is_anchored_and_flips_on_y() {
        let spec = PopupSpec::anchored(
            SurfaceId::new(1),
            Rect::new(100, 0, 60, 30),
            Side::Below,
            Align::Start,
            4,
            true,
            true,
        );
        assert_eq!(anchor(spec.anchor), xdg_positioner::Anchor::BottomLeft);
        assert_eq!(gravity(spec.gravity), xdg_positioner::Gravity::BottomRight);
        let c = xdg_positioner::ConstraintAdjustment::SlideX
            | xdg_positioner::ConstraintAdjustment::SlideY
            | xdg_positioner::ConstraintAdjustment::FlipY;
        assert_eq!(adjustment(spec.adjustment), c);
    }

    #[test]
    fn without_flip_it_only_slides() {
        let spec = PopupSpec::anchored(
            SurfaceId::new(1),
            Rect::new(0, 0, 10, 10),
            Side::After,
            Align::Center,
            0,
            false,
            false,
        );
        assert_eq!(
            adjustment(spec.adjustment),
            xdg_positioner::ConstraintAdjustment::SlideX
                | xdg_positioner::ConstraintAdjustment::SlideY
        );
        assert_eq!(anchor(spec.anchor), xdg_positioner::Anchor::Right);
        assert_eq!(gravity(spec.gravity), xdg_positioner::Gravity::Right);
    }

    #[test]
    fn a_size_is_whole_pixels_and_never_zero() {
        assert_eq!(popup_size((120.2, 0.0)), (121, 1));
        assert_eq!(configured_size((0, 0), (80.0, 40.5)), (80, 41));
        assert_eq!(configured_size((200, 90), (80.0, 40.0)), (200, 90));
    }
}
