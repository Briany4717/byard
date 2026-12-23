//! End-to-end coverage of the controller boundary (RFC-0028 §4–§7) and the
//! lifecycle effects that drive it (RFC-0028 §4b).
//!
//! These are integration tests rather than unit tests on purpose. The thing
//! this phase adds is a *path*, from an action, through the Tokio pool, back
//! onto the logic thread, into a `var`, and onto the screen, and every unit
//! along it already existed and already passed its own tests while the path
//! did not work at all. So each test here drives the real `Relay`, the real
//! registry and the real `Interpreter`, and asserts on what is rendered.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use byard_compiler::interp::eval::Interpreter;
use byard_compiler::parser::ast::root_view;
use byard_compiler::parser::parse;
use byard_core::bridge::{BoxFuture, Controller, ControllerRegistry, Dispatcher, HostValue};
use byard_core::frame::RenderFrame;
use byard_core::relay::Relay;

/// Every method a controller was reached by and the arguments it was given,
/// in order.
type Seen = Arc<Mutex<Vec<(String, Vec<HostValue>)>>>;

/// A controller whose replies the test decides, so a success, a failure and a
/// slow answer are all reachable without a network.
struct Echo {
    /// How many times `invoke` has been reached, so "the call was actually
    /// placed" is observable separately from "its reply was applied".
    calls: Arc<AtomicUsize>,
    /// Every method reached and the arguments it was given.
    seen: Seen,
}

use byard_compiler::edition::Edition;
use byard_compiler::resolve::{Controllers, PackageProvider, SourceFile, resolve_program_in};
use byard_core::bridge::contract::{
    AnswerRef, Descriptor, FieldRef, Interface, MethodRef, TypeRef,
};

const TAKE: MethodRef = MethodRef {
    name: "take",
    doc: "",
    params: &[FieldRef {
        name: "count",
        ty: TypeRef::Int { min: 0, max: 255 },
    }],
    secret: &[],
    answer: AnswerRef::Once(TypeRef::Bool),
    err: Some(TypeRef::Str),
    mode: None,
};
static ECHO: Descriptor = Descriptor {
    name: "Echo",
    version: 1,
    needs: &[],
    methods: &[TAKE],
};

struct Files(bool);
impl PackageProvider for Files {
    fn controllers(&mut self, _: &str) -> Result<Controllers, String> {
        let mut table = Controllers::new();
        if self.0 {
            table.insert("Echo".into(), Interface::of(&ECHO).unwrap());
        }
        Ok(table)
    }
    fn package_files(&mut self, _: &str, _: &str) -> Result<Vec<SourceFile>, String> {
        unreachable!()
    }
}

impl Controller for Echo {
    fn descriptor(&self) -> Option<&'static Descriptor> {
        Some(&ECHO)
    }

    fn type_name(&self) -> &'static str {
        "Echo"
    }

    fn invoke(
        &self,
        method: &str,
        args: Vec<HostValue>,
    ) -> BoxFuture<'static, Result<HostValue, HostValue>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((method.to_string(), args.clone()));
        let out = match method {
            "take" => match args.first() {
                Some(HostValue::Int(1)) => Err(HostValue::Str("empty".into())),
                Some(HostValue::Int(2)) => Ok(HostValue::Int(2)),
                _ => Ok(HostValue::Bool(true)),
            },
            "say" => Ok(HostValue::Record(vec![(
                "text".to_string(),
                args.into_iter().next().unwrap_or(HostValue::Unit),
            )])),
            "fail" => Err(HostValue::Record(vec![(
                "message".to_string(),
                HostValue::Str("nope".to_string()),
            )])),
            "dismiss" => Err(HostValue::Record(vec![
                ("kind".to_string(), HostValue::Str("gone".to_string())),
                ("message".to_string(), HostValue::Str("late".to_string())),
            ])),
            other => Err(HostValue::Record(vec![(
                "message".to_string(),
                HostValue::Str(format!("no method {other}")),
            )])),
        };
        Box::pin(async move { out })
    }
}

/// A running interpreter wired to a real relay, plus the knobs a test needs:
/// tap a button, pump the async round trip, read the screen.
struct Harness {
    interp: Interpreter,
    tree: Vec<byard_compiler::interp::eval::RenderNode>,
    relay: Relay,
    frame: RenderFrame,
    calls: Arc<AtomicUsize>,
    seen: Seen,
    /// The clock the events carry, so a drag's moves are told apart.
    t: u64,
}

impl Harness {
    fn new(source: &str) -> Self {
        let parsed = parse(source);
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        Self::with_views(&parsed.views)
    }

    fn with_views(views: &[byard_compiler::parser::ast::ViewDecl]) -> Self {
        let relay = Relay::new().expect("relay");
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let mut registry = ControllerRegistry::new();
        registry.insert(Arc::new(Echo {
            calls: Arc::clone(&calls),
            seen: Arc::clone(&seen),
        }));
        let dispatcher = Dispatcher::new(registry, relay.io_handle(), relay.io_result_sender());

        let mut interp = Interpreter::new();
        interp.set_dispatcher(dispatcher);
        interp.load_views(views);
        let known: Vec<&str> = views.iter().map(|v| v.name.as_str()).collect();
        let tree = interp.lower_view(&views[0], &known);
        interp.tick();
        let mut harness = Self {
            interp,
            tree,
            relay,
            frame: RenderFrame::new(),
            calls,
            seen,
            t: 0,
        };
        harness.render();
        harness
    }

