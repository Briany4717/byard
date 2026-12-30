//! Surface-local placement and lifetime of registered OS views.
use byard_core::{
    Engine, SurfaceId,
    bridge::HostValue,
    frame::{Rect, RenderFrame},
    relay::{InputSender, PlatformChangeSender, WakeHub, WakeSlot},
    render::{
        Placement, PlatformClip, PlatformEmitter, PlatformViewChange as Change, PlatformViewId,
        platform,
    },
};
use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
};

/// One ordered call to the OS view on the receiving surface.
pub struct PlatformCommand {
    /// Success and failure handlers for a Rust widget, in that order.
    pub native: Option<[Option<usize>; 2]>,
    /// Byld anchor.
    pub anchor: &'static str,
    /// Declared method.
    pub name: &'static str,
    /// Arguments in source order.
    pub args: Vec<HostValue>,
}

pub(super) struct Leaf {
    pub events: Vec<(String, usize)>,
    pub key: usize,
    pub name: String,
    pub anchor: Option<String>,
    pub values: Vec<(String, HostValue)>,
}
impl Leaf {
    pub fn access_label(&self) -> String {
        match &self.anchor {
            Some(anchor) => format!("platform view {} {anchor:?}", self.name),
            None => format!("platform view {}", self.name),
        }
    }
}

#[derive(Clone)]
pub(super) struct Channels {
    tx: PlatformChangeSender,
    input: InputSender,
    hub: Arc<WakeHub>,
    next: Arc<AtomicU32>,
}
pub(super) fn channels(
    engine: &mut Engine,
    presenter: Option<crate::PlatformViewsShared>,
) -> Option<Channels> {
    engine.set_platform_presenter(Box::new(presenter?));
    Some(Channels {
        tx: engine.platform_change_sender(),
        input: engine.input_sender(),
        hub: engine.view_wake_hub(),
        next: Arc::default(),
    })
}
struct Mounted {
    id: PlatformViewId,
    wake: Arc<WakeSlot>,
    sent: Vec<(String, HostValue)>,
    tx: PlatformChangeSender,
    placement: Option<Placement>,
    seen: bool,
}
impl Drop for Mounted {
    fn drop(&mut self) {
        self.tx.send(Change::Destroy { view: self.id });
    }
}
impl Channels {
    fn mount(&self, name: &str, surface: SurfaceId) -> Mounted {
        let id = PlatformViewId::new(self.next.fetch_add(1, Ordering::Relaxed));
        let wake = Arc::new(WakeSlot::new());
        self.tx.send(Change::Create {
            view: id,
            name: name.to_owned(),
            surface,
            wake: self.hub.wake_for(&wake),
            emitter: PlatformEmitter::new(id, surface, self.input.clone()),
        });
        Mounted {
            id,
            wake,
            sent: Vec::new(),
            tx: self.tx.clone(),
            placement: None,
            seen: false,
        }
    }
}

#[derive(Default)]
pub(super) struct Views {
    pub channels: Option<Channels>,
    live: HashMap<usize, Mounted>,
}
impl Views {
    #[allow(clippy::too_many_arguments)]
    pub fn paint(
        &mut self,
        leaf: &Leaf,
        surface: SurfaceId,
        frame: &mut RenderFrame,
        rect: Rect,
        opacity: f32,
        ink: [f32; 4],
        family: Option<&Arc<str>>,
    ) -> Option<PlatformViewId> {
        let clip = frame.current_clip().map(|c| PlatformClip {
            rect: c.rect,
            radii: c.corner_radii(),
        });
        let mounted = self
            .channels
            .as_ref()
            .filter(|_| platform::info(&leaf.name).is_some())
            .map(|host| {
                self.live
                    .entry(leaf.key)
                    .or_insert_with(|| host.mount(&leaf.name, surface))
            });
        let view = mounted.as_ref().map(|m| m.id);
        let mut place = Placement::new(view.unwrap_or(PlatformViewId::new(0)), rect);
        place.clip = clip;
        place.visible = rect.width > 0. && rect.height > 0.;
        place.opacity = opacity;
        if let Some(m) = mounted {
            m.seen = true;
            let _ = m.wake.take_dirty();
            if m.sent != leaf.values {
                for (name, value) in &leaf.values {
                    if !m.sent.iter().any(|(n, v)| n == name && v == value) {
                        m.tx.send(Change::Props {
                            view: m.id,
                            name: name.to_owned(),
                            value: value.clone(),
                        });
                    }
                }
                m.sent.clone_from(&leaf.values);
            }
            if m.placement.as_ref() != Some(&place) {
                m.placement = Some(place.clone());
                frame.push_placement(place);
            }
        } else if place.is_shown() {
            let mut lines = platform::placeholder_lines(&leaf.name, leaf.anchor.as_deref());
            for (name, value) in &leaf.values {
                if let HostValue::Str(s) = value {
                    lines.push(format!("{name}: {s}"));
                }
            }
            platform::paint_placeholder(
                frame,
                place.visible_rect(),
                lines,
                ink,
                opacity,
                family.cloned(),
            );
        }
        view
    }

