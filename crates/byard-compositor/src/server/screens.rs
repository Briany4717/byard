//! The screens that programs see, and what each has of the windows.

use smithay::desktop::layer_map_for_output;
use smithay::output::{Mode, Output, PhysicalProperties, Scale, Subpixel};
use smithay::reexports::wayland_server::DisplayHandle;
use smithay::reexports::wayland_server::backend::GlobalId;
use smithay::reexports::wayland_server::protocol::wl_output::WlOutput;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point, Rectangle, Transform};

use super::State;
use crate::arrange::{Rect, ScreenId, WindowId};

/// What a screen is called when the app gives it no name.
pub(crate) const UNNAMED: &str = "Byard-1";

/// A screen, as the app said it is.
pub(super) struct Monitor {
    pub(super) id: ScreenId,
    pub(super) output: Output,
    global: GlobalId,
    /// Where it is among all.
    pub(super) at: (i32, i32),
    pub(super) size: (i32, i32),
    /// It is not there, and windows wait on it because there is no other.
    gone: bool,
}

impl Monitor {
    pub(super) fn rect(&self) -> Rectangle<i32, Logical> {
        Rectangle::new(self.at.into(), self.size.into())
    }
}

impl State {
    /// Has the screens that the app is told to draw on there before it does.
    pub(super) fn expect_screens(&mut self) {
        let outputs = std::mem::take(&mut self.outputs);
        for output in &outputs {
            let whole = |side: i64| i32::try_from(side).unwrap_or_default();
            let at = (whole(output.x), whole(output.y));
            #[allow(clippy::cast_precision_loss)]
            let size = (output.width as f32, output.height as f32);
            self.set_screen(&output.name, at, size, 1.0);
        }
        self.outputs = outputs;
    }

    /// A screen came, or has another place, size or scale.
    #[allow(clippy::cast_possible_truncation)]
    pub(super) fn set_screen(&mut self, name: &str, at: (i32, i32), size: (f32, f32), scale: f64) {
        let size = (size.0.round() as i32, size.1.round() as i32);
        let name = if name.is_empty() { UNNAMED } else { name };
        let known = self.monitors.iter().position(|m| m.output.name() == name);
        let place = known.unwrap_or_else(|| self.add_screen(name));
        let monitor = &mut self.monitors[place];
        monitor.at = at;
        monitor.size = size;
        monitor.output.change_current_state(
            None,
            Some(Transform::Normal),
            Some(Scale::Fractional(scale)),
            Some(at.into()),
        );
        self.tell_mode();
        layer_map_for_output(&self.monitors[place].output).arrange();
        self.measure();
        self.tell_scales();
    }

    /// Puts in a screen, and says where it is among them.
    fn add_screen(&mut self, name: &str) -> usize {
        // The one that windows wait on is this one now, with what is on it.
        if let Some(place) = self.monitors.iter().position(|m| m.gone) {
            let waited = &mut self.monitors[place];
            let new = Monitor::new(&self.display, waited.id, name);
            let old = std::mem::replace(waited, new);
            self.leave_screen(&old);
            return place;
        }
        let id = self.next_screen;
        self.next_screen += 1;
        self.monitors.push(Monitor::new(&self.display, id, name));
        self.monitors.len() - 1
    }

    /// A screen is gone.
    pub(super) fn drop_screen(&mut self, name: &str) {
        let name = if name.is_empty() { UNNAMED } else { name };
        let Some(place) = self.monitors.iter().position(|m| m.output.name() == name) else {
            return;
        };
        if self.monitors.len() == 1 {
            // Programs wait on the last one until another comes.
            self.monitors[place].gone = true;
            return;
        }
        let gone = self.monitors.remove(place);
        self.leave_screen(&gone);
        self.arrangement.drop_screen(gone.id);
        self.measure();
        self.tell_scales();
    }

    /// Tells programs that a screen is not there.
    fn leave_screen(&mut self, gone: &Monitor) {
        for surface in self.roots.values() {
            gone.output.leave(surface);
        }
        let panels: Vec<_> = layer_map_for_output(&gone.output)
            .layers()
            .cloned()
            .collect();
        for panel in panels {
            panel.layer_surface().send_close();
        }
        self.display
            .remove_global::<Self>(GlobalId::clone(&gone.global));
    }

