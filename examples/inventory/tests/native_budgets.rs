//! Headless budget, row-scaling and hidden-surface checks for compiled Stockroom.
//!
//! Run the quick scaling check:
//! `cargo test -p stockroom --features native --test native_budgets -- --nocapture`
//!
//! Run the 100,000-row scroll profile in release:
//! `cargo test --release -p stockroom --features native --test native_budgets -- --ignored --exact native_large_catalogue_scroll --nocapture`

include!(concat!(env!("OUT_DIR"), "/window.rs"));

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use byard_core::bridge::Dispatcher;
use byard_core::frame::RenderFrame;
use byard_core::platform::{EventKind, InputEvent, InputPayload, KeyModifiers, PointerButton};
use byard_core::relay::Relay;
use byard_core::{LogicRuntime, SurfaceId};
use byard_platform::aot::{Runtime, View as _};

const W: f32 = 1280.0;
const H: f32 = 720.0;
const NOW: &str = "2026-11-05T10:30:00";

struct Sandbox {
    dir: PathBuf,
}

impl Sandbox {
    fn new() -> Self {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "stockroom-native-budget-{}-{n}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        if let Err(err) = std::fs::create_dir_all(&dir) {
            panic!("cannot create temp dir {}: {err}", dir.display());
        }
        Self { dir }
    }

    fn store(&self) -> PathBuf {
        self.dir.join("store.json")
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn write_store_with(sandbox: &Sandbox, n: usize) {
    let cats = [
        "Hardware",
        "Electronics",
        "Office",
        "Tools",
        "Safety",
        "Packaging",
    ];
    let products: Vec<String> = (1..=n)
        .map(|i| {
            format!(
                r#"{{"id":{i},"sku":"SKU-{i:05}","name":"Item {i:05}","category":"{}","qty":{},"min":10,"price":{}.5,"location":"A1","updated":"2026-10-01T09:00"}}"#,
                cats[i % 6],
                (i * 7) % 40,
                i % 90
            )
        })
        .collect();
    let json = format!(
        r#"{{"seeded":true,"products":[{}],"movements":[],"minDefault":5}}"#,
        products.join(",")
    );
    if let Err(err) = std::fs::write(sandbox.store(), json) {
        panic!("cannot write store {}: {err}", sandbox.store().display());
    }
}

struct NativeApp {
    runtime: Runtime<View>,
    relay: Relay,
    frame: RenderFrame,
    now_ms: u64,
}

impl NativeApp {
    fn start(sandbox: &Sandbox) -> Self {
        let _ = APP;
        let view = View::with_clock(|| NOW.to_owned());
        let mut registry = services();
        registry.insert(Arc::new(byard_core::cap::Store::at(sandbox.store())));
        registry.insert(Arc::new(stockroom::Stockroom::at(&sandbox.dir)));
        if let Err(err) = byard_platform::aot::check_contracts(view.contracts(), &registry) {
            panic!("Stockroom contracts failed: {err}");
        }
        let Ok(relay) = Relay::new() else {
            panic!("relay creation failed");
        };
        let dispatcher = Dispatcher::new(registry, relay.io_handle(), relay.io_result_sender());
        let mut runtime = Runtime::new(view, (W, H)).with_dispatcher(dispatcher);
        runtime.set_now_ms(0);
        let mut app = Self {
            runtime,
            relay,
            frame: RenderFrame::new(),
            now_ms: 0,
        };
        app.step(&[]);
        app.settle();
        app
    }

    fn answer_all(&mut self) -> bool {
        let mut any = false;
        for _ in 0..64 {
            let mut results = Vec::new();
            let deadline = Instant::now() + Duration::from_millis(200);
            while Instant::now() < deadline {
                while let Some(result) = self.relay.try_recv_io_result() {
                    results.push(result);
                }
                if !results.is_empty() {
                    break;
                }
                std::thread::yield_now();
            }
            if results.is_empty() {
                break;
            }
            any = true;
            self.runtime.apply_io_results(results);
        }
        any
    }

    fn step(&mut self, events: &[InputEvent]) {
        self.frame.clear();
        self.runtime.evaluate_tick(&mut self.frame, events, &[]);
    }

    fn settle(&mut self) {
        for _ in 0..32 {
            let answered = self.answer_all();
            self.step(&[]);
            if !answered && !self.runtime.wants_another_frame() {
                break;
            }
        }
    }

    fn shows(&self, needle: &str) -> bool {
        self.frame.texts().iter().any(|t| t.text == needle)
    }

    fn find(&self, label: &str) -> (f32, f32) {
        for t in self.frame.texts() {
            if t.text == label {
                return (t.x + 8.0, t.y + t.font_size / 2.0);
            }
        }
        let texts: Vec<&str> = self.frame.texts().iter().map(|t| t.text.as_str()).collect();
        panic!("text `{label}` not found in frame: {texts:?}");
    }

    fn tap_timed(&mut self, label: &str) -> Duration {
        let pos = self.find(label);
        let at = |kind, time_ms| InputEvent {
            surface: SurfaceId::MAIN,
            kind,
            pos,
            delta: (0.0, 0.0),
            payload: None,
            time_ms,
            mods: KeyModifiers::default(),
            button: Some(PointerButton::Left),
            ..InputEvent::default()
        };
        let t = self.now_ms;
        self.now_ms += 16;
        let start = Instant::now();
        self.step(&[
            at(EventKind::PointerDown, t),
            at(EventKind::PointerUp, t + 8),
        ]);
        let first = start.elapsed();
        self.answer_all();
        self.step(&[]);
        first
    }

    fn tap(&mut self, label: &str) {
        let _ = self.tap_timed(label);
    }

    fn keystroke(&mut self, c: char) -> Duration {
        let t = self.now_ms;
        self.now_ms += 16;
        let event = InputEvent {
            surface: SurfaceId::MAIN,
            kind: EventKind::TextInput,
            payload: Some(InputPayload::Key(c.to_string())),
            time_ms: t,
            ..InputEvent::default()
        };
        let start = Instant::now();
        self.step(&[event]);
        start.elapsed()
    }
}

#[test]
fn native_list_scales_with_visible_rows_and_pauses_when_hidden() {
    let sb = Sandbox::new();
    write_store_with(&sb, 2_000);
    let mut app = NativeApp::start(&sb);
    assert!(app.shows("2000"));

    app.tap("Products");
    app.settle();
    assert!(app.shows("2000 of 2000"));

    let items = app.runtime.scene_item_count();
    let texts = app.frame.texts().len();
    eprintln!("native-2k: scene_items={items} frame_texts={texts}");
    assert!(
        items <= 400,
        "expected scene items to scale with visible rows, got {items}"
    );
    assert!(
        texts <= 250,
        "expected visible texts to scale with viewport, got {texts}"
    );

    let hide = InputEvent {
        surface: SurfaceId::MAIN,
        kind: EventKind::SurfaceVisibility,
        payload: Some(InputPayload::Bool(false)),
        ..InputEvent::default()
    };
    app.step(&[hide]);
    assert!(app.runtime.is_surface_hidden());
    assert!(!app.runtime.wants_another_frame());
    assert_eq!(app.runtime.at_rest(), Some(Duration::MAX));
    assert!(app.frame.texts().is_empty());

    let reveal = InputEvent {
        surface: SurfaceId::MAIN,
        kind: EventKind::SurfaceVisibility,
        payload: Some(InputPayload::Bool(true)),
        ..InputEvent::default()
    };
    app.step(&[reveal]);
    assert!(!app.runtime.is_surface_hidden());
    assert!(app.shows("2000 of 2000"));

    app.tap("Search by name or SKU");
    for c in "item 0123".chars() {
        let _ = app.keystroke(c);
    }
    app.settle();
    assert!(app.shows("10 of 2000"));
}

#[test]
#[ignore = "profiles a 100,000-product catalogue in compiled mode"]
fn native_large_catalogue_scroll() {
    const COUNT: usize = 100_000;
    const STEPS: usize = 120;
    let sb = Sandbox::new();
    write_store_with(&sb, COUNT);
    let mut app = NativeApp::start(&sb);

    let open = app.tap_timed("Products");
    app.settle();
    assert!(app.shows("100000 of 100000"));
    let items = app.runtime.scene_item_count();
    let texts = app.frame.texts().len();

    let pos = app.find("Item 00002");
    let mut samples = Vec::with_capacity(STEPS);
    for i in 0..STEPS {
        let event = InputEvent {
            surface: SurfaceId::MAIN,
            kind: EventKind::Wheel,
            pos,
            delta: (0.0, -44.0),
            time_ms: u64::try_from(i).unwrap_or(u64::MAX) * 16,
            ..InputEvent::default()
        };
        let start = Instant::now();
        app.step(&[event]);
        samples.push(start.elapsed());
    }
    assert!(!app.shows("Item 00002"), "the list must actually scroll");

    samples.sort_unstable();
    let budget = Duration::from_secs(1) / 60;
    let over = samples.iter().filter(|&&t| t > budget).count();
    let p95 = samples[(STEPS * 95).div_ceil(100) - 1];
    let max = samples.last().copied().unwrap_or(Duration::ZERO);

    app.tap("Search by name or SKU");
    let search = app.keystroke('9');
    app.settle();
    assert!(!app.shows("100000 of 100000"));

    eprintln!(
        "native-100k: open={open:?} p95={p95:?} max={max:?} over_budget={over}/{STEPS} scene_items={items} frame_texts={texts} search={search:?}"
    );
    assert!(
        items <= 400,
        "expected scene items to scale with visible rows even at 100k, got {items}"
    );
    #[cfg(not(debug_assertions))]
    {
        assert!(
            p95 <= budget,
            "native 100k scroll p95 {p95:?} exceeded 16.67 ms budget"
        );
        assert_eq!(over, 0, "native 100k scroll dropped {over}/{STEPS} frames");
    }
}
