//! The windows, menus and panels programs ask for.

use smithay::desktop::utils::bbox_from_surface_tree;
use smithay::desktop::{
    LayerSurface, PopupKeyboardGrab, PopupKind, PopupPointerGrab, PopupUngrabStrategy,
    Window, WindowSurfaceType, find_popup_root_surface, get_popup_toplevel_coords,
    layer_map_for_output,
};
use smithay::input::Seat;
use smithay::input::pointer::Focus;
use smithay::reexports::wayland_protocols::xdg::decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode as Bar;
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
use smithay::reexports::wayland_server::protocol::wl_output::WlOutput;
use smithay::reexports::wayland_server::protocol::wl_seat::WlSeat;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point, Rectangle, Serial, Size};
use smithay::wayland::compositor::{SurfaceAttributes, get_role, with_states};
use smithay::wayland::input_method;
use smithay::wayland::shell::wlr_layer::{
    Layer, LayerSurface as WlrLayerSurface, LayerSurfaceData, WlrLayerShellHandler,
    WlrLayerShellState,
};
use smithay::wayland::shell::xdg::decoration::XdgDecorationHandler;
use smithay::wayland::shell::xdg::{
    PopupSurface, PositionerState, SurfaceCachedState, ToplevelSurface, XdgShellHandler,
    XdgShellState, XdgToplevelSurfaceData,
};

use super::target::Target;
use super::{State, Toplevel};
use crate::arrange::{Edges, Fill, WindowId};
use crate::scene::{Act, SurfaceId};

impl State {
    /// Something moved, opened or closed: programs are told the size of their
    /// windows and the app where they are.
    pub(super) fn rearranged(&mut self) {
        let seen: Vec<WindowId> = self.arrangement.seen().iter().map(|(id, _)| *id).collect();
        for (id, toplevel) in &mut self.toplevels {
            if !toplevel.mapped {
                continue;
            }
            let fits = !self.arrangement.is_floating(*id);
            // One that was made to fit keeps being told its size, or it would
            // stay as it is when it goes back to its place.
            toplevel.sized |= fits;
            let Some(window) = toplevel.window.toplevel() else {
                continue;
            };
            let active = self.arrangement.active() == Some(*id);
            let size = toplevel
                .sized
                .then(|| self.arrangement.wanted(*id))
                .flatten();
            let filling = self.arrangement.filling(*id);
            let pulled = self
                .arrangement
                .held()
                .is_some_and(|(held, edges)| held == *id && edges.is_some());
            let room = self.arrangement.room_for(*id);
            window.with_pending_state(|state| {
                use xdg_toplevel::State as Is;

                state.size = size.map(Into::into);
                state.bounds = Some((room.w, room.h).into());
                for (is, so) in [
                    (Is::Activated, active),
                    (Is::Fullscreen, filling == Fill::Screen),
                    (Is::Maximized, filling == Fill::Room),
                    (Is::Resizing, pulled),
                    (Is::Suspended, !seen.contains(id)),
                    (Is::TiledLeft, fits),
                    (Is::TiledRight, fits),
                    (Is::TiledTop, fits),
                    (Is::TiledBottom, fits),
                ] {
                    if so {
                        state.states.set(is);
                    } else {
                        state.states.unset(is);
                    }
                }
            });
            window.send_pending_configure();
        }
        for (id, toplevel) in self.toplevels.iter().filter(|(_, t)| t.mapped) {
            if let Some(window) = toplevel.window.x11_surface() {
                self.place_x11(*id, window);
            }
        }
        self.stack_x11();
        self.tell_moved();
        self.give_keyboard();
        self.mind_grip();
        self.mind_idle();
        self.changed = true;
    }

    /// Where the corner of what is shown of a tree is: a window that draws its own
    /// shadow begins inside of it.
    #[allow(clippy::unused_self)]
    pub(super) fn origin(&self, root: &WlSurface) -> Point<i32, Logical> {
        with_states(root, |states| {
            states
                .cached_state
                .get::<SurfaceCachedState>()
                .current()
                .geometry
        })
        .map(|geometry| geometry.loc)
        .unwrap_or_default()
    }

