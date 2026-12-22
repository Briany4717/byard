//! Streams from Rust to a view, and their cancellation (RFC-0070 §1, §2).
//!
//! The path under test is the whole one: a controller method returns a stream,
//! the pool polls it, items travel the io-result channel, the logic thread runs
//! the `each` arm, and the subscription ends when its block unmounts. A real
//! `Relay` and a real `Interpreter` are used for the same reason as in
//! `controller_boundary`: every unit already passed on its own while the path
//! did not exist.

use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Poll};

use byard_compiler::interp::eval::Interpreter;
use byard_compiler::parser::parse;
use byard_core::bridge::{
    BoxFuture, BoxStream, Controller, ControllerRegistry, Dispatcher, HostValue, Stream, StreamEnd,
    StreamError, feed,
};
use byard_core::frame::RenderFrame;
use byard_core::relay::{IoResult, Relay};

/// Counts a drop: the witness that cancelling really dropped the future or
/// stream rather than merely forgetting its continuation.
struct DropFlag(Arc<AtomicUsize>);

impl Drop for DropFlag {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

/// A stream that never yields, holding a drop witness.
struct Guarded {
    drops: Arc<AtomicUsize>,
    started: Option<Arc<AtomicUsize>>,
}

impl Stream for Guarded {
    type Item = Result<HostValue, HostValue>;

    fn poll_next(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if let Some(started) = self.started.take() {
            started.fetch_add(1, Ordering::SeqCst);
        }
        Poll::Pending
    }
}

impl Drop for Guarded {
    fn drop(&mut self) {
        self.drops.fetch_add(1, Ordering::SeqCst);
    }
}

/// A stream that never yields and holds nothing.
struct Silent;

impl Stream for Silent {
    type Item = Result<HostValue, HostValue>;

    fn poll_next(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        Poll::Pending
    }
}

/// Counts every item it yields and yields forever.
struct Endless {
    produced: Arc<AtomicUsize>,
}

impl Stream for Endless {
    type Item = Result<HostValue, HostValue>;

    fn poll_next(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let produced = self.produced.fetch_add(1, Ordering::SeqCst);
        Poll::Ready(Some(Ok(HostValue::Int(
            i64::try_from(produced).unwrap_or(i64::MAX),
        ))))
    }
}

/// Yields `n - 1 .. 0` as fast as it is polled.
struct Counting(i64);

impl Stream for Counting {
    type Item = Result<HostValue, HostValue>;

    fn poll_next(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = &mut *self;
        if this.0 <= 0 {
            return Poll::Ready(None);
        }
        this.0 -= 1;
        Poll::Ready(Some(Ok(HostValue::Int(this.0))))
    }
}

/// The harness's controller: every stream a test needs, each with the knob
/// that makes what happened to it observable.
#[derive(Clone, Default)]
struct Streams {
    drops: Arc<AtomicUsize>,
    produced: Arc<AtomicUsize>,
    started: Arc<AtomicUsize>,
}

impl Controller for Streams {
    fn type_name(&self) -> &'static str {
        "Streams"
    }