    /// Sends one input event, one tick and one frame after the last.
    fn send(
        &mut self,
        kind: byard_core::platform::EventKind,
        pos: (f32, f32),
        payload: Option<byard_core::InputPayload>,
    ) {
        self.t += 16;
        self.interp.dispatch_events(&[byard_core::InputEvent {
            surface: byard_core::SurfaceId::MAIN,
            kind,
            pos,
            payload,
            time_ms: self.t,
            ..byard_core::InputEvent::default()
        }]);
        self.interp.tick();
        self.render();
    }

    /// Presses at `from`, moves in two steps to `to` and lets go there, one
    /// event per tick.
    fn drag(&mut self, from: (f32, f32), to: (f32, f32)) {
        use byard_core::platform::EventKind;
        let mid = (f32::midpoint(from.0, to.0), f32::midpoint(from.1, to.1));
        self.send(EventKind::PointerMove, from, None);
        self.send(EventKind::PointerDown, from, None);
        self.send(EventKind::PointerMove, mid, None);
        self.send(EventKind::PointerMove, to, None);
        self.send(EventKind::PointerUp, to, None);
    }

    /// Waits until the controller has been reached `count` times in all, then
    /// hands back what each call was given.
    fn seen_after(&self, count: usize) -> Vec<(String, Vec<HostValue>)> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while self.calls.load(Ordering::SeqCst) < count && std::time::Instant::now() < deadline {
            std::thread::yield_now();
        }
        self.seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn render(&mut self) {
        self.frame.clear();
        self.interp
            .render(&self.tree, &mut self.frame, 800.0, 600.0);
    }

