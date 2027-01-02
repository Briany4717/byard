//! What Smithay asks of a compositor: surfaces, memory, seats, selections.

use std::os::fd::OwnedFd;
use std::time::Duration;

use smithay::backend::renderer::utils::on_commit_buffer_handler;
use smithay::input::pointer::{CursorImageStatus, CursorImageSurfaceData};
use smithay::input::{Seat, SeatHandler, SeatState};
use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;
use smithay::reexports::wayland_server::protocol::wl_data_source::WlDataSource;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{Client, Resource};
use smithay::wayland::buffer::BufferHandler;
use smithay::wayland::compositor::{
    CompositorClientState, CompositorHandler, CompositorState, is_sync_subsurface, with_states,
};
use smithay::wayland::fractional_scale::FractionalScaleHandler;
use smithay::wayland::output::OutputHandler;
use smithay::wayland::seat::WaylandFocus;
use smithay::wayland::selection::data_device::{
    ClientDndGrabHandler, DataDeviceHandler, DataDeviceState, ServerDndGrabHandler,
    set_data_device_focus,
};
use smithay::wayland::selection::primary_selection::{
    PrimarySelectionHandler, PrimarySelectionState, set_primary_focus,
};
use smithay::wayland::selection::{
    SelectionHandler, SelectionSource, SelectionTarget, ext_data_control, wlr_data_control,
};
use smithay::wayland::shm::{ShmHandler, ShmState};
use smithay::wayland::tablet_manager::TabletSeatHandler;
use smithay::wayland::xdg_activation::{
    XdgActivationHandler, XdgActivationState, XdgActivationToken, XdgActivationTokenData,
};
use smithay::xwayland::XWaylandClientData;

use super::State;
use super::target::Target;
use crate::scene::{Act, Pointer};

/// How long after it was given a token brings a window to the front: a program
/// that took longer to open does not interrupt.
const FRESH: Duration = Duration::from_secs(10);

/// What a program that is not one of ours is given: nothing.
static STRANGER: std::sync::LazyLock<CompositorClientState> =
    std::sync::LazyLock::new(CompositorClientState::default);

impl CompositorHandler for State {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor
    }

    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        // Every program comes in through the socket, which gives it one, but for the
        // server of X11, which has its own.
        client
            .get_data::<super::Client>()
            .map(|of| &of.compositor)
            .or_else(|| Some(&client.get_data::<XWaylandClientData>()?.compositor_state))
            .unwrap_or(&STRANGER)
    }

    fn new_surface(&mut self, surface: &WlSurface) {
        crate::waits::wait_for_pictures::<Self>(surface);
    }

    fn commit(&mut self, surface: &WlSurface) {
        on_commit_buffer_handler::<Self>(surface);
        // One that goes with its parent is shown when that one commits.
        if is_sync_subsurface(surface) {
            return;
        }
        let root = self.root_of(surface);
        self.popups.commit(surface);
        self.committed(&root);
    }

    fn destroyed(&mut self, surface: &WlSurface) {
        // Only what has no role that says it closed: a cursor or a drag.
        let id = self.number(surface);
        if self.roots.get(&id) == Some(surface) {
            self.roots.remove(&id);
            self.scene.forget(id);
            self.changed = true;
        }
    }
}

impl BufferHandler for State {
    fn buffer_destroyed(&mut self, _: &WlBuffer) {}
}

impl ShmHandler for State {
    fn shm_state(&self) -> &ShmState {
        &self.shm
    }
}

impl SeatHandler for State {
    type KeyboardFocus = Target;
    type PointerFocus = Target;
    type TouchFocus = WlSurface;

    fn seat_state(&mut self) -> &mut SeatState<Self> {
        &mut self.seats
    }

    fn cursor_image(&mut self, _: &Seat<Self>, image: CursorImageStatus) {
        let pointer = match image {
            CursorImageStatus::Hidden => Pointer::Hidden,
            CursorImageStatus::Named(icon) => Pointer::Named(icon),
            CursorImageStatus::Surface(surface) => {
                let hot = with_states(&surface, |states| {
                    states
                        .data_map
                        .get::<CursorImageSurfaceData>()
                        .and_then(|data| data.lock().ok().map(|data| data.hotspot))
                })
                .unwrap_or_default();
                let id = self.number(&surface);
                if self.roots.insert(id, WlSurface::clone(&surface)).is_none() {
                    self.tell_scale(id, &surface);
                    // Some draw it before they say what it is.
                    self.committed(&surface);
                }
                #[allow(clippy::cast_precision_loss)]
                Pointer::Drawn(id, (hot.x as f32, hot.y as f32))
            }
        };
        self.scene.set_pointer(pointer);
    }

