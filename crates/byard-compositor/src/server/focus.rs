//! Who has the pointer and the keyboard, and what a person does with them.

use byard::render::KeyModifiers;
use smithay::backend::input::{Axis, AxisSource, ButtonState, KeyState, Keycode};
use smithay::desktop::utils::under_from_surface_tree;
use smithay::desktop::{PopupManager, WindowSurfaceType, layer_map_for_output};
use smithay::input::keyboard::{FilterResult, Layout};
use smithay::input::pointer::{AxisFrame, ButtonEvent, MotionEvent};
use smithay::input::touch;
use smithay::reexports::wayland_server::Resource;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{IsAlive, Logical, Point, SERIAL_COUNTER};
use smithay::wayland::compositor::get_parent;
use smithay::wayland::seat::WaylandFocus as _;
use smithay::wayland::shell::wlr_layer::{KeyboardInteractivity, Layer as Panels};
use smithay::xwayland::X11Surface;

use super::State;
use super::target::Target;
use crate::arrange::{Edges, Fill, Look, WindowId};
use crate::input::{self, XKB_FIRST};
use crate::scene::{Act, Gesture, SurfaceId};

/// What Linux counts as one click of a wheel.
const CLICK: f32 = 120.0;
/// How far a click of a wheel scrolls, in the pixels other compositors give.
const CLICK_PIXELS: f64 = 15.0;

type Place = (Target, Point<f64, Logical>);

impl State {
    /// Passes on what the pointer did on the surface `on`, or on nothing.
    pub(super) fn pointer(
        &mut self,
        on: Option<SurfaceId>,
        local: (f32, f32),
        at: (f32, f32),
        gesture: Gesture,
        finger: Option<u32>,
        time: u32,
    ) {
        self.stirred();
        if matches!(gesture, Gesture::Press(_) | Gesture::Scroll { .. }) {
            self.supers.used();
        }
        // With the session locked only what covers the screen is there.
        let on = on.filter(|id| !self.is_locked() || self.is_cover(*id));
        if let Some(finger) = finger {
            self.touch(on, local, at, gesture, finger, time);
            return;
        }
        if self.pulled(at, gesture) {
            return;
        }
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        let at = Point::<f64, Logical>::from((f64::from(at.0), f64::from(at.1)));
        if let Some(screen) = self.monitor_at(at).map(|monitor| monitor.id) {
            self.arrangement.use_screen(screen);
        }
        let serial = SERIAL_COUNTER.next_serial();
        let under = match gesture {
            Gesture::Leave => None,
            // What is dragged goes to whatever is under it, and not to where the
            // drag began, which is who has the pointer.
            _ if self.scene.dragged().is_some() => self.under(at),
            _ => on.and_then(|id| {
                self.inside(
                    id,
                    Point::from((f64::from(local.0), f64::from(local.1))),
                    at,
                )
            }),
        };
        if let Gesture::Press(_) = gesture
            && !pointer.is_grabbed()
        {
            self.pressed_on(on);
        }
        let location = at;
        self.under_pointer.clone_from(&under);
        pointer.motion(
            self,
            under,
            &MotionEvent {
                location,
                serial,
                time,
            },
        );
        match gesture {
            Gesture::Move | Gesture::Leave => {}
            Gesture::Press(button) | Gesture::Release(button) => {
                let state = if matches!(gesture, Gesture::Press(_)) {
                    ButtonState::Pressed
                } else {
                    ButtonState::Released
                };
                pointer.button(
                    self,
                    &ButtonEvent {
                        serial,
                        time,
                        button: input::button_code(button),
                        state,
                    },
                );
            }
            Gesture::Scroll { dx, dy, fine } => {
                let frame = scrolled((dx, dy), fine, time);
                pointer.axis(self, frame);
            }
        }
        pointer.frame(self);
        self.mind_grip();
    }

