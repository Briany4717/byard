//! The pointer, the keyboard and touch of the seats, as the engine takes them
//! (RFC-0068 §6).
//!
//! Positional events arrive from smithay-client-toolkit already in the
//! surface's logical coordinates, so they go to the host as they are, with
//! the surface they happened on. The keyboard is handled here: libxkbcommon
//! through [`xkb`](super::xkb), focus from `wl_keyboard.enter`, and key repeat
//! as a calloop timer, since a compositor leaves repeating to the client.

use std::time::Duration;

use byard_core::{CursorIcon, ImeEvent, KeyModifiers, PointerState, SurfaceId};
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
use smithay_client_toolkit::reexports::protocols::wp::text_input::zv3::client::zwp_text_input_v3::{
    self, ZwpTextInputV3,
};
use smithay_client_toolkit::seat::Capability;
use smithay_client_toolkit::seat::pointer::{
    PointerEvent, PointerEventKind, ThemeSpec, ThemedPointer,
};

use super::{Shell, ime, keys, xkb};

/// Where a pointer that left a surface is told it is, so nothing is under it:
/// the engine has no "left" event of its own, and an element that was hovered
/// has to stop being.
const OFF_SURFACE: f32 = -1.0e6;

/// One seat and the devices taken from it.
struct Seat {
    proxy: WlSeat,
    pointer: Option<ThemedPointer>,
    keyboard: Option<Keyboard>,
    touch: Option<WlTouch>,
    text_input: Option<ime::TextInput>,
}

struct Keyboard {
    proxy: WlKeyboard,
    keymap: Option<xkb::Keymap>,
    repeat: keys::Repeat,
    /// The key being held that repeats, and the timer that repeats it.
    held: Option<(u32, RegistrationToken)>,
}

/// Every seat's devices and what the program last heard from them.
#[derive(Default)]
pub(crate) struct Devices {
    seats: Vec<Seat>,
    /// The surface the pointer is over.
    pointer_focus: Option<SurfaceId>,
    /// The cursor last applied on the focused surface, so moving within one
    /// element makes no Wayland request (RFC-0073 §4).
    applied_cursor: Option<CursorIcon>,
    /// The surface that has the keyboard.
    keyboard_focus: Option<SurfaceId>,
    modifiers: KeyModifiers,
    /// The finger that is acting as the pointer, and the surface it is on.
    touch: Option<(i32, SurfaceId, (f32, f32))>,
    /// The seat and the serial of the last press of a button, a key or a
    /// finger: what `xdg_popup.grab` names as the input that opened a popup.
    last_press: Option<(WlSeat, u32)>,
}

impl Devices {
    /// A surface went away: nothing points at it or types into it any more.
    pub(crate) fn surface_gone(&mut self, id: SurfaceId) {
        if self.pointer_focus == Some(id) {
            self.pointer_focus = None;
            self.applied_cursor = None;
        }
        if self.keyboard_focus == Some(id) {
            self.keyboard_focus = None;
        }
        if self.touch.is_some_and(|(_, s, _)| s == id) {
            self.touch = None;
        }
        for s in &mut self.seats {
            if let Some(ti) = s.text_input.as_mut() {
                ti.surface_gone(id);
            }
        }
    }

    fn seat_mut(&mut self, seat: &WlSeat) -> &mut Seat {
        if let Some(i) = self.seats.iter().position(|s| &s.proxy == seat) {
            return &mut self.seats[i];
        }
        self.seats.push(Seat {
            proxy: seat.clone(),
            pointer: None,
            keyboard: None,
            touch: None,
            text_input: None,
        });
        self.seats.last_mut().expect("just pushed")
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
        }
    }

    fn keyboard_mut(&mut self, proxy: &WlKeyboard) -> Option<&mut Keyboard> {
        self.seats
            .iter_mut()
            .filter_map(|s| s.keyboard.as_mut())
            .find(|k| &k.proxy == proxy)
    }

    fn text_input_mut(&mut self, proxy: &ZwpTextInputV3) -> Option<&mut ime::TextInput> {
        self.seats
            .iter_mut()
            .filter_map(|s| s.text_input.as_mut())
            .find(|ti| &ti.proxy == proxy)
    }
}

impl Shell {
    // ── capabilities ────────────────────────────────────────────────────