    /// The rendered text lines, in paint order.
    fn texts(&self) -> Vec<String> {
        self.frame.texts().iter().map(|t| t.text.clone()).collect()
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
            ..byard_core::InputEvent::default()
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

    /// Waits for a reply to land on the relay's logic channel, applies it, and
    /// re-renders. Returns whether anything was applied.
    fn pump(&mut self) -> bool {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let mut results = Vec::new();
        while results.is_empty() && std::time::Instant::now() < deadline {
            while let Some(result) = self.relay.try_recv_io_result() {
                results.push(result);
            }
            if results.is_empty() {
                std::thread::yield_now();
            }
        }
        let applied = self.interp.apply_io_results(results);
        self.interp.tick();
        self.render();
        applied
    }
}

/// A view with one button that calls `Echo::say` and both arms written.
const SAY_VIEW: &str = r#"
View Main() {
    inject Echo as echo
    var status: Str = "idle"
    Column {
        Text("{status}")
        Button("go") #[width: 100, height: 40]
            => { echo.say("hi") ok r => { status = r.text } err e => { status = e.message } }
    }
}
"#;

// ── grammar (RFC-0028 §4) ────────────────────────────────────────────────

#[test]
fn result_arms_parse_and_ok_and_err_stay_ordinary_identifiers_elsewhere() {
    // The arms are contextual: the trigger is `IDENT IDENT "=>"` right after a
    // call, so a `var` named `ok` in the same file must still be a `var`.
    let parsed = parse(
        r#"
View Main() {
    inject Echo as echo
    var ok: Int = 1
    var err: Int = 2
    Text("{ok}{err}")
    Button("g") => { echo.say("hi") ok r => { ok = 3 } }
}
"#,
    );
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
}

#[test]
fn a_call_in_a_pure_context_is_rejected() {
    // RFC-0028 §4: a call is an effect. A `let` is a projection, and a
    // projection that could place a network call would re-place it every time
    // it was re-pulled.
    let mut harness = Harness::new(
        r#"
View Main() {
    inject Echo as echo
    let bad = echo.say("hi")
    Text("x")
}
"#,
    );
    harness.render();
    assert!(
        harness
            .interp
            .errors()
            .iter()
            .any(|e| e.kind() == "EffectInPureContext"),
        "expected EffectInPureContext, got {:?}",
        harness.interp.errors()
    );
}

// ── the round trip (RFC-0028 §5) ─────────────────────────────────────────

#[test]
fn a_tap_places_a_call_and_the_reply_writes_the_var() {
    let mut harness = Harness::new(SAY_VIEW);
    assert_eq!(harness.texts()[0], "idle");

    harness.tap(50.0, 40.0);
    assert_eq!(
        harness.interp.outstanding_continuations(),
        1,
        "the tap must have placed exactly one call"
    );
    // The action returned immediately: the frame it produced still shows the
    // pre-call state, which is the point of not blocking.
    assert_eq!(harness.texts()[0], "idle");

    assert!(
        harness.pump(),
        "the reply must report that it changed state"
    );
    assert_eq!(
        harness.calls.load(Ordering::SeqCst),
        1,
        "the controller method itself ran exactly once, on the pool"
    );
    assert_eq!(harness.texts()[0], "hi");
}

#[test]
fn a_failing_call_runs_the_err_arm() {
    let mut harness = Harness::new(
        r#"
View Main() {
    inject Echo as echo
    var status: Str = "idle"
    Column {
        Text("{status}")
        Button("go") #[width: 100, height: 40]
            => { echo.fail() ok r => { status = "unreachable" } err e => { status = e.message } }
    }
}
"#,
    );
    harness.tap(50.0, 40.0);
    harness.pump();
    assert_eq!(harness.texts()[0], "nope");
}

#[test]
fn an_if_runs_inside_the_ok_and_err_arms() {
    // A guard in a result arm used to check clean and never run.
    let view = |call: &str| {
        format!(
            r#"
View Main() {{
    inject Echo as echo
    var status: Str = "idle"
    Column {{
        Text("{{status}}")
        Button("go") #[width: 100, height: 40]
            => {{ echo.{call} ok r => {{ if r.text == "hi" {{ status = "ok-guard" }} else {{ status = "wrong" }} }} err e => {{ if e.message == "nope" {{ status = "err-guard" }} }} }}
    }}
}}
"#
        )
    };
    let mut ok = Harness::new(&view(r#"say("hi")"#));
    ok.tap(50.0, 40.0);
    ok.pump();
    assert_eq!(ok.texts()[0], "ok-guard");
    let mut err = Harness::new(&view("fail()"));
    err.tap(50.0, 40.0);
    err.pump();
    assert_eq!(err.texts()[0], "err-guard");
}

#[test]
fn a_continuation_is_one_shot() {
    // RFC-0028 §5 step 4: applied, then removed. Two taps must leave two
    // continuations and clear both, not accumulate.
    let mut harness = Harness::new(SAY_VIEW);
    harness.tap(50.0, 40.0);
    assert_eq!(harness.interp.outstanding_continuations(), 1);
    while harness.calls.load(Ordering::SeqCst) == 0 {
        std::thread::yield_now();
    }
    // Let the pool task send its reply before the reload cancels it, so
    // `pump` observes a reply that actually arrived for the old program.
    std::thread::sleep(std::time::Duration::from_millis(10));
    harness.pump();
    assert_eq!(harness.interp.outstanding_continuations(), 0);

    harness.tap(50.0, 40.0);
    harness.pump();
    assert_eq!(harness.interp.outstanding_continuations(), 0);
}

#[test]
fn a_reply_for_a_reloaded_program_is_discarded_not_applied() {
    // A reply is one-shot and scope-bound. The `var` must keep the value it
    // had; the alternative, writing it, would apply an answer to a question a
    // different program asked.
    let mut harness = Harness::new(SAY_VIEW);
    harness.tap(50.0, 40.0);
    assert_eq!(harness.interp.outstanding_continuations(), 1);
    // Hold the actual reply across reload. Entering invoke does not mean
    // the dispatcher has sent it yet, and reload can cancel a pending send.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    let reply = loop {
        if let Some(result) = harness.relay.try_recv_io_result() {
            break result;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "no reply before reload"
        );
        std::thread::yield_now();
    };

    let replacement = parse(SAY_VIEW);
    harness.interp.reload(
        &replacement.views[0],
        byard_compiler::interp::reload::ReloadKind::StructureIncompatible,
    );
    assert_eq!(
        harness.interp.outstanding_continuations(),
        0,
        "a reload drops every pending continuation"
    );

    assert!(
        !harness.interp.apply_io_results(vec![reply]),
        "a reply with no continuation must apply nothing"
    );
    let discard = harness
        .interp
        .errors()
        .iter()
        .find(|e| e.kind() == "DiscardedControllerReply")
        .expect("the discard must be reported, not silent");
    // Reported *at the call that was dropped*: a diagnostic anchored at an
    // empty range is one the developer cannot act on, and this is the one
    // place the message is actionable.
    assert!(
        discard.span().end > discard.span().start,
        "the discard must point at its call site, got {:?}",
        discard.span()
    );
    assert_eq!(
        &SAY_VIEW[discard.span().start as usize..discard.span().end as usize],
        r#"echo.say("hi") ok r => { status = r.text } err e => { status = e.message }"#
    );
}

#[test]
fn fire_and_forget_places_the_call_and_needs_no_arms() {
    let mut harness = Harness::new(
        r#"
View Main() {
    inject Echo as echo
    Column {
        Text("static")
        Button("go") #[width: 100, height: 40] => { echo.say("hi") }
    }
}
"#,
    );
    harness.tap(50.0, 40.0);
    assert_eq!(
        harness.interp.outstanding_continuations(),
        0,
        "a call nobody is listening to opens no continuation"
    );
    // The reply still arrives and must be absorbed without a diagnostic.
    harness.pump();
    assert_eq!(harness.calls.load(Ordering::SeqCst), 1);
    assert!(
        !harness
            .interp
            .errors()
            .iter()
            .any(|e| e.kind() == "DiscardedControllerReply"),
        "an expected fire-and-forget reply is not a discard"
    );
}

#[test]
fn a_signal_cannot_cross_the_boundary() {
    // The boundary carries data. Passing the `var` itself (not its
    // value) would put logic-thread state on a pool worker.
    let mut harness = Harness::new(
        r#"
View Main() {
    inject Echo as echo
    fn identity(n) => n
    Column {
        Text("x")
        Button("go") #[width: 100, height: 40] => { echo.say(identity) }
    }
}
"#,
    );
    harness.tap(50.0, 40.0);
    assert_eq!(
        harness.calls.load(Ordering::SeqCst),
        0,
        "the call must be abandoned, not truncated to a placeholder argument"
    );
    assert!(
        harness
            .interp
            .errors()
            .iter()
            .any(|e| e.kind() == "NonDataControllerArg"),
        "expected NonDataControllerArg, got {:?}",
        harness.interp.errors()
    );
}

// ── lifecycle effects (RFC-0028 §4b) ─────────────────────────────────────

#[test]
fn on_mount_runs_once_when_the_view_appears() {
    let mut harness = Harness::new(
        r#"
View Main() {
    var hits: Int = 0
    on mount => { hits = hits + 1 }
    Text("{hits}")
}
"#,
    );
    assert_eq!(harness.texts()[0], "1");
    // Rendering again is not remounting.
    harness.render();
    harness.interp.tick();
    harness.render();
    assert_eq!(harness.texts()[0], "1");
}

#[test]
fn a_mount_effect_may_place_a_call_with_no_input_at_all() {
    // This is the entry point RFC-0028 §4b exists for: a data-backed screen
    // has to be able to ask for its data without the user doing anything.
    let mut harness = Harness::new(
        r#"
View Main() {
    inject Echo as echo
    var status: Str = "loading"
    on mount => { echo.say("auto") ok r => { status = r.text } }
    Text("{status}")
}
"#,
    );
    assert_eq!(harness.texts()[0], "loading");
    // Placing the call is synchronous; running it is the pool's, so the
    // controller's own count is read only once its reply has arrived.
    assert_eq!(
        harness.interp.outstanding_continuations(),
        1,
        "mounting placed exactly one call"
    );
    harness.pump();
    assert_eq!(harness.calls.load(Ordering::SeqCst), 1);
    assert_eq!(harness.texts()[0], "auto");
}

#[test]
fn a_when_branch_remounting_runs_on_mount_again() {
    let mut harness = Harness::new(
        r#"
View Main() {
    var open: Bool = true
    var mounts: Int = 0
    Column {
        Text("{mounts}")
        when open {
            on mount => { mounts = mounts + 1 }
            Text("panel")
        }
    }
}
"#,
    );
    assert_eq!(harness.texts()[0], "1");
    assert_eq!(harness.interp.mounted_effects(), 1);

    let open = harness
        .interp
        .var_signal(&byard_compiler::Symbol::intern("open"))
        .expect("open is a var");
    harness
        .interp
        .write_var(open, byard_compiler::interp::env::Value::Bool(false));
    harness.interp.tick();
    harness.render();
    assert_eq!(
        harness.interp.mounted_effects(),
        0,
        "the collapsed branch's effect must have unmounted"
    );

    harness
        .interp
        .write_var(open, byard_compiler::interp::env::Value::Bool(true));
    harness.interp.tick();
    harness.render();
    assert_eq!(
        harness.texts()[0],
        "2",
        "a branch that comes back mounts again"
    );
}

#[test]
fn on_unmount_runs_when_its_scope_goes_away() {
    let mut harness = Harness::new(
        r#"
View Main() {
    var open: Bool = true
    var closed: Int = 0
    Column {
        Text("{closed}")
        when open {
            on unmount => { closed = closed + 1 }
            Text("panel")
        }
    }
}
"#,
    );
    assert_eq!(harness.texts()[0], "0");

    let open = harness
        .interp
        .var_signal(&byard_compiler::Symbol::intern("open"))
        .expect("open is a var");
    harness
        .interp
        .write_var(open, byard_compiler::interp::env::Value::Bool(false));
    harness.interp.tick();
    harness.render();
    assert_eq!(harness.texts()[0], "1");
}

#[test]
fn an_unmounted_scopes_in_flight_call_is_dropped_with_it() {
    // Nothing survives the scope that started it: a screen that asked for data
    // and then left must not have its answer written into it afterwards.
    let mut harness = Harness::new(
        r#"
View Main() {
    inject Echo as echo
    var open: Bool = true
    var status: Str = "idle"
    Column {
        Text("{status}")
        when open {
            on mount => { echo.say("late") ok r => { status = r.text } }
            Text("panel")
        }
    }
}
"#,
    );
    assert_eq!(harness.interp.outstanding_continuations(), 1);

    let open = harness
        .interp
        .var_signal(&byard_compiler::Symbol::intern("open"))
        .expect("open is a var");
    harness
        .interp
        .write_var(open, byard_compiler::interp::env::Value::Bool(false));
    harness.interp.tick();
    harness.render();
    assert_eq!(
        harness.interp.outstanding_continuations(),
        0,
        "the unmount takes the call it started with it"
    );

    harness.pump();
    assert_eq!(
        harness.texts()[0],
        "idle",
        "the late reply must not write a var the departed scope owned"
    );
}

// ── the registry (RFC-0028 §3) ───────────────────────────────────────────

#[test]
fn an_unregistered_handle_answers_with_an_error_rather_than_vanishing() {
    // The `byard check` path binds an unbound handle so calls still lower. If
    // one is ever actually placed, the failure has to be visible at the call
    // site, not a call that quietly never returns.
    let relay = Relay::new().expect("relay");
    let dispatcher = Dispatcher::new(
        ControllerRegistry::new(),
        relay.io_handle(),
        relay.io_result_sender(),
    );
    let parsed = parse(
        r#"
View Main() {
    inject Ghost as ghost
    var status: Str = "idle"
    Column {
        Text("{status}")
        Button("go") #[width: 100, height: 40]
            => { ghost.anything() ok r => { status = "ok" } err e => { status = e.kind } }
    }
}
"#,
    );
    let mut interp = Interpreter::new();
    interp.set_dispatcher(dispatcher);
    interp.load_views(&parsed.views);
    let tree = interp.lower_view(&parsed.views[0], &["Main"]);
    interp.tick();
    let mut frame = RenderFrame::new();
    interp.render(&tree, &mut frame, 800.0, 600.0);
    // With a registry present, an `inject` nothing provides is an error, the
    // host knows its whole controller set.
    assert!(
        interp
            .errors()
            .iter()
            .any(|e| e.kind() == "UnresolvedInject"),
        "expected UnresolvedInject, got {:?}",
        interp.errors()
    );
}

#[test]
fn a_headless_check_reports_an_unknown_inject_as_a_warning_and_still_checks_the_call() {
    // A two-layer app's controllers are registered by its Rust half at run
    // time, so `byard check` cannot know they exist. Failing every such app
    // would make the checker useless on exactly the apps this phase enables.
    let parsed = parse(SAY_VIEW);
    let mut interp = Interpreter::new();
    interp.load_views(&parsed.views);
    let tree = interp.lower_view(&parsed.views[0], &["Main"]);
    interp.tick();
    let mut frame = RenderFrame::new();
    interp.render(&tree, &mut frame, 800.0, 600.0);

    let errors: Vec<&byard_compiler::CompileError> =
        interp.errors().iter().filter(|e| !e.is_warning()).collect();
    assert!(errors.is_empty(), "no hard errors expected: {errors:?}");
    assert!(
        interp
            .errors()
            .iter()
            .any(|e| e.kind() == "UncheckableInject"),
        "the unknown inject must still be reported, as a warning"
    );
}

// ── the shipped example (the thing a person can actually look at) ────────

/// The `.byd` half of `examples/controller_demo`, loaded as the app loads it
/// (with the kit its `byard.toml` depends on), so the example cannot drift
/// away from the feature it demonstrates.
const DEMO: &str = "examples/controller_demo";

#[test]
fn the_controller_demo_view_mounts_and_places_its_call_against_a_real_registry() {
    // Run the shipped example's own view, with `Greeter` standing in for the
    // crate's controller. Two things are asserted because two things can rot
    // independently: the file still compiles, and the interaction it advertises
    // still happens.
    let relay = Relay::new().expect("relay");
    let calls = Arc::new(AtomicUsize::new(0));
    let mut registry = ControllerRegistry::new();
    registry.insert(Arc::new(Greeter {
        calls: Arc::clone(&calls),
    }));
    registry.insert(Arc::new(Notes));
    let dispatcher = Dispatcher::new(registry, relay.io_handle(), relay.io_result_sender());

    let (manifest, program) = crate::example::load(DEMO);
    let mut interp = Interpreter::new();
    interp.set_dispatcher(dispatcher);
    crate::example::prepare(&mut interp, &manifest, &program);
    let root = root_view(&program.views).expect("a root view");
    let known: Vec<&str> = program.views.iter().map(|v| v.name.as_str()).collect();
    let tree = interp.lower_view(root, &known);
    interp.tick();
    let mut frame = RenderFrame::new();
    interp.render(&tree, &mut frame, 800.0, 600.0);

    let hard: Vec<&byard_compiler::CompileError> =
        interp.errors().iter().filter(|e| !e.is_warning()).collect();
    assert!(hard.is_empty(), "the example must render clean: {hard:?}");

    let texts: Vec<String> = frame.texts().iter().map(|t| t.text.clone()).collect();
    assert!(
        texts.iter().any(|t| t == "status: ready"),
        "`on mount` must have run: {texts:?}"
    );
}

/// The example's second controller, which only has to be there to be injected.
struct Notes;

impl Controller for Notes {
    fn type_name(&self) -> &'static str {
        "Notes"
    }

    fn invoke(
        &self,
        _method: &str,
        _args: Vec<HostValue>,
    ) -> BoxFuture<'static, Result<HostValue, HostValue>> {
        Box::pin(async { Ok(HostValue::Str(String::new())) })
    }
}

