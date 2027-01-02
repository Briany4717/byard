//! Conditional windows of one native program (RFC-0068). Input runs in arrival
//! order before any window draws, so views can observe each other's writes.
use super::{Delivery, Order, Runtime, Shared, View, Window, controllers::Controllers};
use byard_core::bridge::{Dispatcher, contract::Interface};
use byard_core::frame::{RenderFrame, TargetId};
use byard_core::relay::{Relay, SurfaceTick};
use byard_core::surface::{InputMode, InputRegion, Rect as RegionRect};
use byard_core::{
    EventKind, InputEvent, InputPayload, LogicRuntime, SurfaceChange, SurfaceId, SurfaceSpec,
};
use std::time::Instant;

/// One shared model and the views that present it. A key identifies a declaration
/// and, inside a loop, its row. Titles and positions are not keys.
pub trait WindowProgram {
    /// Stable while this instance is mounted. Keys must be unique in a visit.
    type Key: Eq;
    /// Window-local view with access to the shared model.
    type Content: View;

    /// A program declaring panels stays alive between mounts.
    const HAS_PANELS: bool = false;

    /// Connected outputs, even before the first surface has been mounted.
    fn outputs(&mut self, _screens: &[byard_core::ScreenInfo]) {}

    /// Changes when shared state affects any window's presence, attributes or content.
    fn revision(&self) -> u64;
    /// Visit every currently mounted window in declaration order.
    fn windows(&self, visit: impl FnMut(Self::Key, SurfaceSpec));
    /// Construct local state only on first appearance.
    fn mount(&self, key: &Self::Key) -> Self::Content;
    /// Run the declared close action. The program can leave the window open
    /// while waiting for a decision or an asynchronous reply.
    fn close(&mut self, key: &Self::Key);

    /// Methods required by the entire program, checked before starting the host.
    fn contracts(&self) -> Vec<Interface> {
        Vec::new()
    }

    /// Handle an OS open request even before the first window exists.
    /// Return false to let the targeted window handle it instead.
    fn open_item(&mut self, _item: &byard_core::OpenItem) -> bool {
        false
    }

    /// Deliver system memory pressure once to the shared program model.
    fn memory_pressure(&mut self, _level: super::MemoryPressure) {}

    /// Drain the shared queue, including startup and close actions. Calls from
    /// content views use this same queue and a program-wide continuation id.
    fn take_orders(&mut self) -> Vec<Order> {
        Vec::new()
    }

    /// Apply controller deliveries before input. Advance the revision on change.
    fn answer(&mut self, _batch: Vec<Delivery>) {}

    /// Milliseconds since the program started, including time without windows.
    fn next_wake(&self) -> Option<u64> {
        None
    }
    /// Advance the shared clock once per tick, independently of window count.
    fn advance(&mut self, _ms: u64) -> bool {
        false
    }
}

struct Live<P: WindowProgram> {
    key: P::Key,
    spec: SurfaceSpec,
    runtime: Runtime<P::Content>,
    access_hash: Option<u64>,
    region: InputRegion,
    seen: bool,
    received: bool,
    precise: bool,
}

/// Drives native windows through the engine's multi-surface relay.
pub struct WindowRuntime<P: WindowProgram> {
    program: P,
    epoch: Instant,
    live: Vec<Live<P>>,
    revision: Option<u64>,
    next: u64,
    quit: bool,
    defaults: Window,
    shared: Shared,
    hub: Option<std::sync::Arc<byard_core::relay::WakeHub>>,
    channels: Option<super::platform::Channels>,
    desktop: bool,
    controllers: Option<Controllers>,
    changes: Vec<SurfaceChange>,
    words: Option<std::sync::Arc<super::words::Slot>>,
    words_revision: Option<u64>,
    words_table: Option<std::sync::Arc<super::words::Table>>,
}

impl<P: WindowProgram> WindowRuntime<P> {
    /// A program may start with no windows while it loads its initial state.
    pub fn new(program: P) -> Self {
        Self::new_with_shared(program, Shared::new())
    }

    /// All surfaces, including those opened later, receive the same app handles.
    pub fn new_with_shared(program: P, shared: Shared) -> Self {
        let words = shared.get::<super::words::Slot>();
        Self {
            program,
            epoch: Instant::now(),
            live: Vec::new(),
            revision: None,
            next: 0,
            quit: false,
            defaults: Window::default(),
            shared,
            hub: None,
            channels: None,
            desktop: false,
            controllers: None,
            changes: Vec::new(),
            words,
            words_revision: None,
            words_table: None,
        }
    }

