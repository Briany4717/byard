//! End-to-end tests for [`byard::Wake`] and [`AttachCtx`] (RFC-0070 section 3).
//!
//! Covers:
//! - `byard::Wake` is public and `Send + Sync + Clone`.
//! - `NativeView::attach` receives `Wake` on the logic thread after mount.
//! - Waking from a spawned thread produces a frame within one vsync interval on
//!   the headless `Engine`.
//! - 10,000 wakes between two frames produce exactly one frame.
//! - Waking after the view unmounts or after the app quits is a no-op with no
//!   panic, no frame, and no leak.
//! - An idle app that never wakes produces zero renderer wakes.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use byard::Wake;
use byard::render::{AttachCtx, Layout, NativeView, RenderCtx};
use byard_compiler::interp::eval::{Interpreter, RenderNode};
use byard_compiler::parser::parse;
use byard_core::bridge::{ControllerRegistry, Dispatcher};
use byard_core::frame::RenderFrame;
use byard_core::relay::Relay;
use byard_core::{Engine, InputEvent, LogicRuntime};

const _: () = {
    const fn assert_send_sync_clone<T: Send + Sync + Clone>() {}
    assert_send_sync_clone::<Wake>();
};

/// Example native view whose background thread produces values and wakes the
/// view whenever a new value lands (quoted by `docs/guide/src/rust-native-views.md`).
#[byard::native_view(name = "LiveMeter")]
#[derive(Default)]
struct LiveMeter {
    #[prop]
    color: u32,
    latest: Arc<AtomicU64>,
    running: Arc<AtomicBool>,
}

impl NativeView for LiveMeter {
    fn attach(&mut self, cx: &AttachCtx<'_>) {
        let wake = cx.wake();
        let latest = Arc::clone(&self.latest);
        let running = Arc::clone(&self.running);
        running.store(true, Ordering::Release);
        std::thread::spawn(move || {
            let mut n = 1_u64;
            while running.load(Ordering::Acquire) {
                latest.store(n, Ordering::Release);
                wake.view();
                n += 1;
                std::thread::sleep(Duration::from_millis(50));
            }
        });
    }

    fn on_unmount(&mut self) {
        self.running.store(false, Ordering::Release);
    }

    fn render(&mut self, layout: Layout, cx: &mut RenderCtx<'_>) {
        let value = self.latest.load(Ordering::Acquire);
        let step = u16::try_from(value % 10).unwrap_or(0);
        let width = (f32::from(step) + 1.0) * 10.0;
        let pipeline = cx.pipeline::<byard::render::SolidBoxPipeline>();
        cx.emit(
            pipeline,
            &[byard::render::BoxInstance {
                rect: [
                    layout.rect[0],
                    layout.rect[1],
                    width.min(layout.width()),
                    layout.height(),
                ],
                color: byard::render::rgba(self.color),
                radii: [0.0; 4],
                transform: byard::render::Transform::IDENTITY,
                smooth: 0.0,
            }],
        );
    }
}

/// Test-controlled native view that exposes its `Wake` handle, counts renders,
/// and holds a drop-detectable `Arc` so tests can verify unmount/quit cleanup.
#[derive(Default)]
struct ProbeState {
    wake: Mutex<Option<Wake>>,
    renders: AtomicUsize,
    unmounted: AtomicBool,
    value: AtomicU64,
    last_drawn_value: AtomicU64,
    drop_token: Mutex<Option<Arc<()>>>,
}

#[byard::native_view(name = "WakeProbe")]
#[derive(Default)]
struct WakeProbe {
    #[prop]
    tag: i64,
    state: Arc<ProbeState>,
    token: Option<Arc<()>>,
}

static ACTIVE_PROBE: Mutex<Option<Arc<ProbeState>>> = Mutex::new(None);
static SERIAL: Mutex<()> = Mutex::new(());

