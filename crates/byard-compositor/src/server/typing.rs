//! What writes for a person: a program that turns keys into another script, and one
//! that types as if it was a keyboard.

use smithay::desktop::{PopupKind, PopupManager};
use smithay::input::Seat;
use smithay::reexports::wayland_server::Resource as _;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Rectangle};
use smithay::wayland::input_method::{InputMethodHandler, PopupSurface};
use smithay::wayland::keyboard_shortcuts_inhibit::{
    KeyboardShortcutsInhibitHandler, KeyboardShortcutsInhibitState, KeyboardShortcutsInhibitor,
    KeyboardShortcutsInhibitorSeat as _,
};
use smithay::wayland::xwayland_keyboard_grab::XWaylandKeyboardGrabHandler;

use super::State;
use super::target::Target;

impl InputMethodHandler for State {
    fn new_popup(&mut self, surface: PopupSurface) {
        if let Err(why) = self.popups.track_popup(PopupKind::from(surface)) {
            eprintln!("byard: what an input method offers was not opened: {why}");
        }
    }

    fn dismiss_popup(&mut self, surface: PopupSurface) {
        let id = self.number(surface.wl_surface());
        let parent = surface
            .get_parent()
            .map(|parent| WlSurface::clone(&parent.surface));
        if let Some(parent) = parent
            && PopupManager::dismiss_popup(&parent, &PopupKind::from(surface)).is_err()
        {
            // The window it was of closed, and took it along.
        }
        self.forget_tree(id);
    }

    fn popup_repositioned(&mut self, surface: PopupSurface) {
        self.keep_off_the_text(&surface);
        self.changed = true;
    }

    fn parent_geometry(&self, parent: &WlSurface) -> Rectangle<i32, Logical> {
        let of = self.roots.iter().find(|(_, root)| *root == parent);
        of.and_then(|(id, _)| self.toplevels.get(id))
            .map(|toplevel| toplevel.window.geometry())
            .unwrap_or_default()
    }
}

impl KeyboardShortcutsInhibitHandler for State {
    fn keyboard_shortcuts_inhibit_state(&mut self) -> &mut KeyboardShortcutsInhibitState {
        &mut self.also.shortcuts
    }

    fn new_inhibitor(&mut self, inhibitor: KeyboardShortcutsInhibitor) {
        // A window that shows another computer, where the chords are for that one.
        inhibitor.activate();
        self.mind_chords();
    }

    fn inhibitor_destroyed(&mut self, _: KeyboardShortcutsInhibitor) {
        self.mind_chords();
    }
}

impl State {
    /// Leaves the chords of the app to the program that has the keyboard, when it
    /// asked for them.
    pub(super) fn mind_chords(&self) {
        self.scene
            .give_chords(self.seat.keyboard_shortcuts_inhibited());
    }
}

impl XWaylandKeyboardGrabHandler for State {
    fn grab(
        &mut self,
        surface: WlSurface,
        seat: Seat<Self>,
        grab: smithay::wayland::xwayland_keyboard_grab::XWaylandKeyboardGrab<Self>,
    ) {
        let has = seat.get_keyboard().filter(|_| {
            self.x11
                .window_of(&surface)
                .is_some_and(|w| self.is_active(w))
        });
        if let Some(keyboard) = has {
            let serial = smithay::utils::SERIAL_COUNTER.next_serial();
            keyboard.set_grab(self, grab, serial);
        }
    }

    fn keyboard_focus_for_xsurface(&self, surface: &WlSurface) -> Option<Target> {
        debug_assert!(surface.is_alive());
        self.x11.window_of(surface).cloned().map(Target::X11)
    }
}

smithay::delegate_text_input_manager!(State);
smithay::delegate_input_method_manager!(State);
smithay::delegate_virtual_keyboard_manager!(State);
smithay::delegate_keyboard_shortcuts_inhibit!(State);
smithay::delegate_xwayland_keyboard_grab!(State);