    /// Takes in what was committed of the tree `root`.
    pub(super) fn committed(&mut self, root: &WlSurface) {
        let id = self.number(root);
        let x11 = |toplevel: &Toplevel| toplevel.window.is_x11();
        if self.toplevels.get(&id).is_some_and(|t| !x11(t)) {
            self.window_committed(id, root);
        } else if let Some(menu) = self.popups.find_popup(root) {
            self.menu_committed(id, root, &menu);
        } else if let Some(window) = self.x11.window_of(root).cloned() {
            self.x11_committed(id, root, &window);
        } else if get_role(root) == Some("zwlr_layer_surface_v1") {
            self.panel_committed(id, root);
        } else if self.is_cover(id) {
            self.cover_committed(id, root);
        } else if self.roots.contains_key(&id) {
            // A cursor, or what is being dragged.
            let by = with_states(root, |states| {
                let mut kept = states.cached_state.get::<SurfaceAttributes>();
                kept.current().buffer_delta.take()
            });
            #[allow(clippy::cast_precision_loss)]
            if let Some(by) = by {
                self.scene.shift_picture(id, (by.x as f32, by.y as f32));
            }
            let tree = self.tree(root, Point::default(), (0, 0));
            self.scene.show(id, tree);
            self.mind_unseen(id);
        }
    }

    pub(super) fn window_committed(&mut self, id: WindowId, root: &WlSurface) {
        let Some(toplevel) = self.toplevels.get_mut(&id) else {
            return;
        };
        toplevel.window.on_commit();
        let window = Window::clone(&toplevel.window);
        if let Some(surface) = window.toplevel()
            && !was_configured(root)
        {
            // It chooses its size, knowing how much room there is.
            let bounds = self.arrangement.room();
            surface.with_pending_state(|state| state.bounds = Some((bounds.w, bounds.h).into()));
            surface.send_configure();
            return;
        }
        let geometry = window.geometry();
        let size = (geometry.size.w, geometry.size.h);
        if size.0 <= 0 || size.1 <= 0 {
            // It took its picture away, which is how a window is hidden.
            if std::mem::take(&mut toplevel.mapped) {
                toplevel.sized = false;
                self.arrangement.close(id);
                self.scene.forget(id);
                self.rearranged();
            }
            return;
        }
        let first = !std::mem::replace(&mut toplevel.mapped, true);
        let sized = toplevel.sized;
        if first {
            let parent = self.parent_of(&window);
            self.arrangement.open(id, size, parent, is_barred(&window));
            self.panel = None;
            self.roots.insert(id, WlSurface::clone(root));
            self.tell_scale(id, root);
        } else {
            self.arrangement.drew(id, size, sized);
        }
        let (least, most) = limits(&window, root);
        self.arrangement.limit(id, least, most);
        // What it was asked is what it drew for, even when it could not fill it,
        // as a terminal that has whole letters.
        let asked = window
            .toplevel()
            .and_then(|surface| surface.current_state().size)
            .filter(|asked| sized && asked.w > 0 && asked.h > 0);
        let made_for = if self.arrangement.is_floating(id) {
            size
        } else {
            asked.map_or(size, |asked| (asked.w, asked.h))
        };
        let tree = self.tree(root, geometry.loc, made_for);
        self.scene.show(id, tree);
        self.mind_unseen(id);
        if first {
            self.list_window(id);
            self.rearranged();
        }
        self.changed = true;
    }

    /// The window that another is a dialog of.
    fn parent_of(&mut self, window: &Window) -> Option<WindowId> {
        if let Some(surface) = window.toplevel() {
            return surface.parent().map(|parent| self.number(&parent));
        }
        let over = window.x11_surface()?.is_transient_for()?;
        self.toplevels
            .iter()
            .find(|(_, toplevel)| {
                let window = toplevel.window.x11_surface();
                window.is_some_and(|window| window.window_id() == over)
            })
            .map(|(id, _)| *id)
    }

    fn menu_committed(&mut self, id: SurfaceId, root: &WlSurface, menu: &PopupKind) {
        if let PopupKind::Xdg(popup) = menu
            && !popup.is_initial_configure_sent()
        {
            // The first one is always allowed.
            if let Err(why) = popup.send_configure() {
                eprintln!("byard: a menu was not answered: {why}");
            }
            return;
        }
        if let PopupKind::InputMethod(offer) = menu {
            self.keep_off_the_text(offer);
        }
        let geometry = menu_bounds(menu);
        let tree = self.tree(root, geometry.loc, (geometry.size.w, geometry.size.h));
        if tree.layers.is_empty() {
            return;
        }
        if self.roots.insert(id, WlSurface::clone(root)).is_none() {
            self.tell_scale(id, root);
        }
        self.scene.show(id, tree);
        self.mind_unseen(id);
        self.changed = true;
    }