impl NativeView for WakeProbe {
    fn attach(&mut self, cx: &AttachCtx<'_>) {
        let wake = cx.wake();
        let probe = ACTIVE_PROBE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .unwrap_or_default();
        *probe
            .wake
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(wake);
        let token = Arc::new(());
        *probe
            .drop_token
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Arc::clone(&token));
        self.token = Some(token);
        self.state = probe;
    }

    fn on_unmount(&mut self) {
        self.state.unmounted.store(true, Ordering::Release);
    }

    fn render(&mut self, layout: Layout, cx: &mut RenderCtx<'_>) {
        self.state.renders.fetch_add(1, Ordering::SeqCst);
        let val = self.state.value.load(Ordering::Acquire);
        self.state.last_drawn_value.store(val, Ordering::Release);
        let pipeline = cx.pipeline::<byard::render::SolidBoxPipeline>();
        #[allow(clippy::cast_precision_loss)]
        let w = (val.max(1) as f32).min(layout.width());
        cx.emit(
            pipeline,
            &[byard::render::BoxInstance {
                rect: [layout.rect[0], layout.rect[1], w, layout.height()],
                color: byard::render::rgba(0x00FF_0000),
                radii: [0.0; 4],
                transform: byard::render::Transform::IDENTITY,
                smooth: 0.0,
            }],
        );
    }
}

fn register_probe() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        byard_core::render::registry::register::<WakeProbe>();
        byard_core::render::registry::register::<LiveMeter>();
    });
}

struct TestRuntime {
    interp: Interpreter,
    tree: Vec<RenderNode>,
}

impl LogicRuntime for TestRuntime {
    fn evaluate_tick(
        &mut self,
        frame: &mut RenderFrame,
        input_events: &[InputEvent],
        _dirty: &[byard_core::frame::TargetId],
    ) {
        self.interp.dispatch_events(input_events);
        self.interp.tick();
        self.interp.render(&self.tree, frame, 400.0, 300.0);
    }

    fn apply_io_results(&mut self, results: Vec<byard_core::relay::IoResult>) -> bool {
        self.interp.apply_io_results(results)
    }

    fn wants_another_frame(&self) -> bool {
        self.interp.needs_another_frame()
    }

    fn handles_wake(&self) -> bool {
        true
    }

    fn on_wake(&mut self, frame: bool, view: bool) {
        self.interp.on_wake(frame, view);
    }

    fn was_woken(&self) -> bool {
        self.interp.was_woken()
    }
}

const PROBE_SRC: &str = "View Main() { WakeProbe #[tag: 1, width: 200, height: 40] }";

fn start_headless_probe() -> (Engine, Arc<ProbeState>, Arc<AtomicUsize>, Weak<()>) {
    register_probe();
    let probe = Arc::new(ProbeState::default());
    *ACTIVE_PROBE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Arc::clone(&probe));

    let mut engine = Engine::without_surface().expect("headless engine");
    let waker_hits = Arc::new(AtomicUsize::new(0));
    let hits_cb = Arc::clone(&waker_hits);
    let waker_token = Arc::new(());
    let waker_weak = Arc::downgrade(&waker_token);
    engine.set_frame_waker(Arc::new(move || {
        if Arc::strong_count(&waker_token) > 0 {
            hits_cb.fetch_add(1, Ordering::SeqCst);
        }
    }));

    let dispatcher = engine.dispatcher(ControllerRegistry::new());
    let parsed = parse(PROBE_SRC);
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    let views = parsed.views;

    engine
        .start_logic_from_view(move |_arena| {
            let mut interp = Interpreter::new();
            interp.set_dispatcher(dispatcher);
            interp.load_views(&views);
            let known: Vec<&str> = views.iter().map(|v| v.name.as_str()).collect();
            let tree = interp.lower_view(&views[0], &known);
            interp.tick();
            Box::new(TestRuntime { interp, tree })
        })
        .expect("start logic thread");

    // Wait for initial attach and first tick.
    let deadline = Instant::now() + Duration::from_secs(2);
    while (probe.renders.load(Ordering::SeqCst) == 0
        || probe
            .wake
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_none())
        && Instant::now() < deadline
    {
        std::thread::yield_now();
    }
    assert!(probe.renders.load(Ordering::SeqCst) >= 1);
    (engine, probe, waker_hits, waker_weak)
}