    fn invoke(
        &self,
        method: &str,
        _args: Vec<HostValue>,
    ) -> BoxFuture<'static, Result<HostValue, HostValue>> {
        match method {
            // A one-shot call slow enough that its block can unmount first.
            "slow" | "save" => {
                let drops = Arc::clone(&self.drops);
                let started = Arc::clone(&self.started);
                Box::pin(async move {
                    let _flag = DropFlag(drops);
                    started.fetch_add(1, Ordering::SeqCst);
                    std::future::pending::<()>().await;
                    Ok(HostValue::Int(1))
                })
            }
            other => {
                let message = format!("no method {other}");
                Box::pin(async move { Err(HostValue::Str(message)) })
            }
        }
    }

    fn stream_methods(&self) -> &'static [&'static str] {
        &[
            "burst", "guarded", "kept", "silent", "endless", "latest", "ending", "failing",
        ]
    }

    fn latest_methods(&self) -> &'static [&'static str] {
        &["latest"]
    }

    fn completes_on_unmount(&self, method: &str) -> bool {
        // `kept` is a stream, which `#[byard_controller]` would refuse to mark.
        matches!(method, "save" | "kept")
    }

    fn invoke_stream(&self, method: &str, args: Vec<HostValue>) -> Option<BoxStream> {
        let n = args.first().map_or(0, |value| match value {
            HostValue::Int(n) => *n,
            _ => 0,
        });
        match method {
            "burst" => Some(Box::pin(feed(move |tx| async move {
                for i in 0..n {
                    if tx.send(Ok(HostValue::Int(i))).await.is_err() {
                        return;
                    }
                }
            }))),
            "guarded" | "kept" => Some(Box::pin(Guarded {
                drops: Arc::clone(&self.drops),
                started: Some(Arc::clone(&self.started)),
            })),
            "silent" => Some(Box::pin(Silent)),
            "endless" => Some(Box::pin(Endless {
                produced: Arc::clone(&self.produced),
            })),
            "latest" => Some(Box::pin(Counting(n))),
            "ending" => Some(Box::pin(feed(|tx| async move {
                let _ = tx.send(Ok(HostValue::Int(1))).await;
                let _ = tx.send(Ok(HostValue::Int(2))).await;
            }))),
            "failing" => Some(Box::pin(feed(|tx| async move {
                let _ = tx.send(Ok(HostValue::Int(1))).await;
                let _ = tx.send(Err(HostValue::Str("boom".to_string()))).await;
            }))),
            _ => None,
        }
    }
}

/// A running interpreter wired to a real relay, as in `controller_boundary`.
struct Harness {
    interp: Interpreter,
    tree: Vec<byard_compiler::interp::eval::RenderNode>,
    relay: Relay,
    frame: RenderFrame,
    drops: Arc<AtomicUsize>,
    produced: Arc<AtomicUsize>,
    started: Arc<AtomicUsize>,
}

impl Harness {
    fn new(source: &str) -> Self {
        let parsed = parse(source);
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        let relay = Relay::new().expect("relay");
        let drops = Arc::new(AtomicUsize::new(0));
        let produced = Arc::new(AtomicUsize::new(0));
        let started = Arc::new(AtomicUsize::new(0));
        let mut registry = ControllerRegistry::new();
        registry.insert(Arc::new(byard_core::cap::Json));
        registry.insert(Arc::new(Streams {
            drops: Arc::clone(&drops),
            produced: Arc::clone(&produced),
            started: Arc::clone(&started),
        }));
        let dispatcher = Dispatcher::new(registry, relay.io_handle(), relay.io_result_sender());

        let mut interp = Interpreter::new();
        interp.set_dispatcher(dispatcher);
        interp.load_views(&parsed.views);
        let known: Vec<&str> = parsed.views.iter().map(|v| v.name.as_str()).collect();
        let tree = interp.lower_view(&parsed.views[0], &known);
        interp.tick();
        let mut harness = Self {
            interp,
            tree,
            relay,
            frame: RenderFrame::new(),
            drops,
            produced,
            started,
        };
        harness.render();
        harness
    }

    fn render(&mut self) {
        self.frame.clear();
        self.interp
            .render(&self.tree, &mut self.frame, 800.0, 600.0);
    }

    fn tick(&mut self) {
        self.interp.tick();
        self.render();
    }

    fn tap(&mut self, x: f32, y: f32) {
        use byard_core::platform::{EventKind, InputEvent};
        let down = InputEvent {
            surface: byard_core::SurfaceId::MAIN,
            kind: EventKind::PointerDown,
            pos: (x, y),
            delta: (0.0, 0.0),
            payload: None,
            time_ms: 0,
            mods: byard_core::KeyModifiers::default(),
            ..Default::default()
        };
        let up = InputEvent {
            surface: byard_core::SurfaceId::MAIN,
            kind: EventKind::PointerUp,
            time_ms: 10,
            ..down.clone()
        };
        self.interp.dispatch_events(&[down, up]);
        self.interp.tick();
        self.render();
    }

    fn tap_text(&mut self, index: usize) {
        let line = &self.frame.texts()[index];
        let (x, y) = (line.x + 2.0, line.y + line.font_size * 0.5);
        self.tap(x, y);
    }

    fn texts(&self) -> Vec<String> {
        self.frame.texts().iter().map(|t| t.text.clone()).collect()
    }

    fn set(&mut self, name: &str, value: byard_compiler::interp::env::Value) {
        let signal = self
            .interp
            .var_signal(&byard_compiler::Symbol::intern(name))
            .unwrap_or_else(|| panic!("{name} is a var"));
        self.interp.write_var(signal, value);
    }