    fn panel_committed(&mut self, id: SurfaceId, root: &WlSurface) {
        let configured = with_states(root, |states| {
            states
                .data_map
                .get::<LayerSurfaceData>()
                .and_then(|data| data.lock().ok().map(|data| data.initial_configure_sent))
        });
        let size = {
            let Some(monitor) = self.monitor_of_panel(root) else {
                return;
            };
            let mut map = layer_map_for_output(&monitor.output);
            map.arrange();
            let Some(panel) = map
                .layer_for_surface(root, WindowSurfaceType::TOPLEVEL)
                .cloned()
            else {
                return;
            };
            if configured == Some(false) {
                panel.layer_surface().send_configure();
                return;
            }
            map.layer_geometry(&panel).map(|place| place.size)
        };
        let size = size.unwrap_or_default();
        let tree = self.tree(root, Point::default(), (size.w, size.h));
        if tree.layers.is_empty() {
            if self.roots.remove(&id).is_some() {
                self.scene.forget(id);
            }
        } else {
            if self.roots.insert(id, WlSurface::clone(root)).is_none() {
                self.tell_scale(id, root);
            }
            self.scene.show(id, tree);
            self.mind_unseen(id);
        }
        self.measure();
    }

    /// Forgets a tree that closed.
    pub(super) fn forget_tree(&mut self, id: SurfaceId) {
        self.roots.remove(&id);
        self.scene.forget(id);
        self.changed = true;
    }

    fn closed(&mut self, surface: &WlSurface) {
        let id = self.number(surface);
        self.forget_tree(id);
    }

    /// A window closed.
    pub(super) fn window_gone(&mut self, id: WindowId) {
        self.toplevels.remove(&id);
        self.arrangement.close(id);
        if self.arrangement.held().is_none() {
            self.pulled_from = None;
        }
        self.forget_tree(id);
        self.rearranged();
    }

    /// Puts a menu where it is whole on the screen.
    fn keep_on_screen(&self, popup: &PopupSurface) {
        let Some(screen) = self.room_for(&PopupKind::Xdg(PopupSurface::clone(popup))) else {
            return;
        };
        popup.with_pending_state(|state| {
            state.geometry = state.positioner.get_unconstrained_geometry(screen);
        });
    }

    /// Puts what an input method offers beside what is being written.
    pub(super) fn keep_off_the_text(&self, offer: &input_method::PopupSurface) {
        let kind = PopupKind::from(input_method::PopupSurface::clone(offer));
        if let Some(screen) = self.room_for(&kind) {
            let text = offer.text_input_rectangle();
            offer.set_location(beside(text, menu_bounds(&kind).size, screen));
        }
    }

    /// The screen that a menu is on, as its parent sees it.
    fn room_for(&self, menu: &PopupKind) -> Option<Rectangle<i32, Logical>> {
        let root = find_popup_root_surface(menu).ok()?;
        let window = self
            .arrangement
            .ids()
            .into_iter()
            .find(|id| self.roots.get(id) == Some(&root))
            .and_then(|id| Some((self.monitor_of(id)?, self.arrangement.rect(id)?)))
            .map(|(monitor, rect)| (monitor, Point::<i32, Logical>::from((rect.x, rect.y))));
        let panel = || {
            let monitor = self.monitor_of_panel(&root)?;
            let map = layer_map_for_output(&monitor.output);
            let panel = map.layer_for_surface(&root, WindowSurfaceType::TOPLEVEL)?;
            Some((monitor, monitor.rect().loc + map.layer_geometry(panel)?.loc))
        };
        let (monitor, corner) = window.or_else(panel)?;
        let mut screen = monitor.rect();
        screen.loc -= corner + get_popup_toplevel_coords(menu);
        Some(screen)
    }
}

/// Where something of a size goes to be under a line of text, or over it where there is
/// no room, and whole on the screen.
fn beside(
    text: Rectangle<i32, Logical>,
    size: Size<i32, Logical>,
    screen: Rectangle<i32, Logical>,
) -> Point<i32, Logical> {
    let under = text.loc.y + text.size.h;
    let over = text.loc.y - size.h;
    let fits = under + size.h <= screen.loc.y + screen.size.h;
    let furthest = screen.loc.x + screen.size.w - size.w;
    let y = if fits || over < screen.loc.y {
        under
    } else {
        over
    };
    (text.loc.x.min(furthest).max(screen.loc.x), y).into()
}

/// Whether a window was told its first size, which it waits for.
fn was_configured(root: &WlSurface) -> bool {
    with_states(root, |states| {
        states
            .data_map
            .get::<XdgToplevelSurfaceData>()
            .and_then(|data| data.lock().ok().map(|data| data.initial_configure_sent))
    }) != Some(false)
}

/// Whether the bar over a window is ours to draw: its program said so, or said that
/// either is fine. One that never asked draws its own, unless it is of X11, where
/// one that draws its own says it.
fn is_barred(window: &Window) -> bool {
    window.toplevel().map_or_else(
        || {
            window
                .x11_surface()
                .is_some_and(|window| !window.is_decorated())
        },
        |surface| surface.current_state().decoration_mode == Some(Bar::ServerSide),
    )
}

