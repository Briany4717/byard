//! Programs that speak X11, through a server that is a program of ours.

use std::os::fd::{AsFd as _, AsRawFd, OwnedFd};
use std::process::Stdio;

use rustix::io::{FdFlags, fcntl_setfd};
use smithay::desktop::Window;
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::{
    Interest, LoopHandle, Mode as Trigger, PostAction, RegistrationToken,
};
use smithay::reexports::wayland_server::Client;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Rectangle};
use smithay::wayland::selection::SelectionTarget;
use smithay::wayland::selection::data_device::{
    clear_data_device_selection, current_data_device_selection_userdata,
    request_data_device_client_selection, set_data_device_selection,
};
use smithay::wayland::selection::primary_selection::{
    clear_primary_selection, current_primary_selection_userdata, request_primary_client_selection,
    set_primary_selection,
};
use smithay::wayland::xwayland_shell::{XWaylandShellHandler, XWaylandShellState};
use smithay::xwayland::xwm::X11SurfaceError;
use smithay::xwayland::xwm::{Reorder, ResizeEdge, XwmId};
use smithay::xwayland::{X11Surface, X11Wm, XWayland, XWaylandEvent, XwmHandler};

use super::{State, Toplevel};
use crate::arrange::{Edges, Fill, WindowId};
use crate::scene::{Act, SurfaceId};
use crate::xdoor::Door;

/// What there is of X11.
pub(super) struct X11 {
    shell: XWaylandShellState,
    door: Option<Door>,
    /// What waits for somebody to knock.
    waits: Vec<RegistrationToken>,
    wm: Option<X11Wm>,
    /// The windows that are open, and the menus and tips, which place themselves.
    windows: Vec<X11Surface>,
    /// The ones of those that the app is shown, and their number.
    menus: Vec<(SurfaceId, X11Surface)>,
    /// What there is to paste, by the kinds that it can be had in.
    copied: Vec<(SelectionTarget, Vec<String>)>,
}

impl X11 {
    pub(super) fn new(shell: XWaylandShellState) -> Self {
        Self {
            shell,
            door: None,
            waits: Vec::new(),
            wm: None,
            windows: Vec::new(),
            menus: Vec::new(),
            copied: Vec::new(),
        }
    }

    /// The window a surface is of.
    pub(super) fn window_of(&self, surface: &WlSurface) -> Option<&X11Surface> {
        self.windows
            .iter()
            .find(|window| window.wl_surface().as_ref() == Some(surface))
    }

    /// The menus that are open, from the back to the front, and where each is.
    pub(super) fn menus(
        &self,
    ) -> impl DoubleEndedIterator<Item = (SurfaceId, WlSurface, Rectangle<i32, Logical>)> + '_ {
        self.menus
            .iter()
            .filter_map(|(id, menu)| Some((*id, menu.wl_surface()?, menu.geometry())))
    }
}

impl State {
    /// Opens the place where X11 programs knock.
    pub(super) fn open_door(&mut self, number: u32) {
        match Door::open(number) {
            Ok(door) => {
                self.x11.door = Some(door);
                self.wait_at_door();
            }
            Err(why) => eprintln!("byard: programs of X11 will not open: {why}"),
        }
    }

    fn wait_at_door(&mut self) {
        let Some(door) = &self.x11.door else { return };
        let sockets: Vec<OwnedFd> = door
            .sockets
            .iter()
            .filter_map(|socket| socket.as_fd().try_clone_to_owned().ok())
            .collect();
        for socket in sockets {
            let knocked = self.handle.insert_source(
                Generic::new(socket, Interest::READ, Trigger::Level),
                |_, _, state| {
                    state.start_x11();
                    Ok(PostAction::Remove)
                },
            );
            self.x11.waits.extend(knocked);
        }
    }

    /// Somebody knocked, so there has to be a server.
    fn start_x11(&mut self) {
        for wait in std::mem::take(&mut self.x11.waits) {
            self.handle.remove(wait);
        }
        if let Err(why) = self.run_x11() {
            // Not waited for again: whoever knocked still does, and it would fail
            // for ever.
            eprintln!("byard: the server for programs of X11 did not start: {why}");
        }
    }