/// The example crate's controller, re-declared here rather than depended on:
/// a test that pulled in the binary crate would be asserting on a build
/// artifact, and the shape is three lines.
struct Greeter {
    calls: Arc<AtomicUsize>,
}

impl Controller for Greeter {
    fn type_name(&self) -> &'static str {
        "Greeter"
    }

    fn stream_methods(&self) -> &'static [&'static str] {
        &["countdown"]
    }

    fn invoke(
        &self,
        _method: &str,
        args: Vec<HostValue>,
    ) -> BoxFuture<'static, Result<HostValue, HostValue>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let name = match args.into_iter().next() {
            Some(HostValue::Str(s)) => s,
            _ => String::new(),
        };
        Box::pin(async move {
            Ok(HostValue::Record(vec![
                (
                    "text".to_string(),
                    HostValue::Str(format!("Hello, {name}!")),
                ),
                (
                    "length".to_string(),
                    HostValue::Int(i64::try_from(name.len()).unwrap_or(i64::MAX)),
                ),
            ]))
        })
    }
}

#[test]
fn a_controller_error_with_no_err_arm_is_reported_as_a_failure_not_a_missing_method() {
    // Two different mistakes, two different messages. `UnknownControllerMethod`
    // is a wiring error the developer fixes in the call; this is the
    // controller's own runtime failure, and reporting it as the former
    // produced headlines like "controller has no method `type a name first`".
    let mut harness = Harness::new(
        r#"
View Main() {
    inject Echo as echo
    var status: Str = "idle"
    Column {
        Text("{status}")
        Button("go") #[width: 100, height: 40]
            => { echo.fail() ok r => { status = "unreachable" } }
    }
}
"#,
    );
    harness.tap(50.0, 40.0);
    harness.pump();

    let failure = harness
        .interp
        .errors()
        .iter()
        .find(|e| e.kind() == "ControllerCallFailed")
        .expect("an error nobody handled must be reported");
    assert!(
        failure.headline().contains("nope"),
        "the controller's own message must survive: {}",
        failure.headline()
    );
    assert!(
        !harness
            .interp
            .errors()
            .iter()
            .any(|e| e.kind() == "UnknownControllerMethod"),
        "a runtime failure must not be reported as a missing method"
    );
}

