//! What a view may count on when it calls a controller, for the controllers
//! apps write: with `#[byard_controller]`, through the real pool, relay and
//! interpreter. Every call is answered, and calls start in the order the view
//! made them.

// The methods take what the boundary hands them, by value and with `&self`.
#![allow(clippy::unused_self, clippy::needless_pass_by_value)]

use std::fmt::Write as _;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use byard_compiler::interp::eval::{Interpreter, RenderNode};
use byard_compiler::parser::parse;
use byard_core::bridge::{ControllerRegistry, Dispatcher, HostValue};
use byard_core::frame::RenderFrame;
use byard_core::platform::{EventKind, InputEvent};
use byard_core::relay::Relay;

/// How long anything here may take before the test says it is stuck.
const PATIENCE: Duration = Duration::from_secs(10);

/// Gives the thread back once, as a method that awaits something does.
async fn pause() {
    let mut waited = false;
    std::future::poll_fn(|cx| {
        if waited {
            return std::task::Poll::Ready(());
        }
        waited = true;
        cx.waker().wake_by_ref();
        std::task::Poll::Pending
    })
    .await;
}

/// Awaits until `met`, or says it never was.
async fn until(met: impl Fn() -> bool) -> bool {
    let deadline = Instant::now() + PATIENCE;
    while !met() {
        if Instant::now() > deadline {
            return false;
        }
        pause().await;
    }
    true
}

/// What the controller's methods did, seen from the test.
#[derive(Default)]
struct Seen {
    marks: Mutex<Vec<i64>>,
    arrived: AtomicUsize,
    released: AtomicBool,
    started: AtomicUsize,
    dropped: AtomicUsize,
    writing: AtomicBool,
}

struct Pending<'a>(&'a Seen);

impl Drop for Pending<'_> {
    fn drop(&mut self) {
        self.0.dropped.fetch_add(1, Ordering::SeqCst);
    }
}

impl Seen {
    fn marks(&self) -> MutexGuard<'_, Vec<i64>> {
        self.marks.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[derive(byard::FromHostValue)]
struct Size {
    width: u32,
    #[host(rename = "tallAs")]
    height: u32,
}

#[byard::byard_controller]
#[derive(Clone)]
struct Worker {
    seen: Arc<Seen>,
}

#[byard::byard_controller]
impl Worker {
    #[byard(read, rename = "lookup")]
    async fn look_up(&self) -> i64 {
        self.waiting().await
    }

    fn events(&self) -> impl byard::Stream<Item = i64> {
        let seen = Arc::clone(&self.seen);
        byard::feed(move |tx| async move {
            let _sender = tx;
            let _pending = Pending(&seen);
            seen.started.fetch_add(1, Ordering::SeqCst);
            std::future::pending::<()>().await;
        })
    }

    #[byard(latest)]
    fn newest(&self) -> impl byard::Stream<Item = i64> {
        self.events()
    }

    async fn waiting(&self) -> i64 {
        let _pending = Pending(&self.seen);
        self.seen.started.fetch_add(1, Ordering::SeqCst);
        std::future::pending().await
    }

    #[byard(complete)]
    async fn save(&self, n: i64) -> i64 {
        assert!(!self.seen.writing.swap(true, Ordering::SeqCst));
        self.mark(-n);
        assert!(until(|| self.seen.released.load(Ordering::SeqCst)).await);
        self.seen.writing.store(false, Ordering::SeqCst);
        self.mark(n)
    }

    #[byard(complete)]
    async fn append(&self, n: i64) -> i64 {
        assert!(!self.seen.writing.swap(true, Ordering::SeqCst));
        pause().await;
        self.seen.writing.store(false, Ordering::SeqCst);
        self.mark(n)
    }

    #[byard(complete)]
    fn flush(&self, n: i64) -> i64 {
        assert!(!self.seen.writing.load(Ordering::SeqCst));
        self.mark(n)
    }

    fn boom(&self) -> i64 {
        panic!("no tile at 4, 2")
    }

    async fn boom_later(&self, tile: i64) -> i64 {
        pause().await;
        panic!("no tile {tile}")
    }

    fn boom_stream(&self) -> impl byard::Stream<Item = i64> {
        byard::feed(|tx| async move {
            let _ = tx.send(7).await;
            pause().await;
            panic!("the feed broke")
        })
    }

    fn boom_starting(&self) -> impl byard::Stream<Item = i64> {
        let feed = byard::feed(|tx| async move {
            let _ = tx.send(1).await;
        });
        assert!(self.seen.marks().len() > 1_000, "nothing to stream");
        feed
    }