    /// Takes every result the pool has delivered, applies them, and repeats
    /// until `wanted` stream ends (or errors) have been applied. Never ticks:
    /// this is the one pre-tick apply a real logic loop does, however many
    /// items it carries.
    fn drain_ends(&mut self, wanted: usize) -> usize {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut applied = 0;
        let mut ended = 0;
        loop {
            let mut results = Vec::new();
            while let Some(result) = self.relay.try_recv_io_result() {
                results.push(result);
            }
            if !results.is_empty() {
                ended += results
                    .iter()
                    .filter(|r| {
                        r.downcast_ref::<StreamEnd>().is_some()
                            || r.downcast_ref::<StreamError>().is_some()
                    })
                    .count();
                applied += results.len();
                let _ = self.interp.apply_io_results(results);
                if ended >= wanted {
                    return applied;
                }
                continue;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the streams did not finish in time"
            );
            std::thread::yield_now();
        }
    }

    /// Waits until the pool has sent something, then takes all of it.
    fn take_available(&mut self) -> Vec<IoResult> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            let mut results = Vec::new();
            while let Some(result) = self.relay.try_recv_io_result() {
                results.push(result);
            }
            if !results.is_empty() {
                return results;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "nothing arrived from the stream"
            );
            std::thread::yield_now();
        }
    }
}

impl Harness {
    /// Waits until at least `n` results have arrived and takes them all, so a
    /// test about a burst sees the whole burst. Returning at the first result,
    /// as [`take_available`](Self::take_available) does, races the producer:
    /// on a fast runner the drain can land between its first item and the rest.
    fn take_at_least(&mut self, n: usize) -> Vec<IoResult> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let mut results = Vec::new();
        loop {
            while let Some(result) = self.relay.try_recv_io_result() {
                results.push(result);
            }
            if results.len() >= n {
                return results;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "only {} of {n} results arrived from the stream",
                results.len()
            );
            std::thread::yield_now();
        }
    }
}

/// Waits until `count` reaches `at_least`, returning what it reached.
fn wait_for_count(count: &AtomicUsize, at_least: usize) -> usize {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        let now = count.load(Ordering::SeqCst);
        if now >= at_least {
            return now;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the count stopped at {now}, below {at_least}"
        );
        std::thread::yield_now();
    }
}

/// Every arm of a burst, and one frame after them.
const BURST_VIEW: &str = r#"
View Main() {
    inject Streams as streams
    var count = 0
    var last = 0
    Column {
        Text("{count} / {last}")
        on mount => {
            streams.burst(1000)
                each v => { count = count + 1  last = v }
                done => { last = last + 1 }
        }
    }
}
"#;

#[test]
fn a_thousand_items_in_one_burst_are_one_ticks_worth_of_work() {
    let mut h = Harness::new(BURST_VIEW);
    h.drain_ends(1);
    // The arms ran before the pull, so nothing re-evaluated per item: one
    // tick after the whole burst is one evaluation of the view.
    let before = h.interp.ctx().seq();
    h.tick();
    let evaluated = h.interp.ctx().seq().saturating_sub(before);
    assert!(
        evaluated <= 20,
        "the burst re-evaluated {evaluated} times, not once: batching is broken"
    );
    assert_eq!(
        h.texts()[0],
        "1000 / 1000",
        "every item must have run its arm, in order, and then `done`"
    );
    // No animation, no measure, nothing else asks for a second frame.
    assert!(!h.interp.needs_another_frame());
}

/// A subscription that sends nothing.
const SILENT_VIEW: &str = r#"
View Main() {
    inject Streams as streams
    var count = 0
    Column {
        Text("{count}")
        on mount => { streams.silent() each v => { count = v } }
    }
}
"#;