/// The failures reported so far: what each says, and the source it points at.
fn failures<'a>(harness: &Harness, source: &'a str) -> Vec<(String, &'a str)> {
    harness
        .interp
        .errors()
        .iter()
        .filter(|e| e.kind() == "ControllerCallFailed")
        .map(|e| {
            let span = e.span();
            (
                e.headline(),
                &source[span.start as usize..span.end as usize],
            )
        })
        .collect()
}

#[test]
fn a_failure_is_reported_the_same_way_with_no_arms_as_with_only_ok() {
    let report = |call: &str| {
        let source = format!(
            r#"
View Main() {{
    inject Echo as echo
    var status: Str = "idle"
    Column {{
        Text("{{status}}")
        Button("go") #[width: 100, height: 40] => {{ {call} }}
    }}
}}
"#
        );
        let mut harness = Harness::new(&source);
        harness.tap(50.0, 40.0);
        harness.pump();
        failures(&harness, &source)
            .into_iter()
            .map(|(said, at)| {
                assert!(at.starts_with("echo.fail"), "points at `{at}`");
                said
            })
            .collect::<Vec<_>>()
    };
    let with_ok = report("echo.fail() ok r => { status = \"unreachable\" }");
    assert_eq!(with_ok.len(), 1, "{with_ok:?}");
    assert!(with_ok[0].contains("nope"), "{with_ok:?}");
    assert_eq!(report("echo.fail()"), with_ok);
}

