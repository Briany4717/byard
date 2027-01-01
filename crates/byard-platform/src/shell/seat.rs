//! The pointer, the keyboard and touch of the seats, as the engine takes them
//! (RFC-0068 §6).
//!
//! Positional events arrive from smithay-client-toolkit already in the
//! surface's logical coordinates, so they go to the host as they are, with
//! the surface they happened on. The keyboard is handled here: libxkbcommon
//! through [`xkb`](super::xkb), focus from `wl_keyboard.enter`, and key repeat
//! as a calloop timer, since a compositor leaves repeating to the client.

use std::time::Duration;

use byard_core::{CursorIcon, KeyModifiers, PointerState, SurfaceId};
use smithay_client_toolkit::reexports::calloop::RegistrationToken;
use smithay_client_toolkit::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay_client_toolkit::reexports::client::protocol::wl_keyboard::{
    self, KeyState, KeymapFormat, WlKeyboard,
};
use smithay_client_toolkit::reexports::client::protocol::wl_pointer::WlPointer;
use smithay_client_toolkit::reexports::client::protocol::wl_seat::WlSeat;
use smithay_client_toolkit::reexports::client::protocol::wl_surface::WlSurface;
use smithay_client_toolkit::reexports::client::protocol::wl_touch::WlTouch;
use smithay_client_toolkit::reexports::client::{Proxy, WEnum};
use smithay_client_toolkit::reexports::protocols::wp::pointer_gestures::zv1::client::zwp_pointer_gesture_pinch_v1::ZwpPointerGesturePinchV1;
use smithay_client_toolkit::reexports::protocols::wp::pointer_gestures::zv1::client::zwp_pointer_gesture_swipe_v1::ZwpPointerGestureSwipeV1;
use smithay_client_toolkit::seat::Capability;
use smithay_client_toolkit::seat::pointer::{
    PointerEvent, PointerEventKind, ThemeSpec, ThemedPointer,
};

use super::{Shell, keys, xkb};

/// Where a pointer that left a surface is told it is, so nothing is under it:
/// the engine has no "left" event of its own, and an element that was hovered
/// has to stop being.
const OFF_SURFACE: f32 = -1.0e6;

/// One seat and the devices taken from it.
struct Seat {
    proxy: WlSeat,
    pointer: Option<ThemedPointer>,
    /// The pointer's gestures (RFC-0073 §3), when the compositor provides
    /// the protocol.
    pinch: Option<ZwpPointerGesturePinchV1>,
    swipe: Option<ZwpPointerGestureSwipeV1>,
    keyboard: Option<Keyboard>,
    touch: Option<WlTouch>,
}

/// A pinch in flight on the shell backend: the surface and the last absolute
/// scale the protocol reported (it is since the gesture began, while a byld
/// handler reads the factor since the last event).
struct PinchUpdate {
    surface: SurfaceId,
    factor: f64,
    rotation: Option<(f64, byard_core::GesturePhase)>,
}

struct Pinch {
    surface: SurfaceId,
    scale: f64,
    /// Whether any rotation arrived, so its end is only sent if it began.
    rotated: bool,
}

/// A swipe in flight, its accumulated travel and whether it has been reported
/// as begun (its direction is only known once it moves).
struct Swipe {
    surface: SurfaceId,
    travel: (f32, f32),
    begun: bool,
}

/// Which way a travel went, the dominant axis.
fn direction(travel: (f32, f32)) -> byard_core::SwipeDirection {
    crate::swipe_direction(travel)
}

struct Keyboard {
    proxy: WlKeyboard,
    keymap: Option<xkb::Keymap>,
    repeat: keys::Repeat,
    /// The key being held that repeats, and the timer that repeats it.
    held: Option<(u32, RegistrationToken)>,
    /// The seat's `zwp_text_input_v3` for IME (RFC-0040), when the compositor
    /// offers the manager.
    text_input: Option<super::ime::ZwpTextInputV3>,
}

/// What the pointer is currently over on the shell backend.
#[derive(Clone, Debug, PartialEq, Eq)]
struct PointerFocus {
    surface: SurfaceId,
    wl: smithay_client_toolkit::reexports::client::backend::ObjectId,
    is_overlay: bool,
}

/// The active touch point acting as a pointer on the shell backend.
#[derive(Clone, Copy, Debug)]
struct ActiveTouch {
    finger: i32,
    surface: SurfaceId,
    origin: (f32, f32),
    pos: (f32, f32),
}

/// Every seat's devices and what the program last heard from them.
#[derive(Default)]
pub(crate) struct Devices {
    seats: Vec<Seat>,
    /// The surface the pointer is over.
    pointer_focus: Option<PointerFocus>,
    /// The cursor last applied on the focused surface, so moving within one
    /// element makes no Wayland request (RFC-0073 §4).
    applied_cursor: Option<CursorIcon>,
    /// The surface that has the keyboard.
    keyboard_focus: Option<SurfaceId>,
    modifiers: KeyModifiers,
    /// The keys pressed as part of a chord, by the name they had in it.
    chord_keys: byard_core::ChordKeys,
    /// The finger that is acting as the pointer, and the surface it is on.
    touch: Option<ActiveTouch>,
    /// The seat and the serial of the last press of a button, a key or a
    /// finger: what `xdg_popup.grab` names as the input that opened a popup.
    last_press: Option<(WlSeat, u32)>,
    /// Where the pointer last was, in the focused surface, so a gesture
    /// (which has no position of its own) is routed where the pointer is.
    pointer_pos: (f32, f32),
    /// The pinch in flight, if any.
    pinch: Option<Pinch>,
    /// The swipe in flight, if any.
    swipe: Option<Swipe>,
}

impl Devices {
    /// A surface went away: nothing points at it or types into it any more.
    pub(crate) fn surface_gone(&mut self, id: SurfaceId) {
        if self.pointer_focus.as_ref().is_some_and(|f| f.surface == id) {
            self.pointer_focus = None;
            self.applied_cursor = None;
        }
        if self.keyboard_focus == Some(id) {
            self.keyboard_focus = None;
        }
        if self.touch.is_some_and(|t| t.surface == id) {
            self.touch = None;
        }
        if self.pinch.as_ref().is_some_and(|p| p.surface == id) {
            self.pinch = None;
        }
        if self.swipe.as_ref().is_some_and(|s| s.surface == id) {
            self.swipe = None;
        }
    }

    fn begin_pinch(&mut self, surface: SurfaceId) {
        self.pinch = Some(Pinch {
            surface,
            scale: 1.0,
            rotated: false,
        });
    }

    fn update_pinch(&mut self, scale: f64, rotation: f64) -> Option<PinchUpdate> {
        let pinch = self.pinch.as_mut()?;
        let factor = crate::pinch_factor(pinch.scale, scale);
        pinch.scale = scale;
        let rotation = (rotation != 0.0).then(|| {
            let phase = if pinch.rotated {
                byard_core::GesturePhase::Changed
            } else {
                pinch.rotated = true;
                byard_core::GesturePhase::Began
            };
            (rotation, phase)
        });
        Some(PinchUpdate {
            surface: pinch.surface,
            factor,
            rotation,
        })
    }

    fn end_pinch(
        &mut self,
        cancelled: bool,
    ) -> Option<(SurfaceId, byard_core::GesturePhase, bool)> {
        let pinch = self.pinch.take()?;
        let phase = if cancelled {
            byard_core::GesturePhase::Cancelled
        } else {
            byard_core::GesturePhase::Ended
        };
        Some((pinch.surface, phase, pinch.rotated))
    }

    fn begin_swipe(&mut self, surface: SurfaceId) {
        self.swipe = Some(Swipe {
            surface,
            travel: (0.0, 0.0),
            begun: false,
        });
    }