#[test]
fn a_silent_stream_wakes_the_logic_thread_never() {
    let h = Harness::new(SILENT_VIEW);
    assert_eq!(h.interp.outstanding_continuations(), 1, "it is subscribed");
    let started = std::time::Instant::now();
    while started.elapsed() < std::time::Duration::from_millis(300) {
        assert!(
            h.relay.try_recv_io_result().is_none(),
            "a stream with nothing to say must not wake the logic thread"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(h.texts()[0], "0");
}

/// A stream and a call whose block can be unmounted.
const UNMOUNT_VIEW: &str = r#"
View Main() {
    inject Streams as streams
    var open = true
    var got = 0
    Column {
        Text("{got}")
        when open {
            on mount => {
                streams.guarded() each v => { got = v }
                streams.slow() ok r => { got = r }
            }
            Text("panel")
        }
    }
}
"#;

#[test]
fn unmounting_drops_the_stream_and_the_call_it_started() {
    let mut h = Harness::new(UNMOUNT_VIEW);
    assert_eq!(h.interp.outstanding_continuations(), 2);
    let started = Arc::clone(&h.started);
    wait_for_count(&started, 2);
    h.set("open", byard_compiler::interp::env::Value::Bool(false));
    h.tick();
    assert_eq!(
        h.interp.outstanding_continuations(),
        0,
        "the unmount takes its continuations with it"
    );
    let drops = Arc::clone(&h.drops);
    wait_for_count(&drops, 2);
    assert_eq!(h.texts()[0], "0", "no arm of a cancelled call may run");
}

/// The arms of a stream: items, then `done`; or one item, then `err`.
const END_VIEW: &str = r#"
View Main() {
    inject Streams as streams
    var ended = ""
    var failed = ""
    Column {
        Text("{ended} / {failed}")
        on mount => {
            streams.ending()
                each v => { ended = ended + "e{v}" }
                done => { ended = ended + "d" }
        }
        on mount => {
            streams.failing()
                each v => { failed = failed + "f{v}" }
                err e => { failed = failed + "x{e}" }
        }
    }
}
"#;

#[test]
fn each_runs_per_item_and_done_or_err_once_at_the_end() {
    let mut h = Harness::new(END_VIEW);
    h.drain_ends(2);
    h.tick();
    assert_eq!(h.texts()[0], "e1e2d / f1xboom");
}

/// A `latest` stream, which keeps one item per tick.
const LATEST_VIEW: &str = r#"
View Main() {
    inject Streams as streams
    var eachs = 0
    var last = 0
    Column {
        Text("{eachs} / {last}")
        on mount => { streams.latest(10) each v => { eachs = eachs + 1  last = v } }
    }
}
"#;

#[test]
fn a_latest_stream_runs_its_arm_once_with_the_newest_item() {
    let mut h = Harness::new(LATEST_VIEW);
    // All ten items, applied as one batch: the newest of them is `0`.
    let results = h.take_at_least(10);
    let _ = h.interp.apply_io_results(results);
    h.tick();
    assert_eq!(
        h.texts()[0],
        "1 / 0",
        "a `latest` stream keeps only the newest item of the batch"
    );
}

const ENDLESS_VIEW: &str = r#"
View Main() {
    inject Streams as streams
    var open = true
    Column {
        Text("x")
        when open {
            on mount => { streams.endless() each v => {} }
            Text("panel")
        }
    }
}
"#;

#[test]
fn a_fast_stream_is_held_at_the_queue_bound_and_resumes_after_a_drain() {
    let mut h = Harness::new(ENDLESS_VIEW);
    let produced = Arc::clone(&h.produced);
    // Filled the queue and stopped: one more would be over the bound.
    let held = wait_for_count(&produced, byard_core::bridge::STREAM_QUEUE);
    std::thread::sleep(std::time::Duration::from_millis(50));
    assert_eq!(
        produced.load(Ordering::SeqCst),
        held,
        "the pool kept polling past the queue bound"
    );
    // Applying what is queued releases the slots, so it runs again.
    let results = h.take_available();
    let _ = h.interp.apply_io_results(results);
    wait_for_count(&produced, held + 1);
    // And unmounting stops it for good.
    h.set("open", byard_compiler::interp::env::Value::Bool(false));
    h.tick();
    assert_eq!(h.interp.outstanding_continuations(), 0);
}

const LATEST_CALL_VIEW: &str = r#"
View Main() {
    inject Streams as streams
    var stream_got = 0
    Column {
        SearchBox()
        SearchBox()
        Button("stream") #[width: 100, height: 40] => {
            latest streams.guarded() each v => { stream_got = v }
        }
    }
}

View SearchBox() {
    inject Streams as streams
    var got = 0
    Button("go") #[width: 100, height: 40] => {
        latest streams.slow() ok r => { got = r }
    }
}
"#;