    fn run_x11(&mut self) -> std::io::Result<()> {
        let Some(door) = &mut self.x11.door else {
            return Ok(());
        };
        // Copies that the server inherits, and that are closed here once it runs.
        let sockets = door
            .sockets
            .iter()
            .map(|socket| {
                let socket = socket.as_fd().try_clone_to_owned()?;
                fcntl_setfd(&socket, FdFlags::empty())?;
                Ok(socket)
            })
            .collect::<std::io::Result<Vec<OwnedFd>>>()?;
        let fds: Vec<i32> = sockets.iter().map(AsRawFd::as_raw_fd).collect();
        let starter = door.starter(&fds)?;
        let path = std::env::var_os("PATH").unwrap_or_default();
        let (server, client) = XWayland::spawn(
            &self.display,
            None,
            [("PATH", starter), ("BYARD_PATH", path)],
            false,
            Stdio::null(),
            Stdio::null(),
            |_| {},
        )?;
        self.handle
            .insert_source(server, move |event, (), state| match event {
                XWaylandEvent::Ready { x11_socket, .. } => {
                    match X11Wm::start_wm(
                        LoopHandle::clone(&state.handle),
                        x11_socket,
                        Client::clone(&client),
                    ) {
                        Ok(wm) => {
                            state.x11.wm = Some(wm);
                            // What was copied before there was a server for it.
                            for (from, mimes) in std::mem::take(&mut state.x11.copied) {
                                state.copied(from, Some(mimes));
                            }
                        }
                        Err(why) => {
                            eprintln!("byard: windows of X11 cannot be kept: {why}");
                        }
                    }
                }
                XWaylandEvent::Error => {
                    eprintln!("byard: the server for programs of X11 ended by itself");
                    state.x11_ended();
                }
            })
            .map_err(|why| why.error)?;
        Ok(())
    }

    /// The server ended, after the last program of X11 did or by a fault of its own.
    fn x11_ended(&mut self) {
        self.x11.wm = None;
        self.x11.windows.clear();
        for (id, _) in std::mem::take(&mut self.x11.menus) {
            self.roots.remove(&id);
            self.scene.forget(id);
        }
        self.changed = true;
        self.wait_at_door();
    }

    /// Takes in what was committed of a window or a menu of X11.
    pub(super) fn x11_committed(&mut self, id: SurfaceId, root: &WlSurface, window: &X11Surface) {
        let size = window.geometry().size;
        if !window.is_override_redirect() {
            self.toplevels.entry(id).or_insert_with(|| {
                Toplevel::new(Window::new_x11_window(X11Surface::clone(window)))
            });
            self.window_committed(id, root);
            return;
        }
        let tree = self.tree(root, (0, 0).into(), (size.w, size.h));
        if tree.layers.is_empty() {
            return;
        }
        if self.roots.insert(id, WlSurface::clone(root)).is_none() {
            self.x11.menus.push((id, X11Surface::clone(window)));
            self.tell_scale(id, root);
        }
        self.scene.show(id, tree);
        self.mind_unseen(id);
        self.changed = true;
    }

    /// Whether a window is the one in use.
    pub(super) fn is_active(&self, window: &X11Surface) -> bool {
        let active = self.arrangement.active();
        active
            .and_then(|id| self.toplevels.get(&id)?.window.x11_surface())
            .is_some_and(|active| active == window)
    }

    /// The number of a window that the app knows.
    fn x11_number(&mut self, window: &X11Surface) -> Option<WindowId> {
        let of = |toplevel: &Toplevel| toplevel.window.x11_surface() == Some(window);
        self.toplevels
            .iter()
            .find(|(_, toplevel)| of(toplevel))
            .map(|(id, _)| *id)
    }

    /// A window closed, or was put away by its program.
    fn x11_gone(&mut self, window: &X11Surface) {
        self.x11.windows.retain(|open| open != window);
        let menu = self.x11.menus.iter().position(|(_, menu)| menu == window);
        if let Some(menu) = menu {
            let (id, _) = self.x11.menus.remove(menu);
            self.forget_tree(id);
        } else if let Some(id) = self.x11_number(window) {
            self.window_gone(id);
        }
    }

    /// Tells a window of X11 where it is, which its menus are placed by.
    pub(super) fn place_x11(&self, id: WindowId, window: &X11Surface) {
        let Some(rect) = self.arrangement.rect(id) else {
            return;
        };
        let (w, h) = self.arrangement.wanted(id).unwrap_or((rect.w, rect.h));
        let place = Rectangle::new((rect.x, rect.y).into(), (w, h).into());
        let filling = self.arrangement.filling(id);
        let (fullscreen, maximized) = (filling == Fill::Screen, filling == Fill::Room);
        let tell = || -> Result<(), X11SurfaceError> {
            if window.geometry() != place {
                window.configure(place)?;
            }
            if window.is_fullscreen() != fullscreen {
                window.set_fullscreen(fullscreen)?;
            }
            if window.is_maximized() != maximized {
                window.set_maximized(maximized)?;
            }
            window.set_activated(self.arrangement.active() == Some(id))?;
            Ok(())
        };
        if let Err(why) = tell() {
            eprintln!("byard: a window of X11 was not told its place: {why}");
        }
    }