#[test]
fn waking_from_a_spawned_thread_produces_a_frame_within_one_vsync() {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (engine, probe, waker_hits, _waker_weak) = start_headless_probe();

    // Let the engine settle into idle before waking. The first frame wakes
    // the renderer once when it settles; after that an idle app wakes nobody.
    std::thread::sleep(Duration::from_millis(20));
    let base_hits = waker_hits.load(Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(
        waker_hits.load(Ordering::SeqCst),
        base_hits,
        "an idle app must not wake the renderer"
    );

    let wake = probe
        .wake
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
        .expect("attach gave Wake");

    // A busy machine can hold any one wake back, so the quickest of a few
    // counts: a wake that waited for a poll would be late every time.
    let mut quickest = Duration::MAX;
    for value in 42..47 {
        let hits = waker_hits.load(Ordering::SeqCst);
        let start = Instant::now();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                probe.value.store(value, Ordering::Release);
                wake.view();
            });
        });

        let deadline = start + Duration::from_secs(1);
        while (waker_hits.load(Ordering::SeqCst) <= hits
            || probe.last_drawn_value.load(Ordering::Acquire) != value)
            && Instant::now() < deadline
        {
            std::thread::yield_now();
        }
        quickest = quickest.min(start.elapsed());

        assert!(
            waker_hits.load(Ordering::SeqCst) > hits,
            "waking from a spawned thread must produce a renderer wake"
        );
        assert_eq!(probe.last_drawn_value.load(Ordering::Acquire), value);
        if quickest < Duration::from_millis(16) {
            break;
        }
    }

    let frame = engine.latest_frame().expect("published frame");
    assert!(
        !frame.native_batches().is_empty(),
        "frame carries the native view's batch"
    );
    assert!(
        quickest < Duration::from_millis(16),
        "wake-to-frame took {quickest:?} at best, expected within one 60 Hz vsync interval (<16 ms)"
    );
}

#[test]
fn an_app_that_never_wakes_has_zero_idle_wakes() {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_engine, _probe, waker_hits, _waker_weak) = start_headless_probe();

    // The first frame wakes the renderer once when it settles; nothing after.
    let deadline = Instant::now() + Duration::from_secs(2);
    while waker_hits.load(Ordering::SeqCst) == 0 && Instant::now() < deadline {
        std::thread::yield_now();
    }
    let settled = waker_hits.load(Ordering::SeqCst);
    assert_eq!(settled, 1, "only the first frame may wake the renderer");
    std::thread::sleep(Duration::from_millis(250));
    assert_eq!(
        waker_hits.load(Ordering::SeqCst),
        settled,
        "an app that never wakes must keep 0 idle wakes"
    );
}

#[test]
fn ten_thousand_wakes_between_two_frames_produce_one_frame() {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    register_probe();
    let probe = Arc::new(ProbeState::default());
    *ACTIVE_PROBE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Arc::clone(&probe));

    let relay = Arc::new(Relay::new().expect("relay"));
    let waker_hits = Arc::new(AtomicUsize::new(0));
    let hits_cb = Arc::clone(&waker_hits);
    relay.set_frame_waker(Arc::new(move || {
        hits_cb.fetch_add(1, Ordering::SeqCst);
    }));

    let dispatcher = Dispatcher::new(
        ControllerRegistry::new(),
        relay.io_handle(),
        relay.io_result_sender(),
    );
    let parsed = parse(PROBE_SRC);
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);

    let mut interp = Interpreter::new();
    interp.set_dispatcher(dispatcher);
    interp.load_views(&parsed.views);
    let known: Vec<&str> = parsed.views.iter().map(|v| v.name.as_str()).collect();
    let tree = interp.lower_view(&parsed.views[0], &known);
    interp.tick();

    // Frame 1.
    let mut frame = relay.acquire_recycled();
    interp.render(&tree, &mut frame, 400.0, 300.0);
    relay.publish(frame);
    let renders_after_first = probe.renders.load(Ordering::SeqCst);
    assert_eq!(renders_after_first, 1);

    let wake = probe
        .wake
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
        .expect("attach gave Wake");

    // 10,000 wakes from a spawned thread between frame 1 and frame 2.
    let worker = std::thread::spawn(move || {
        for _ in 0..10_000 {
            wake.view();
        }
    });
    worker.join().unwrap();

    // Drive the logic runtime's tick step once, as the relay loop does.
    let (fw, vw) = relay.take_wakes();
    assert!(!fw && vw);
    interp.on_wake(fw, vw);
    let mut frame = relay.acquire_recycled();
    interp.render(&tree, &mut frame, 400.0, 300.0);
    relay.publish(frame);
    assert!(interp.was_woken(), "the coalesced wake produced this frame");
    assert_eq!(
        probe.renders.load(Ordering::SeqCst),
        renders_after_first + 1,
        "10,000 wakes between two frames must render the view exactly once"
    );

    // No further wakes pending.
    let (fw2, vw2) = relay.take_wakes();
    assert!(!fw2 && !vw2);
    interp.on_wake(fw2, vw2);
    let mut frame2 = relay.acquire_recycled();
    interp.render(&tree, &mut frame2, 400.0, 300.0);
    assert!(!interp.was_woken(), "next tick with no new wakes is idle");
}

