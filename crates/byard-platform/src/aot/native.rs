//! Rust widgets retained across compiled tree visits on the logic thread.
use super::Style;
use byard_core::{
    bridge::HostValue,
    frame::{Rect, RenderFrame},
    relay::{WakeHub, WakeSlot},
    render::{AttachCtx, Layout, Measure, NativeView, NativeViewId, Shared, registry},
};
use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use byard_core::{
    EventKind, InputEvent,
    access::NativeAccessible,
    platform::PointerId,
    render::{Event, EventCtx, Handled},
};
struct Target {
    key: usize,
    rect: Rect,
    clip: Option<Rect>,
    after: usize,
}
impl Target {
    fn layout(&self) -> Layout {
        let r = self.rect;
        Layout::new([r.x, r.y, r.width, r.height])
    }
}
use byard_core::{
    bridge::{CallHandle, ControllerReply},
    relay::IoResult,
    render::{NativeCall, RequestKey},
};
struct Mounted {
    anchor: Option<String>,
    requests: HashMap<u64, (RequestKey, CallHandle)>,
    id: NativeViewId,
    view: Box<dyn NativeView>,
    wake: Arc<WakeSlot>,
    seen: bool,
}
impl Drop for Mounted {
    fn drop(&mut self) {
        self.view.on_unmount();
    }
}
#[derive(Default)]
pub(super) struct Views {
    pub hub: Option<Arc<WakeHub>>,
    pub(super) shared: Shared,
    live: HashMap<usize, Mounted>,
    pub repaint: bool,
    calls: Vec<(usize, NativeCall)>,
    targets: Vec<Target>,
    captures: HashMap<PointerId, usize>,
}
impl Views {
    pub fn target(&mut self, key: usize, rect: Rect, clip: Option<Rect>, after: usize) {
        self.targets.push(Target {
            key,
            rect,
            clip,
            after,
        });
    }
    pub fn describe(&self, key: usize, r: Rect) -> Option<NativeAccessible> {
        self.live
            .get(&key)?
            .view
            .accessibility(Layout::new([r.x, r.y, r.width, r.height]))
    }
    pub fn input(&mut self, ev: &InputEvent, floor: usize, owner: Option<usize>) -> bool {
        if !ev.kind.is_positional() {
            return false;
        }
        let held = match ev.kind {
            EventKind::PointerDown => {
                self.captures.remove(&ev.pointer);
                None
            }
            EventKind::PointerUp => self.captures.remove(&ev.pointer),
            EventKind::PointerMove | EventKind::Hover => self.captures.get(&ev.pointer).copied(),
            _ => None,
        };
        for t in self.targets.iter().rev() {
            if let Some(key) = held {
                if key != t.key {
                    continue;
                }
            } else {
                let (x, y) = ev.pos;
                if t.after < floor || owner.is_some_and(|i| i >= t.after) {
                    break;
                }
                if !t.rect.contains(x, y) || t.clip.is_some_and(|c| !c.contains(x, y)) {
                    continue;
                }
            }
            let Some(entry) = self.live.get_mut(&t.key) else {
                continue;
            };
            let layout = t.layout();
            let (phase, precise) = ev.gesture();
            let event = Event {
                kind: ev.kind,
                local: layout.local(ev.pos),
                delta: ev.delta,
                payload: ev.payload.clone(),
                modifiers: ev.mods,
                button: ev.button,
                pointer: ev.pointer,
                clicks: ev.clicks,
                phase,
                precise,
                physical: ev.physical,
                repeat: ev.repeat,
            };
            let mut cx = EventCtx::new();
            let handled = entry.view.on_event(&event, layout, &mut cx);
            if cx.is_pointer_captured() && ev.kind == EventKind::PointerDown {
                self.captures.insert(ev.pointer, t.key);
            }
            if handled == Handled::Yes || held.is_some() {
                return true;
            }
        }
        false
    }
    pub fn has_targets(&self) -> bool {
        !self.targets.is_empty()
    }
    pub fn begin(&mut self) {
        self.targets.clear();
        self.calls.clear();
        for entry in self.live.values_mut() {
            entry.seen = false;
        }
    }
    pub fn measure(
        &mut self,
        key: usize,
        name: &str,
        anchor: Option<&str>,
        values: Vec<(String, HostValue)>,
        mut style: Style,
    ) -> Style {
        let entry = self.live.entry(key).or_insert_with(|| {
            static NEXT: AtomicU64 = AtomicU64::new(1);
            let mut view = registry::create(name).unwrap_or_else(|| Box::new(registry::StandIn));
            let wake = Arc::new(WakeSlot::new());
            let hub = self
                .hub
                .get_or_insert_with(|| Arc::new(WakeHub::standalone()));
            view.attach(&AttachCtx::with_shared(&hub.wake_for(&wake), &self.shared));
            Mounted {
                anchor: anchor.map(str::to_owned),
                requests: HashMap::new(),
                id: NativeViewId::new(NEXT.fetch_add(1, Ordering::Relaxed)),
                view,
                wake,
                seen: true,
            }
        });
        entry.seen = true;
        for (name, value) in values {
            entry.view.set_prop(&name, &value);
        }
        let answer = entry.view.measure(Measure {
            width: style.width,
            height: style.height,
        });
        style.width = answer.width;
        style.height = answer.height;
        style
    }
    pub fn paint(&mut self, key: usize, frame: &mut RenderFrame, rect: Rect) {
        let Some(entry) = self.live.get_mut(&key) else {
            return;
        };
        let _ = entry.wake.take_dirty();
        let outcome = frame.render_native(
            entry.id,
            entry.view.as_mut(),
            Layout::new([rect.x, rect.y, rect.width, rect.height]),
        );
        if !outcome.calls.is_empty() {
            self.calls.extend(
                frame
                    .take_native_calls()
                    .into_iter()
                    .map(|call| (key, call)),
            );
        }
        if outcome.repaint {
            frame.request_full_redraw();
            self.repaint = true;
        }
    }
    pub fn command(&mut self, command: super::PlatformCommand) -> Result<HostValue, HostValue> {
        let target = self.targets.iter().find(|t| {
            self.live
                .get(&t.key)
                .is_some_and(|entry| entry.anchor.as_deref() == Some(command.anchor))
        });
        let Some(entry) = target.and_then(|t| self.live.get_mut(&t.key)) else {
            return Err(HostValue::Record(vec![(
                "kind".into(),
                HostValue::Str("not_mounted".into()),
            )]));
        };
        entry.view.invoke_command(command.name, command.args)
    }
    pub fn dispatch(&mut self, controllers: &mut super::controllers::Controllers) {
        for (key, call) in self.calls.drain(..) {
            let request = call.key;
            if let Some(entry) = self.live.get_mut(&key)
                && let Some((id, handle)) = controllers.widget(call)
            {
                entry.requests.insert(id, (request, handle));
            }
        }
    }
    pub fn replies(&mut self, results: &mut Vec<IoResult>) -> bool {
        if self.live.is_empty() {
            return false;
        }
        let mut changed = false;
        results.retain(|result| {
            let Some(reply) = result.downcast_ref::<ControllerReply>() else {
                return true;
            };
            for entry in self.live.values_mut() {
                if let Some((key, _handle)) = entry.requests.remove(&reply.continuation_id) {
                    let value = match &reply.result {
                        Ok(value) | Err(value) => value,
                    };
                    entry.view.on_result(key, value);
                    changed = true;
                    return false;
                }
            }
            true
        });
        changed
    }
    pub fn sweep(&mut self, frame: &mut RenderFrame) {
        self.captures
            .retain(|_, key| self.targets.iter().any(|t| t.key == *key));
        self.live.retain(|_, entry| {
            if !entry.seen {
                frame.release_native_textures(entry.id);
            }
            entry.seen
        });
    }
    pub fn dirty(&self) -> bool {
        self.live.values().any(|e| e.wake.is_dirty())
    }
}