    /// The windows from the back to the front, as the server is to have them: it
    /// gives the pointer to the one on top of its own.
    pub(super) fn stack_x11(&mut self) {
        let Some(wm) = &mut self.x11.wm else { return };
        let order: Vec<X11Surface> = self
            .arrangement
            .ids()
            .into_iter()
            .filter_map(|id| self.toplevels.get(&id)?.window.x11_surface().cloned())
            .collect();
        if let Err(why) = wm.update_stacking_order_upwards(order.iter()) {
            eprintln!("byard: the windows of X11 keep the order they had: {why}");
        }
    }

    /// Tells the server what was copied in a program of Wayland.
    pub(super) fn copied(&mut self, from: SelectionTarget, mimes: Option<Vec<String>>) {
        if let Some(wm) = &mut self.x11.wm
            && let Err(why) = wm.new_selection(from, Option::clone(&mimes))
        {
            eprintln!("byard: programs of X11 will not paste it: {why}");
        }
        self.x11.copied.retain(|(of, _)| *of != from);
        self.x11.copied.extend(mimes.map(|mimes| (from, mimes)));
    }

    /// Writes what was copied in a program of X11 into `fd`.
    pub(super) fn paste_x11(&mut self, from: SelectionTarget, mime: String, fd: OwnedFd) {
        if let Some(wm) = &mut self.x11.wm
            && let Err(why) = wm.send_selection(from, mime, fd, LoopHandle::clone(&self.handle))
        {
            eprintln!("byard: what was copied could not be read: {why}");
        }
    }
}

impl XWaylandShellHandler for State {
    fn xwayland_shell_state(&mut self) -> &mut XWaylandShellState {
        &mut self.x11.shell
    }

    fn surface_associated(&mut self, _: XwmId, surface: WlSurface, window: X11Surface) {
        if !self.x11.windows.contains(&window) {
            self.x11.windows.push(window);
        }
        self.committed(&surface);
    }
}

impl XwmHandler for State {
    fn xwm_state(&mut self, _: XwmId) -> &mut X11Wm {
        self.x11
            .wm
            .as_mut()
            .expect("it is asked for by the events of the one there is")
    }

    fn new_window(&mut self, _: XwmId, _: X11Surface) {}

    fn new_override_redirect_window(&mut self, _: XwmId, _: X11Surface) {}

    fn map_window_request(&mut self, _: XwmId, window: X11Surface) {
        if let Err(why) = window.set_mapped(true) {
            eprintln!("byard: a window of X11 was not opened: {why}");
            return;
        }
        if !self.x11.windows.contains(&window) {
            self.x11.windows.push(window);
        }
    }

    fn mapped_override_redirect_window(&mut self, _: XwmId, window: X11Surface) {
        if !self.x11.windows.contains(&window) {
            self.x11.windows.push(window);
        }
    }

    fn unmapped_window(&mut self, _: XwmId, window: X11Surface) {
        self.x11_gone(&window);
        if !window.is_override_redirect() {
            // One that is gone already has nothing to be told.
            let _ = window.set_mapped(false);
        }
    }

    fn destroyed_window(&mut self, _: XwmId, window: X11Surface) {
        self.x11_gone(&window);
    }

    fn configure_request(
        &mut self,
        _: XwmId,
        window: X11Surface,
        x: Option<i32>,
        y: Option<i32>,
        w: Option<u32>,
        h: Option<u32>,
        _: Option<Reorder>,
    ) {
        let size = |asked: Option<u32>, now: i32| {
            asked
                .and_then(|size| i32::try_from(size).ok())
                .unwrap_or(now)
        };
        let now = window.geometry();
        let wanted = (size(w, now.size.w), size(h, now.size.h));
        let place = match self.x11_number(&window) {
            // It chooses its size while nobody else does, and never its place.
            Some(id) if self.arrangement.is_floating(id) => {
                self.arrangement.drew(id, wanted, false);
                let rect = self.arrangement.rect(id).unwrap_or_default();
                Rectangle::new((rect.x, rect.y).into(), wanted.into())
            }
            Some(_) => now,
            None => Rectangle::new(
                (x.unwrap_or(now.loc.x), y.unwrap_or(now.loc.y)).into(),
                wanted.into(),
            ),
        };
        if let Err(why) = window.configure(place) {
            eprintln!("byard: a window of X11 was not answered: {why}");
        }
        self.changed = true;
    }

