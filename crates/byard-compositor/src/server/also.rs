//! The smaller things programs ask for, each a few lines: whether somebody is there,
//! the list of the windows, when a picture was seen, and whose dialog one is.

use smithay::desktop::utils::{OutputPresentationFeedback, take_presentation_feedback_surface_tree};
use smithay::input::Seat;
use smithay::output::Output;
use smithay::reexports::wayland_protocols::wp::presentation_time::server::wp_presentation_feedback::Kind;
use smithay::reexports::wayland_server::DisplayHandle;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::calloop::LoopHandle;
use smithay::utils::IsAlive;
use smithay::wayland::content_type::ContentTypeState;
use smithay::wayland::foreign_toplevel_list::{
    ForeignToplevelHandle, ForeignToplevelListHandler, ForeignToplevelListState,
};
use smithay::wayland::idle_inhibit::{IdleInhibitHandler, IdleInhibitManagerState};
use smithay::wayland::idle_notify::{IdleNotifierHandler, IdleNotifierState};
use smithay::wayland::input_method::InputMethodManagerState;
use smithay::wayland::keyboard_shortcuts_inhibit::KeyboardShortcutsInhibitState;
use smithay::wayland::pointer_constraints::PointerConstraintsState;
use smithay::wayland::pointer_gestures::PointerGesturesState;
use smithay::wayland::presentation::{PresentationState, Refresh};
use smithay::wayland::relative_pointer::RelativePointerManagerState;
use smithay::wayland::session_lock::SessionLockManagerState;
use smithay::wayland::text_input::TextInputManagerState;
use smithay::wayland::virtual_keyboard::VirtualKeyboardManagerState;
use smithay::wayland::xdg_foreign::{XdgForeignHandler, XdgForeignState};
use smithay::wayland::xwayland_keyboard_grab::XWaylandKeyboardGrabState;

use super::State;
use crate::arrange::WindowId;
use crate::scene::SurfaceId;

/// What is kept of the protocols that are only asked now and then.
pub(super) struct Also {
    pub(super) shortcuts: KeyboardShortcutsInhibitState,
    pub(super) lock: SessionLockManagerState,
    idle: IdleNotifierState<State>,
    /// The surfaces that ask for the screen to stay on.
    awake: Vec<WlSurface>,
    list: ForeignToplevelListState,
    foreign: XdgForeignState,
    /// How many pictures the screen was given.
    pictures: u64,
}

impl Also {
    /// Offers all of them.
    pub(super) fn new(display: &DisplayHandle, handle: &LoopHandle<'static, State>) -> Self {
        // These answer by themselves and have nothing to be kept.
        PointerConstraintsState::new::<State>(display);
        RelativePointerManagerState::new::<State>(display);
        PointerGesturesState::new::<State>(display);
        TextInputManagerState::new::<State>(display);
        InputMethodManagerState::new::<State, _>(display, |_| true);
        VirtualKeyboardManagerState::new::<State, _>(display, |_| true);
        IdleInhibitManagerState::new::<State>(display);
        PresentationState::new::<State>(display, super::clock_id());
        ContentTypeState::new::<State>(display);
        XWaylandKeyboardGrabState::new::<State>(display);
        Self {
            shortcuts: KeyboardShortcutsInhibitState::new::<State>(display),
            lock: SessionLockManagerState::new::<State, _>(display, |_| true),
            idle: IdleNotifierState::new(display, LoopHandle::clone(handle)),
            awake: Vec::new(),
            list: ForeignToplevelListState::new::<State>(display),
            foreign: XdgForeignState::new::<State>(display),
            pictures: 0,
        }
    }
}

impl State {
    /// A person did something, so somebody is there.
    pub(super) fn stirred(&mut self) {
        let seat = Seat::clone(&self.seat);
        self.also.idle.notify_activity(&seat);
    }

    /// Works out whether some window that is seen asks for the screen to stay on.
    pub(super) fn mind_idle(&mut self) {
        self.also.awake.retain(IsAlive::alive);
        let seen: Vec<WindowId> = self.arrangement.seen().iter().map(|(id, _)| *id).collect();
        let on = self.also.awake.iter().any(|surface| {
            let root = self.root_of(surface);
            self.roots.iter().any(|(id, of)| {
                *of == root && (seen.contains(id) || !self.toplevels.contains_key(id))
            })
        });
        self.also.idle.set_is_inhibited(on && !self.is_locked());
    }

    /// Tells the programs that list windows what there is of one.
    pub(super) fn list_window(&mut self, id: WindowId) {
        let Some(said) = self.said(id) else { return };
        let Some(toplevel) = self.toplevels.get_mut(&id).filter(|t| t.mapped) else {
            return;
        };
        if let Some(listed) = &toplevel.listed {
            if listed.title() != said.title || listed.app_id() != said.app {
                listed.send_title(&said.title);
                listed.send_app_id(&said.app);
                listed.send_done();
            }
        } else {
            let listed = self.also.list.new_toplevel::<Self>(said.title, said.app);
            toplevel.listed = Some(Listed(listed));
        }
    }

    /// Tells a program when what it gave was seen, if it asked.
    pub(super) fn tell_seen(&mut self, id: SurfaceId) {
        let Some(output) = self.screen_of_tree(id).cloned() else {
            return;
        };
        let Some(surface) = self.roots.get(&id) else {
            return;
        };
        let mut asked = OutputPresentationFeedback::new(&output);
        take_presentation_feedback_surface_tree(
            surface,
            &mut asked,
            |_, _| Some(Output::clone(&output)),
            |_, _| Kind::empty(),
        );
        self.also.pictures += 1;
        asked.presented(
            self.clock.now(),
            Refresh::fixed(self.period()),
            self.also.pictures,
            Kind::empty(),
        );
    }
}

/// A window in the lists of other programs, which goes from them with this.
pub(super) struct Listed(pub(super) ForeignToplevelHandle);

impl std::ops::Deref for Listed {
    type Target = ForeignToplevelHandle;

    fn deref(&self) -> &ForeignToplevelHandle {
        &self.0
    }
}

impl Drop for Listed {
    fn drop(&mut self) {
        self.0.send_closed();
    }
}

impl IdleNotifierHandler for State {
    fn idle_notifier_state(&mut self) -> &mut IdleNotifierState<Self> {
        &mut self.also.idle
    }
}

impl IdleInhibitHandler for State {
    fn inhibit(&mut self, surface: WlSurface) {
        self.also.awake.push(surface);
        self.mind_idle();
    }

    fn uninhibit(&mut self, surface: WlSurface) {
        self.also.awake.retain(|awake| *awake != surface);
        self.mind_idle();
    }
}

impl ForeignToplevelListHandler for State {
    fn foreign_toplevel_list_state(&mut self) -> &mut ForeignToplevelListState {
        &mut self.also.list
    }
}

impl XdgForeignHandler for State {
    fn xdg_foreign_state(&mut self) -> &mut XdgForeignState {
        &mut self.also.foreign
    }
}

smithay::delegate_idle_notify!(State);
smithay::delegate_idle_inhibit!(State);
smithay::delegate_foreign_toplevel_list!(State);
smithay::delegate_presentation!(State);
smithay::delegate_content_type!(State);
smithay::delegate_xdg_foreign!(State);