    /// Passes on what a finger did.
    fn touch(
        &mut self,
        on: Option<SurfaceId>,
        local: (f32, f32),
        at: (f32, f32),
        gesture: Gesture,
        finger: u32,
        time: u32,
    ) {
        let Some(touch) = self.seat.get_touch() else {
            return;
        };
        let location = Point::<f64, Logical>::from((f64::from(at.0), f64::from(at.1)));
        let local = Point::from((f64::from(local.0), f64::from(local.1)));
        let under = on
            .and_then(|id| self.inside(id, local, location))
            .and_then(|(target, corner)| Some((target.wl_surface()?.into_owned(), corner)));
        let slot = Some(finger).into();
        match gesture {
            Gesture::Press(_) => {
                self.pressed_on(on);
                let serial = SERIAL_COUNTER.next_serial();
                let down = touch::DownEvent {
                    slot,
                    location,
                    serial,
                    time,
                };
                touch.down(self, under, &down);
            }
            Gesture::Move => {
                let motion = touch::MotionEvent {
                    slot,
                    location,
                    time,
                };
                touch.motion(self, under, &motion);
            }
            Gesture::Release(_) => {
                let serial = SERIAL_COUNTER.next_serial();
                touch.up(self, &touch::UpEvent { slot, serial, time });
            }
            Gesture::Leave | Gesture::Scroll { .. } => return,
        }
        touch.frame(self);
    }

    /// Goes on with a pull that a program asked for. Whether the gesture was of it.
    fn pulled(&mut self, at: (f32, f32), gesture: Gesture) -> bool {
        let Some(from) = self.pulled_from else {
            return false;
        };
        let Gesture::Release(button) = gesture else {
            self.pull(f64::from(at.0 - from.0), f64::from(at.1 - from.1));
            return true;
        };
        self.release();
        // The press was of a program that has no pointer now, so this is only for
        // the count of the buttons that are down.
        if let Some(pointer) = self.seat.get_pointer() {
            pointer.button(
                self,
                &ButtonEvent {
                    serial: SERIAL_COUNTER.next_serial(),
                    time: crate::view::now(),
                    button: input::button_code(button),
                    state: ButtonState::Released,
                },
            );
            pointer.frame(self);
        }
        true
    }

    /// Pulls the window that is held so far from where it was taken.
    #[allow(clippy::cast_possible_truncation)]
    pub(super) fn pull(&mut self, dx: f64, dy: f64) {
        self.arrangement.pull(dx.round() as i32, dy.round() as i32);
        self.rearranged();
    }

    /// Lets go of the window that is held.
    pub(super) fn release(&mut self) {
        self.pulled_from = None;
        self.arrangement.release();
        self.rearranged();
    }

    /// The surface at a place inside of the tree `id`, and where its corner is on
    /// the screen: wherever the app draws it, and not where it would be.
    fn inside(
        &self,
        id: SurfaceId,
        local: Point<f64, Logical>,
        at: Point<f64, Logical>,
    ) -> Option<Place> {
        let root = self.roots.get(&id)?;
        let local = local + self.origin(root).to_f64();
        let (surface, corner) =
            under_from_surface_tree(root, local, (0, 0), WindowSurfaceType::ALL)?;
        Some((Target::Surface(surface), at - (local - corner.to_f64())))
    }

    /// The surface at a place on the screen, with everything where it goes.
    fn under(&self, at: Point<f64, Logical>) -> Option<Place> {
        if self.is_locked() {
            return None;
        }
        let here = |root: &WlSurface, corner: Point<i32, Logical>| {
            let corner = corner - self.origin(root);
            under_from_surface_tree(root, at, corner, WindowSurfaceType::ALL)
                .map(|(surface, corner)| (Target::Surface(surface), corner.to_f64()))
        };
        let menus = self.menus();
        if let Some(found) = menus
            .iter()
            .rev()
            .find_map(|(surface, rect)| here(surface, rect.loc))
        {
            return Some(found);
        }
        let panels = |layers: [Panels; 2]| {
            let monitor = self.monitor_at(at)?;
            let map = layer_map_for_output(&monitor.output);
            layers.into_iter().find_map(|layer| {
                map.layers_on(layer).rev().find_map(|panel| {
                    let corner = monitor.rect().loc + map.layer_geometry(panel)?.loc;
                    here(panel.wl_surface(), corner)
                })
            })
        };
        panels([Panels::Overlay, Panels::Top])
            .or_else(|| {
                let (id, rect) = self.arrangement.at(at.x, at.y)?;
                here(self.roots.get(&id)?, (rect.x, rect.y).into())
            })
            .or_else(|| panels([Panels::Bottom, Panels::Background]))
    }