/// The least and the most that a program allows its window to be, zero for what it
/// does not say.
fn limits(window: &Window, root: &WlSurface) -> ((i32, i32), (i32, i32)) {
    let sides = |size: Size<i32, Logical>| (size.w, size.h);
    if let Some(window) = window.x11_surface() {
        let of = |size: Option<Size<i32, Logical>>| sides(size.unwrap_or_default());
        return (of(window.min_size()), of(window.max_size()));
    }
    with_states(root, |states| {
        let mut cached = states.cached_state.get::<SurfaceCachedState>();
        let now = cached.current();
        (sides(now.min_size), sides(now.max_size))
    })
}

impl XdgShellHandler for State {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg_shell
    }

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        let id = self.number(surface.wl_surface());
        let window = Window::new_wayland_window(surface);
        self.toplevels.insert(id, Toplevel::new(window));
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        let id = self.number(surface.wl_surface());
        self.window_gone(id);
    }

    fn new_popup(&mut self, surface: PopupSurface, _: PositionerState) {
        self.keep_on_screen(&surface);
        if let Err(why) = self.popups.track_popup(PopupKind::Xdg(surface)) {
            eprintln!("byard: a menu was not opened: {why}");
        }
    }

    fn popup_destroyed(&mut self, surface: PopupSurface) {
        self.closed(surface.wl_surface());
    }

    fn reposition_request(
        &mut self,
        surface: PopupSurface,
        positioner: PositionerState,
        token: u32,
    ) {
        surface.with_pending_state(|state| {
            state.geometry = positioner.get_geometry();
            state.positioner = positioner;
        });
        self.keep_on_screen(&surface);
        surface.send_repositioned(token);
        self.changed = true;
    }

    fn grab(&mut self, surface: PopupSurface, seat: WlSeat, serial: Serial) {
        let Some(seat) = Seat::<Self>::from_resource(&seat) else {
            return;
        };
        let kind = PopupKind::Xdg(surface);
        let Ok(root) = find_popup_root_surface(&kind) else {
            return;
        };
        let root = Target::Surface(root);
        let Ok(mut grab) = self.popups.grab_popup(root, kind, &seat, serial) else {
            return;
        };
        let before = grab.previous_serial().unwrap_or(serial);
        if let Some(keyboard) = seat.get_keyboard() {
            if keyboard.is_grabbed() && !keyboard.has_grab(serial) && !keyboard.has_grab(before) {
                grab.ungrab(PopupUngrabStrategy::All);
                return;
            }
            keyboard.set_focus(self, grab.current_grab(), serial);
            keyboard.set_grab(self, PopupKeyboardGrab::new(&grab), serial);
        }
        if let Some(pointer) = seat.get_pointer() {
            if pointer.is_grabbed() && !pointer.has_grab(serial) && !pointer.has_grab(before) {
                grab.ungrab(PopupUngrabStrategy::All);
                return;
            }
            pointer.set_grab(self, PopupPointerGrab::new(&grab), serial, Focus::Keep);
        }
    }

    fn move_request(&mut self, surface: ToplevelSurface, _: WlSeat, serial: Serial) {
        if self.is_pressed(surface.wl_surface(), serial) {
            self.begin_pull(surface.wl_surface(), None);
        }
    }

    fn resize_request(
        &mut self,
        surface: ToplevelSurface,
        _: WlSeat,
        serial: Serial,
        edges: xdg_toplevel::ResizeEdge,
    ) {
        use xdg_toplevel::ResizeEdge as Edge;

        let (x, y) = match edges {
            Edge::Top => (0, -1),
            Edge::Bottom => (0, 1),
            Edge::Left => (-1, 0),
            Edge::Right => (1, 0),
            Edge::TopLeft => (-1, -1),
            Edge::TopRight => (1, -1),
            Edge::BottomLeft => (-1, 1),
            Edge::BottomRight => (1, 1),
            _ => return,
        };
        if self.is_pressed(surface.wl_surface(), serial) {
            self.begin_pull(surface.wl_surface(), Some(Edges { x, y }));
        }
    }

    fn maximize_request(&mut self, surface: ToplevelSurface) {
        self.fill_asked(&surface, Fill::Room);
    }

    fn unmaximize_request(&mut self, surface: ToplevelSurface) {
        self.fill_asked(&surface, Fill::Place);
    }

    fn fullscreen_request(&mut self, surface: ToplevelSurface, _: Option<WlOutput>) {
        self.fill_asked(&surface, Fill::Screen);
    }

    fn unfullscreen_request(&mut self, surface: ToplevelSurface) {
        self.fill_asked(&surface, Fill::Place);
    }

    fn minimize_request(&mut self, surface: ToplevelSurface) {
        let id = self.number(surface.wl_surface());
        self.act(id, Act::Hide);
    }

    fn parent_changed(&mut self, _: ToplevelSurface) {
        self.changed = true;
    }

    fn app_id_changed(&mut self, surface: ToplevelSurface) {
        let id = self.number(surface.wl_surface());
        self.list_window(id);
        self.changed = true;
    }

    fn title_changed(&mut self, surface: ToplevelSurface) {
        let id = self.number(surface.wl_surface());
        self.list_window(id);
        self.changed = true;
    }
}