#[test]
fn a_call_with_no_arms_about_something_that_is_gone_is_not_a_failure() {
    let reported = |call: &str| {
        let source = format!(
            r#"
View Main() {{
    inject Echo as echo
    Button("go") #[width: 100, height: 40] => {{ {call} }}
}}
"#
        );
        let mut harness = Harness::new(&source);
        harness.tap(50.0, 20.0);
        harness.pump();
        assert_eq!(harness.calls.load(Ordering::SeqCst), 1);
        failures(&harness, &source).len()
    };
    assert_eq!(reported("echo.dismiss()"), 0);
    // One that has an arm for the answer wanted it.
    assert_eq!(reported("echo.dismiss() ok r => {}"), 1);
}

#[test]
fn a_failure_with_no_arms_is_reported_after_its_block_is_gone() {
    // A call with no arms is not cancelled when its block unmounts, so what
    // became of it still has to be told.
    let source = r#"
View Main() {
    inject Echo as echo
    var open: Bool = true
    Column {
        when open {
            Button("save") #[width: 100, height: 40] => { echo.fail() open = false }
        }
    }
}
"#;
    let mut harness = Harness::new(source);
    harness.tap(50.0, 20.0);
    assert!(harness.texts().is_empty(), "{:?}", harness.texts());
    harness.pump();
    let failures = failures(&harness, source);
    assert_eq!(failures.len(), 1, "{failures:?}");
    assert_eq!(failures[0].1, "echo.fail");
}

// ── what an arm sees of the function it was written in ───────────────────

