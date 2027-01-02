//! What the app is told of everything there is.

use std::collections::HashMap;

use smithay::desktop::layer_map_for_output;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::wayland::compositor::with_states;
use smithay::wayland::shell::wlr_layer::Layer;
use smithay::wayland::shell::xdg::XdgToplevelSurfaceData;

use super::{State, Toplevel};
use crate::arrange::{Look, Rect, ScreenId, Seen, SpaceSeen, WindowId};
use crate::scene::SurfaceId;
use crate::windows::{
    Desktop, HintInfo, LayerInfo, MenuInfo, ScreenInfo, SpaceInfo, WindowInfo, fill_name,
    sharing_name,
};

/// The room between two desktops while one goes and the other comes.
const BETWEEN: i32 = 60;

fn number(id: SurfaceId) -> i64 {
    i64::try_from(id).unwrap_or(i64::MAX)
}

/// What a program says of its window.
pub(super) struct Said {
    pub(super) title: String,
    pub(super) app: String,
    dialog: bool,
}

impl State {
    /// Everything there is, as the app is told.
    pub(super) fn describe(&self) -> Desktop {
        let spaces = self.describe_spaces();
        Desktop {
            windows: self.describe_windows(&spaces),
            menus: self.describe_menus(),
            layers: self.describe_panels(),
            outputs: Vec::clone(&self.outputs),
            screens: self
                .monitors
                .iter()
                .map(|monitor| ScreenInfo {
                    name: monitor.output.name(),
                    x: monitor.at.0.into(),
                    y: monitor.at.1.into(),
                    width: monitor.size.0.into(),
                    height: monitor.size.1.into(),
                    front: self.arrangement.front() == Some(monitor.id),
                })
                .collect(),
            hint: self.describe_hint(),
            sharing: sharing_name(self.arrangement.sharing()).to_string(),
            spread: self.arrangement.is_spread(),
            locked: self.is_locked(),
            supers: self.supers.times,
            super_held: self.supers.long,
            spaces,
        }
    }

    fn screen_name(&self, id: ScreenId) -> String {
        self.monitor(id)
            .map(|monitor| monitor.output.name())
            .unwrap_or_default()
    }

    fn describe_spaces(&self) -> Vec<SpaceInfo> {
        let spaces: Vec<SpaceSeen> = self.arrangement.spaces().collect();
        spaces
            .iter()
            .enumerate()
            .map(|(at, space)| {
                // They are in a row, and the screen is at the one it shows.
                let of_screen = |s: &&SpaceSeen| s.screen == space.screen;
                let place = spaces[..at].iter().filter(of_screen).count();
                let shown = spaces
                    .iter()
                    .filter(of_screen)
                    .position(|s| s.shown)
                    .unwrap_or_default();
                let wide = self.monitor(space.screen).map_or(0, |m| m.size.0) + BETWEEN;
                let steps = i64::try_from(place).unwrap_or_default()
                    - i64::try_from(shown).unwrap_or_default();
                SpaceInfo {
                    id: number(space.id),
                    screen: self.screen_name(space.screen),
                    place: i64::try_from(place + 1).unwrap_or_default(),
                    shown: space.shown,
                    sharing: sharing_name(space.sharing).to_string(),
                    slide: steps * i64::from(wide),
                }
            })
            .collect()
    }

    fn describe_windows(&self, spaces: &[SpaceInfo]) -> Vec<WindowInfo> {
        let seen: HashMap<WindowId, Seen> = self.arrangement.seen().into_iter().collect();
        let held = self.arrangement.held().map(|(held, _)| held);
        let mut windows: Vec<WindowInfo> = self
            .arrangement
            .ids()
            .into_iter()
            .filter_map(|id| self.describe_window(id, seen.get(&id), spaces))
            .collect();
        // What is in the hand is over them all.
        if let Some(held) = held
            && let Some(at) = windows.iter().position(|window| window.id == number(held))
        {
            windows[at..].rotate_left(1);
        }
        windows
    }