    fn focus_changed(&mut self, seat: &Seat<Self>, focused: Option<&Target>) {
        // What is copied goes to who has the keyboard.
        let client = focused
            .and_then(WaylandFocus::wl_surface)
            .and_then(|surface| surface.client());
        set_data_device_focus(&self.display, seat, Option::clone(&client));
        set_primary_focus(&self.display, seat, client);
        self.mind_chords();
    }
}

impl TabletSeatHandler for State {}

impl SelectionHandler for State {
    type SelectionUserData = ();

    fn new_selection(
        &mut self,
        from: SelectionTarget,
        source: Option<SelectionSource>,
        _: Seat<Self>,
    ) {
        self.copied(from, source.map(|source| source.mime_types()));
    }

    fn send_selection(
        &mut self,
        from: SelectionTarget,
        mime: String,
        fd: OwnedFd,
        _: Seat<Self>,
        (): &(),
    ) {
        self.paste_x11(from, mime, fd);
    }
}

impl DataDeviceHandler for State {
    fn data_device_state(&self) -> &DataDeviceState {
        &self.data_device
    }
}

impl ClientDndGrabHandler for State {
    fn started(&mut self, _: Option<WlDataSource>, icon: Option<WlSurface>, _: Seat<Self>) {
        let dragged = icon.as_ref().map(|icon| {
            let id = self.number(icon);
            self.tell_scale(id, icon);
            self.roots.insert(id, WlSurface::clone(icon));
            id
        });
        // One with no picture of its own still goes where the pointer does, so it
        // has the number no surface does.
        self.scene.set_dragged(Some(dragged.unwrap_or_default()));
        if let Some(icon) = icon {
            self.committed(&icon);
        }
    }

    fn dropped(&mut self, _: Option<WlSurface>, _: bool, _: Seat<Self>) {
        if let Some((id, _)) = self.scene.dragged() {
            self.roots.remove(&id);
            self.scene.forget(id);
        }
        self.scene.set_dragged(None);
    }
}

impl ServerDndGrabHandler for State {}

impl PrimarySelectionHandler for State {
    fn primary_selection_state(&self) -> &PrimarySelectionState {
        &self.primary_selection
    }
}

impl wlr_data_control::DataControlHandler for State {
    fn data_control_state(&self) -> &wlr_data_control::DataControlState {
        &self.clipboards.wlr
    }
}

impl ext_data_control::DataControlHandler for State {
    fn data_control_state(&self) -> &ext_data_control::DataControlState {
        &self.clipboards.ext
    }
}

impl XdgActivationHandler for State {
    fn activation_state(&mut self) -> &mut XdgActivationState {
        &mut self.activation
    }

    fn request_activation(
        &mut self,
        token: XdgActivationToken,
        data: XdgActivationTokenData,
        surface: WlSurface,
    ) {
        self.activation.remove_token(&token);
        if data.timestamp.elapsed() < FRESH {
            let id = self.number(&surface);
            self.act(id, Act::Focus);
        }
    }
}

impl FractionalScaleHandler for State {
    fn new_fractional_scale(&mut self, surface: WlSurface) {
        // A program that asks is waiting to know before it draws.
        let id = self.number(&surface);
        self.tell_scale(id, &surface);
    }
}

impl OutputHandler for State {}

smithay::delegate_compositor!(State);
smithay::delegate_shm!(State);
smithay::delegate_seat!(State);
smithay::delegate_data_device!(State);
smithay::delegate_primary_selection!(State);
smithay::delegate_data_control!(State);
smithay::delegate_ext_data_control!(State);
smithay::delegate_output!(State);
smithay::delegate_viewporter!(State);
smithay::delegate_fractional_scale!(State);
smithay::delegate_single_pixel_buffer!(State);
smithay::delegate_cursor_shape!(State);
smithay::delegate_xdg_activation!(State);
smithay::delegate_dmabuf!(State);
smithay::delegate_drm_syncobj!(State);