    fn enter_words(&mut self) -> super::words::Guard {
        let Some(slot) = &self.words else {
            return super::words::enter(None);
        };
        let rev = slot.revision();
        if self.words_revision != Some(rev) {
            self.words_revision = Some(rev);
            self.words_table = slot.table();
            self.revision = None;
            for window in &mut self.live {
                window.runtime.dirty = true;
            }
        }
        super::words::enter(self.words_table.as_ref().map(std::sync::Arc::clone))
    }

    /// Attach a dispatcher after checking the program's contracts. Startup
    /// calls run even if the program has not yet requested a window.
    #[must_use]
    pub fn with_dispatcher(mut self, dispatcher: Dispatcher) -> Self {
        let _words = self.enter_words();
        self.controllers = Some(Controllers::new(dispatcher));
        self.dispatch();
        self
    }

    fn dispatch(&mut self) {
        if let Some(controllers) = &mut self.controllers {
            controllers.dispatch(self.program.take_orders());
        }
    }

    pub(super) fn desktop(
        program: P,
        defaults: Window,
        dispatcher: Dispatcher,
        channels: Option<super::platform::Channels>,
        hub: std::sync::Arc<byard_core::relay::WakeHub>,
        shared: Shared,
    ) -> Self {
        if let Some(slot) = shared.get::<super::words::Slot>() {
            let wake = hub.frame_wake();
            slot.set_wake(std::sync::Arc::new(move || {
                wake.frame();
            }));
        }
        Self {
            defaults,
            hub: Some(hub),
            desktop: true,
            channels,
            ..Self::new_with_shared(program, shared)
        }
        .with_dispatcher(dispatcher)
    }

    /// True after an unhandled close or the last window goes away.
    pub fn quit_requested(&self) -> bool {
        self.quit
    }

    // Keep unpainted space around controls available to the windows underneath.
    fn input_region(rt: &Runtime<P::Content>, mode: InputMode) -> InputRegion {
        use super::{area::Event, touch::Use};
        use byard_core::frame::Rect;
        match mode {
            InputMode::All => return InputRegion::All,
            InputMode::None => return InputRegion::None,
            InputMode::Auto => (),
        }
        let controls = rt.items.iter().skip(rt.layers.floor).filter_map(|item| {
            if item.through {
                return None;
            }
            if matches!(item.kind, Use::Actions)
                && !item.tracked
                && !item.drag_region
                && !rt.scene.tree.handlers[item.on.start..item.on.end]
                    .iter()
                    .any(|(event, _)| {
                        !matches!(
                            event,
                            Event::KeyDown
                                | Event::KeyUp
                                | Event::Chord
                                | Event::Blur
                                | Event::Focus
                                | Event::FocusIn
                                | Event::FocusOut
                                | Event::Dismiss
                        )
                    })
            {
                return None;
            }
            let [x, y, w, h] = item.area;
            let bounds = item.drawn.bounds_of(Rect::new(x, y, w, h));
            Some(item.seen.map_or(bounds, |clip| bounds.intersect(clip)))
        });
        let viewport = Rect::new(0.0, 0.0, rt.size.0, rt.size.1);
        let mut regions: Vec<_> = controls
            .chain(rt.scrolling.scrollers.iter().map(|s| s.seen))
            .filter_map(|bounds| {
                let r = bounds.intersect(viewport);
                if !(r.width > 0.0 && r.height > 0.0) {
                    return None;
                }
                #[allow(clippy::cast_possible_truncation)]
                let (x, y, right, bottom) = (
                    r.x.floor() as i32,
                    r.y.floor() as i32,
                    (r.x + r.width).ceil() as i32,
                    (r.y + r.height).ceil() as i32,
                );
                Some(RegionRect::new(x, y, right - x, bottom - y))
            })
            .collect();
        regions.sort_unstable_by_key(|r| (r.x, r.y, r.width, r.height));
        regions.dedup();
        InputRegion::Rects(regions)
    }

    fn settle_panel(rt: &mut Runtime<P::Content>, spec: &mut SurfaceSpec) {
        use byard_core::surface::placement::Anchors;
        let Some(layer) = &spec.layer else {
            return;
        };
        let a = layer.anchors;
        let stretch = (
            a.contains(Anchors::LEFT | Anchors::RIGHT),
            a.contains(Anchors::TOP | Anchors::BOTTOM),
        );
        spec.size = rt.panel_request(spec.size, stretch);
        let size = (
            if stretch.0 { rt.size.0 } else { spec.size.0 },
            if stretch.1 { rt.size.1 } else { spec.size.1 },
        );
        if rt.size != size {
            rt.size = size;
            rt.tell(Window {
                width: size.0.into(),
                height: size.1.into(),
                ..rt.window
            });
            rt.dirty = true;
        }
    }

