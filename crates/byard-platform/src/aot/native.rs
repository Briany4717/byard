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
    #[cfg(feature = "code-editor")]
    pub(super) editors: super::editor::Editors,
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
    pub fn focusable(&self, key: usize) -> bool {
        #[cfg(feature = "code-editor")]
        if self.editors.contains(key) {
            return true;
        }
        self.live
            .get(&key)
            .is_some_and(|entry| entry.view.focusable())
    }

    fn deliver(entry: &mut Mounted, t: &Target, ev: &InputEvent) -> (Handled, EventCtx) {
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
        (handled, cx)
    }

    fn keyboard(&mut self, key: usize, ev: &InputEvent) -> bool {
        let Some(t) = self.targets.iter().find(|t| t.key == key) else {
            return false;
        };
        self.live.get_mut(&key).is_some_and(|entry| {
            entry.view.focusable() && Self::deliver(entry, t, ev).0.is_handled()
        })
    }

    pub fn input(
        &mut self,
        ev: &InputEvent,
        floor: usize,
        owner: Option<usize>,
        measurer: &mut Option<byard_core::text::TextMeasurer>,
    ) -> Option<usize> {
        #[cfg(not(feature = "code-editor"))]
        let _ = measurer;
        if !ev.kind.is_positional() {
            return None;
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
            #[cfg(feature = "code-editor")]
            if let Some(editor) = self.editors.get(t.key) {
                let handled = editor.pointer(ev, held.is_some(), measurer);
                if handled && ev.kind == EventKind::PointerDown {
                    self.captures.insert(ev.pointer, t.key);
                }
                if handled || held.is_some() {
                    return Some(t.key);
                }
                continue;
            }
            let Some(entry) = self.live.get_mut(&t.key) else {
                continue;
            };
            let (handled, cx) = Self::deliver(entry, t, ev);
            if cx.is_pointer_captured() && ev.kind == EventKind::PointerDown {
                self.captures.insert(ev.pointer, t.key);
            }
            if handled == Handled::Yes || held.is_some() {
                return Some(t.key);
            }
        }
        None
    }
    pub fn has_targets(&self) -> bool {
        !self.targets.is_empty()
    }
    pub fn begin(&mut self) {
        #[cfg(feature = "code-editor")]
        self.editors.begin();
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
    pub fn paint(&mut self, key: usize, frame: &mut RenderFrame, rect: Rect, focused: bool) {
        let Some(entry) = self.live.get_mut(&key) else {
            return;
        };
        let _ = entry.wake.take_dirty();
        let outcome = frame.render_native(
            entry.id,
            entry.view.as_mut(),
            Layout::new([rect.x, rect.y, rect.width, rect.height]),
        );
        if focused && let Some([x, y, width, height]) = outcome.ime_area {
            frame.set_text_input(byard_core::frame::TextInputState {
                secret: false,
                caret: Rect::new(rect.x + x, rect.y + y, width, height),
            });
        }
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
        #[cfg(feature = "code-editor")]
        self.editors.sweep();
        self.captures
            .retain(|_, key| self.targets.iter().any(|t| t.key == *key));
        self.live.retain(|_, entry| {
            if !entry.seen {
                frame.release_native_textures(entry.id);
            }
            entry.seen
        });
    }
    pub fn set_visibility(&mut self, visible: bool) {
        for entry in self.live.values_mut() {
            entry.view.on_visibility(visible);
        }
    }
    pub fn on_memory_pressure(&mut self, level: byard_core::MemoryPressure) {
        for entry in self.live.values_mut() {
            entry.view.on_memory_pressure(level);
        }
    }
    pub fn on_texture_lost(&mut self, lost: &[byard_core::render::TextureLost]) {
        for item in lost {
            if let Some(entry) = self.live.values_mut().find(|entry| entry.id == item.view) {
                entry.view.on_texture_lost(item.key);
            }
        }
    }
    #[cfg(test)]
    pub(super) fn id_for(&self, key: usize) -> Option<NativeViewId> {
        self.live.get(&key).map(|entry| entry.id)
    }
    pub fn dirty(&self) -> bool {
        #[cfg(feature = "code-editor")]
        if self.editors.dirty() {
            return true;
        }
        self.live.values().any(|e| e.wake.is_dirty())
    }
}

impl<V: super::View> super::Runtime<V> {
    fn native_key(&self, index: usize) -> Option<usize> {
        let item = self.items.get(index)?;
        if index < self.layers.focus || !item.enabled || !item.focusable || item.through {
            return None;
        }
        self.scene.tree.extra(item.within.start)?.native
    }