/// A function's parameter read inside an arm is what the function was called
/// with, not what its argument has become since. The argument here is `word`,
/// and it is rewritten before the answer arrives.
#[test]
fn an_arm_reads_the_argument_the_call_was_placed_with() {
    let mut harness = Harness::new(
        r#"
View Main() {
    inject Echo as echo
    var word: Str = "first"
    var heard: Str = "nothing"
    let ask = (w) => {
        echo.say(w) ok r => { heard = "{w} / {r.text}" }
    }
    Column {
        Text("{heard}")
        Button("go") #[width: 100, height: 40] => {
            ask(word)
            word = "second"
        }
    }
}
"#,
    );
    harness.tap(50.0, 40.0);
    assert!(harness.pump());
    assert_eq!(harness.texts()[0], "first / first");
}

/// Two calls outstanding at once each keep their own argument.
#[test]
fn two_outstanding_calls_keep_their_own_arguments() {
    let mut harness = Harness::new(
        r#"
View Main() {
    inject Echo as echo
    var word: Str = "a"
    var heard: Str = ""
    let ask = (w) => {
        echo.say("x") ok r => { heard = "{heard}{w}" }
    }
    Column {
        Text("heard {heard}")
        Button("go") #[width: 100, height: 40] => {
            ask(word)
            word = "b"
            ask(word)
            word = "c"
        }
    }
}
"#,
    );
    harness.tap(50.0, 40.0);
    while harness.interp.outstanding_continuations() > 0 {
        assert!(harness.pump());
    }
    // Whichever answer lands first.
    let line = harness.texts()[0].clone();
    assert!(line == "heard ab" || line == "heard ba", "{line}");
}

/// A call placed from inside an arm carries the captured value on.
#[test]
fn a_call_placed_in_an_arm_passes_the_argument_on() {
    let mut harness = Harness::new(
        r#"
View Main() {
    inject Echo as echo
    var word: Str = "first"
    var heard: Str = "nothing"
    let ask = (w) => {
        echo.say("one") ok r => {
            echo.say("two") ok again => { heard = w }
        }
    }
    Column {
        Text("{heard}")
        Button("go") #[width: 100, height: 40] => {
            ask(word)
            word = "second"
        }
    }
}
"#,
    );
    harness.tap(50.0, 40.0);
    assert!(harness.pump());
    assert!(harness.pump());
    assert_eq!(harness.texts()[0], "first");
}

/// The `err` arm sees it too.
#[test]
fn the_err_arm_reads_the_argument_as_well() {
    let mut harness = Harness::new(
        r#"
View Main() {
    inject Echo as echo
    var word: Str = "first"
    var heard: Str = "nothing"
    let ask = (w) => {
        echo.fail() ok r => { heard = "ok" } err e => { heard = w }
    }
    Column {
        Text("{heard}")
        Button("go") #[width: 100, height: 40] => {
            ask(word)
            word = "second"
        }
    }
}
"#,
    );
    harness.tap(50.0, 40.0);
    assert!(harness.pump());
    assert_eq!(harness.texts()[0], "first");
}

/// A `let` written before a call is read by the call's arms, which run after
/// the block has ended: the call holds on to its value, and the next tap's
/// call holds on to its own.
#[test]
fn an_arm_reads_a_let_written_before_its_call() {
    let mut harness = Harness::new(
        r#"
View Main() {
    inject Echo as echo
    var taps: Int = 0
    var status: Str = "idle"
    Column {
        Text("{status}")
        Button("go") #[width: 100, height: 40] => {
            taps = taps + 1
            let asked = "tap {taps}"
            echo.say("hi") ok r => {
                let said = r.text
                status = "{said} after {asked}"
            }
        }
    }
}
"#,
    );
    harness.tap(50.0, 40.0);
    assert!(harness.pump());
    assert_eq!(harness.texts()[0], "hi after tap 1");
    harness.tap(50.0, 40.0);
    assert!(harness.pump());
    assert_eq!(harness.texts()[0], "hi after tap 2");
}

// ── an action's payload as an argument (RFC-0028 §3, RFC-0003) ───────────

/// A box to drag, with `handler` written on it.
fn drag_view(handler: &str) -> String {
    format!(
        r#"
View Main() {{
    inject Echo as echo
    var flag = true
    var status = "idle"
    Column {{
        Box #[width: 400, height: 200, {handler}] {{}}
        Text("{{status}}")
    }}
}}
"#
    )
}

/// What `say` was given on its first call after a drag from (20, 20) to
/// (100, 20) over the box `handler` is written on.
fn said_after_a_drag(handler: &str) -> Vec<HostValue> {
    let mut harness = Harness::new(&drag_view(handler));
    assert!(
        harness.interp.errors().is_empty(),
        "{:?}",
        harness.interp.errors()
    );
    harness.drag((20.0, 20.0), (100.0, 20.0));
    let seen = harness.seen_after(1);
    let (method, args) = seen.first().cloned().unwrap_or_default();
    assert_eq!(method, "say", "{handler}: {seen:?}");
    args
}