    /// Notes `n` in the order the bodies run.
    fn mark(&self, n: i64) -> i64 {
        self.seen.marks().push(n);
        n
    }

    async fn mark_async(&self, n: i64) -> i64 {
        self.seen.marks().push(n);
        pause().await;
        n
    }

    fn mark_stream(&self, n: i64) -> impl byard::Stream<Item = i64> {
        self.seen.marks().push(n);
        byard::feed(move |tx| async move {
            let _ = tx.send(n).await;
        })
    }

    fn level(&self, level: u8) -> i64 {
        self.mark(i64::from(level))
    }

    async fn count(&self, by: u32) -> i64 {
        pause().await;
        self.mark(i64::from(by))
    }

    fn fade(&self, levels: Vec<u8>) -> i64 {
        levels.into_iter().map(|n| self.level(n)).sum()
    }

    fn resize(&self, size: Size) -> i64 {
        self.mark(i64::from(size.width) + i64::from(size.height))
    }

    fn tick_from(&self, start: i16) -> impl byard::Stream<Item = i64> {
        self.mark_stream(i64::from(start))
    }

    /// The last parameter may be left out, because it is an `Option`.
    fn note(&self, n: i64, label: Option<String>) -> String {
        self.mark(n);
        label.unwrap_or_else(|| "no label".to_string())
    }

    /// Answers whether two calls of this were running at once.
    async fn meet(&self) -> bool {
        self.seen.arrived.fetch_add(1, Ordering::SeqCst);
        until(|| self.seen.arrived.load(Ordering::SeqCst) == 2).await
    }

    /// Keeps its thread until `release` has run.
    fn hold(&self) -> bool {
        let deadline = Instant::now() + PATIENCE;
        while !self.seen.released.load(Ordering::SeqCst) {
            if Instant::now() > deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        true
    }

    fn release(&self) {
        self.seen.released.store(true, Ordering::SeqCst);
    }
}

struct App {
    interp: Interpreter,
    tree: Vec<RenderNode>,
    relay: Relay,
    frame: RenderFrame,
    seen: Arc<Seen>,
}

impl App {
    /// A view whose button runs `action`, over a `Text` that shows `status`.
    fn with_action(action: &str) -> Self {
        Self::new(&format!(
            r#"
View Main() {{
    inject Worker as worker
    var status: Str = "idle"
    var tries: Int = 0
    Column {{
        Text("{{status}}") #[height: 20]
        Text("{{tries}}") #[height: 20]
        Button("go") #[width: 120, height: 40] => {{ {action} }}
    }}
}}
"#
        ))
    }

    fn new(source: &str) -> Self {
        let parsed = parse(source);
        assert!(parsed.errors.is_empty(), "{:?}\n{source}", parsed.errors);
        let relay = Relay::new().unwrap_or_else(|e| panic!("no relay: {e}"));
        let seen = Arc::new(Seen::default());
        let mut registry = ControllerRegistry::new();
        registry.insert(Arc::new(Worker {
            seen: Arc::clone(&seen),
        }));
        let dispatcher = Dispatcher::new(registry, relay.io_handle(), relay.io_result_sender());
        let mut interp = Interpreter::new();
        interp.set_dispatcher(dispatcher);
        interp.load_views(&parsed.views);
        let known: Vec<&str> = parsed.views.iter().map(|v| v.name.as_str()).collect();
        let tree = interp.lower_view(&parsed.views[0], &known);
        interp.tick();
        let mut app = Self {
            interp,
            tree,
            relay,
            frame: RenderFrame::new(),
            seen,
        };
        app.render();
        app
    }

    fn render(&mut self) {
        self.frame.clear();
        self.interp
            .render(&self.tree, &mut self.frame, 800.0, 600.0);
    }

    /// Presses the button.
    fn go(&mut self) {
        let at = |kind, time_ms| InputEvent {
            surface: byard_core::SurfaceId::MAIN,
            kind,
            pos: (60.0, 60.0),
            time_ms,
            ..InputEvent::default()
        };
        self.interp
            .dispatch_events(&[at(EventKind::PointerDown, 0), at(EventKind::PointerUp, 10)]);
        self.interp.tick();
        self.render();
    }

    /// Applies what the pool has sent until `done`.
    fn apply_until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        let deadline = Instant::now() + PATIENCE;
        while !done(self) {
            assert!(
                Instant::now() < deadline,
                "still waiting for {what}: {:?}",
                self.texts()
            );
            let results: Vec<_> = std::iter::from_fn(|| self.relay.try_recv_io_result()).collect();
            if results.is_empty() {
                std::thread::yield_now();
                continue;
            }
            let _ = self.interp.apply_io_results(results);
            self.interp.tick();
            self.render();
        }
    }