    pub(super) fn native_input(&mut self, event: &InputEvent) -> bool {
        if !self.scene.native.has_targets() {
            return false;
        }
        if event.kind.is_positional() {
            let owner = self.press_owner(event.pos);
            let Some(key) =
                self.scene
                    .native
                    .input(event, self.layers.floor, owner, &mut self.scene.measurer)
            else {
                return false;
            };
            if event.kind == EventKind::PointerDown
                && event.button == Some(byard_core::PointerButton::Left)
                && let Some(at) = owner
                && self.native_key(at) == Some(key)
            {
                self.by_key = false;
                self.give_focus(Some(self.items[at].target), false);
            }
            return true;
        }
        if !matches!(
            event.kind,
            EventKind::KeyDown
                | EventKind::KeyUp
                | EventKind::TextInput
                | EventKind::Composition
                | EventKind::CompositionCommit
                | EventKind::CompositionEnd
        ) {
            return false;
        }
        let Some(key) = self
            .focus
            .and_then(|target| self.find(target))
            .and_then(|index| self.native_key(index))
        else {
            return false;
        };
        #[cfg(feature = "code-editor")]
        if let Some(editor) = self.scene.native.editors.get(key) {
            return editor.keyboard(event, &mut *self.clipboard);
        }
        self.scene.native.keyboard(key, event)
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

    mod keyboard {
        use super::super::super::{Column, Details, Runtime, View};
        use super::*;
        use byard_core::{InputPayload, LogicRuntime, PointerButton};
        use std::sync::Mutex;

        type Log = Mutex<Vec<(i64, EventKind)>>;
        #[derive(Default)]
        struct Editor {
            id: i64,
            log: Option<Arc<Log>>,
        }
        impl NativeProps for Editor {
            fn focusable(&self) -> bool {
                true
            }
            fn set_prop(&mut self, _: &str, value: &HostValue) {
                if let HostValue::Int(id) = value {
                    self.id = *id;
                }
            }
        }
        impl NativeView for Editor {
            fn attach(&mut self, cx: &AttachCtx<'_>) {
                self.log = cx.shared();
            }
            fn measure(&self, known: Measure) -> Measure {
                known
            }
            fn render(&mut self, _: Layout, cx: &mut RenderCtx<'_>) {
                cx.set_ime_area([3., 4., 1., 14.]);
            }
            fn on_event(&mut self, ev: &Event, _: Layout, _: &mut EventCtx) -> Handled {
                if matches!(&ev.payload, Some(InputPayload::Key(key)) if key == "Tab") {
                    return Handled::No;
                }
                self.log
                    .as_ref()
                    .unwrap()
                    .lock()
                    .unwrap()
                    .push((self.id, ev.kind));
                Handled::Yes
            }
        }
        impl NativeViewMeta for Editor {
            const INFO: NativeViewInfo = NativeViewInfo {
                name: "CompiledKeyProbe",
                props: &[],
                commands: &[],
                events: &[],
            };
            fn create() -> Box<dyn NativeView> {
                Box::new(Self::default())
            }
        }
        struct Pair;
        impl View for Pair {
            fn draw(&self, column: &mut Column<'_>) {
                column.open(&Style::default());
                for id in 1_u8..=2 {
                    column.native_view(
                        usize::from(id),
                        Editor::INFO.name,
                        None,
                        vec![("id".into(), HostValue::Int(i64::from(id)))],
                        &Style {
                            width: Some(40.),
                            height: Some(30.),
                            ..Style::default()
                        },
                    );
                }
                column.close();
            }
            fn activate(&mut self, _: usize, _: &Details<'_>) -> Option<std::ops::Range<u32>> {
                None
            }
        }
        #[test]
        fn native_keys_follow_pointer_focus_and_unhandled_tab() {
            use EventKind::{
                Composition, CompositionCommit, CompositionEnd, KeyDown, KeyUp, PointerDown,
                TextInput,
            };
            assert!(registry::register::<Editor>());
            let mut shared = Shared::new();
            let log = Arc::new(Log::default());
            shared.insert(Arc::clone(&log));
            let mut runtime = Runtime::new_with_shared(Pair, (100., 100.), shared);
            let mut initial = RenderFrame::new();
            runtime.evaluate_tick(&mut initial, &[], &[]);
            assert!(initial.text_input().is_none());
            let key = |kind, text: &str| InputEvent {
                kind,
                payload: Some(InputPayload::Key(text.to_owned())),
                ..Default::default()
            };
            let mut frame = RenderFrame::new();
            runtime.evaluate_tick(
                &mut frame,
                &[
                    key(TextInput, "ignored"),
                    InputEvent {
                        kind: PointerDown,
                        pos: (5., 5.),
                        button: Some(PointerButton::Left),
                        ..Default::default()
                    },
                    key(KeyDown, "a"),
                    key(TextInput, "a"),
                    key(KeyUp, "a"),
                    key(KeyDown, "Tab"),
                    InputEvent {
                        kind: Composition,
                        payload: Some(InputPayload::Preedit {
                            text: "か".into(),
                            cursor: Some((0, 3)),
                        }),
                        ..Default::default()
                    },
                    key(CompositionCommit, "か"),
                    InputEvent {
                        kind: CompositionEnd,
                        ..Default::default()
                    },
                ],
                &[],
            );
            let caret = frame.text_input().unwrap().caret;
            assert_eq!(
                (caret.x, caret.y, caret.width, caret.height),
                (3., 34., 1., 14.)
            );
            assert_eq!(
                *log.lock().unwrap(),
                [
                    (1, PointerDown),
                    (1, KeyDown),
                    (1, TextInput),
                    (1, KeyUp),
                    (2, Composition),
                    (2, CompositionCommit),
                    (2, CompositionEnd)
                ]
            );
        }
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
        views.paint(5, &mut frame, rect, false);
        assert!(views.repaint);
        let mut ev = InputEvent {
            kind: EventKind::PointerDown,
            pos: (13., 24.),
            ..Default::default()
        };
        assert!(views.input(&ev, 0, Some(1), &mut None).is_none());
        assert_eq!(views.input(&ev, 0, None, &mut None), Some(5));
        ev.pos = (100., 100.);
        ev.kind = EventKind::PointerUp;
        assert_eq!(views.input(&ev, 0, None, &mut None), Some(5));
        assert!(views.input(&ev, 0, None, &mut None).is_none());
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
