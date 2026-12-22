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
use byard_core::bridge::{ControllerRegistry, Dispatcher};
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
}

impl Seen {
    fn marks(&self) -> MutexGuard<'_, Vec<i64>> {
        self.marks.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[byard::byard_controller]
#[derive(Clone)]
struct Worker {
    seen: Arc<Seen>,
}

#[byard::byard_controller]
impl Worker {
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