    fn configure_notify(
        &mut self,
        _: XwmId,
        _: X11Surface,
        _: Rectangle<i32, Logical>,
        _: Option<u32>,
    ) {
        // A menu moved.
        self.changed = true;
    }

    fn property_notify(
        &mut self,
        _: XwmId,
        window: X11Surface,
        _: smithay::xwayland::xwm::WmWindowProperty,
    ) {
        if let Some(id) = self.x11_number(&window) {
            self.arrangement.bar(id, !window.is_decorated());
            self.list_window(id);
            self.changed = true;
        }
    }

    fn maximize_request(&mut self, _: XwmId, window: X11Surface) {
        self.x11_fill(&window, Fill::Room);
    }

    fn unmaximize_request(&mut self, _: XwmId, window: X11Surface) {
        self.x11_fill(&window, Fill::Place);
    }

    fn fullscreen_request(&mut self, _: XwmId, window: X11Surface) {
        self.x11_fill(&window, Fill::Screen);
    }

    fn unfullscreen_request(&mut self, _: XwmId, window: X11Surface) {
        self.x11_fill(&window, Fill::Place);
    }

    fn minimize_request(&mut self, _: XwmId, window: X11Surface) {
        if let Some(id) = self.x11_number(&window) {
            self.act(id, Act::Hide);
        }
    }

    fn resize_request(&mut self, _: XwmId, window: X11Surface, _: u32, edge: ResizeEdge) {
        let (x, y) = match edge {
            ResizeEdge::Top => (0, -1),
            ResizeEdge::Bottom => (0, 1),
            ResizeEdge::Left => (-1, 0),
            ResizeEdge::Right => (1, 0),
            ResizeEdge::TopLeft => (-1, -1),
            ResizeEdge::TopRight => (1, -1),
            ResizeEdge::BottomLeft => (-1, 1),
            ResizeEdge::BottomRight => (1, 1),
        };
        if let Some(surface) = window.wl_surface() {
            self.begin_pull(&surface, Some(Edges { x, y }));
        }
    }

    fn move_request(&mut self, _: XwmId, window: X11Surface, _: u32) {
        if let Some(surface) = window.wl_surface() {
            self.begin_pull(&surface, None);
        }
    }

    fn allow_selection_access(&mut self, _: XwmId, _: SelectionTarget) -> bool {
        // Only to who has the keyboard, as it is for programs of Wayland.
        self.seat
            .get_keyboard()
            .and_then(|keyboard| keyboard.current_focus())
            .is_some_and(|has| matches!(has, super::target::Target::X11(_)))
    }

    fn send_selection(&mut self, _: XwmId, from: SelectionTarget, mime: String, fd: OwnedFd) {
        let sent = match from {
            SelectionTarget::Clipboard => {
                request_data_device_client_selection(&self.seat, mime, fd)
                    .map_err(|why| why.to_string())
            }
            SelectionTarget::Primary => request_primary_client_selection(&self.seat, mime, fd)
                .map_err(|why| why.to_string()),
        };
        if let Err(why) = sent {
            eprintln!("byard: what was copied could not be read: {why}");
        }
    }

    fn new_selection(&mut self, _: XwmId, from: SelectionTarget, mimes: Vec<String>) {
        match from {
            SelectionTarget::Clipboard => {
                set_data_device_selection(&self.display, &self.seat, mimes, ());
            }
            SelectionTarget::Primary => {
                set_primary_selection(&self.display, &self.seat, mimes, ());
            }
        }
    }

    fn cleared_selection(&mut self, _: XwmId, from: SelectionTarget) {
        match from {
            SelectionTarget::Clipboard => {
                if current_data_device_selection_userdata(&self.seat).is_some() {
                    clear_data_device_selection(&self.display, &self.seat);
                }
            }
            SelectionTarget::Primary => {
                if current_primary_selection_userdata(&self.seat).is_some() {
                    clear_primary_selection(&self.display, &self.seat);
                }
            }
        }
    }

    fn disconnected(&mut self, _: XwmId) {
        self.x11_ended();
    }
}

impl State {
    fn x11_fill(&mut self, window: &X11Surface, fill: Fill) {
        if let Some(id) = self.x11_number(window) {
            self.act(id, Act::Fill(fill));
        }
    }
}

smithay::delegate_xwayland_shell!(State);