    /// Tells programs the pixels of each screen and how often it is drawn.
    #[allow(clippy::cast_possible_truncation)]
    pub(super) fn tell_mode(&self) {
        for monitor in &self.monitors {
            let output = &monitor.output;
            let scale = output.current_scale().fractional_scale();
            let pixels = |side: i32| (f64::from(side) * scale).round() as i32;
            let mode = Mode {
                size: (pixels(monitor.size.0), pixels(monitor.size.1)).into(),
                refresh: self.refresh,
            };
            if let Some(old) = output.current_mode().filter(|old| *old != mode) {
                output.delete_mode(old);
            }
            output.change_current_state(Some(mode), None, None, None);
            output.set_preferred(mode);
        }
    }

    /// Works out the room for windows from the panels and what the app keeps.
    pub(super) fn measure(&mut self) {
        for monitor in &self.monitors {
            let (x, y) = monitor.at;
            let (w, h) = monitor.size;
            let zone = layer_map_for_output(&monitor.output).non_exclusive_zone();
            let [left, top, right, bottom] = self.reserved;
            let near = (zone.loc.x.max(left), zone.loc.y.max(top));
            let far = (
                (zone.loc.x + zone.size.w).min(w - right),
                (zone.loc.y + zone.size.h).min(h - bottom),
            );
            let smaller = self.arrangement.set_screen(
                monitor.id,
                Rect::new(x, y, w, h),
                Rect::new(
                    x + near.0,
                    y + near.1,
                    (far.0 - near.0).max(1),
                    (far.1 - near.1).max(1),
                ),
            );
            for id in smaller {
                if let Some(toplevel) = self.toplevels.get_mut(&id) {
                    toplevel.sized = true;
                }
            }
        }
        self.rearranged();
    }

    pub(super) fn monitor(&self, id: ScreenId) -> Option<&Monitor> {
        self.monitors.iter().find(|m| m.id == id)
    }

    /// The screen in use, where what says no other goes.
    pub(super) fn front_monitor(&self) -> Option<&Monitor> {
        let front = self.arrangement.front();
        front
            .and_then(|id| self.monitor(id))
            .or_else(|| self.monitors.first())
    }

    /// The screen a program named, or the one in use.
    pub(super) fn asked_monitor(&self, output: Option<&WlOutput>) -> Option<&Monitor> {
        let asked = output.and_then(Output::from_resource);
        asked
            .and_then(|output| self.monitors.iter().find(|m| m.output == output))
            .or_else(|| self.front_monitor())
    }

    /// The screen a point is on.
    pub(super) fn monitor_at(&self, at: Point<f64, Logical>) -> Option<&Monitor> {
        self.monitors
            .iter()
            .find(|m| m.rect().to_f64().contains(at))
    }

    /// The screen of a window.
    pub(super) fn monitor_of(&self, id: WindowId) -> Option<&Monitor> {
        let space = self.arrangement.space_of(id)?;
        let screen = self.arrangement.spaces().find(|s| s.id == space)?.screen;
        self.monitor(screen)
    }

    /// The screen whose panel a surface is.
    pub(super) fn monitor_of_panel(&self, surface: &WlSurface) -> Option<&Monitor> {
        self.monitors.iter().find(|m| {
            layer_map_for_output(&m.output)
                .layers()
                .any(|panel| panel.wl_surface() == surface)
        })
    }

    /// Tells the windows that went to another screen.
    pub(super) fn tell_moved(&mut self) {
        let moved: Vec<(WindowId, Option<ScreenId>)> = self
            .toplevels
            .iter()
            .filter(|(_, toplevel)| toplevel.mapped)
            .map(|(id, toplevel)| (*id, toplevel.on, self.monitor_of(*id).map(|m| m.id)))
            .filter(|(_, was, now)| was != now)
            .map(|(id, _, now)| (id, now))
            .collect();
        for (id, now) in moved {
            if let Some(toplevel) = self.toplevels.get_mut(&id) {
                toplevel.on = now;
            }
            if let Some(root) = self.roots.get(&id) {
                self.tell_scale(id, root);
            }
        }
    }

    /// Tells every tree the scale of the screen it is on.
    pub(super) fn tell_scales(&mut self) {
        let roots: Vec<(WindowId, WlSurface)> = self
            .roots
            .iter()
            .map(|(id, root)| (*id, WlSurface::clone(root)))
            .collect();
        for (id, root) in roots {
            self.tell_scale(id, &root);
        }
    }
}

impl Monitor {
    fn new(display: &DisplayHandle, id: ScreenId, name: &str) -> Self {
        let output = Output::new(
            name.to_string(),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: "Byard".to_string(),
                model: name.to_string(),
            },
        );
        let global = output.create_global::<State>(display);
        Self {
            id,
            output,
            global,
            at: (0, 0),
            size: (0, 0),
            gone: false,
        }
    }
}