#[cfg(test)]
mod tests {
    use super::super::controllers::{Controllers, Order, Reply};
    use super::*;
    use byard_core::{
        bridge::{BoxFuture, Controller, ControllerRegistry, Dispatcher},
        render::{
            NativeProps, RenderCtx,
            registry::{NativeViewInfo, NativeViewMeta},
        },
    };
    use std::sync::atomic::AtomicUsize;
    static DROPS: AtomicUsize = AtomicUsize::new(0);
    struct Widget(i64);
    impl NativeProps for Widget {
        fn set_prop(&mut self, name: &str, value: &HostValue) {
            if let ("width", HostValue::Int(w)) = (name, value) {
                self.0 = *w;
            }
        }
    }
    impl NativeView for Widget {
        fn measure(&self, known: Measure) -> Measure {
            Measure {
                width: Some(f32::from(u16::try_from(self.0).unwrap())),
                ..known
            }
        }
        fn render(&mut self, _: Layout, cx: &mut RenderCtx<'_>) {
            cx.request_repaint();
            cx.call(RequestKey(1), "Echo", "echo", vec![HostValue::Int(77)]);
        }
        fn invoke_command(
            &mut self,
            name: &str,
            args: Vec<HostValue>,
        ) -> Result<HostValue, HostValue> {
            assert_eq!(name, "inspect");
            assert_eq!(args, [HostValue::Bool(true)]);
            Ok(HostValue::Int(self.0))
        }
        fn on_result(&mut self, key: RequestKey, value: &HostValue) {
            assert_eq!(key, RequestKey(1));
            assert_eq!(value, &HostValue::Int(77));
            self.0 = 77;
        }
        fn on_event(&mut self, event: &Event, _: Layout, cx: &mut EventCtx) -> Handled {
            if event.kind == EventKind::PointerDown {
                assert_eq!(event.local, (3., 4.));
                cx.capture_pointer();
            }
            Handled::Yes
        }
        fn on_unmount(&mut self) {
            DROPS.fetch_add(1, Ordering::Relaxed);
        }
    }
    impl NativeViewMeta for Widget {
        const INFO: NativeViewInfo = NativeViewInfo {
            name: "CompiledWidgetProbe",
            props: &[],
            commands: &[],
            events: &[],
        };
        fn create() -> Box<dyn NativeView> {
            Box::new(Self(0))
        }
    }
    #[test]
    fn shared_handles_reach_each_mount_and_stay_local_to_the_app() {
        use super::super::{Column, Details, Runtime, View, WindowProgram, WindowRuntime};
        use byard_core::{LogicRuntime, SurfaceSpec, relay::Relay};

        struct Attached;
        impl NativeProps for Attached {}
        impl NativeView for Attached {
            fn attach(&mut self, cx: &AttachCtx<'_>) {
                cx.shared::<AtomicUsize>()
                    .unwrap()
                    .fetch_add(1, Ordering::Relaxed);
            }
            fn measure(&self, known: Measure) -> Measure {
                known
            }
            fn render(&mut self, _: Layout, _: &mut RenderCtx<'_>) {}
        }
        impl NativeViewMeta for Attached {
            const INFO: NativeViewInfo = NativeViewInfo {
                name: "CompiledSharedProbe",
                props: &[],
                commands: &[],
                events: &[],
            };
            fn create() -> Box<dyn NativeView> {
                Box::new(Self)
            }
        }
        struct Content;
        impl View for Content {
            fn draw(&self, column: &mut Column<'_>) {
                column.native_view(
                    0,
                    Attached::INFO.name,
                    None,
                    Vec::new(),
                    &Style {
                        width: Some(32.),
                        height: Some(32.),
                        ..Style::default()
                    },
                );
            }
            fn activate(&mut self, _: usize, _: &Details<'_>) -> Option<std::ops::Range<u32>> {
                None
            }
        }
        struct Windows(Arc<AtomicUsize>);
        impl WindowProgram for Windows {
            type Key = usize;
            type Content = Content;
            fn revision(&self) -> u64 {
                self.0.load(Ordering::Relaxed) as u64
            }
            fn windows(&self, mut visit: impl FnMut(usize, SurfaceSpec)) {
                for key in 0..self.0.load(Ordering::Relaxed) {
                    visit(key, SurfaceSpec::window("Shared"));
                }
            }
            fn mount(&self, _: &usize) -> Content {
                Content
            }
            fn close(&mut self, _: &usize) {}
        }
        assert!(registry::register::<Attached>());
        let handles = || {
            let count = Arc::new(AtomicUsize::new(0));
            let mut shared = Shared::new();
            shared.insert(Arc::clone(&count));
            (count, shared)
        };
        let (first, shared) = handles();
        let mut single = Runtime::new_with_shared(Content, (80., 80.), shared);
        single.evaluate_tick(&mut RenderFrame::new(), &[], &[]);
        let (second, shared) = handles();
        let count = Arc::new(AtomicUsize::new(1));
        let mut windows = WindowRuntime::new_with_shared(Windows(Arc::clone(&count)), shared);
        let relay = Relay::new().unwrap();
        windows.evaluate_surfaces(&relay, &[]);
        assert_eq!(second.load(Ordering::Relaxed), 1);
        count.store(2, Ordering::Relaxed);
        windows.evaluate_surfaces(&relay, &[]);
        assert_eq!(second.load(Ordering::Relaxed), 2);
        assert_eq!(first.load(Ordering::Relaxed), 1);
    }

    struct Echo;
    impl Controller for Echo {
        fn type_name(&self) -> &'static str {
            "Echo"
        }
        fn invoke(
            &self,
            _: &str,
            mut args: Vec<HostValue>,
        ) -> BoxFuture<'static, Result<HostValue, HostValue>> {
            Box::pin(async move { Ok(args.pop().unwrap_or(HostValue::Unit)) })
        }
    }
    #[test]
    fn widget_capture_and_controller_reply_belong_to_one_mount() {
        assert!(registry::register::<Widget>());
        let mut views = Views::default();
        let name = Widget::INFO.name;
        let style = views.measure(
            5,
            name,
            Some("probe"),
            vec![("width".into(), HostValue::Int(30))],
            Style::default(),
        );
        assert_eq!(style.width, Some(30.));
        let rect = Rect::new(10., 20., 30., 40.);
        views.target(5, rect, None, 1);
        let inspect = || super::super::PlatformCommand {
            anchor: "probe",
            native: Some([Some(3), None]),
            name: "inspect",
            args: vec![HostValue::Bool(true)],
        };
        assert_eq!(views.command(inspect()), Ok(HostValue::Int(30)));
        let mut frame = RenderFrame::new();
        views.paint(5, &mut frame, rect);
        assert!(views.repaint);
        let mut ev = InputEvent {
            kind: EventKind::PointerDown,
            pos: (13., 24.),
            ..Default::default()
        };
        assert!(!views.input(&ev, 0, Some(1)));
        assert!(views.input(&ev, 0, None));
        ev.pos = (100., 100.);
        ev.kind = EventKind::PointerUp;
        assert!(views.input(&ev, 0, None));
        assert!(!views.input(&ev, 0, None));
        let mut registry = ControllerRegistry::new();
        registry.insert(Arc::new(Echo));
        let relay = byard_core::relay::Relay::new().unwrap();
        let mut c = Controllers::new(Dispatcher::new(
            registry,
            relay.io_handle(),
            relay.io_result_sender(),
        ));
        views.dispatch(&mut c);
        c.dispatch(vec![Order::Start {
            id: 1,
            slot: 2,
            controller: "Echo",
            method: "echo",
            args: vec![HostValue::Int(11)],
            stream: false,
        }]);
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut results = Vec::new();
        while results.len() < 2 {
            assert!(std::time::Instant::now() < until);
            if let Some(r) = relay.try_recv_io_result() {
                results.push(r);
            } else {
                std::thread::yield_now();
            }
        }
        assert!(views.replies(&mut results));
        assert!(matches!(
            c.replies(results).as_slice(),
            [(1, 2, Reply::Value(HostValue::Int(11)))]
        ));
        views.begin();
        assert_eq!(
            views
                .measure(5, name, Some("probe"), vec![], Style::default())
                .width,
            Some(77.)
        );
        views.sweep(&mut frame);
        assert_eq!(DROPS.load(Ordering::Relaxed), 0);
        views.begin();
        views.sweep(&mut frame);
        assert_eq!(DROPS.load(Ordering::Relaxed), 1);
        let error = views.command(inspect()).unwrap_err();
        assert_eq!(
            error.field("kind"),
            Some(&HostValue::Str("not_mounted".into()))
        );
    }
}