    /// Applies every answer that is owed.
    fn settle(&mut self) {
        self.apply_until("every call to be answered", |app| {
            app.interp.outstanding_continuations() == 0
        });
    }

    fn texts(&self) -> Vec<&str> {
        self.frame.texts().iter().map(|t| t.text.as_str()).collect()
    }
}

// ── a method that panics ─────────────────────────────────────────────────

#[test]
fn a_method_that_panics_answers_with_an_error() {
    let mut app = App::with_action(
        "worker.boom() ok n => { status = \"{n}\" } err e => { status = \"{e.kind}: {e.message}\" }",
    );
    app.go();
    app.settle();
    assert_eq!(app.texts()[0], "panicked: `boom` panicked: no tile at 4, 2");
}

#[test]
fn a_method_that_panics_after_awaiting_answers_with_an_error() {
    let mut app = App::with_action(
        "worker.boomLater(9) ok n => { status = \"{n}\" } err e => { status = \"{e.kind}: {e.message}\" }",
    );
    app.go();
    app.settle();
    assert_eq!(app.texts()[0], "panicked: `boomLater` panicked: no tile 9");
}

#[test]
fn a_stream_that_panics_ends_with_an_error() {
    let mut app = App::with_action(
        "worker.boomStream() each n => { tries = n } done => { status = \"done\" } err e => { status = \"{e.kind}: {e.message}\" }",
    );
    app.go();
    app.settle();
    // The item it sent first still arrived.
    assert_eq!(
        app.texts()[..2],
        ["panicked: `boomStream` panicked: the feed broke", "7"]
    );
}

#[test]
fn a_stream_method_that_panics_before_its_stream_ends_with_an_error() {
    let mut app = App::with_action(
        "worker.boomStarting() each n => { tries = n } done => { status = \"done\" } err e => { status = \"{e.kind}: {e.message}\" }",
    );
    app.go();
    app.settle();
    assert_eq!(
        app.texts()[..2],
        ["panicked: `boomStarting` panicked: nothing to stream", "0"]
    );
}

#[test]
fn the_pool_keeps_working_after_many_panics() {
    // More than any pool has threads.
    let mut action = String::new();
    for _ in 0..200 {
        action.push_str("worker.boom() err e => { tries = tries + 1 }\n");
    }
    action.push_str("worker.mark(3) ok n => { status = \"alive {n}\" }");
    let mut app = App::with_action(&action);
    app.go();
    app.settle();
    assert_eq!(app.texts()[..2], ["alive 3", "200"]);
    assert_eq!(*app.seen.marks(), [3]);
}

// ── the order calls start in ─────────────────────────────────────────────

/// An action that makes twenty calls, by the methods named in turn.
fn twenty(methods: &[&str]) -> String {
    let mut action = String::new();
    for (n, method) in (0..20).zip(methods.iter().cycle()) {
        let arm = if method.ends_with("Stream") {
            "each n => { tries = n }"
        } else {
            "ok n => { tries = n }"
        };
        let _ = writeln!(action, "worker.{method}({n}) {arm}");
    }
    action
}

fn starts_in_order(methods: &[&str]) {
    let mut app = App::with_action(&twenty(methods));
    let expected: Vec<i64> = (0..20).collect();
    for round in 0..200 {
        app.go();
        app.settle();
        let ran = std::mem::take(&mut *app.seen.marks());
        assert_eq!(ran, expected, "round {round} of {methods:?}");
    }
}

#[test]
fn calls_made_in_one_action_run_in_that_order() {
    starts_in_order(&["mark"]);
}

#[test]
fn asynchronous_calls_begin_in_the_order_they_were_made() {
    starts_in_order(&["markAsync", "mark"]);
}

#[test]
fn streams_begin_in_order_with_the_calls_around_them() {
    starts_in_order(&["markStream"]);
    starts_in_order(&["mark", "markStream", "markAsync"]);
}

#[test]
fn calls_that_have_begun_overlap() {
    let mut app = App::with_action(
        "worker.meet() ok met => { tries = met ? tries + 1 : tries } \
         worker.meet() ok met => { tries = met ? tries + 1 : tries }",
    );
    app.go();
    app.settle();
    assert_eq!(app.texts()[1], "2", "each call saw the other running");
}

#[test]
fn a_method_that_blocks_its_thread_does_not_hold_up_the_next_call() {
    let mut app = App::with_action(
        "worker.hold() ok released => { status = released ? \"released\" : \"gave up\" } \
         worker.release()",
    );
    app.go();
    app.settle();
    assert_eq!(app.texts()[0], "released");
}

#[test]
fn writes_of_different_methods_finish_in_placement_order() {
    starts_in_order(&["append", "flush"]);
}

#[byard::byard_controller]
#[derive(Clone)]
struct Other {
    seen: Arc<Seen>,
}

#[byard::byard_controller]
impl Other {
    #[byard(complete)]
    fn save(&self) {
        self.seen.marks().push(3);
    }
}

#[test]
fn a_blocked_write_only_holds_up_writes_to_that_controller() {
    let relay = Relay::new().unwrap();
    let seen = Arc::new(Seen::default());
    let mut registry = ControllerRegistry::new();
    let worker = registry.insert(Arc::new(Worker {
        seen: Arc::clone(&seen),
    }));
    let other = registry.insert(Arc::new(Other {
        seen: Arc::clone(&seen),
    }));
    let dispatcher = Dispatcher::new(registry, relay.io_handle(), relay.io_result_sender());
    drop(dispatcher.spawn_call(worker, "save", vec![HostValue::Int(1)], 1));
    wait_for(|| !seen.marks().is_empty());
    drop(dispatcher.spawn_call(worker, "flush", vec![HostValue::Int(2)], 2));
    drop(dispatcher.spawn_call(other, "save", vec![], 3));
    let _ordinary = dispatcher.spawn_call(worker, "mark", vec![HostValue::Int(4)], 4);
    wait_for(|| seen.marks().len() == 3);
    // Longer than the start-order limit. Even then the next write must wait.
    std::thread::sleep(Duration::from_millis(75));
    seen.released.store(true, Ordering::SeqCst);
    relay.finish_calls();
    let mut marks = seen.marks();
    marks[1..3].sort_unstable();
    assert_eq!(*marks, [-1, 3, 4, 1, 2]);
}

const MODES: &str = r#"
View Main() {
    inject Worker as worker
    var open = true
    var tries = 0
    Column {
        Text("{tries}") #[height: 40]
        when open {
            Button("go") #[width: 120, height: 40] => {
                latest worker.lookup() ok n => { tries = tries + n }
                latest worker.waiting() ok n => { tries = tries + n }
                latest worker.events() each n => { tries = tries + n }
                latest worker.newest() each n => { tries = tries + n }
                latest worker.save(1) ok n => { tries = tries + n }
            }
        }
    }
}
"#;