#[test]
fn call_site_latest_cancels_the_previous_call_and_isolates_instances() {
    let mut h = Harness::new(LATEST_CALL_VIEW);
    let drops = Arc::clone(&h.drops);
    let started = Arc::clone(&h.started);
    // Tap first SearchBox twice: second call cancels the first.
    h.tap_text(0);
    assert_eq!(h.interp.outstanding_continuations(), 1);
    wait_for_count(&started, 1);
    h.tap_text(0);
    assert_eq!(h.interp.outstanding_continuations(), 1);
    wait_for_count(&drops, 1);
    wait_for_count(&started, 2);

    // Tap second SearchBox: different instance, must NOT cancel the first.
    h.tap_text(1);
    assert_eq!(h.interp.outstanding_continuations(), 2);
    wait_for_count(&started, 3);
    assert_eq!(drops.load(Ordering::SeqCst), 1);

    // `latest` on a stream also cancels the previous subscription.
    h.tap_text(2);
    assert_eq!(h.interp.outstanding_continuations(), 3);
    wait_for_count(&started, 4);
    h.tap_text(2);
    assert_eq!(h.interp.outstanding_continuations(), 3);
    wait_for_count(&drops, 2);
}

const COMPLETE_VIEW: &str = r#"
View Main() {
    inject Streams as streams
    var open = true
    var saved = 0
    Column {
        when open {
            on mount => { streams.save() ok r => { saved = r } }
            Text("panel")
        }
    }
}
"#;

#[test]
fn complete_method_survives_unmount() {
    let mut h = Harness::new(COMPLETE_VIEW);
    assert_eq!(h.interp.outstanding_continuations(), 1);
    h.set("open", byard_compiler::interp::env::Value::Bool(false));
    h.tick();
    assert_eq!(h.interp.outstanding_continuations(), 0);
    std::thread::sleep(std::time::Duration::from_millis(50));
    assert_eq!(
        h.drops.load(Ordering::SeqCst),
        0,
        "a #[byard(complete)] call must not be aborted on unmount"
    );
}

const EVENT_UNMOUNT_VIEW: &str = r#"
View Main() {
    inject Streams as streams
    var open = true
    var got = 0
    Column {
        when open {
            Button("go") #[width: 100, height: 40] => {
                streams.slow() ok r => { got = r }
            }
        }
    }
}
"#;

#[test]
fn a_stream_stops_with_its_block_even_marked_complete() {
    let mut h = Harness::new(
        r#"
View Main() {
    inject Streams as streams
    var open = true
    var got = 0
    Text("{got}")
    when open {
        on mount => streams.kept() each v => { got = v }
    }
}
"#,
    );
    wait_for_count(&h.started, 1);
    h.set("open", byard_compiler::interp::env::Value::Bool(false));
    h.tick();
    assert_eq!(h.interp.outstanding_continuations(), 0);
    wait_for_count(&h.drops, 1);
}

#[test]
fn event_handler_call_is_cancelled_when_its_block_unmounts() {
    let mut h = Harness::new(EVENT_UNMOUNT_VIEW);
    let started = Arc::clone(&h.started);
    h.tap(50.0, 20.0);
    assert_eq!(h.interp.outstanding_continuations(), 1);
    wait_for_count(&started, 1);
    h.set("open", byard_compiler::interp::env::Value::Bool(false));
    h.tick();
    assert_eq!(h.interp.outstanding_continuations(), 0);
    let drops = Arc::clone(&h.drops);
    wait_for_count(&drops, 1);
}

const ON_UNMOUNT_CALL_VIEW: &str = r#"
View Main() {
    inject Streams as streams
    var open = true
    var got = 0
    Column {
        when open {
            on unmount => { streams.slow() ok r => { got = r } }
            Text("panel")
        }
    }
}
"#;

#[test]
fn on_unmount_call_is_not_cancelled_by_its_own_unmount() {
    let mut h = Harness::new(ON_UNMOUNT_CALL_VIEW);
    assert_eq!(h.interp.outstanding_continuations(), 0);
    h.set("open", byard_compiler::interp::env::Value::Bool(false));
    h.tick();
    assert_eq!(
        h.interp.outstanding_continuations(),
        1,
        "a call started in `on unmount` belongs to the staying scope"
    );
    std::thread::sleep(std::time::Duration::from_millis(50));
    assert_eq!(h.drops.load(Ordering::SeqCst), 0);
}