    fn reconcile(&mut self) {
        let revision = self.program.revision();
        if self.revision == Some(revision) {
            return;
        }
        self.revision = Some(revision);
        for window in &mut self.live {
            window.seen = false;
        }
        let program = &self.program;
        program.windows(|key, mut spec| {
            if let Some(window) = self.live.iter_mut().find(|w| w.key == key) {
                window.seen = true;
                window.runtime.dirty = true;
                // Opening attributes never undo a user resize or move.
                if spec.layer.is_none() {
                    spec.size = window.spec.size;
                } else {
                    Self::settle_panel(&mut window.runtime, &mut spec);
                }
                spec.position = window.spec.position;
                spec.transparent = window.spec.transparent;
                spec.handles_close = window.spec.handles_close;
                if spec != window.spec {
                    window.spec.clone_from(&spec);
                    self.changes.push(SurfaceChange::Configure {
                        id: window.runtime.surface,
                        spec,
                    });
                }
                return;
            }
            // Never recycle a closed id. Late events must not reach a remount.
            let Ok(index) = u32::try_from(self.next) else {
                self.quit = true;
                return;
            };
            self.next += 1;
            let id = SurfaceId::new(index);
            let mut runtime = Runtime::within(
                program.mount(&key),
                spec.size,
                self.defaults,
                id,
                self.shared.clone(),
            );
            runtime.scene.native.hub = self.hub.as_ref().map(std::sync::Arc::clone);
            runtime.platform.channels.clone_from(&self.channels);
            runtime.set_transparent(spec.transparent);
            Self::settle_panel(&mut runtime, &mut spec);
            if self.desktop {
                runtime.set_clipboard(Box::new(super::SystemClipboard::new()));
            }
            self.changes.push(SurfaceChange::Create {
                id,
                spec: spec.clone(),
            });
            self.live.push(Live {
                key,
                spec,
                runtime,
                access_hash: None,
                region: InputRegion::All,
                seen: true,
                received: false,
                precise: false,
            });
        });
        self.live.retain(|window| {
            if !window.seen {
                self.changes.push(SurfaceChange::Destroy {
                    id: window.runtime.surface,
                });
            }
            window.seen
        });
        self.quit |= !P::HAS_PANELS && self.next != 0 && self.live.is_empty();
    }

    fn route(&mut self, events: &[InputEvent]) {
        for window in &mut self.live {
            window.precise = events.iter().any(|e| {
                e.surface == window.runtime.surface
                    && matches!(e.payload, Some(InputPayload::Wheel { precise: true, .. }))
            });
        }
        for event in events {
            if let Some(InputPayload::Screens(screens)) = &event.payload {
                self.program.outputs(screens);
                continue;
            }
            if event.kind == EventKind::Open
                && let Some(InputPayload::Open(item)) = &event.payload
                && self.program.open_item(item)
            {
                self.dispatch();
                continue;
            }
            if event.kind == EventKind::MemoryPressure {
                if let Some(InputPayload::MemoryPressure(level)) = event.payload {
                    self.program.memory_pressure(level);
                    self.dispatch();
                    for window in &mut self.live {
                        window.runtime.handle_memory_pressure(level, false);
                    }
                }
                continue;
            }
            let global = matches!(
                event.kind,
                EventKind::SystemScheme | EventKind::ReducedMotion
            );
            if let Some(InputPayload::Bool(value)) = event.payload {
                match event.kind {
                    EventKind::SystemScheme => self.defaults.system_dark = value,
                    EventKind::ReducedMotion => self.defaults.reduced_motion = value,
                    _ => {}
                }
            }
            let mut closed = false;
            for window in &mut self.live {
                let rt = &mut window.runtime;
                if !global && rt.surface != event.surface {
                    continue;
                }
                if event.kind == EventKind::CloseRequest {
                    if window.spec.handles_close {
                        self.program.close(&window.key);
                        closed = true;
                    } else {
                        self.quit = true;
                        return;
                    }
                } else if !(window.precise && event.kind == EventKind::Scroll) {
                    if event.kind == EventKind::SurfaceResized && window.spec.layer.is_some() {
                        self.revision = None;
                    }
                    rt.input_event(event);
                    rt.dispatch();
                    if event.kind == EventKind::SurfaceVisibility {
                        window.received |= !rt.is_hidden();
                    } else {
                        window.received = true;
                    }
                }
                if !global {
                    break;
                }
            }
            if closed {
                // If close unmounted the window immediately, drop it before
                // later events in the same batch reach its surface id.
                self.reconcile();
                if self.quit {
                    return;
                }
            }
        }
    }
}

impl<P: WindowProgram> LogicRuntime for WindowRuntime<P> {
    fn take_menu_changes(&mut self) -> Vec<byard_core::MenuChange> {
        self.live
            .iter_mut()
            .flat_map(|w| w.runtime.menu_changes())
            .collect()
    }

    fn multi_surface(&self) -> bool {
        true
    }