fn wait_for(mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !done() {
        assert!(Instant::now() < deadline, "controller stalled");
        std::thread::yield_now();
    }
}

#[test]
fn latest_unmount_and_reload_drop_reads_but_keep_running_and_queued_writes() {
    for reload in [false, true] {
        let mut app = App::new(MODES);
        // Replace a running write, then a queued one.
        for tap in 1..=3 {
            app.go();
            wait_for(|| {
                app.seen.started.load(Ordering::SeqCst) == 4 * tap
                    && app.seen.dropped.load(Ordering::SeqCst) == 4 * (tap - 1)
                    && !app.seen.marks().is_empty()
            });
            assert_eq!(app.interp.outstanding_continuations(), 5);
        }
        if reload {
            app.interp.reload(
                &parse(MODES).views[0],
                byard_compiler::interp::reload::ReloadKind::StructureIncompatible,
            );
        } else {
            let open = app
                .interp
                .var_signal(&byard_compiler::Symbol::intern("open"))
                .unwrap();
            app.interp
                .write_var(open, byard_compiler::interp::env::Value::Bool(false));
            app.interp.tick();
            app.render();
        }
        wait_for(|| app.seen.dropped.load(Ordering::SeqCst) == 12);
        assert_eq!(app.interp.outstanding_continuations(), 0);
        assert_eq!(*app.seen.marks(), [-1]);
        app.seen.released.store(true, Ordering::SeqCst);
        let mut replies = Vec::new();
        wait_for(|| {
            replies.extend(app.relay.try_recv_io_result());
            replies.len() == 3
        });
        assert_eq!(*app.seen.marks(), [-1, 1, -1, 1, -1, 1]);
        let _ = app.interp.apply_io_results(replies);
        let tries = app
            .interp
            .var_signal(&byard_compiler::Symbol::intern("tries"))
            .unwrap();
        assert_eq!(
            app.interp.peek(tries),
            byard_compiler::interp::env::Value::Int(0)
        );
    }
}