#[test]
fn a_payload_field_reaches_the_controller_as_written() {
    // The argument used to be lowered without the handler's payload, so `e`
    // was an unknown name: `e.dx` sent `Unit` and an `f64` parameter saw 0.
    for handler in [
        "drag_end(e) => echo.say(e.dx)",
        "drag_end(e) => { echo.say(e.dx) }",
        "drag_end(e) => { if flag { echo.say(e.dx) } }",
        "drag_end(e) => { echo.say(flag ? e.dx : e.dy) }",
        "drag_end(e) => { echo.say(e.dx) ok r => { status = \"ok\" } }",
    ] {
        assert_eq!(
            said_after_a_drag(handler),
            [HostValue::Float(80.0)],
            "{handler}"
        );
    }
}

#[test]
fn the_whole_payload_reaches_the_controller_as_a_record() {
    // It used to arrive as the text "e", the name read as an enum token.
    let args = said_after_a_drag("drag_end(e) => echo.say(e)");
    let [HostValue::Record(fields)] = args.as_slice() else {
        panic!("expected one record, got {args:?}");
    };
    let dx = fields.iter().find(|(name, _)| name == "dx").map(|(_, v)| v);
    assert_eq!(dx, Some(&HostValue::Float(80.0)), "{fields:?}");
}

#[test]
fn a_changed_fields_text_reaches_the_controller() {
    use byard_core::platform::EventKind;
    let mut harness = Harness::new(
        r#"
View Main() {
    inject Echo as echo
    var q: Str = ""
    Column {
        TextField #[bind: q, placeholder: "find", width: 200, height: 40,
                    change(v) => echo.say(v)]
    }
}
"#,
    );
    assert!(
        harness.interp.errors().is_empty(),
        "{:?}",
        harness.interp.errors()
    );
    let at = harness
        .frame
        .texts()
        .iter()
        .find(|t| t.text == "find")
        .map(|t| (t.x + 2.0, t.y + 4.0))
        .expect("the placeholder is drawn");
    harness.send(EventKind::PointerDown, at, None);
    harness.send(EventKind::PointerUp, at, None);
    for c in ["a", "b"] {
        harness.send(
            EventKind::TextInput,
            (0.0, 0.0),
            Some(byard_core::InputPayload::Key(c.to_string())),
        );
    }
    let said: Vec<Vec<HostValue>> = harness
        .seen_after(2)
        .into_iter()
        .map(|(_, args)| args)
        .collect();
    assert_eq!(
        said,
        [
            vec![HostValue::Str("a".to_string())],
            vec![HostValue::Str("ab".to_string())],
        ]
    );
}

#[test]
fn an_err_arm_reads_its_own_error_under_the_handlers_payload_name() {
    // The arm binds `e` too, and inside it `e` is the error, while the call's
    // argument still read the handler's `e`.
    let mut harness = Harness::new(&drag_view(
        "drag_end(e) => { echo.fail(e.dx) err e => { status = e.message } }",
    ));
    harness.drag((20.0, 20.0), (100.0, 20.0));
    harness.pump();
    let seen = harness.seen_after(1);
    assert_eq!(
        seen,
        [("fail".to_string(), vec![HostValue::Float(80.0)])],
        "the argument is the handler's payload"
    );
    assert!(
        harness.texts().iter().any(|t| t == "nope"),
        "the arm read the error: {:?}",
        harness.texts()
    );
}

#[test]
fn the_callers_edition_and_controller_file_select_the_boundary() {
    for (edition, file) in [
        (Edition::E2026, true),
        (Edition::E2027, false),
        (Edition::E2027, true),
    ] {
        let strict = edition == Edition::E2027 && file;
        for (argument, error, expected) in [
            ("3.0", "{e.kind} {e.path}", "bad_argument count"),
            ("300", "{e.kind} {e.path}", "bad_argument count"),
            ("2", "{e.kind}", "bad_reply"),
            (
                "1",
                if strict {
                    "{e.kind} {e.message}"
                } else {
                    "{e}"
                },
                "failed empty",
            ),
            ("3", "{e.kind}", "ran"),
        ] {
            let source = format!(
                r#"View Main() {{
    inject Echo as echo
    var status = ""
    on mount => {{
        echo.take({argument}) ok v => {{ status = "ran" }} err e => {{ status = "{error}" }}
    }}
    Text(status)
}}"#
            );
            if error == "{e}" && file {
                let migrated = edition
                    .migrate_with_controllers(&source, &Files(true).controllers("").unwrap())
                    .unwrap()
                    .unwrap();
                assert!(migrated.contains("{e.message}"), "{migrated}");
            }
            let program = resolve_program_in(
                vec![SourceFile {
                    name: "main.byd".into(),
                    source,
                }],
                &mut Files(file),
                edition,
            );
            let mut h = Harness::with_views(&program.views);
            assert!(h.pump(), "{argument}");
            let ran = !strict || !expected.starts_with("bad_argument");
            assert_eq!(
                h.calls.load(Ordering::SeqCst),
                usize::from(ran),
                "{argument}"
            );
            let text = if strict {
                expected
            } else if argument == "1" {
                "empty"
            } else {
                "ran"
            };
            assert_eq!(h.texts(), [text], "{edition:?} {file} {argument}");
        }
    }
}
