//! Where an X11 file drop lands (RFC-0073 section 2).
//!
//! winit's X11 backend accepts a drag, converts the `XdndSelection` and
//! emits `HoveredFile`/`DroppedFile`, but it throws the pointer coordinates
//! of every `XdndPosition` message away: the events carry a path and nothing
//! else. Routing those at the last `CursorMoved` puts the drop wherever the
//! pointer last wandered into the window, which during a real drag is
//! nowhere useful: the source grabs the pointer, so the target window gets
//! no motion events at all.
//!
//! The messages themselves cannot be picked up by a second client either:
//! a `ClientMessage` sent with `SendEvent` is delivered to the client that
//! owns the window (winit's connection), never to another. What a second
//! client can ask is the server where the pointer is, and that answer does
//! not depend on the grab: the server tracks the pointer through the whole
//! drag. So the pointer is queried against the window the file hovers, on
//! a connection of this module's own, opened on first use and kept for the
//! thread (the hover is polled about once a frame while it lasts, so a
//! connection per query would be one per frame). The query is exact server
//! state, inside the window or out, so it needs no plausibility check:
//! routing at it hits the element under the pointer, or nothing, which is
//! the same answer the stale cursor would have given by accident.

use std::cell::RefCell;

use x11rb::protocol::xproto::{ConnectionExt, Window};
use x11rb::rust_connection::RustConnection;

thread_local! {
    /// The connection the pointer is asked on: opened on first use, kept
    /// while it answers, dropped after an error so the next query reopens
    /// it.
    static CONNECTION: RefCell<Option<RustConnection>> = const { RefCell::new(None) };
}

/// The pointer's position against `window`, in logical pixels: where it
/// is, inside the window or out. `None` only where there is no X server
/// to ask; the caller then keeps the last cursor move, all a non-X11
/// backend ever had.
pub(crate) fn pointer_in(window: Window, scale: f64) -> Option<(f32, f32)> {
    CONNECTION.with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot.is_none() {
            *slot = x11rb::connect(None).ok().map(|(conn, _screen)| conn);
        }
        let reply = slot
            .as_ref()?
            .query_pointer(window)
            .ok()
            .and_then(|cookie| cookie.reply().ok());
        if reply.is_none() {
            *slot = None;
        }
        let reply = reply?;
        Some(local_point(
            i32::from(reply.win_x),
            i32::from(reply.win_y),
            scale,
        ))
    })
}

/// A physical point inside a window as a logical one: the scale division a
/// `CursorMoved` position gets, so both land in the pixels the host routes
/// events in.
#[allow(clippy::cast_possible_truncation)]
pub(crate) fn local_point(x: i32, y: i32, scale: f64) -> (f32, f32) {
    ((f64::from(x) / scale) as f32, (f64::from(y) / scale) as f32)
}

#[cfg(test)]
mod tests {
    use super::local_point;

    #[test]
    fn a_physical_point_becomes_a_logical_one() {
        assert_eq!(local_point(280, 60, 1.0), (280.0, 60.0));
        // At scale 2 the same physical offset is half as many logical
        // pixels, landing where a cursor move there would be reported.
        assert_eq!(local_point(280, 60, 2.0), (140.0, 30.0));
        assert_eq!(local_point(-5, 533, 1.0), (-5.0, 533.0));
    }
}