    /// A press gives the keyboard to the window or the panel it is on.
    fn pressed_on(&mut self, on: Option<SurfaceId>) {
        let Some(id) = on else { return };
        if self.toplevels.contains_key(&id) {
            self.act(id, Act::Focus);
            return;
        }
        let Some(root) = self.roots.get(&id) else {
            return;
        };
        let takes_keys = self.monitor_of_panel(root).is_some_and(|monitor| {
            layer_map_for_output(&monitor.output)
                .layer_for_surface(root, WindowSurfaceType::TOPLEVEL)
                .is_some_and(smithay::desktop::LayerSurface::can_receive_keyboard_focus)
        });
        if takes_keys {
            self.panel = Some(WlSurface::clone(root));
            self.give_keyboard();
        }
    }

    /// Does to a window what a person asked.
    pub(super) fn act(&mut self, id: WindowId, act: Act) {
        let Some(toplevel) = self.toplevels.get_mut(&id) else {
            return;
        };
        let all = &mut self.arrangement;
        match act {
            Act::Focus => {
                if all.active() == Some(id) && self.panel.is_none() && !all.is_spread() {
                    return;
                }
                self.panel = None;
                all.focus(id);
            }
            Act::Close => {
                if let Some(window) = toplevel.window.toplevel() {
                    window.send_close();
                } else if let Some(window) = toplevel.window.x11_surface()
                    && let Err(why) = window.close()
                {
                    eprintln!("byard: a window of X11 was not asked to close: {why}");
                }
                return;
            }
            Act::Promote => all.promote(id),
            Act::Fill(fill) => all.fill(id, fill),
            Act::Toggle(fill) => {
                let now = all.filling(id);
                all.fill(id, if now == fill { Fill::Place } else { fill });
            }
            Act::Hold(edges, at) => {
                if !all.hold(id, edges, at) {
                    return;
                }
                toplevel.sized |= edges.is_some();
            }
            Act::Hide => all.hide(id),
            Act::Send(space) => all.send(id, space),
            Act::Shift(side) => all.shift(id, side),
            Act::Turn => all.turn(id),
            Act::Loosen => all.loosen(id, !all.is_loose(id)),
            Act::Raise => all.raise(id, !all.is_above(id)),
            Act::Bring => {
                self.panel = None;
                all.bring(id);
            }
        }
        self.rearranged();
    }

    /// The surface at the bottom of the tree that `surface` is in.
    #[allow(clippy::unused_self)]
    pub(super) fn root_of(&self, surface: &WlSurface) -> WlSurface {
        let mut root = WlSurface::clone(surface);
        while let Some(parent) = get_parent(&root) {
            root = parent;
        }
        root
    }

    /// Passes on a key to who has the keyboard.
    pub(super) fn key(&mut self, code: u32, pressed: bool, mods: KeyModifiers, time: u32) {
        self.stirred();
        let Some(keyboard) = self.seat.get_keyboard() else {
            return;
        };
        let held: Vec<u32> = keyboard
            .pressed_keys()
            .into_iter()
            .map(|key| key.raw() - XKB_FIRST)
            .filter(|held| *held != code)
            .collect();
        if !input::is_modifier(code) {
            for old in input::stale(held.iter().copied(), mods) {
                self.press(old, false, time);
            }
        }
        let was = keyboard
            .pressed_keys()
            .contains(&Keycode::new(code + XKB_FIRST));
        // The end of a press that was the app's, or one told twice.
        if was != pressed {
            self.press(code, pressed, time);
        }
    }