    fn describe_window(
        &self,
        id: WindowId,
        seen: Option<&Seen>,
        spaces: &[SpaceInfo],
    ) -> Option<WindowInfo> {
        let all = &self.arrangement;
        let space = all.space_of(id).map(number)?;
        let space = spaces.iter().find(|s| s.id == space)?;
        let said = self.said(id)?;
        let home = all.rect(id)?;
        let rect = seen.map_or(home, |seen| seen.rect);
        Some(WindowInfo {
            id: number(id),
            title: said.title,
            app: said.app,
            x: rect.x.into(),
            y: rect.y.into(),
            width: rect.w.into(),
            height: rect.h.into(),
            home_x: home.x.into(),
            home_y: home.y.into(),
            zoom: seen.map_or(1.0, |seen| seen.zoom),
            bar: all.bar_of(id).into(),
            look: match seen.map(|seen| seen.look) {
                None => "away",
                Some(Look::Own) => "own",
                Some(Look::Waiting) => "waiting",
                Some(Look::Spread) => "spread",
            }
            .to_string(),
            space: space.id,
            screen: String::from(space.screen.as_str()),
            slide: space.slide,
            active: all.active() == Some(id),
            floating: all.is_floating(id),
            loose: all.is_loose(id),
            above: all.is_above(id),
            hidden: all.is_hidden(id),
            held: all.held().is_some_and(|(held, _)| held == id),
            filling: fill_name(all.filling(id)).to_string(),
            dialog: said.dialog,
        })
    }

    /// What the program of a window says of it.
    pub(super) fn said(&self, id: WindowId) -> Option<Said> {
        let Toplevel { window, .. } = self.toplevels.get(&id)?;
        if let Some(window) = window.x11_surface() {
            return Some(Said {
                title: window.title(),
                app: window.class(),
                dialog: window.is_transient_for().is_some(),
            });
        }
        with_states(window.toplevel()?.wl_surface(), |states| {
            let data = states.data_map.get::<XdgToplevelSurfaceData>()?;
            let data = data.lock().ok()?;
            Some(Said {
                title: String::from(data.title.as_deref().unwrap_or_default()),
                app: String::from(data.app_id.as_deref().unwrap_or_default()),
                dialog: data.parent.is_some(),
            })
        })
    }

    fn id_of(&self, surface: &WlSurface) -> Option<i64> {
        self.roots
            .iter()
            .find(|(_, root)| *root == surface)
            .map(|(id, _)| number(*id))
    }

    fn describe_menus(&self) -> Vec<MenuInfo> {
        self.menus()
            .into_iter()
            .filter_map(|(surface, rect)| {
                Some(MenuInfo {
                    id: self.id_of(&surface)?,
                    x: rect.loc.x.into(),
                    y: rect.loc.y.into(),
                    width: rect.size.w.into(),
                    height: rect.size.h.into(),
                })
            })
            .collect()
    }

    fn describe_panels(&self) -> Vec<LayerInfo> {
        let mut panels = Vec::new();
        for monitor in &self.monitors {
            let map = layer_map_for_output(&monitor.output);
            for layer in [Layer::Background, Layer::Bottom, Layer::Top, Layer::Overlay] {
                panels.extend(map.layers_on(layer).filter_map(|panel| {
                    let place = map.layer_geometry(panel)?;
                    Some(LayerInfo {
                        id: self.id_of(panel.wl_surface())?,
                        layer: match layer {
                            Layer::Background => "background",
                            Layer::Bottom => "bottom",
                            Layer::Top => "top",
                            Layer::Overlay => "overlay",
                        }
                        .to_string(),
                        namespace: panel.namespace().to_string(),
                        screen: monitor.output.name(),
                        x: (monitor.at.0 + place.loc.x).into(),
                        y: (monitor.at.1 + place.loc.y).into(),
                        width: place.size.w.into(),
                        height: place.size.h.into(),
                    })
                }));
            }
        }
        panels.extend(self.covers().filter_map(|(screen, _, cover)| {
            let monitor = self.monitor(screen)?;
            Some(LayerInfo {
                id: self.id_of(cover)?,
                layer: "lock".to_string(),
                namespace: String::new(),
                screen: monitor.output.name(),
                x: monitor.at.0.into(),
                y: monitor.at.1.into(),
                width: monitor.size.0.into(),
                height: monitor.size.1.into(),
            })
        }));
        panels
    }

    /// Where a window goes when it is let go, or when what a person looks at is
    /// chosen for it.
    fn describe_hint(&self) -> HintInfo {
        let preview = || {
            let (id, fill) = self.preview?;
            self.arrangement.would_be(id, fill)
        };
        let Some(Rect { x, y, w, h }) = self.arrangement.hint().or_else(preview) else {
            return HintInfo::default();
        };
        HintInfo {
            shown: true,
            x: x.into(),
            y: y.into(),
            width: w.into(),
            height: h.into(),
        }
    }
}
