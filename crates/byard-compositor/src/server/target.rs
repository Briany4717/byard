//! Who can have the keyboard and the pointer: a surface, or a window of an X11
//! program, which is told in its own words too.

use std::borrow::Cow;

use smithay::backend::input::KeyState;
use smithay::desktop::PopupKind;
use smithay::input::Seat;
use smithay::input::keyboard::{KeyboardTarget, KeysymHandle, ModifiersState};
use smithay::input::pointer::{
    AxisFrame, ButtonEvent, GestureHoldBeginEvent, GestureHoldEndEvent, GesturePinchBeginEvent,
    GesturePinchEndEvent, GesturePinchUpdateEvent, GestureSwipeBeginEvent, GestureSwipeEndEvent,
    GestureSwipeUpdateEvent, MotionEvent, PointerTarget, RelativeMotionEvent,
};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{IsAlive, Serial};
use smithay::wayland::seat::WaylandFocus;
use smithay::xwayland::X11Surface;

use super::State;

/// What has the keyboard, or is under the pointer.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Target {
    Surface(WlSurface),
    X11(X11Surface),
}

impl IsAlive for Target {
    fn alive(&self) -> bool {
        match self {
            Self::Surface(surface) => surface.alive(),
            Self::X11(window) => window.alive(),
        }
    }
}

impl WaylandFocus for Target {
    fn wl_surface(&self) -> Option<Cow<'_, WlSurface>> {
        match self {
            Self::Surface(surface) => Some(Cow::Borrowed(surface)),
            Self::X11(window) => window.wl_surface().map(Cow::Owned),
        }
    }
}

impl From<PopupKind> for Target {
    fn from(menu: PopupKind) -> Self {
        Self::Surface(WlSurface::clone(menu.wl_surface()))
    }
}

impl KeyboardTarget<State> for Target {
    fn enter(
        &self,
        seat: &Seat<State>,
        state: &mut State,
        keys: Vec<KeysymHandle<'_>>,
        serial: Serial,
    ) {
        match self {
            Self::Surface(surface) => KeyboardTarget::enter(surface, seat, state, keys, serial),
            Self::X11(window) => KeyboardTarget::enter(window, seat, state, keys, serial),
        }
    }

    fn leave(&self, seat: &Seat<State>, state: &mut State, serial: Serial) {
        match self {
            Self::Surface(surface) => KeyboardTarget::leave(surface, seat, state, serial),
            Self::X11(window) => KeyboardTarget::leave(window, seat, state, serial),
        }
    }

    fn key(
        &self,
        seat: &Seat<State>,
        state: &mut State,
        key: KeysymHandle<'_>,
        pressed: KeyState,
        serial: Serial,
        time: u32,
    ) {
        match self {
            Self::Surface(surface) => {
                KeyboardTarget::key(surface, seat, state, key, pressed, serial, time);
            }
            Self::X11(window) => {
                KeyboardTarget::key(window, seat, state, key, pressed, serial, time);
            }
        }
    }

    fn modifiers(
        &self,
        seat: &Seat<State>,
        state: &mut State,
        modifiers: ModifiersState,
        serial: Serial,
    ) {
        match self {
            Self::Surface(surface) => {
                KeyboardTarget::modifiers(surface, seat, state, modifiers, serial);
            }
            Self::X11(window) => KeyboardTarget::modifiers(window, seat, state, modifiers, serial),
        }
    }
}

/// What the pointer does is told to the surface, which X11 programs have as well.
macro_rules! tells_the_surface {
    ($($what:ident: $event:ty),* $(,)?) => {
        $(fn $what(&self, seat: &Seat<State>, state: &mut State, event: $event) {
            if let Some(surface) = self.wl_surface() {
                PointerTarget::$what(surface.as_ref(), seat, state, event);
            }
        })*
    };
}

impl PointerTarget<State> for Target {
    tells_the_surface! {
        enter: &MotionEvent,
        motion: &MotionEvent,
        relative_motion: &RelativeMotionEvent,
        button: &ButtonEvent,
        axis: AxisFrame,
        gesture_swipe_begin: &GestureSwipeBeginEvent,
        gesture_swipe_update: &GestureSwipeUpdateEvent,
        gesture_swipe_end: &GestureSwipeEndEvent,
        gesture_pinch_begin: &GesturePinchBeginEvent,
        gesture_pinch_update: &GesturePinchUpdateEvent,
        gesture_pinch_end: &GesturePinchEndEvent,
        gesture_hold_begin: &GestureHoldBeginEvent,
        gesture_hold_end: &GestureHoldEndEvent,
    }

    fn frame(&self, seat: &Seat<State>, state: &mut State) {
        if let Some(surface) = self.wl_surface() {
            PointerTarget::frame(surface.as_ref(), seat, state);
        }
    }

    fn leave(&self, seat: &Seat<State>, state: &mut State, serial: Serial, time: u32) {
        if let Some(surface) = self.wl_surface() {
            PointerTarget::leave(surface.as_ref(), seat, state, serial, time);
        }
    }
}