#[test]
fn quitting_drops_both_kinds_of_stream() {
    let mut app = App::with_action("worker.events() worker.newest()");
    app.go();
    wait_for(|| app.seen.started.load(Ordering::SeqCst) == 2);
    drop(app.relay);
    assert_eq!(app.seen.dropped.load(Ordering::SeqCst), 2);
}

#[test]
fn quit_drops_a_read_while_waiting_for_both_writes() {
    let mut app = App::with_action("worker.lookup() worker.save(1) worker.flush(2)");
    app.go();
    wait_for(|| app.seen.started.load(Ordering::SeqCst) == 1 && !app.seen.marks().is_empty());
    let seen = &app.seen;
    std::thread::scope(|scope| {
        scope.spawn(|| {
            wait_for(|| seen.dropped.load(Ordering::SeqCst) == 1);
            seen.released.store(true, Ordering::SeqCst);
        });
        app.relay.finish_calls();
        assert_eq!(*seen.marks(), [-1, 1, 2]);
    });
}

// ── arguments that do not fit ────────────────────────────────────────────

/// What the `err` arm of `call` read, and what the methods did before it.
fn refusal(call: &str) -> (String, Vec<i64>) {
    let arms = if call.starts_with("tickFrom") {
        "each r => { status = \"ran\" }"
    } else {
        "ok r => { status = \"ran\" }"
    };
    let mut app = App::with_action(&format!(
        "worker.{call} {arms} err e => {{ status = \"{{e.kind}} at {{e.path}}: {{e.message}}\" }}"
    ));
    app.go();
    app.settle();
    let ran = std::mem::take(&mut *app.seen.marks());
    (app.texts().concat().replace("0go", ""), ran)
}

#[test]
fn a_number_its_type_cannot_hold_is_refused_and_the_method_does_not_run() {
    for (call, said) in [
        (
            "level(300)",
            "bad_argument at level: `level` cannot take its argument `level`: \
             300 is not a `u8`, which goes from 0 to 255",
        ),
        (
            "count(-1)",
            "bad_argument at by: `count` cannot take its argument `by`: \
             -1 is not a `u32`, which goes from 0 to 4294967295",
        ),
        (
            "level(255.5 + 1.0)",
            "bad_argument at level: `level` cannot take its argument `level`: \
             256.5 is not a `u8`, which goes from 0 to 255",
        ),
        (
            "fade([1, 2, 256])",
            "bad_argument at levels[2]: `fade` cannot take its argument `levels[2]`: \
             256 is not a `u8`, which goes from 0 to 255",
        ),
        (
            "resize({ width: 1, tallAs: -2 })",
            "bad_argument at size.tallAs: `resize` cannot take its argument `size.tallAs`: \
             -2 is not a `u32`, which goes from 0 to 4294967295",
        ),
        (
            "tickFrom(40000)",
            "bad_argument at start: `tickFrom` cannot take its argument `start`: \
             40000 is not an `i16`, which goes from -32768 to 32767",
        ),
    ] {
        assert_eq!(refusal(call), (said.to_string(), Vec::new()), "{call}");
    }
}

#[test]
fn a_number_at_either_end_of_its_type_is_taken() {
    for (call, n) in [
        ("level(0)", 0),
        ("level(255)", 255),
        ("level(255.9)", 255),
        ("count(4294967295)", 4_294_967_295),
    ] {
        assert_eq!(refusal(call), ("ran".to_string(), vec![n]), "{call}");
    }
}

#[test]
fn the_wrong_number_of_arguments_is_refused_and_the_method_does_not_run() {
    for (call, said) in [
        (
            "mark()",
            "bad_argument at n: `mark(n)` needs `n`, and this call gives no arguments",
        ),
        (
            "mark(1, 2, 3)",
            "bad_argument at : `mark(n)` takes 1 argument, and this call gives 3",
        ),
        (
            "release(1)",
            "bad_argument at : `release()` takes no arguments, and this call gives 1",
        ),
        (
            "note()",
            "bad_argument at n: `note(n, label)` needs `n`, and this call gives no arguments",
        ),
        (
            "tickFrom(1, 2)",
            "bad_argument at : `tickFrom(start)` takes 1 argument, and this call gives 2",
        ),
    ] {
        assert_eq!(refusal(call), (said.to_string(), Vec::new()), "{call}");
    }
}

#[test]
fn a_last_option_may_be_left_out() {
    let mut app = App::with_action(
        "worker.note(1) ok r => { status = r } \
         worker.note(2, \"two\") ok r => { tries = r == \"two\" ? 2 : 0 }",
    );
    app.go();
    app.settle();
    assert_eq!(app.texts()[..2], ["no label", "2"]);
}