    #[allow(
        clippy::cast_possible_truncation,
        reason = "a gesture delta is small, and a fraction of the surface width is enough"
    )]
    fn update_swipe(
        &mut self,
        dx: f64,
        dy: f64,
        width: f32,
    ) -> Option<(
        SurfaceId,
        byard_core::SwipeDirection,
        byard_core::GesturePhase,
        f64,
    )> {
        let swipe = self.swipe.as_mut()?;
        swipe.travel.0 += dx as f32;
        swipe.travel.1 += dy as f32;
        let travel = swipe.travel;
        if travel.0.hypot(travel.1) < 1.0 {
            return None;
        }
        let phase = if swipe.begun {
            byard_core::GesturePhase::Changed
        } else {
            swipe.begun = true;
            byard_core::GesturePhase::Began
        };
        let progress = crate::swipe_progress(travel, width);
        Some((swipe.surface, direction(travel), phase, progress))
    }

    fn end_swipe(
        &mut self,
        cancelled: bool,
        width: impl FnOnce(SurfaceId) -> f32,
    ) -> Option<(
        SurfaceId,
        byard_core::SwipeDirection,
        byard_core::GesturePhase,
        f64,
    )> {
        let swipe = self.swipe.take()?;
        if !swipe.begun {
            return None;
        }
        let progress = crate::swipe_progress(swipe.travel, width(swipe.surface));
        let phase = if cancelled {
            byard_core::GesturePhase::Cancelled
        } else {
            byard_core::GesturePhase::Ended
        };
        Some((swipe.surface, direction(swipe.travel), phase, progress))
    }

    fn seat_mut(&mut self, seat: &WlSeat) -> &mut Seat {
        let i = if let Some(i) = self.seats.iter().position(|s| &s.proxy == seat) {
            i
        } else {
            let i = self.seats.len();
            self.seats.push(Seat {
                proxy: seat.clone(),
                pointer: None,
                pinch: None,
                swipe: None,
                keyboard: None,
                touch: None,
            });
            i
        };
        &mut self.seats[i]
    }

    /// The seat and the serial of the last press, for a popup's grab.
    pub(crate) fn last_press(&self) -> Option<(&WlSeat, u32)> {
        self.last_press
            .as_ref()
            .map(|(seat, serial)| (seat, *serial))
    }

    /// Notes a press by `device`, if it is one of a seat's.
    fn pressed(&mut self, serial: u32, device: impl Fn(&Seat) -> bool) {
        if let Some(seat) = self.seats.iter().find(|s| device(s)) {
            self.last_press = Some((seat.proxy.clone(), serial));
        } else {
            self.last_press = None;
        }
    }

    fn keyboard_mut(&mut self, proxy: &WlKeyboard) -> Option<&mut Keyboard> {
        self.seats
            .iter_mut()
            .filter_map(|s| s.keyboard.as_mut())
            .find(|k| &k.proxy == proxy)
    }
}

impl Shell {
    // ── capabilities ────────────────────────────────────────────────────

    /// A seat went away: its devices go as if each capability had been
    /// removed first (the compositor need not say so), which also stops a
    /// held key's repeat timer and destroys the keyboard's text input.
    pub(crate) fn remove_seat(&mut self, seat: &WlSeat) {
        for capability in [Capability::Pointer, Capability::Keyboard, Capability::Touch] {
            self.remove_capability(seat, capability);
        }
        self.seat.seats.retain(|s| &s.proxy != seat);
        #[cfg(feature = "wayland")]
        if self.door.is_some() {
            for (_, surf) in self.surfs.iter_mut() {
                if surf
                    .press
                    .as_ref()
                    .is_some_and(|(weak, _)| weak.upgrade().as_ref() == Ok(seat))
                {
                    surf.press = None;
                }
            }
        }
    }

    /// A seat gained a device.
    pub(crate) fn add_capability(&mut self, seat: &WlSeat, capability: Capability) {
        match capability {
            Capability::Pointer => {
                let Ok(pointer) = self.seats.get_pointer_with_theme(
                    &self.qh,
                    seat,
                    self.shm.wl_shm(),
                    self.compositor.create_surface(&self.qh),
                    ThemeSpec::default(),
                ) else {
                    return;
                };
                // The gestures of this pointer, when the compositor has the
                // protocol (RFC-0073 §3).
                let pinch = self
                    .gestures
                    .as_ref()
                    .map(|g| g.get_pinch_gesture(pointer.pointer(), &self.qh, ()));
                let swipe = self
                    .gestures
                    .as_ref()
                    .map(|g| g.get_swipe_gesture(pointer.pointer(), &self.qh, ()));
                let s = self.seat.seat_mut(seat);
                s.pointer = Some(pointer);
                s.pinch = pinch;
                s.swipe = swipe;
            }
            Capability::Keyboard => {
                let proxy = seat.get_keyboard(&self.qh, ());
                let text_input = self.make_text_input(seat);
                self.seat.seat_mut(seat).keyboard = Some(Keyboard {
                    proxy,
                    keymap: None,
                    repeat: keys::Repeat::default(),
                    held: None,
                    text_input,
                });
            }
            Capability::Touch => {
                if let Ok(touch) = self.seats.get_touch(&self.qh, seat) {
                    self.seat.seat_mut(seat).touch = Some(touch);
                }
            }
            _ => {}
        }
    }

    /// A seat lost a device (a keyboard unplugged).
    pub(crate) fn remove_capability(&mut self, seat: &WlSeat, capability: Capability) {
        let Some(s) = self.seat.seats.iter_mut().find(|s| &s.proxy == seat) else {
            return;
        };
        match capability {
            Capability::Pointer => {
                if let Some(p) = s.pointer.take() {
                    if let Some(g) = s.pinch.take() {
                        g.destroy();
                    }
                    if let Some(g) = s.swipe.take() {
                        g.destroy();
                    }
                    if p.pointer().version() >= 3 {
                        p.pointer().release();
                    }
                }
                self.seat.pointer_focus = None;
                self.seat.applied_cursor = None;
            }
            Capability::Keyboard => {
                let held = s.keyboard.take().and_then(|k| {
                    if let Some(ti) = k.text_input {
                        ti.destroy();
                    }
                    if k.proxy.version() >= 3 {
                        k.proxy.release();
                    }
                    k.held
                });
                if let Some((_, token)) = held {
                    self.loop_handle.remove(token);
                }
                self.lose_keyboard_focus();
            }
            Capability::Touch => {
                if let Some(t) = s.touch.take() {
                    if t.version() >= 3 {
                        t.release();
                    }
                }
                self.seat.touch = None;
            }
            _ => {}
        }
    }

    // ── pointer ─────────────────────────────────────────────────────────

    /// Clears hover if the pointer was over a promoted overlay subsurface that
    /// closed during the frame present, since the compositor may not send a
    /// synthetic motion back onto the window under a platform view.
    pub(crate) fn reconcile_overlay_pointer_focus(&mut self) {
        let closed = self
            .seat
            .pointer_focus
            .as_ref()
            .is_some_and(|f| f.is_overlay && !crate::views::is_live_overlay(&f.wl));
        if closed && let Some(focus) = self.seat.pointer_focus.take() {
            self.seat.applied_cursor = None;
            self.host
                .on_cursor_moved(focus.surface, OFF_SURFACE, OFF_SURFACE);
        }
    }

    fn reenters_same_surface(&self, rest: &[PointerEvent], surface: SurfaceId) -> bool {
        rest.iter().any(|next| {
            matches!(next.kind, PointerEventKind::Enter { .. })
                && self
                    .find_input(&next.surface)
                    .is_some_and(|hit| hit.surface == surface)
        })
    }

    fn untracked_pointer_event(&mut self, event: &PointerEvent, rest: &[PointerEvent]) {
        match event.kind {
            PointerEventKind::Leave { .. } => {
                if self
                    .seat
                    .pointer_focus
                    .as_ref()
                    .is_some_and(|f| f.wl == event.surface.id())
                    && let Some(prev) = self.seat.pointer_focus.take()
                {
                    self.seat.applied_cursor = None;
                    if !self.reenters_same_surface(rest, prev.surface) {
                        self.host
                            .on_cursor_moved(prev.surface, OFF_SURFACE, OFF_SURFACE);
                    }
                }
            }
            PointerEventKind::Enter { .. } => {
                if let Some(prev) = self.seat.pointer_focus.take() {
                    self.seat.applied_cursor = None;
                    self.host
                        .on_cursor_moved(prev.surface, OFF_SURFACE, OFF_SURFACE);
                }
            }
            _ => {}
        }
    }

    /// A frame of pointer events.
    pub(crate) fn pointer_events(&mut self, pointer: &WlPointer, events: &[PointerEvent]) {
        self.dispatch_pointer_events(Some(pointer), events);
    }