    fn press(&mut self, code: u32, pressed: bool, time: u32) {
        let Some(keyboard) = self.seat.get_keyboard() else {
            return;
        };
        let key = if pressed {
            KeyState::Pressed
        } else {
            KeyState::Released
        };
        keyboard.input::<(), _>(
            self,
            Keycode::new(code + XKB_FIRST),
            key,
            SERIAL_COUNTER.next_serial(),
            time,
            |_, _, _| FilterResult::Forward,
        );
    }

    /// The keyboard has other keys.
    pub(super) fn keymap(&mut self, keymap: String) {
        self.let_go_of_keys();
        if let Some(keyboard) = self.seat.get_keyboard()
            && let Err(why) = keyboard.set_keymap_from_string(self, keymap)
        {
            eprintln!("byard: the keyboard keeps the keys it had: {why:?}");
        }
    }

    /// Another of its layouts is in use.
    pub(super) fn layout(&mut self, layout: u32) {
        if let Some(keyboard) = self.seat.get_keyboard() {
            keyboard.with_xkb_state(self, |mut xkb| xkb.set_layout(Layout(layout)));
        }
    }

    /// The keyboard went to another program of the session this one is in.
    pub(super) fn let_go_of_keys(&mut self) {
        self.lose_super();
        let Some(keyboard) = self.seat.get_keyboard() else {
            return;
        };
        for key in keyboard.pressed_keys() {
            self.press(key.raw() - XKB_FIRST, false, crate::view::now());
        }
    }

    /// Gives the keyboard to who is to have it: a panel that wants all of it, the
    /// panel that was pressed, or the window in front.
    pub(super) fn give_keyboard(&mut self) {
        self.panel.take_if(|panel| !panel.alive());
        if self.is_locked() {
            self.focus_keyboard(self.front_cover().map(Target::Surface));
            return;
        }
        let demands = [Panels::Overlay, Panels::Top]
            .into_iter()
            .find_map(|layer| self.demanding(layer));
        let to = demands
            .or_else(|| Option::clone(&self.panel))
            .map(Target::Surface)
            .or_else(|| self.target_of(self.arrangement.active()?));
        self.focus_keyboard(to);
    }

    fn focus_keyboard(&mut self, to: Option<Target>) {
        let Some(keyboard) = self.seat.get_keyboard() else {
            return;
        };
        // A menu that is open has it until it closes, unless nothing but what covers
        // the screen is there.
        if keyboard.is_grabbed() && self.is_locked() {
            keyboard.unset_grab(self);
        }
        if !keyboard.is_grabbed() && keyboard.current_focus() != to {
            keyboard.set_focus(self, to, SERIAL_COUNTER.next_serial());
        }
    }

    /// The panel of a layer that wants all that is typed.
    fn demanding(&self, layer: Panels) -> Option<WlSurface> {
        self.monitors.iter().find_map(|monitor| {
            layer_map_for_output(&monitor.output)
                .layers_on(layer)
                .rev()
                .find(|panel| {
                    panel.cached_state().keyboard_interactivity == KeyboardInteractivity::Exclusive
                        && self.is_shown(panel.wl_surface())
                })
                .map(|panel| WlSurface::clone(panel.wl_surface()))
        })
    }

    /// What has the keyboard when a window has it.
    fn target_of(&self, id: WindowId) -> Option<Target> {
        let toplevel = self.toplevels.get(&id)?;
        match toplevel.window.x11_surface() {
            Some(window) => Some(Target::X11(X11Surface::clone(window))),
            None => self.roots.get(&id).cloned().map(Target::Surface),
        }
    }

    /// Whether the surface is at the bottom of a tree that the app is shown.
    fn is_shown(&self, surface: &WlSurface) -> bool {
        self.roots.values().any(|root| root == surface)
    }