    fn evaluate_tick(&mut self, _: &mut RenderFrame, _: &[InputEvent], _: &[TargetId]) {
        unreachable!("window programs use evaluate_surfaces")
    }

    fn evaluate_surfaces(&mut self, relay: &Relay, events: &[InputEvent]) -> SurfaceTick {
        let mut tick = SurfaceTick::default();
        if self.quit {
            return tick;
        }
        let _words = self.enter_words();
        self.route(events);
        if self.quit {
            for window in self.live.drain(..) {
                self.changes.push(SurfaceChange::Destroy {
                    id: window.runtime.surface,
                });
            }
        } else {
            self.reconcile();
        }
        for window in &mut self.live {
            let rt = &mut window.runtime;
            // A stretched panel cannot paint before the compositor configures it.
            if window.spec.layer.is_some() && (rt.size.0 <= 0.0 || rt.size.1 <= 0.0) {
                continue;
            }
            if rt.is_hidden() {
                window.received = false;
                continue;
            }
            if !std::mem::take(&mut window.received) && !rt.dirty && !rt.wants_another_frame() {
                continue;
            }
            let mut frame = relay.acquire_recycled();
            rt.evaluate_tick_inner(&mut frame, &[]);
            if let Some(c) = &mut self.controllers {
                rt.scene.native.dispatch(c);
            }
            let hash = frame
                .access()
                .map(byard_core::access::AccessTree::content_hash);
            tick.access_changed |= hash.is_some() && window.access_hash != hash;
            window.access_hash = hash;
            if let Some(layer) = &window.spec.layer {
                let region = Self::input_region(rt, layer.input);
                if window.region != region {
                    window.region.clone_from(&region);
                    self.changes.push(SurfaceChange::InputRegion {
                        id: rt.surface,
                        region,
                    });
                }
            }
            relay.publish_to(rt.surface, frame);
            tick.painted += 1;
        }
        self.dispatch();
        for change in self.changes.drain(..) {
            let gone = matches!(change, SurfaceChange::Destroy { .. }).then(|| change.id());
            relay.push_surface_change(change);
            if let Some(id) = gone {
                relay.remove_surface(id);
            }
        }
        tick
    }

    fn apply_io_results(&mut self, results: Vec<byard_core::relay::IoResult>) -> bool {
        let _words = self.enter_words();
        let Some(controllers) = &mut self.controllers else {
            return false;
        };
        let mut results = results;
        let mut changed = false;
        for window in &mut self.live {
            let rt = &mut window.runtime;
            if rt.scene.native.replies(&mut results) {
                rt.dirty = true;
                changed = true;
            }
        }
        let replies = controllers.replies(results);
        if replies.is_empty() || self.quit {
            return changed;
        }
        let before = self.program.revision();
        self.program.answer(replies);
        self.dispatch();
        changed || before != self.program.revision()
    }

    fn next_wake(&self) -> Option<Instant> {
        self.live
            .iter()
            .filter_map(|window| window.runtime.next_wake())
            .chain(
                self.program
                    .next_wake()
                    .and_then(|ms| self.epoch.checked_add(std::time::Duration::from_millis(ms))),
            )
            .min()
    }

    fn advance_timers(&mut self, now: Instant) -> bool {
        let _words = self.enter_words();
        let elapsed = now.saturating_duration_since(self.epoch).as_millis();
        let mut changed = self
            .program
            .advance(u64::try_from(elapsed).unwrap_or(u64::MAX));
        self.dispatch();
        for window in &mut self.live {
            changed |= window.runtime.advance_timers(now);
        }
        changed
    }

    fn wants_another_frame(&self) -> bool {
        !self.quit
            && (self.revision != Some(self.program.revision())
                || self
                    .words
                    .as_ref()
                    .is_some_and(|slot| self.words_revision != Some(slot.revision()))
                || self
                    .live
                    .iter()
                    .any(|window| window.runtime.wants_another_frame()))
    }

    fn on_texture_lost(&mut self, lost: &[byard_core::render::TextureLost]) {
        for window in &mut self.live {
            window.runtime.on_texture_lost(lost);
        }
    }

    fn at_rest(&self) -> Option<std::time::Duration> {
        if self.wants_another_frame()
            || self
                .live
                .iter()
                .any(|w| !w.runtime.is_hidden() && w.runtime.at_rest().is_none())
        {
            return None;
        }
        let Some(at) = self.next_wake() else {
            return Some(super::NO_TIMER);
        };
        let left = at.saturating_duration_since(Instant::now());
        (!left.is_zero()).then_some(left)
    }

    fn take_drag_out(&mut self) -> Option<byard_core::DragOutRequest> {
        self.live
            .iter_mut()
            .find_map(|window| window.runtime.take_drag_out())
    }
}