impl State {
    /// A program asked for its window to fill something. It is owed an answer even
    /// when nothing changes.
    fn fill_asked(&mut self, surface: &ToplevelSurface, fill: Fill) {
        let id = self.number(surface.wl_surface());
        self.act(id, Act::Fill(fill));
        if surface.is_initial_configure_sent() {
            surface.send_configure();
        }
    }
}

impl XdgDecorationHandler for State {
    fn new_decoration(&mut self, toplevel: ToplevelSurface) {
        self.bar_mode(&toplevel, Bar::ServerSide);
    }

    fn request_mode(&mut self, toplevel: ToplevelSurface, mode: Bar) {
        self.bar_mode(&toplevel, mode);
    }

    fn unset_mode(&mut self, toplevel: ToplevelSurface) {
        self.bar_mode(&toplevel, Bar::ServerSide);
    }
}

impl State {
    fn bar_mode(&mut self, toplevel: &ToplevelSurface, mode: Bar) {
        toplevel.with_pending_state(|state| state.decoration_mode = Some(mode));
        if toplevel.is_initial_configure_sent() {
            toplevel.send_pending_configure();
        }
        let id = self.number(toplevel.wl_surface());
        self.arrangement.bar(id, mode == Bar::ServerSide);
        self.changed = true;
    }
}

impl WlrLayerShellHandler for State {
    fn shell_state(&mut self) -> &mut WlrLayerShellState {
        &mut self.layer_shell
    }

    fn new_layer_surface(
        &mut self,
        surface: WlrLayerSurface,
        output: Option<WlOutput>,
        _: Layer,
        namespace: String,
    ) {
        let Some(monitor) = self.asked_monitor(output.as_ref()) else {
            return;
        };
        let panel = LayerSurface::new(surface, namespace);
        if let Err(why) = layer_map_for_output(&monitor.output).map_layer(&panel) {
            eprintln!("byard: a panel was not opened: {why}");
        }
    }

    fn new_popup(&mut self, _: WlrLayerSurface, popup: PopupSurface) {
        self.keep_on_screen(&popup);
    }

    fn layer_destroyed(&mut self, surface: WlrLayerSurface) {
        for monitor in &self.monitors {
            let mut map = layer_map_for_output(&monitor.output);
            let gone = map
                .layers()
                .find(|panel| panel.layer_surface() == &surface)
                .cloned();
            if let Some(gone) = gone {
                map.unmap_layer(&gone);
            }
        }
        self.closed(surface.wl_surface());
        self.measure();
    }
}

/// What of a menu is the menu, without the shadow round it: what its program says,
/// or all it drew when it says nothing. What an input method offers never does.
pub(super) fn menu_bounds(menu: &PopupKind) -> Rectangle<i32, Logical> {
    let said = match menu {
        PopupKind::Xdg(_) => menu.geometry(),
        PopupKind::InputMethod(_) => Rectangle::default(),
    };
    if said.size.is_empty() {
        bbox_from_surface_tree(menu.wl_surface(), (0, 0))
    } else {
        said
    }
}

smithay::delegate_xdg_shell!(State);
smithay::delegate_xdg_decoration!(State);
smithay::delegate_layer_shell!(State);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_offered_goes_under_the_line_and_over_it_at_the_bottom() {
        let screen = Rectangle::new((-100, -50).into(), (800, 600).into());
        let size = Size::from((300, 40));
        let of = |x, y| {
            let line = Rectangle::new((x, y).into(), (2, 20).into());
            let at = beside(line, size, screen);
            (at.x, at.y)
        };
        assert_eq!(of(10, 100), (10, 120));
        assert_eq!(of(10, 500), (10, 460));
        assert_eq!(of(600, 100), (400, 120), "whole at the right side");
        assert_eq!(of(-300, 100), (-100, 120), "and at the left one");
    }
}