    pub fn handler(
        &self,
        tree: &super::scene::Tree,
        id: PlatformViewId,
        event: &str,
    ) -> Option<usize> {
        let leaf = tree
            .extras
            .iter()
            .filter_map(|e| e.platform.as_ref())
            .find(|leaf| self.live.get(&leaf.key).is_some_and(|view| view.id == id))?;
        leaf.events
            .iter()
            .find(|(name, _)| name == event)
            .map(|(_, action)| *action)
    }
    pub fn command(&self, tree: &super::scene::Tree, command: PlatformCommand) {
        let Some(view) = tree
            .extras
            .iter()
            .filter_map(|e| e.platform.as_ref())
            .filter(|leaf| leaf.anchor.as_deref() == Some(command.anchor))
            .find_map(|leaf| self.live.get(&leaf.key))
        else {
            return;
        };
        view.tx.send(Change::Command {
            view: view.id,
            name: command.name.to_owned(),
            args: HostValue::List(command.args),
        });
    }

    pub fn dirty(&self) -> bool {
        self.live.values().any(|view| view.wake.is_dirty())
    }
    pub fn sweep(&mut self, tree: &super::scene::Tree, frame: &mut RenderFrame) {
        self.live.retain(|key, m| {
            if std::mem::take(&mut m.seen) {
                return true;
            }
            if !tree
                .extras
                .iter()
                .any(|e| e.platform.as_ref().is_some_and(|leaf| leaf.key == *key))
            {
                return false;
            }
            // A culled leaf keeps its OS instance but must leave the screen.
            if let Some(place) = &mut m.placement
                && place.visible
            {
                place.visible = false;
                frame.push_placement(place.clone());
            }
            true
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aot::scene::{Extra, Tree};
    use byard_core::render::{
        Host, NativeProps, PlatformView, PlatformViewError, PlatformViewInfo, PlatformViewMeta,
    };
    struct Probe;
    impl NativeProps for Probe {}
    impl PlatformView for Probe {
        fn create(&mut self, _: &mut Host<'_>) -> Result<(), PlatformViewError> {
            Ok(())
        }
    }
    impl PlatformViewMeta for Probe {
        const INFO: PlatformViewInfo = PlatformViewInfo {
            name: "CompiledProbe",
            props: &[],
            events: &[],
            commands: &[],
        };
        fn create() -> Box<dyn PlatformView> {
            Box::new(Self)
        }
    }
    #[test]
    fn os_views_diff_props_hide_when_culled_and_retire_before_reuse() {
        assert!(platform::register::<Probe>());
        let relay = byard_core::relay::Relay::new().unwrap();
        let mut views = Views {
            channels: Some(Channels {
                tx: relay.platform_sender(),
                input: relay.input_sender(),
                hub: Arc::clone(relay.wake_hub()),
                next: Arc::default(),
            }),
            ..Default::default()
        };
        let mut tree = Tree::default();
        tree.extras.push(Extra {
            platform: Some(Box::new(Leaf {
                key: 12,
                events: vec![("title".into(), 7)],
                name: "CompiledProbe".into(),
                anchor: Some("page".into()),
                values: vec![("url".into(), HostValue::Str("first".into()))],
            })),
            ..Default::default()
        });
        let surface = SurfaceId::new(7);
        let paint = |views: &mut Views, tree: &Tree| {
            let mut frame = RenderFrame::new();
            let id = views
                .paint(
                    tree.extras[0].platform.as_ref().unwrap(),
                    surface,
                    &mut frame,
                    Rect::new(8., 10., 110., 60.),
                    1.,
                    [1.; 4],
                    None,
                )
                .unwrap();
            views.sweep(tree, &mut frame);
            (id, frame)
        };
        let (first, frame) = paint(&mut views, &tree);
        assert_eq!(frame.placements()[0].view, first);
        assert_eq!(views.handler(&tree, first, "title"), Some(7));
        assert_eq!(views.handler(&tree, first, "other"), None);
        assert!(
            matches!(relay.drain_platform_changes().as_slice(),[Change::Create{surface:s,view,..},Change::Props{value:HostValue::Str(url),..}] if *s==surface && *view==first && url=="first")
        );
        let (_, unchanged) = paint(&mut views, &tree);
        assert!(matches!(unchanged.placements(), []));
        assert!(relay.drain_platform_changes().is_empty());
        tree.extras[0].platform.as_mut().unwrap().values[0].1 = HostValue::Str("second".into());
        paint(&mut views, &tree);
        let command = || PlatformCommand {
            native: None,
            anchor: "page",
            name: "find",
            args: vec![HostValue::Str("needle".into())],
        };
        views.command(&tree, command());
        assert!(
            matches!(relay.drain_platform_changes().as_slice(),[Change::Props{value:HostValue::Str(url),..},Change::Command{view,name,args:HostValue::List(args)}] if url=="second" && *view==first && name=="find" && args==&command().args)
        );
        let mut hidden = RenderFrame::new();
        views.sweep(&tree, &mut hidden);
        assert!(!hidden.placements()[0].visible);
        let (back, frame) = paint(&mut views, &tree);
        assert_eq!(first, back);
        assert!(frame.placements()[0].visible);
        views.sweep(&Tree::default(), &mut hidden);
        views.command(&tree, command());
        assert!(
            matches!(relay.drain_platform_changes().as_slice(),[Change::Destroy{view}] if *view==first)
        );
        let next = paint(&mut views, &tree).0;
        assert_ne!(next, first);
        assert_eq!(views.handler(&tree, first, "title"), None);
        assert_eq!(views.handler(&tree, next, "title"), Some(7));
    }
}