    /// A seat appeared: attach a `zwp_text_input_v3` when the compositor
    /// offers the manager.
    pub(crate) fn add_seat(&mut self, seat: &WlSeat) {
        let ti = self
            .text_input_manager
            .as_ref()
            .map(|mgr| ime::TextInput::new(mgr.get_text_input(seat, &self.qh, ())));
        let s = self.seat.seat_mut(seat);
        if s.text_input.is_none() {
            s.text_input = ti;
        }
    }

    /// A seat went away: tear down its devices and any active text input.
    pub(crate) fn remove_seat(&mut self, seat: &WlSeat) {
        let Some(pos) = self.seat.seats.iter().position(|s| &s.proxy == seat) else {
            return;
        };
        let mut s = self.seat.seats.remove(pos);
        if let Some(k) = s.keyboard.take() {
            if let Some((_, token)) = k.held {
                self.loop_handle.remove(token);
            }
        }
        if let Some(mut ti) = s.text_input.take() {
            if let Some(id) = ti.leave(None) {
                self.host.on_ime(id, ImeEvent::Disabled);
            }
            ti.proxy.destroy();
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
                self.seat.seat_mut(seat).pointer = Some(pointer);
            }
            Capability::Keyboard => {
                let proxy = seat.get_keyboard(&self.qh, ());
                self.seat.seat_mut(seat).keyboard = Some(Keyboard {
                    proxy,
                    keymap: None,
                    repeat: keys::Repeat::default(),
                    held: None,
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
                    if p.pointer().version() >= 3 {
                        p.pointer().release();
                    }
                }
                self.seat.pointer_focus = None;
                self.seat.applied_cursor = None;
            }
            Capability::Keyboard => {
                let held = s.keyboard.take().and_then(|k| {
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

    /// A frame of pointer events.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "surface coordinates are far inside f32's range"
    )]
    pub(crate) fn pointer_events(&mut self, pointer: &WlPointer, events: &[PointerEvent]) {
        for event in events {
            let Some(id) = self.find(&event.surface) else {
                continue;
            };
            let (x, y) = (event.position.0 as f32, event.position.1 as f32);
            match event.kind {
                PointerEventKind::Enter { .. } => {
                    self.seat.pointer_focus = Some(id);
                    self.seat.applied_cursor = None;
                    self.apply_cursor_icon(self.host.cursor(id));
                    self.host.on_cursor_moved(id, x, y);
                }
                PointerEventKind::Leave { .. } => {
                    if self.seat.pointer_focus == Some(id) {
                        self.seat.pointer_focus = None;
                        self.seat.applied_cursor = None;
                    }
                    self.host.on_cursor_moved(id, OFF_SURFACE, OFF_SURFACE);
                }
                PointerEventKind::Motion { .. } => self.host.on_cursor_moved(id, x, y),
                PointerEventKind::Press { button, serial, .. } => {
                    self.seat.pressed(serial, |s| {
                        s.pointer.as_ref().is_some_and(|p| p.pointer() == pointer)
                    });
                    self.host.on_pointer_input(
                        id,
                        keys::pointer_button(button),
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
                } => {
                    let axis = |a: smithay_client_toolkit::seat::pointer::AxisScroll| keys::Axis {
                        absolute: a.absolute,
                        discrete: a.discrete,
                    };
                    match keys::scroll(axis(horizontal), axis(vertical)) {
                        Some(keys::Scroll::Wheel(dx, dy)) => self.host.on_wheel(
                            id,
                            dx,
                            dy,
                            x,
                            y,
                            byard_core::ScrollPhase::Changed,
                            false,
                        ),
                        Some(keys::Scroll::Pixels(dx, dy)) => self.host.on_scroll(
                            id,
                            dx,
                            dy,
                            x,
                            y,
                            byard_core::ScrollPhase::Changed,
                            true,
                        ),
                        None => {}
                    }
                }
            }
        }
    }

    /// Syncs the pointer cursor on the currently focused surface, issuing a
    /// Wayland request only when the resolved cursor changed (RFC-0073 §4).
    pub(crate) fn sync_cursor(&mut self) {
        let Some(id) = self.seat.pointer_focus else {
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
        self.seat
            .pressed(serial, |s| s.touch.as_ref() == Some(touch));
        if self.seat.touch.is_some() {
            return;
        }
        let Some(id) = self.find(surface) else {
            return;
        };
        let at = (position.0 as f32, position.1 as f32);
        self.seat.touch = Some((finger, id, at));
        self.host.on_cursor_moved(id, at.0, at.1);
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
        let Some((f, id, _)) = self.seat.touch else {
            return;
        };
        if f != finger {
            return;
        }
        let at = (position.0 as f32, position.1 as f32);
        self.seat.touch = Some((f, id, at));
        self.host.on_cursor_moved(id, at.0, at.1);
    }

    /// The acting finger came up, or the compositor took the touch away.
    pub(crate) fn touch_up(&mut self, finger: Option<i32>) {
        let Some((f, id, at)) = self.seat.touch else {
            return;
        };
        if finger.is_some_and(|v| v != f) {
            return;
        }
        self.seat.touch = None;
        self.host.on_pointer_input(
            id,
            byard_core::PointerButton::Left,
            PointerState::Released,
            at.0,
            at.1,
            byard_core::PointerId(u64::try_from(f).unwrap_or_default() + 1),
        );
        self.host.on_cursor_moved(id, OFF_SURFACE, OFF_SURFACE);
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
        let name = keys::key_name(info.keysym, &info.character);
        let mods = self.seat.modifiers;
        if !name.is_empty() && self.host.on_chord(surface, &name, pressed, mods) {
            return;
        }
        if !name.is_empty() {
            self.host.on_key(
                surface,
                &name,
                pressed,
                byard_core::PhysicalKey::Code(code),
                repeat,
            );
        }
        if pressed {
            if let Some(text) = keys::typed_text(&info.text) {
                self.host.on_text(surface, text);
            }
        }
    }

    // ── text input (IME) ────────────────────────────────────────────────

    /// Handles one `zwp_text_input_v3` event from the compositor.
    pub(crate) fn text_input_event(
        &mut self,
        proxy: &ZwpTextInputV3,
        event: zwp_text_input_v3::Event,
    ) {
        match event {
            zwp_text_input_v3::Event::Enter { surface } => {
                let id = self.find(&surface);
                let Some(ti) = self.seat.text_input_mut(proxy) else {
                    return;
                };
                if let Some(id) = ti.enter(id) {
                    self.host.on_ime(id, ImeEvent::Enabled);
                    self.sync_ime(&[id]);
                }
            }
            zwp_text_input_v3::Event::Leave { surface } => {
                let id = self.find(&surface);
                let Some(ti) = self.seat.text_input_mut(proxy) else {
                    return;
                };
                if let Some(left) = ti.leave(id) {
                    self.host.on_ime(left, ImeEvent::Disabled);
                }
            }
            zwp_text_input_v3::Event::PreeditString {
                text,
                cursor_begin,
                cursor_end,
            } => {
                if let Some(ti) = self.seat.text_input_mut(proxy) {
                    ti.preedit(text.as_deref(), cursor_begin, cursor_end);
                }
            }
            zwp_text_input_v3::Event::CommitString { text } => {
                if let Some(ti) = self.seat.text_input_mut(proxy) {
                    ti.commit(text);
                }
            }
            zwp_text_input_v3::Event::Done { .. } => {
                let Some(ti) = self.seat.text_input_mut(proxy) else {
                    return;
                };
                let Some(id) = ti.focus else {
                    let _ = ti.done();
                    return;
                };
                let events = ti.done();
                for ev in events {
                    self.host.on_ime(id, ev);
                }
            }
            _ => {}
        }
    }

    /// Updates `zwp_text_input_v3` enablement and cursor rectangles for the
    /// surfaces that just presented or entered.
    pub(crate) fn sync_ime(&mut self, ids: &[SurfaceId]) {
        let mut changed = false;
        for i in 0..self.seat.seats.len() {
            let Some(id) = self.seat.seats[i]
                .text_input
                .as_ref()
                .and_then(|ti| ti.focus)
            else {
                continue;
            };
            if !ids.contains(&id) {
                continue;
            }
            let want = self.host.text_input(id).map(|t| t.caret);
            if let Some(ti) = self.seat.seats[i].text_input.as_mut() {
                ti.sync(want);
                changed = true;
            }
        }
        if changed {
            let _ = self.conn.flush();
        }
    }
}