    /// The menus that are open and where each is, from the back to the front.
    pub(super) fn menus(&self) -> Vec<(WlSurface, smithay::utils::Rectangle<i32, Logical>)> {
        let mut menus = Vec::new();
        let mut of = |parent: &WlSurface, corner: Point<i32, Logical>| {
            let first = menus.len();
            for (menu, at) in PopupManager::popups_for_surface(parent) {
                let size = super::shells::menu_bounds(&menu).size;
                // One that has drawn nothing yet has no size, and is not there.
                if size.is_empty() {
                    continue;
                }
                menus.push((
                    WlSurface::clone(menu.wl_surface()),
                    smithay::utils::Rectangle::new(corner + at, size),
                ));
            }
            // They come with the last one first.
            menus[first..].reverse();
        };
        for (id, seen) in self.arrangement.seen() {
            if let Some(root) = self.roots.get(&id).filter(|_| seen.look == Look::Own) {
                of(root, (seen.rect.x, seen.rect.y).into());
            }
        }
        for monitor in &self.monitors {
            let map = layer_map_for_output(&monitor.output);
            for panel in map.layers() {
                if let Some(place) = map.layer_geometry(panel) {
                    of(panel.wl_surface(), monitor.rect().loc + place.loc);
                }
            }
        }
        menus.extend(self.x11.menus().map(|(_, menu, place)| (menu, place)));
        menus
    }

    /// Takes the pointer from the program that has it, to pull its window.
    pub(super) fn begin_pull(&mut self, surface: &WlSurface, edges: Option<Edges>) {
        let id = self.number(surface);
        let from = self.scene.pointer_at();
        #[allow(clippy::cast_possible_truncation)]
        let at = from.map_or((0, 0), |(x, y)| (x.round() as i32, y.round() as i32));
        self.act(id, Act::Hold(edges, at));
        if self.arrangement.held().is_none_or(|(held, _)| held != id) {
            return;
        }
        self.pulled_from = from;
        if let Some(pointer) = self.seat.get_pointer() {
            let serial = SERIAL_COUNTER.next_serial();
            let time = crate::view::now();
            pointer.unset_grab(self, serial, time);
            let location = pointer.current_location();
            pointer.motion(
                self,
                None,
                &MotionEvent {
                    location,
                    serial,
                    time,
                },
            );
            pointer.frame(self);
        }
    }

    /// Whether `serial` is of a press that a program had on one of its surfaces and
    /// that is still down, which is when it may pull a window.
    pub(super) fn is_pressed(&self, surface: &WlSurface, serial: smithay::utils::Serial) -> bool {
        self.seat.get_pointer().is_some_and(|pointer| {
            pointer.has_grab(serial)
                && pointer
                    .grab_start_data()
                    .and_then(|start| start.focus)
                    .is_some_and(|(focus, _)| focus.same_client_as(&surface.id()))
        })
    }
}

/// A scroll as Wayland tells it. Byard counts what is under as more to see, and
/// Wayland how far the wheel went, which are opposite.
#[allow(clippy::cast_possible_truncation)]
fn scrolled((dx, dy): (f32, f32), fine: bool, time: u32) -> AxisFrame {
    let mut frame = AxisFrame::new(time).source(if fine {
        AxisSource::Finger
    } else {
        AxisSource::Wheel
    });
    for (axis, by) in [(Axis::Horizontal, -dx), (Axis::Vertical, -dy)] {
        if by == 0.0 {
            continue;
        }
        frame = if fine {
            frame.value(axis, f64::from(by))
        } else {
            frame
                .v120(axis, (by * CLICK).round() as i32)
                .value(axis, f64::from(by) * CLICK_PIXELS)
        };
    }
    frame
}

#[cfg(test)]
mod tests {
    use super::scrolled;

    #[test]
    fn a_wheel_scrolls_by_clicks_and_a_finger_by_pixels() {
        let wheel = scrolled((0.0, -1.0), false, 0);
        assert_eq!(wheel.v120, Some((0, 120)));
        assert!((wheel.axis.1 - 15.0).abs() < f64::EPSILON);
        let finger = scrolled((3.0, 0.0), true, 0);
        assert_eq!(finger.v120, None);
        assert!((finger.axis.0 + 3.0).abs() < f64::EPSILON);
    }
}