#[test]
fn wake_after_view_unmounts_is_a_noop_with_no_leak() {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    register_probe();
    let probe = Arc::new(ProbeState::default());
    *ACTIVE_PROBE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Arc::clone(&probe));

    let relay = Arc::new(Relay::new().expect("relay"));
    let dispatcher = Dispatcher::new(
        ControllerRegistry::new(),
        relay.io_handle(),
        relay.io_result_sender(),
    );
    let parsed = parse(PROBE_SRC);
    let mut interp = Interpreter::new();
    interp.set_dispatcher(dispatcher);
    interp.load_views(&parsed.views);
    let known: Vec<&str> = parsed.views.iter().map(|v| v.name.as_str()).collect();
    let tree = interp.lower_view(&parsed.views[0], &known);
    interp.tick();

    let mut frame = relay.acquire_recycled();
    interp.render(&tree, &mut frame, 400.0, 300.0);

    let wake = probe
        .wake
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
        .expect("attach gave Wake");
    let weak_token = {
        let mut guard = probe
            .drop_token
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let arc = guard.take().expect("drop token");
        Arc::downgrade(&arc)
    };
    assert_eq!(weak_token.strong_count(), 1);

    // Re-lower onto a plain view without WakeProbe: unmounts WakeProbe.
    let plain = parse("View Main() { Text(\"gone\") }");
    interp.load_views(&plain.views);
    let tree = interp.lower_view(&plain.views[0], &["Main"]);
    assert!(probe.unmounted.load(Ordering::Acquire));
    assert_eq!(
        weak_token.strong_count(),
        0,
        "unmounting must drop the view without leaking through Wake"
    );

    // Waking after unmount must not panic and must not schedule a view wake.
    wake.view();
    assert!(!relay.has_pending_wake());
    let (fw, vw) = relay.take_wakes();
    assert!(!fw && !vw);
    let mut frame = relay.acquire_recycled();
    interp.render(&tree, &mut frame, 400.0, 300.0);
    assert!(!interp.was_woken());
}

#[test]
fn wake_after_app_quit_is_a_noop_with_no_leak() {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (engine, probe, waker_hits, waker_weak) = start_headless_probe();
    let wake = probe
        .wake
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
        .expect("attach gave Wake");
    let view_weak = {
        let mut guard = probe
            .drop_token
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let arc = guard.take().expect("drop token");
        Arc::downgrade(&arc)
    };

    // Quit the app by dropping the Engine while the Wake handle is still held.
    drop(engine);
    assert_eq!(
        view_weak.strong_count(),
        0,
        "app quit must drop the native view without leaking through Wake"
    );
    assert_eq!(
        waker_weak.strong_count(),
        0,
        "app quit must drop the frame waker without leaking through Wake"
    );
    let hits_at_quit = waker_hits.load(Ordering::SeqCst);

    // Both wake.view() and wake.frame() must be no-ops after quit.
    let worker = std::thread::spawn(move || {
        for _ in 0..100 {
            wake.view();
            wake.frame();
        }
    });
    worker.join().unwrap();

    assert_eq!(waker_hits.load(Ordering::SeqCst), hits_at_quit);
}
