//! Compiler-level tests for [`Wake`](byard_core::Wake) with `NavStack`
//! unmount and multi-surface window isolation (RFC-0070 section 3).

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};

use byard_compiler::interp::env::Value;
use byard_compiler::interp::eval::Interpreter;
use byard_compiler::parser::parse;
use byard_compiler::symbol::Symbol;
use byard_core::Wake;
use byard_core::bridge::{ControllerRegistry, Dispatcher};
use byard_core::frame::RenderFrame;
use byard_core::relay::Relay;
use byard_core::render::{
    AttachCtx, Layout, NativeProp, NativePropType, NativeProps, NativeView, NativeViewInfo,
    NativeViewMeta, RenderCtx,
};

#[derive(Default)]
struct SlotProbe {
    wake: Mutex<Option<Wake>>,
    renders: AtomicUsize,
    unmounted: AtomicBool,
    token: Mutex<Option<Arc<()>>>,
}

static NEXT_PROBE: Mutex<Option<Arc<SlotProbe>>> = Mutex::new(None);
static SERIAL: Mutex<()> = Mutex::new(());

#[derive(Default)]
struct WakeBox {
    probe: Arc<SlotProbe>,
    held: Option<Arc<()>>,
}

impl NativeProps for WakeBox {
    fn set_prop(&mut self, _name: &str, _value: &byard_core::bridge::HostValue) {}
}

impl NativeView for WakeBox {
    fn attach(&mut self, cx: &AttachCtx<'_>) {
        let probe = NEXT_PROBE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .unwrap_or_default();
        *probe
            .wake
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(cx.wake());
        let token = Arc::new(());
        *probe
            .token
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Arc::clone(&token));
        self.held = Some(token);
        self.probe = probe;
    }

    fn on_unmount(&mut self) {
        self.probe.unmounted.store(true, Ordering::Release);
    }

    fn render(&mut self, layout: Layout, cx: &mut RenderCtx<'_>) {
        self.probe.renders.fetch_add(1, Ordering::SeqCst);
        let pipeline = cx.pipeline::<byard_core::encoder::SolidBoxPipeline>();
        cx.emit(
            pipeline,
            &[byard_core::frame::BoxInstance {
                rect: layout.rect,
                color: [1.0, 0.0, 0.0, 1.0],
                radii: [0.0; 4],
                transform: byard_core::frame::Transform::IDENTITY,
                smooth: 0.0,
            }],
        );
    }
}

impl NativeViewMeta for WakeBox {
    const INFO: NativeViewInfo = NativeViewInfo {
        name: "WakeBox",
        props: &[NativeProp {
            name: "tag",
            ty: NativePropType::Int,
            layout: false,
        }],
        events: &[],
        commands: &[],
    };

    fn create() -> Box<dyn NativeView> {
        Box::new(Self::default())
    }
}

fn register() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        byard_core::render::registry::register::<WakeBox>();
    });
}

#[test]
fn waking_one_surface_does_not_repaint_an_idle_sibling_window() {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    register();
    let probe = Arc::new(SlotProbe::default());
    *NEXT_PROBE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Arc::clone(&probe));

    let src = r#"