    #[allow(
        clippy::cast_possible_truncation,
        reason = "surface coordinates are far inside f32's range"
    )]
    pub(crate) fn dispatch_pointer_events(
        &mut self,
        pointer: Option<&WlPointer>,
        events: &[PointerEvent],
    ) {
        for (i, event) in events.iter().enumerate() {
            let Some(hit) = self.find_input(&event.surface) else {
                self.untracked_pointer_event(event, &events[i + 1..]);
                continue;
            };
            let id = hit.surface;
            let (x, y) = (
                hit.origin.0 + event.position.0 as f32,
                hit.origin.1 + event.position.1 as f32,
            );
            match event.kind {
                PointerEventKind::Enter { .. } => {
                    if let Some(prev) = self.seat.pointer_focus.as_ref()
                        && prev.surface != id
                    {
                        self.host
                            .on_cursor_moved(prev.surface, OFF_SURFACE, OFF_SURFACE);
                    }
                    self.seat.pointer_focus = Some(PointerFocus {
                        surface: id,
                        wl: event.surface.id(),
                        is_overlay: hit.is_overlay,
                    });
                    self.seat.pointer_pos = (x, y);
                    self.seat.applied_cursor = None;
                    self.apply_cursor_icon(self.host.cursor(id));
                    self.host.on_cursor_moved(id, x, y);
                }
                PointerEventKind::Leave { .. } => {
                    let matches_focus = self
                        .seat
                        .pointer_focus
                        .as_ref()
                        .is_some_and(|f| f.wl == event.surface.id());
                    let reenters = self.reenters_same_surface(&events[i + 1..], id);
                    if matches_focus {
                        if !reenters {
                            self.seat.pointer_focus = None;
                            self.seat.applied_cursor = None;
                            self.host.on_cursor_moved(id, OFF_SURFACE, OFF_SURFACE);
                        }
                    } else if self.seat.pointer_focus.is_none() && !reenters {
                        self.host.on_cursor_moved(id, OFF_SURFACE, OFF_SURFACE);
                    }
                }
                PointerEventKind::Motion { .. } => {
                    self.seat.pointer_pos = (x, y);
                    self.host.on_cursor_moved(id, x, y);
                }
                PointerEventKind::Press { button, serial, .. } => {
                    if let Some(pointer) = pointer {
                        self.seat.pressed(serial, |s| {
                            s.pointer.as_ref().is_some_and(|p| p.pointer() == pointer)
                        });
                        #[cfg(feature = "wayland")]
                        self.record_press(id);
                    }
                    let ptr_button = keys::pointer_button(button);
                    if ptr_button == byard_core::PointerButton::Left
                        && self.host.window_drag_at(id, x, y)
                        && self.drag_window(id, (x, y), serial)
                    {
                        continue;
                    }
                    self.host.on_pointer_input(
                        id,
                        ptr_button,
                        PointerState::Pressed,
                        x,
                        y,
                        byard_core::PointerId::MOUSE,
                    );
                }
                PointerEventKind::Release { button, .. } => {
                    self.host.on_pointer_input(
                        id,
                        keys::pointer_button(button),
                        PointerState::Released,
                        x,
                        y,
                        byard_core::PointerId::MOUSE,
                    );
                }
                PointerEventKind::Axis {
                    horizontal,
                    vertical,
                    ..
                } => self.pointer_axis(id, (x, y), horizontal, vertical),
            }
        }
    }

    fn pointer_axis(
        &mut self,
        id: SurfaceId,
        at: (f32, f32),
        horizontal: smithay_client_toolkit::seat::pointer::AxisScroll,
        vertical: smithay_client_toolkit::seat::pointer::AxisScroll,
    ) {
        let axis = |a: smithay_client_toolkit::seat::pointer::AxisScroll| keys::Axis {
            absolute: a.absolute,
            discrete: a.discrete,
        };
        let (x, y) = at;
        let (dx, dy, precise) = match keys::scroll(axis(horizontal), axis(vertical)) {
            Some(keys::Scroll::Wheel(dx, dy)) => (dx, dy, false),
            Some(keys::Scroll::Pixels(dx, dy)) => {
                self.host.on_scroll(id, dx, dy, x, y);
                (dx, dy, true)
            }
            None => return,
        };
        self.host
            .on_wheel(id, dx, dy, x, y, byard_core::GesturePhase::Changed, precise);
        if self.seat.modifiers.ctrl {
            self.host.on_pinch(
                id,
                crate::ctrl_wheel_pinch(dy, precise),
                byard_core::GesturePhase::Changed,
                x,
                y,
            );
        }
    }

    /// A left press on a window's drag region (RFC-0073 §1): a second press
    /// close to the first toggles maximised, any other moves the window with
    /// the compositor. `false` when `id` is not a window, so the press goes to
    /// the program as usual.
    fn drag_window(&mut self, id: SurfaceId, at: (f32, f32), serial: u32) -> bool {
        let Some(surf) = self.surfs.get_mut(id) else {
            return false;
        };
        let super::Role::Window(window) = &surf.role else {
            return false;
        };
        if crate::titlebar::record_drag_press(
            &mut surf.last_drag_press,
            std::time::Instant::now(),
            at,
            crate::titlebar::LINUX_DOUBLE_CLICK_INTERVAL,
        ) {
            if surf.maximized {
                window.unset_maximized();
            } else {
                window.set_maximized();
            }
        } else if let Some((seat_proxy, _)) = self.seat.last_press.as_ref() {
            window.move_(seat_proxy, serial);
        }
        true
    }

    // ── pointer gestures (RFC-0073 §3) ─────────────────────────────────

    /// A pinch began: the protocol's scale is absolute from here.
    pub(crate) fn pinch_begin(&mut self, surface: &WlSurface) {
        let Some(hit) = self.find_input(surface) else {
            return;
        };
        let id = hit.surface;
        let (x, y) = self.seat.pointer_pos;
        self.seat.begin_pinch(id);
        self.host
            .on_pinch(id, 1.0, byard_core::GesturePhase::Began, x, y);
    }

    /// A pinch moved: `scale` is absolute since it began, so the event carries
    /// the factor since the last one; `rotation` is already relative, in
    /// degrees.
    pub(crate) fn pinch_update(&mut self, scale: f64, rotation: f64) {
        let Some(update) = self.seat.update_pinch(scale, rotation) else {
            return;
        };
        let (x, y) = self.seat.pointer_pos;
        self.host.on_pinch(
            update.surface,
            update.factor,
            byard_core::GesturePhase::Changed,
            x,
            y,
        );
        if let Some((angle, phase)) = update.rotation {
            self.host.on_rotate(update.surface, angle, phase, x, y);
        }
    }

    /// A pinch ended, or was cancelled by the compositor.
    pub(crate) fn pinch_end(&mut self, cancelled: bool) {
        let Some((surface, phase, rotated)) = self.seat.end_pinch(cancelled) else {
            return;
        };
        let (x, y) = self.seat.pointer_pos;
        self.host.on_pinch(surface, 1.0, phase, x, y);
        if rotated {
            self.host.on_rotate(surface, 0.0, phase, x, y);
        }
    }

    /// A swipe began; its direction is known once it moves.
    pub(crate) fn swipe_begin(&mut self, surface: &WlSurface) {
        let Some(hit) = self.find_input(surface) else {
            return;
        };
        self.seat.begin_swipe(hit.surface);
    }

    /// A swipe moved: the accumulated travel is its progress, over the
    /// surface's width (the transition follows it).
    #[allow(
        clippy::cast_precision_loss,
        reason = "a surface size is small, and a fraction is enough"
    )]
    pub(crate) fn swipe_update(&mut self, dx: f64, dy: f64) {
        let Some(surface) = self.seat.swipe.as_ref().map(|s| s.surface) else {
            return;
        };
        let width = self
            .surfs
            .get(surface)
            .map_or(200.0, |s| s.logical.0 as f32);
        let Some((surface, dir, phase, progress)) = self.seat.update_swipe(dx, dy, width) else {
            return;
        };
        let (x, y) = self.seat.pointer_pos;
        self.host.on_swipe(surface, dir, phase, progress, x, y);
    }

    /// A swipe ended, or was cancelled.
    #[allow(
        clippy::cast_precision_loss,
        reason = "a surface size is small, and a fraction is enough"
    )]
    pub(crate) fn swipe_end(&mut self, cancelled: bool) {
        let surfs = &self.surfs;
        let Some((surface, dir, phase, progress)) = self.seat.end_swipe(cancelled, |id| {
            surfs.get(id).map_or(200.0, |s| s.logical.0 as f32)
        }) else {
            return;
        };
        let (x, y) = self.seat.pointer_pos;
        self.host.on_swipe(surface, dir, phase, progress, x, y);
    }

    /// Syncs the pointer cursor on the currently focused surface, issuing a
    /// Wayland request only when the resolved cursor changed (RFC-0073 §4).
    pub(crate) fn sync_cursor(&mut self) {
        let Some(id) = self.seat.pointer_focus.as_ref().map(|f| f.surface) else {
            return;
        };
        let want = self.host.cursor(id);
        if self.seat.applied_cursor == Some(want) {
            return;
        }
        self.apply_cursor_icon(want);
    }

    /// Sends `icon` to every seat's pointer using `wp_cursor_shape_v1` with
    /// `wl_shm` theme fallback via `ThemedPointer` (or `hide_cursor` for
    /// [`CursorIcon::None`]).
    fn apply_cursor_icon(&mut self, icon: CursorIcon) {
        for s in &self.seat.seats {
            let Some(pointer) = s.pointer.as_ref() else {
                continue;
            };
            match crate::cursor::to_winit_cursor(icon) {
                Some(winit_icon) => {
                    let _ = pointer.set_cursor(&self.conn, winit_icon);
                }
                None => {
                    let _ = pointer.hide_cursor();
                }
            }
        }
        self.seat.applied_cursor = Some(icon);
    }

    // ── touch ───────────────────────────────────────────────────────────

    /// A finger went down. The first one acts as the left button of a pointer
    /// at that place; the others are ignored.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "surface coordinates are far inside f32's range"
    )]
    pub(crate) fn touch_down(
        &mut self,
        touch: &WlTouch,
        serial: u32,
        surface: &WlSurface,
        finger: i32,
        position: (f64, f64),
    ) {
        self.touch_down_at(Some(touch), serial, surface, finger, position);
    }

    #[allow(
        clippy::cast_possible_truncation,
        reason = "surface coordinates are far inside f32's range"
    )]
    pub(crate) fn touch_down_at(
        &mut self,
        touch: Option<&WlTouch>,
        serial: u32,
        surface: &WlSurface,
        finger: i32,
        position: (f64, f64),
    ) {
        if let Some(touch) = touch {
            self.seat
                .pressed(serial, |s| s.touch.as_ref() == Some(touch));
        }
        if self.seat.touch.is_some() {
            return;
        }
        let Some(hit) = self.find_input(surface) else {
            return;
        };
        let id = hit.surface;
        let at = (
            hit.origin.0 + position.0 as f32,
            hit.origin.1 + position.1 as f32,
        );
        #[cfg(feature = "wayland")]
        if touch.is_some() {
            self.record_press(id);
        }
        self.seat.touch = Some(ActiveTouch {
            finger,
            surface: id,
            origin: hit.origin,
            pos: at,
        });
        self.host.on_pointer_moved(
            id,
            at.0,
            at.1,
            byard_core::PointerId(u64::try_from(finger).unwrap_or_default() + 1),
        );
        self.host.on_pointer_input(
            id,
            byard_core::PointerButton::Left,
            PointerState::Pressed,
            at.0,
            at.1,
            byard_core::PointerId(u64::try_from(finger).unwrap_or_default() + 1),
        );
    }

    /// The acting finger moved.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "surface coordinates are far inside f32's range"
    )]
    pub(crate) fn touch_motion(&mut self, finger: i32, position: (f64, f64)) {
        let Some(mut active) = self.seat.touch else {
            return;
        };
        if active.finger != finger {
            return;
        }
        let at = (
            active.origin.0 + position.0 as f32,
            active.origin.1 + position.1 as f32,
        );
        active.pos = at;
        self.seat.touch = Some(active);
        self.host.on_pointer_moved(
            active.surface,
            at.0,
            at.1,
            byard_core::PointerId(u64::try_from(finger).unwrap_or_default() + 1),
        );
    }

    /// The acting finger came up, or the compositor took the touch away.
    pub(crate) fn touch_up(&mut self, finger: Option<i32>) {
        let Some(active) = self.seat.touch else {
            return;
        };
        if finger.is_some_and(|v| v != active.finger) {
            return;
        }
        self.seat.touch = None;
        self.host.on_pointer_input(
            active.surface,
            byard_core::PointerButton::Left,
            PointerState::Released,
            active.pos.0,
            active.pos.1,
            byard_core::PointerId(u64::try_from(active.finger).unwrap_or_default() + 1),
        );
        self.host
            .on_cursor_moved(active.surface, OFF_SURFACE, OFF_SURFACE);
    }

    // ── keyboard ────────────────────────────────────────────────────────

    /// One event of a `wl_keyboard`.
    pub(crate) fn keyboard_event(&mut self, proxy: &WlKeyboard, event: wl_keyboard::Event) {
        match event {
            wl_keyboard::Event::Keymap { format, fd, size } => {
                if !matches!(format, WEnum::Value(KeymapFormat::XkbV1)) {
                    return;
                }
                let keymap = xkb::Keymap::from_fd(fd, size);
                if keymap.is_none() {
                    eprintln!(
                        "  the keyboard's keymap could not be read (is libxkbcommon installed?); \
                         panels will not see keys"
                    );
                }
                if let Some(k) = self.seat.keyboard_mut(proxy) {
                    k.keymap = keymap;
                }
            }
            wl_keyboard::Event::Enter { surface, .. } => {
                let Some(id) = self.find(&surface) else {
                    return;
                };
                self.seat.keyboard_focus = Some(id);
                #[cfg(feature = "a11y")]
                self.a11y.focus(id, true);
                self.wins.focus_changed(id, true);
                self.host.on_window_focus(id, true);
            }
            wl_keyboard::Event::Leave { surface, .. } => {
                if self.find(&surface) == self.seat.keyboard_focus {
                    self.lose_keyboard_focus();
                }
            }
            wl_keyboard::Event::Key {
                key, state, serial, ..
            } => {
                let code = keys::xkb_keycode(key);
                match state {
                    WEnum::Value(KeyState::Pressed) => {
                        self.seat.pressed(serial, |s| {
                            s.keyboard.as_ref().is_some_and(|k| &k.proxy == proxy)
                        });
                        #[cfg(feature = "wayland")]
                        if let Some(id) = self.seat.keyboard_focus {
                            self.record_press(id);
                        }
                        self.key_pressed(proxy, code);
                    }
                    WEnum::Value(KeyState::Released) => self.key_released(proxy, code),
                    _ => {}
                }
            }
            wl_keyboard::Event::Modifiers {
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
                ..
            } => {
                let Some(k) = self.seat.keyboard_mut(proxy) else {
                    return;
                };
                let Some(map) = k.keymap.as_mut() else {
                    return;
                };
                map.update_mask(mods_depressed, mods_latched, mods_locked, group);
                let mods = map.modifiers();
                if mods != self.seat.modifiers {
                    self.seat.modifiers = mods;
                    // The host stamps them onto the events it creates next.
                    self.host.on_modifiers(mods);
                }
            }
            wl_keyboard::Event::RepeatInfo { rate, delay } => {
                if let Some(k) = self.seat.keyboard_mut(proxy) {
                    k.repeat = keys::Repeat {
                        rate: u32::try_from(rate).unwrap_or(0),
                        delay: u32::try_from(delay).unwrap_or(0),
                    };
                }
            }
            _ => {}
        }
    }

    /// The keyboard left its surface: nothing is typed into it, and a held key
    /// stops repeating.
    fn lose_keyboard_focus(&mut self) {
        let held: Vec<RegistrationToken> = self
            .seat
            .seats
            .iter_mut()
            .filter_map(|s| s.keyboard.as_mut())
            .filter_map(|k| k.held.take().map(|(_, t)| t))
            .collect();
        for token in held {
            self.loop_handle.remove(token);
        }
        if let Some(id) = self.seat.keyboard_focus.take() {
            #[cfg(feature = "a11y")]
            self.a11y.focus(id, false);
            self.wins.focus_changed(id, false);
            self.host.on_window_focus(id, false);
        }
    }

    fn key_pressed(&mut self, proxy: &WlKeyboard, code: u32) {
        let Some(focus) = self.seat.keyboard_focus else {
            return;
        };
        let Some(k) = self.seat.keyboard_mut(proxy) else {
            return;
        };
        let Some(info) = k.keymap.as_ref().map(|m| m.key(code)) else {
            return;
        };
        let first = k.repeat.first().filter(|_| info.repeats);
        // A new key press replaces the one that was repeating.
        let replaced = k.held.take();
        if let Some((_, token)) = replaced {
            self.loop_handle.remove(token);
        }
        self.deliver_key(focus, &info, true, code, false);
        if let Some(first) = first {
            let kb = proxy.clone();
            let timer = Timer::from_duration(first);
            if let Ok(token) = self
                .loop_handle
                .insert_source(timer, move |_, (), shell: &mut Shell| {
                    shell.repeat_tick(&kb)
                })
            {
                if let Some(k) = self.seat.keyboard_mut(proxy) {
                    k.held = Some((code, token));
                }
            }
        }
    }

    fn key_released(&mut self, proxy: &WlKeyboard, code: u32) {
        let Some(focus) = self.seat.keyboard_focus else {
            return;
        };
        let Some(k) = self.seat.keyboard_mut(proxy) else {
            return;
        };
        let Some(info) = k.keymap.as_ref().map(|m| m.key(code)) else {
            return;
        };
        if k.held.as_ref().is_some_and(|(c, _)| *c == code) {
            if let Some((_, token)) = k.held.take() {
                self.loop_handle.remove(token);
            }
        }
        self.deliver_key(focus, &info, false, code, false);
    }

    /// The timer of a held key fired: type it again, and say when next.
    fn repeat_tick(&mut self, proxy: &WlKeyboard) -> TimeoutAction {
        let Some(focus) = self.seat.keyboard_focus else {
            return TimeoutAction::Drop;
        };
        let Some(k) = self.seat.keyboard_mut(proxy) else {
            return TimeoutAction::Drop;
        };
        let (Some(&(code, _)), Some(interval)) = (k.held.as_ref(), k.repeat.interval()) else {
            return TimeoutAction::Drop;
        };
        let Some(info) = k.keymap.as_ref().map(|m| m.key(code)) else {
            return TimeoutAction::Drop;
        };
        self.deliver_key(focus, &info, true, code, true);
        TimeoutAction::ToDuration(Duration::max(interval, Duration::from_millis(1)))
    }

    /// Hands a key to the host as the winit host does: the chord first, which
    /// a dev runner may claim; then the key; then the text it types.
    fn deliver_key(
        &mut self,
        surface: SurfaceId,
        info: &xkb::KeyInfo,
        pressed: bool,
        code: u32,
        repeat: bool,
    ) {
        let mods = self.seat.modifiers;
        let physical = byard_core::PhysicalKey::Code(code);
        let typed = keys::key_name(info.keysym, &info.character);
        let name = self
            .seat
            .chord_keys
            .name(physical, pressed, mods, typed, || info.written);
        if !name.is_empty() && self.host.on_chord(surface, &name, pressed, mods) {
            return;
        }
        if name.is_empty() {
            self.host.on_unnamed_key(surface, pressed, physical, repeat);
        } else {
            self.host.on_key(surface, &name, pressed, physical, repeat);
        }
        if pressed {
            if let Some(text) = keys::typed_text(&info.text) {
                self.host.on_text(surface, text);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use byard_core::{GesturePhase, SwipeDirection};

    #[test]
    fn wayland_pinch_turns_absolute_scale_into_factors_and_starts_rotation_on_motion() {
        let mut dev = Devices::default();
        let s = SurfaceId::MAIN;
        dev.begin_pinch(s);

        let update = dev.update_pinch(1.5, 0.0).unwrap();
        assert_eq!(update.surface, s);
        assert!((update.factor - 1.5).abs() < 1.0e-6);
        assert_eq!(update.rotation, None);

        let update = dev.update_pinch(1.8, 12.0).unwrap();
        assert!((update.factor - 1.2).abs() < 1.0e-6);
        assert_eq!(update.rotation, Some((12.0, GesturePhase::Began)));

        let update = dev.update_pinch(1.8, -4.0).unwrap();
        assert_eq!(update.rotation, Some((-4.0, GesturePhase::Changed)));

        assert_eq!(dev.end_pinch(false), Some((s, GesturePhase::Ended, true)));
        assert_eq!(dev.end_pinch(false), None);
    }

    #[test]
    fn wayland_swipe_waits_for_motion_and_tracks_progress_and_cancellation() {
        let mut dev = Devices::default();
        let s = SurfaceId::MAIN;
        dev.begin_swipe(s);

        // Sub-pixel jitter does not start the swipe, and ending before it
        // begins emits nothing.
        assert_eq!(dev.update_swipe(0.2, 0.1, 200.0), None);
        assert_eq!(dev.end_swipe(false, |_| 200.0), None);

        dev.begin_swipe(s);
        let (id, dir, phase, progress) = dev.update_swipe(50.0, 0.0, 200.0).unwrap();
        assert_eq!(id, s);
        assert_eq!(dir, SwipeDirection::Right);
        assert_eq!(phase, GesturePhase::Began);
        assert!((progress - 0.25).abs() < 1.0e-6);

        let (_, dir, phase, progress) = dev.update_swipe(50.0, 0.0, 200.0).unwrap();
        assert_eq!(dir, SwipeDirection::Right);
        assert_eq!(phase, GesturePhase::Changed);
        assert!((progress - 0.5).abs() < 1.0e-6);

        let (_, dir, phase, progress) = dev.end_swipe(true, |_| 200.0).unwrap();
        assert_eq!(dir, SwipeDirection::Right);
        assert_eq!(phase, GesturePhase::Cancelled);
        assert!((progress - 0.5).abs() < 1.0e-6);
    }

    #[test]
    fn surface_gone_clears_active_gestures_on_that_surface() {
        let mut dev = Devices::default();
        let s = SurfaceId::MAIN;
        dev.begin_pinch(s);
        dev.begin_swipe(s);
        dev.surface_gone(s);

        assert_eq!(dev.end_pinch(false), None);
        assert_eq!(dev.end_swipe(false, |_| 200.0), None);
    }

    #[test]
    fn seat_mut_inserts_once_and_reuses_existing_seat() {
        use smithay_client_toolkit::reexports::client::Connection;

        let (client, _server) = std::os::unix::net::UnixStream::pair().expect("socket pair");
        let conn = Connection::from_socket(client).expect("connection from socket");
        let seat = WlSeat::inert(conn.backend().downgrade());

        let mut dev = Devices::default();
        assert_eq!(&dev.seat_mut(&seat).proxy, &seat);
        assert_eq!(dev.seats.len(), 1);
        assert_eq!(&dev.seat_mut(&seat).proxy, &seat);
        assert_eq!(dev.seats.len(), 1);
    }

    #[test]
    fn seat_mut_tracks_distinct_seats_from_compositor() {
        use smithay_client_toolkit::reexports::client::globals::{
            GlobalListContents, registry_queue_init,
        };
        use smithay_client_toolkit::reexports::client::protocol::{wl_registry, wl_seat};
        use smithay_client_toolkit::reexports::client::{Connection, Dispatch, QueueHandle};

        struct State;

        impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
            fn event(
                _state: &mut Self,
                _proxy: &wl_registry::WlRegistry,
                _event: wl_registry::Event,
                _data: &GlobalListContents,
                _conn: &Connection,
                _qh: &QueueHandle<Self>,
            ) {
            }
        }

        impl Dispatch<wl_seat::WlSeat, ()> for State {
            fn event(
                _state: &mut Self,
                _proxy: &wl_seat::WlSeat,
                _event: wl_seat::Event,
                _data: &(),
                _conn: &Connection,
                _qh: &QueueHandle<Self>,
            ) {
            }
        }

        if std::env::var_os("WAYLAND_DISPLAY").is_none() {
            return;
        }
        let _guard = crate::views::test_guard();
        let Ok(conn) = Connection::connect_to_env() else {
            return;
        };
        let Ok((globals, queue)) = registry_queue_init::<State>(&conn) else {
            return;
        };
        let qh = queue.handle();
        let Ok(first) = globals.bind::<wl_seat::WlSeat, _, _>(&qh, 1..=9, ()) else {
            return;
        };
        let Ok(second) = globals.bind::<wl_seat::WlSeat, _, _>(&qh, 1..=9, ()) else {
            return;
        };
        assert_ne!(first, second);

        let mut dev = Devices::default();
        assert_eq!(&dev.seat_mut(&first).proxy, &first);
        assert_eq!(dev.seats.len(), 1);
        assert_eq!(&dev.seat_mut(&second).proxy, &second);
        assert_eq!(dev.seats.len(), 2);
        assert_eq!(&dev.seat_mut(&first).proxy, &first);
        assert_eq!(&dev.seat_mut(&second).proxy, &second);
        assert_eq!(dev.seats.len(), 2);

        if first.version() >= 5 {
            first.release();
        }
        if second.version() >= 5 {
            second.release();
        }
    }

    struct OverlaySeatProbe;

    impl byard_core::render::NativeProps for OverlaySeatProbe {}

    impl byard_core::render::PlatformView for OverlaySeatProbe {
        fn create(
            &mut self,
            _host: &mut byard_core::render::Host<'_>,
        ) -> Result<(), byard_core::render::PlatformViewError> {
            Ok(())
        }
    }

    impl byard_core::render::PlatformViewMeta for OverlaySeatProbe {
        const INFO: byard_core::render::PlatformViewInfo = byard_core::render::PlatformViewInfo {
            name: "OverlaySeatProbe",
            props: &[],
            events: &[],
            commands: &[],
        };

        fn create() -> Box<dyn byard_core::render::PlatformView> {
            Box::new(Self)
        }
    }

    #[derive(Clone, Debug, Default, PartialEq)]
    struct RecordedState {
        contacts: Vec<byard_core::PointerId>,
        moves: Vec<(SurfaceId, f32, f32)>,
        inputs: Vec<(
            SurfaceId,
            byard_core::PointerButton,
            PointerState,
            f32,
            f32,
            byard_core::PointerId,
        )>,
        wheels: Vec<(SurfaceId, f32, f32, f32, f32, bool)>,
        scrolls: Vec<(SurfaceId, f32, f32, f32, f32)>,
        cursor: CursorIcon,
    }

    struct RecordingHost {
        state: std::rc::Rc<std::cell::RefCell<RecordedState>>,
        interp: Option<(
            byard_compiler::interp::eval::Interpreter,
            Vec<byard_compiler::interp::eval::RenderNode>,
            byard_core::frame::RenderFrame,
        )>,
        time_ms: u64,
    }

    impl RecordingHost {
        fn recording_only(state: std::rc::Rc<std::cell::RefCell<RecordedState>>) -> Self {
            Self {
                state,
                interp: None,
                time_ms: 0,
            }
        }

        fn with_interp(
            state: std::rc::Rc<std::cell::RefCell<RecordedState>>,
            interp: byard_compiler::interp::eval::Interpreter,
            tree: Vec<byard_compiler::interp::eval::RenderNode>,
            frame: byard_core::frame::RenderFrame,
        ) -> Self {
            Self {
                state,
                interp: Some((interp, tree, frame)),
                time_ms: 0,
            }
        }

        fn render_frame(
            interp: &mut byard_compiler::interp::eval::Interpreter,
            tree: &[byard_compiler::interp::eval::RenderNode],
            frame: &mut byard_core::frame::RenderFrame,
        ) {
            frame.clear();
            interp.render(tree, frame, 400.0, 300.0);
        }
    }

    impl byard_core::PlatformHost for RecordingHost {
        fn on_resume(
            &mut self,
            _instance: &wgpu::Instance,
            _surface: wgpu::Surface<'static>,
            _size: byard_core::WindowSize,
            _waker: byard_core::relay::FrameWaker,
        ) -> Result<(), byard_core::ByardError> {
            Ok(())
        }

        fn on_resize(&mut self, _surface: SurfaceId, _size: byard_core::WindowSize) {}

        fn on_redraw(&mut self, _surface: SurfaceId) -> Result<(), byard_core::ByardError> {
            Ok(())
        }

        fn on_pointer_moved(
            &mut self,
            surface: SurfaceId,
            x: f32,
            y: f32,
            pointer: byard_core::PointerId,
        ) {
            self.state.borrow_mut().contacts.push(pointer);
            self.on_cursor_moved(surface, x, y);
        }

        fn on_cursor_moved(&mut self, surface: SurfaceId, x: f32, y: f32) {
            self.state.borrow_mut().moves.push((surface, x, y));
            if let Some((interp, tree, frame)) = &mut self.interp {
                self.time_ms += 10;
                interp.dispatch_events(&[byard_core::InputEvent {
                    surface,
                    kind: byard_core::EventKind::PointerMove,
                    pos: (x, y),
                    delta: (0.0, 0.0),
                    payload: None,
                    time_ms: self.time_ms,
                    mods: KeyModifiers::default(),
                    ..Default::default()
                }]);
                interp.tick();
                Self::render_frame(interp, tree, frame);
                self.state.borrow_mut().cursor = frame.pointer_cursor();
            }
        }

        fn on_pointer_input(
            &mut self,
            surface: SurfaceId,
            button: byard_core::PointerButton,
            state: PointerState,
            x: f32,
            y: f32,
            pointer: byard_core::PointerId,
        ) {
            self.state
                .borrow_mut()
                .inputs
                .push((surface, button, state, x, y, pointer));
            if let Some((interp, tree, frame)) = &mut self.interp {
                self.time_ms += 10;
                let kind = match state {
                    PointerState::Pressed => byard_core::EventKind::PointerDown,
                    PointerState::Released => byard_core::EventKind::PointerUp,
                };
                let mut event = byard_core::InputEvent {
                    surface,
                    kind,
                    pos: (x, y),
                    delta: (0.0, 0.0),
                    payload: None,
                    time_ms: self.time_ms,
                    mods: KeyModifiers::default(),
                    ..Default::default()
                };
                event.button = Some(button);
                event.pointer = pointer;
                event.clicks = 1;
                interp.dispatch_events(&[event]);
                interp.tick();
                Self::render_frame(interp, tree, frame);
                self.state.borrow_mut().cursor = frame.pointer_cursor();
            }
        }

        fn on_wheel(
            &mut self,
            surface: SurfaceId,
            dx: f32,
            dy: f32,
            x: f32,
            y: f32,
            _phase: byard_core::GesturePhase,
            precise: bool,
        ) {
            self.state
                .borrow_mut()
                .wheels
                .push((surface, dx, dy, x, y, precise));
        }

        fn on_scroll(&mut self, surface: SurfaceId, dx: f32, dy: f32, x: f32, y: f32) {
            self.state
                .borrow_mut()
                .scrolls
                .push((surface, dx, dy, x, y));
        }

        fn cursor(&self, _surface: SurfaceId) -> CursorIcon {
            self.state.borrow().cursor
        }
    }

    fn compile_overlay_app(
        src: &str,
    ) -> (
        byard_compiler::interp::eval::Interpreter,
        Vec<byard_compiler::interp::eval::RenderNode>,
        byard_core::frame::RenderFrame,
        byard_core::relay::PlatformChangeSender,
    ) {
        let _ = byard_core::render::platform::register::<OverlaySeatProbe>();
        let parsed = byard_compiler::parser::parse(src);
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        let mut interp = byard_compiler::interp::eval::Interpreter::new();
        let changes = byard_core::relay::PlatformChangeSender::new();
        let (input, _rx) = crossbeam_channel::unbounded();
        interp.set_platform_channels(changes.clone(), byard_core::relay::InputSender::new(input));
        interp.load_views(&parsed.views);
        let known: Vec<&str> = parsed.views.iter().map(|v| v.name.as_str()).collect();
        let tree = interp.lower_view(&parsed.views[0], &known);
        assert!(interp.errors().is_empty(), "{:?}", interp.errors());
        interp.tick();
        let mut frame = byard_core::frame::RenderFrame::new();
        interp.render(&tree, &mut frame, 400.0, 300.0);
        (interp, tree, frame, changes)
    }

    fn pointer_event(
        surface: WlSurface,
        position: (f64, f64),
        kind: PointerEventKind,
    ) -> PointerEvent {
        PointerEvent {
            surface,
            position,
            kind,
        }
    }

    struct TestSession {
        // Dropped before `test` so the test handle releases its reference
        // first, and `Shell`'s `views` drops before `Shell::conn`.
        shared: crate::PlatformViewsShared,
        test: crate::shell::TestShell,
    }

    impl TestSession {
        fn open(
            host: Box<dyn byard_core::PlatformHost>,
            shared: crate::PlatformViewsShared,
        ) -> Option<Self> {
            let mut views = byard_core::window::WindowViews::new();
            views.add(crate::PlatformViews::new(shared.clone()));
            let test = Shell::connect_for_test(host, views)?;
            Some(Self { shared, test })
        }
    }

    #[test]
    #[allow(
        clippy::cast_possible_truncation,
        clippy::too_many_lines,
        reason = "exercises real Wayland tap and overlay move end to end"
    )]
    fn tap_over_promoted_wayland_overlay_reaches_app_at_logical_position() {
        let _guard = crate::views::test_guard();
        let src = r#"
            View Main() {
                var count = 0
                var moved = false
                Column #[m: 20] {
                    OverlaySeatProbe #[width: 200, height: 200]
                }
                when !moved {
                    Overlay #[modal: false] {
                        Box #[at: (x: 40, y: 50), width: 120, height: 40, cursor: count == 0 ? pointer : wait, tap => {
                            count += 1
                            moved = true
                        }] {
                            Text("Menu")
                        }
                    }
                }
                when moved {
                    Overlay #[modal: false] {
                        Box #[at: (x: 110, y: 90), width: 120, height: 40, cursor: count == 1 ? crosshair : wait, tap => count += 1] {
                            Text("Moved")
                        }
                    }
                }
            }
        "#;
        let (interp, tree, frame, changes) = compile_overlay_app(src);
        let initial_changes = changes.drain();
        let initial_placements = frame.placements().to_vec();
        assert_eq!(frame.promoted().len(), 1);
        let first_rect = frame.promoted()[0].rect;
        let first_overlay_id = frame.promoted()[0].id;
        let initial_cursor = frame.pointer_cursor();

        let shared = crate::PlatformViewsShared::new();
        let state = std::rc::Rc::new(std::cell::RefCell::new(RecordedState {
            cursor: initial_cursor,
            ..RecordedState::default()
        }));
        let host = RecordingHost::with_interp(
            std::rc::Rc::clone(&state),
            interp,
            tree,
            byard_core::frame::RenderFrame::new(),
        );
        let Some(mut session) = TestSession::open(Box::new(host), shared) else {
            return;
        };

        session.shared.place_test_overlays(
            SurfaceId::MAIN,
            &initial_changes,
            &initial_placements,
            frame.promoted(),
        );
        drop(frame);
        let overlay_foreign = session
            .shared
            .wayland_overlay_surface(SurfaceId::MAIN, first_overlay_id)
            .expect("promoted overlay subsurface");
        let overlay_wl = session
            .test
            .shell
            .foreign_wl_surface(&overlay_foreign)
            .expect("overlay surface on shell connection");
        assert_eq!(
            overlay_wl.id(),
            overlay_foreign.id(),
            "shared wl_display object IDs match across connections"
        );

        let local_x = f64::from(40.0 + 30.0 - first_rect.x);
        let local_y = f64::from(50.0 + 20.0 - first_rect.y);
        let expected_x = first_rect.x.round() + local_x as f32;
        let expected_y = first_rect.y.round() + local_y as f32;

        session.test.shell.dispatch_pointer_events(
            None,
            &[
                pointer_event(
                    overlay_wl.clone(),
                    (local_x, local_y),
                    PointerEventKind::Enter { serial: 1 },
                ),
                pointer_event(
                    overlay_wl.clone(),
                    (local_x, local_y),
                    PointerEventKind::Press {
                        time: 10,
                        button: smithay_client_toolkit::seat::pointer::BTN_LEFT,
                        serial: 2,
                    },
                ),
            ],
        );
        assert_eq!(
            state.borrow().cursor,
            CursorIcon::Pointer,
            "press alone does not fire tap"
        );

        session.test.shell.dispatch_pointer_events(
            None,
            &[pointer_event(
                overlay_wl,
                (local_x, local_y),
                PointerEventKind::Release {
                    time: 18,
                    button: smithay_client_toolkit::seat::pointer::BTN_LEFT,
                    serial: 3,
                },
            )],
        );
        assert_eq!(
            state.borrow().inputs,
            vec![
                (
                    SurfaceId::MAIN,
                    byard_core::PointerButton::Left,
                    PointerState::Pressed,
                    expected_x,
                    expected_y,
                    byard_core::PointerId::MOUSE,
                ),
                (
                    SurfaceId::MAIN,
                    byard_core::PointerButton::Left,
                    PointerState::Released,
                    expected_x,
                    expected_y,
                    byard_core::PointerId::MOUSE,
                ),
            ]
        );
        assert_eq!(
            state.borrow().moves,
            vec![(SurfaceId::MAIN, expected_x, expected_y)]
        );

        // The first tap changed `moved = true`, opening the second overlay at
        // (110, 90). Move onto the main surface at (130, 105) to confirm the
        // first tap fired once (`count == 1`, giving `Crosshair`).
        let main_wl = session.test.shell.main_wl_surface().expect("main surface");
        session.test.shell.dispatch_pointer_events(
            None,
            &[pointer_event(
                main_wl.clone(),
                (130.0, 105.0),
                PointerEventKind::Enter { serial: 4 },
            )],
        );
        assert_eq!(
            state.borrow().cursor,
            CursorIcon::Crosshair,
            "the tap fired once and moved the overlay to (110, 90)"
        );

        // Place a moved promoted overlay at (110, 90) and click inside it.
        let moved_overlay = byard_core::render::PromotedOverlay {
            id: byard_core::render::OverlayId::new(999),
            rect: byard_core::frame::Rect::new(110.0, 90.0, 120.0, 40.0),
            modal: false,
            frame: Box::new(byard_core::frame::RenderFrame::new()),
        };
        session
            .shared
            .place_test_overlays(SurfaceId::MAIN, &[], &[], &[moved_overlay]);
        let moved_foreign = session
            .shared
            .wayland_overlay_surface(SurfaceId::MAIN, byard_core::render::OverlayId::new(999))
            .expect("second overlay subsurface");
        let moved_wl = session
            .test
            .shell
            .foreign_wl_surface(&moved_foreign)
            .expect("second overlay on shell connection");
        state.borrow_mut().inputs.clear();
        session.test.shell.dispatch_pointer_events(
            None,
            &[
                pointer_event(
                    main_wl,
                    (130.0, 105.0),
                    PointerEventKind::Leave { serial: 5 },
                ),
                pointer_event(
                    moved_wl.clone(),
                    (20.0, 15.0),
                    PointerEventKind::Enter { serial: 6 },
                ),
                pointer_event(
                    moved_wl.clone(),
                    (20.0, 15.0),
                    PointerEventKind::Press {
                        time: 30,
                        button: smithay_client_toolkit::seat::pointer::BTN_LEFT,
                        serial: 7,
                    },
                ),
                pointer_event(
                    moved_wl,
                    (20.0, 15.0),
                    PointerEventKind::Release {
                        time: 38,
                        button: smithay_client_toolkit::seat::pointer::BTN_LEFT,
                        serial: 8,
                    },
                ),
            ],
        );
        assert_eq!(
            state.borrow().inputs,
            vec![
                (
                    SurfaceId::MAIN,
                    byard_core::PointerButton::Left,
                    PointerState::Pressed,
                    130.0,
                    105.0,
                    byard_core::PointerId::MOUSE,
                ),
                (
                    SurfaceId::MAIN,
                    byard_core::PointerButton::Left,
                    PointerState::Released,
                    130.0,
                    105.0,
                    byard_core::PointerId::MOUSE,
                ),
            ]
        );
        assert_eq!(
            state.borrow().cursor,
            CursorIcon::Wait,
            "second tap fired once at the moved overlay coordinates"
        );
        session
            .test
            .queue
            .roundtrip(&mut session.test.shell)
            .expect("compositor roundtrip");
    }

    #[test]
    #[allow(
        clippy::cast_possible_truncation,
        clippy::too_many_lines,
        reason = "exercises real Wayland enter/motion/leave/close hover transitions"
    )]
    fn hover_over_promoted_wayland_overlay_is_consistent_and_clears_when_closed() {
        let _guard = crate::views::test_guard();
        let src = r"
            View Main() {
                Column #[m: 20] {
                    OverlaySeatProbe #[width: 200, height: 200]
                }
                Overlay #[modal: false] {
                    Box #[at: (x: 40, y: 50), width: 120, height: 40, bg: 0x222222, cursor: pointer] {
                        on hover { bg: 0x00FF00 }
                    }
                }
            }
        ";
        let (interp, tree, frame, changes) = compile_overlay_app(src);
        let initial_changes = changes.drain();
        let initial_placements = frame.placements().to_vec();
        assert_eq!(frame.promoted().len(), 1);
        let overlay_rect = frame.promoted()[0].rect;
        let overlay_id = frame.promoted()[0].id;
        let (ox, oy) = (overlay_rect.x.round(), overlay_rect.y.round());

        let shared = crate::PlatformViewsShared::new();
        let state = std::rc::Rc::new(std::cell::RefCell::new(RecordedState {
            cursor: frame.pointer_cursor(),
            ..RecordedState::default()
        }));
        let initial_promoted_copy = byard_core::render::PromotedOverlay {
            id: overlay_id,
            rect: overlay_rect,
            modal: false,
            frame: Box::new(byard_core::frame::RenderFrame::new()),
        };
        let host = RecordingHost::with_interp(std::rc::Rc::clone(&state), interp, tree, frame);
        let Some(mut session) = TestSession::open(Box::new(host), shared) else {
            return;
        };

        session.shared.place_test_overlays(
            SurfaceId::MAIN,
            &initial_changes,
            &initial_placements,
            std::slice::from_ref(&initial_promoted_copy),
        );
        let main_wl = session.test.shell.main_wl_surface().expect("main surface");
        let overlay_wl = session
            .test
            .shell
            .foreign_wl_surface(
                &session
                    .shared
                    .wayland_overlay_surface(SurfaceId::MAIN, overlay_id)
                    .expect("overlay surface"),
            )
            .expect("overlay on shell");
        let view_wl = session
            .test
            .shell
            .foreign_wl_surface(
                &session
                    .shared
                    .wayland_host_surface(SurfaceId::MAIN)
                    .expect("platform view surface"),
            )
            .expect("platform view on shell");

        let local_x = f64::from(40.0 + 15.0 - ox);
        let local_y = f64::from(50.0 + 15.0 - oy);
        let wx = ox + local_x as f32;
        let wy = oy + local_y as f32;

        // Moving from main surface to overlay in one frame must not emit OFF_SURFACE.
        session.test.shell.dispatch_pointer_events(
            None,
            &[pointer_event(
                main_wl.clone(),
                (5.0, 5.0),
                PointerEventKind::Enter { serial: 1 },
            )],
        );
        state.borrow_mut().moves.clear();
        session.test.shell.dispatch_pointer_events(
            None,
            &[
                pointer_event(
                    main_wl.clone(),
                    (5.0, 5.0),
                    PointerEventKind::Leave { serial: 2 },
                ),
                pointer_event(
                    overlay_wl.clone(),
                    (local_x, local_y),
                    PointerEventKind::Enter { serial: 3 },
                ),
                pointer_event(
                    overlay_wl.clone(),
                    (local_x + 10.0, local_y + 5.0),
                    PointerEventKind::Motion { time: 20 },
                ),
            ],
        );
        assert_eq!(
            state.borrow().moves,
            vec![
                (SurfaceId::MAIN, wx, wy),
                (SurfaceId::MAIN, wx + 10.0, wy + 5.0),
            ]
        );
        assert_eq!(state.borrow().cursor, CursorIcon::Pointer);

        // Moving back from overlay to main in one frame must not emit OFF_SURFACE.
        state.borrow_mut().moves.clear();
        session.test.shell.dispatch_pointer_events(
            None,
            &[
                pointer_event(
                    overlay_wl.clone(),
                    (local_x + 10.0, local_y + 5.0),
                    PointerEventKind::Leave { serial: 4 },
                ),
                pointer_event(
                    main_wl.clone(),
                    (8.0, 9.0),
                    PointerEventKind::Enter { serial: 5 },
                ),
            ],
        );
        assert_eq!(state.borrow().moves, vec![(SurfaceId::MAIN, 8.0, 9.0)]);
        assert_eq!(state.borrow().cursor, CursorIcon::Default);

        // Moving from overlay onto the platform view subsurface emits OFF_SURFACE once.
        session.test.shell.dispatch_pointer_events(
            None,
            &[
                pointer_event(
                    main_wl.clone(),
                    (8.0, 9.0),
                    PointerEventKind::Leave { serial: 6 },
                ),
                pointer_event(
                    overlay_wl.clone(),
                    (local_x, local_y),
                    PointerEventKind::Enter { serial: 7 },
                ),
            ],
        );
        state.borrow_mut().moves.clear();
        session.test.shell.dispatch_pointer_events(
            None,
            &[
                pointer_event(
                    overlay_wl.clone(),
                    (local_x, local_y),
                    PointerEventKind::Leave { serial: 8 },
                ),
                pointer_event(
                    view_wl.clone(),
                    (5.0, 5.0),
                    PointerEventKind::Enter { serial: 9 },
                ),
            ],
        );
        assert_eq!(
            state.borrow().moves,
            vec![(SurfaceId::MAIN, OFF_SURFACE, OFF_SURFACE)]
        );
        assert_eq!(state.borrow().cursor, CursorIcon::Default);

        // Closing the overlay while hovered reconciles pointer focus without waiting
        // for compositor events, and a stale Leave afterwards does not duplicate OFF_SURFACE.
        session.test.shell.dispatch_pointer_events(
            None,
            &[pointer_event(
                overlay_wl.clone(),
                (local_x, local_y),
                PointerEventKind::Enter { serial: 10 },
            )],
        );
        assert_eq!(state.borrow().cursor, CursorIcon::Pointer);
        state.borrow_mut().moves.clear();
        session
            .shared
            .place_test_overlays(SurfaceId::MAIN, &[], &initial_placements, &[]);
        session.test.shell.reconcile_overlay_pointer_focus();
        assert_eq!(
            state.borrow().moves,
            vec![(SurfaceId::MAIN, OFF_SURFACE, OFF_SURFACE)]
        );
        assert_eq!(state.borrow().cursor, CursorIcon::Default);

        // Re-enter main, then deliver a stale Leave for the closed overlay: main
        // stays focused and no OFF_SURFACE is emitted.
        state.borrow_mut().moves.clear();
        session.test.shell.dispatch_pointer_events(
            None,
            &[
                pointer_event(
                    main_wl,
                    (12.0, 12.0),
                    PointerEventKind::Enter { serial: 11 },
                ),
                pointer_event(
                    overlay_wl,
                    (local_x, local_y),
                    PointerEventKind::Leave { serial: 12 },
                ),
            ],
        );
        assert_eq!(state.borrow().moves, vec![(SurfaceId::MAIN, 12.0, 12.0)]);

        // Closing an overlay and entering the platform view before reconciliation
        // still clears hover cleanly.
        session.shared.place_test_overlays(
            SurfaceId::MAIN,
            &[],
            &initial_placements,
            &[initial_promoted_copy],
        );
        let reopened_overlay_wl = session
            .test
            .shell
            .foreign_wl_surface(
                &session
                    .shared
                    .wayland_overlay_surface(SurfaceId::MAIN, overlay_id)
                    .expect("recreated overlay surface"),
            )
            .expect("recreated overlay on shell");
        session.test.shell.dispatch_pointer_events(
            None,
            &[pointer_event(
                reopened_overlay_wl,
                (local_x, local_y),
                PointerEventKind::Enter { serial: 13 },
            )],
        );
        assert_eq!(state.borrow().cursor, CursorIcon::Pointer);
        state.borrow_mut().moves.clear();
        session
            .shared
            .place_test_overlays(SurfaceId::MAIN, &[], &initial_placements, &[]);
        session.test.shell.dispatch_pointer_events(
            None,
            &[pointer_event(
                view_wl,
                (10.0, 10.0),
                PointerEventKind::Enter { serial: 14 },
            )],
        );
        assert_eq!(
            state.borrow().moves,
            vec![(SurfaceId::MAIN, OFF_SURFACE, OFF_SURFACE)]
        );
        assert_eq!(state.borrow().cursor, CursorIcon::Default);
        session
            .test
            .queue
            .roundtrip(&mut session.test.shell)
            .expect("compositor roundtrip");
    }

    #[test]
    fn touch_and_wheel_over_promoted_wayland_overlay_translate_coordinates() {
        let _guard = crate::views::test_guard();
        let shared = crate::PlatformViewsShared::new();
        let state = std::rc::Rc::new(std::cell::RefCell::new(RecordedState {
            cursor: CursorIcon::Default,
            ..RecordedState::default()
        }));
        let host = RecordingHost::recording_only(std::rc::Rc::clone(&state));
        let Some(mut session) = TestSession::open(Box::new(host), shared) else {
            return;
        };

        let overlay_id = byard_core::render::OverlayId::new(77);
        let promoted = byard_core::render::PromotedOverlay {
            id: overlay_id,
            rect: byard_core::frame::Rect::new(40.0, 60.0, 150.0, 80.0),
            modal: false,
            frame: Box::new(byard_core::frame::RenderFrame::new()),
        };
        session
            .shared
            .place_test_overlays(SurfaceId::MAIN, &[], &[], &[promoted]);
        let overlay_wl = session
            .test
            .shell
            .foreign_wl_surface(
                &session
                    .shared
                    .wayland_overlay_surface(SurfaceId::MAIN, overlay_id)
                    .expect("overlay surface"),
            )
            .expect("overlay on shell");

        let scroll_axis = |absolute| smithay_client_toolkit::seat::pointer::AxisScroll {
            absolute,
            discrete: 0,
            stop: false,
        };
        session.test.shell.dispatch_pointer_events(
            None,
            &[pointer_event(
                overlay_wl.clone(),
                (12.0, 18.0),
                PointerEventKind::Axis {
                    time: 10,
                    horizontal: scroll_axis(0.0),
                    vertical: scroll_axis(15.0),
                    source: None,
                },
            )],
        );
        assert_eq!(
            state.borrow().scrolls,
            vec![(SurfaceId::MAIN, 0.0, -15.0, 52.0, 78.0)]
        );
        assert_eq!(
            state.borrow().wheels,
            vec![(SurfaceId::MAIN, 0.0, -15.0, 52.0, 78.0, true)]
        );

        state.borrow_mut().moves.clear();
        session
            .test
            .shell
            .touch_down_at(None, 1, &overlay_wl, 0, (12.0, 18.0));
        session.test.shell.touch_motion(0, (20.0, 24.0));
        session.test.shell.touch_up(Some(0));
        assert_eq!(state.borrow().contacts, [byard_core::PointerId(1); 2]);
        assert_eq!(
            state.borrow().moves,
            vec![
                (SurfaceId::MAIN, 52.0, 78.0),
                (SurfaceId::MAIN, 60.0, 84.0),
                (SurfaceId::MAIN, OFF_SURFACE, OFF_SURFACE),
            ]
        );
        assert_eq!(
            state.borrow().inputs,
            vec![
                (
                    SurfaceId::MAIN,
                    byard_core::PointerButton::Left,
                    PointerState::Pressed,
                    52.0,
                    78.0,
                    byard_core::PointerId(1),
                ),
                (
                    SurfaceId::MAIN,
                    byard_core::PointerButton::Left,
                    PointerState::Released,
                    60.0,
                    84.0,
                    byard_core::PointerId(1),
                ),
            ]
        );
        session
            .test
            .queue
            .roundtrip(&mut session.test.shell)
            .expect("compositor roundtrip");
    }
}