#[test]
fn not_a_stream_and_stream_needs_each_are_reported() {
    let bad_each = Harness::new(
        r#"
View Main() {
    inject Streams as streams
    var x = 0
    on mount => { streams.slow() each v => { x = v } }
    Text("{x}")
}
"#,
    );
    assert!(
        bad_each
            .interp
            .errors()
            .iter()
            .any(|e| matches!(e, byard_compiler::CompileError::NotAStream { .. })),
        "{:?}",
        bad_each.interp.errors()
    );

    let bad_ok = Harness::new(
        r#"
View Main() {
    inject Streams as streams
    var x = 0
    on mount => { streams.silent() ok r => { x = r } }
    Text("{x}")
}
"#,
    );
    assert!(
        bad_ok
            .interp
            .errors()
            .iter()
            .any(|e| matches!(e, byard_compiler::CompileError::StreamNeedsEach { .. })),
        "{:?}",
        bad_ok.interp.errors()
    );
}

const COMPONENT_CALL: &str = r#"
View Main() {
    inject Json as json
    var phase = "idle"
    let go = () => {
        phase = "busy"
        json.parse("1") ok v => { phase = "done" } err e => { phase = "failed" }
    }
    Column {
        when phase == "idle" {
            Btn(on_tap: go)
        } else {
            Box #[width: 100, height: 80] {}
        }
        Text(phase)
    }
}

View Btn(on_tap: Fn() = {}) {
    Box #[width: 100, height: 80, tap => on_tap()] {}
}
"#;

fn check_call(source: &str, expected: &str) {
    let mut h = Harness::new(source);
    assert_eq!(h.texts(), ["idle"]);
    h.tap(50.0, 40.0);
    assert_eq!(h.texts(), ["busy"]);
    let results = h.take_available();
    let _ = h.interp.apply_io_results(results);
    h.tick();
    assert_eq!(h.texts(), [expected]);
}

#[test]
fn component_call_survives_button_unmount() {
    check_call(COMPONENT_CALL, "done");
}

#[test]
fn inline_handler_call_survives_button_unmount() {
    let source = COMPONENT_CALL.replace(
        "Btn(on_tap: go)",
        "Box #[width: 100, height: 80, tap => go()] {}",
    );
    check_call(&source, "done");
}

#[test]
fn component_latest_call_survives_button_unmount() {
    check_call(
        &COMPONENT_CALL.replace("json.parse", "latest json.parse"),
        "done",
    );
}

#[test]
fn component_stream_survives_button_unmount() {
    let source = COMPONENT_CALL
        .replace("Json as json", "Streams as streams")
        .replace(r#"json.parse("1") ok"#, "streams.burst(1) each");
    let mut h = Harness::new(&source);
    h.tap(50.0, 40.0);
    assert_eq!(h.texts(), ["busy"]);
    assert_eq!(h.interp.outstanding_continuations(), 1);
    h.drain_ends(1);
    h.tick();
    assert_eq!(h.texts(), ["done"]);
}

#[test]
fn branch_local_actions_discard_an_already_queued_reply() {
    for button in [
        "Btn(on_tap: { CALL })",
        "Box #[width: 100, height: 80, tap => { CALL }] {}",
    ] {
        let source = COMPONENT_CALL
            .replace("when phase", "when open && phase")
            .replace("var phase", "var open = true\n    var phase")
            .replace("Btn(on_tap: go)", button)
            .replace(
                "CALL",
                r#"json.parse("1") ok v => { phase = "done" } err e => { phase = "failed" }"#,
            );
        let mut h = Harness::new(&source);
        h.tap(50.0, 40.0);
        // Queue the reply before closing the branch so cancellation cannot
        // race the dispatcher and prevent the reply from being sent.
        let results = h.take_available();
        assert_eq!(h.interp.outstanding_continuations(), 1);
        h.set("open", byard_compiler::interp::env::Value::Bool(false));
        h.tick();
        assert_eq!(h.interp.outstanding_continuations(), 0);
        let _ = h.interp.apply_io_results(results);
        h.tick();
        assert_eq!(h.texts(), ["idle"]);
    }
}