View Main() {
    Window #[title: "Live", width: 200, height: 120] {
        WakeBox #[tag: 1, width: 100, height: 60]
    }
    Window #[title: "Still", width: 200, height: 120] {
        Text("unchanged")
    }
}
"#;
    let parsed = parse(src);
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);

    let relay = Relay::new().expect("relay");
    let dispatcher = Dispatcher::new(
        ControllerRegistry::new(),
        relay.io_handle(),
        relay.io_result_sender(),
    );
    let mut interp = Interpreter::new();
    interp.set_dispatcher(dispatcher);
    interp.enable_surfaces();
    interp.load_views(&parsed.views);
    let known: Vec<&str> = parsed.views.iter().map(|v| v.name.as_str()).collect();
    let tree = interp.lower_view(&parsed.views[0], &known);
    interp.tick();

    // First tick draws both windows once.
    let tick1 = interp.render_surfaces_to(&tree, &relay);
    assert_eq!(tick1.painted, 2);
    let live_id = interp
        .surface_ids()
        .into_iter()
        .find(|id| interp.surface_spec(*id).unwrap().title == "Live")
        .unwrap();
    let still_id = interp
        .surface_ids()
        .into_iter()
        .find(|id| interp.surface_spec(*id).unwrap().title == "Still")
        .unwrap();
    assert_eq!(interp.surface_paints(live_id), 1);
    assert_eq!(interp.surface_paints(still_id), 1);

    // Idle tick draws neither window.
    let idle_tick = interp.render_surfaces_to(&tree, &relay);
    assert_eq!(idle_tick.painted, 0);

    let wake = probe
        .wake
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
        .expect("attach gave Wake");

    // 10,000 view wakes repaint only the "Live" window once.
    for _ in 0..10_000 {
        wake.view();
    }
    let view_tick = interp.render_surfaces_to(&tree, &relay);
    assert_eq!(view_tick.painted, 1);
    assert!(interp.was_woken());
    assert_eq!(interp.surface_paints(live_id), 2);
    assert_eq!(interp.surface_paints(still_id), 1);

    // `wake.frame()` wakes every window once.
    for _ in 0..10_000 {
        wake.frame();
    }
    let frame_tick = interp.render_surfaces_to(&tree, &relay);
    assert_eq!(frame_tick.painted, 2);
    assert!(interp.was_woken());
    assert_eq!(interp.surface_paints(live_id), 3);
    assert_eq!(interp.surface_paints(still_id), 2);
}

#[test]
fn nav_pop_unmounts_native_view_and_makes_its_wake_a_noop() {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    register();
    let probe = Arc::new(SlotProbe::default());
    *NEXT_PROBE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Arc::clone(&probe));

    let src = r#"
View Main() {
    var route: Str = "/home"
    NavStack(path: route) #[transition: none] {
        route "/home" { Text("home") }
        route "/detail" { WakeBox #[tag: 2, width: 100, height: 60] }
    }
}
"#;
    let parsed = parse(src);
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);

    let relay = Relay::new().expect("relay");
    let dispatcher = Dispatcher::new(
        ControllerRegistry::new(),
        relay.io_handle(),
        relay.io_result_sender(),
    );
    let mut interp = Interpreter::new();
    interp.set_dispatcher(dispatcher);
    interp.load_views(&parsed.views);
    let known: Vec<&str> = parsed.views.iter().map(|v| v.name.as_str()).collect();
    let tree = interp.lower_view(&parsed.views[0], &known);
    interp.tick();

    let mut frame = RenderFrame::new();
    interp.render(&tree, &mut frame, 400.0, 300.0);

    // Push "/detail" to mount WakeBox.
    let route_sig = interp.var_signal(&Symbol::intern("route")).unwrap();
    interp.write_var(route_sig, Value::Str("/detail".to_string()));
    interp.tick();
    let mut frame = RenderFrame::new();
    interp.render(&tree, &mut frame, 400.0, 300.0);
    assert_eq!(probe.renders.load(Ordering::SeqCst), 1);

    let wake = probe
        .wake
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
        .expect("attach gave Wake");
    let weak: Weak<()> = {
        let mut guard = probe
            .token
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let arc = guard.take().expect("token");
        Arc::downgrade(&arc)
    };
    assert_eq!(weak.strong_count(), 1);

    // Pop back to "/home", which retires the "/detail" route and unmounts WakeBox.
    interp.write_var(route_sig, Value::Str("/home".to_string()));
    interp.tick();
    let mut frame = RenderFrame::new();
    interp.render(&tree, &mut frame, 400.0, 300.0);

    assert!(probe.unmounted.load(Ordering::Acquire));
    assert_eq!(weak.strong_count(), 0);

    wake.view();
    assert!(!relay.has_pending_wake());
    let (fw, vw) = relay.take_wakes();
    assert!(!fw && !vw);
}
