//! Integration tests for RFC-0080 process controllers using `byard-test-controller`.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use byard_core::bridge::process::{
    DEFAULT_FAILURE_WINDOW, DEFAULT_MAX_FAILURES, DEFAULT_RESTART_DELAYS, DescriptorParser,
    ExpectedContract, HandshakeError, MAX_DEPTH, MAX_IN_FLIGHT, MAX_MESSAGE_BYTES,
    ProcessController, ProcessSpec, StartMode, describe_process,
};
use byard_core::bridge::{
    Controller, ControllerReply, DispatchContext, HostValue, StreamEnd, StreamError, StreamItem,
};
use byard_core::relay::{IoResult, Relay};

mod python_sdk;

static NEXT_DIR: AtomicU64 = AtomicU64::new(1);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let id = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!("byard-proc-it-{pid}-{id}-{label}"));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap_or_else(|e| panic!("failed to create temp dir: {e}"));
        Self { path }
    }

    fn file(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn parser() -> DescriptorParser {
    Arc::new(byard_project::controllers::parse_json)
}

fn path_arg(p: &Path) -> String {
    format!("{}", p.display())
}

fn make_run(extra: Vec<String>) -> Vec<String> {
    let mut run = Vec::with_capacity(1 + extra.len());
    run.push(env!("CARGO_BIN_EXE_byard-test-controller").to_owned());
    run.extend(extra);
    run
}

fn make_spec(
    name: String,
    extra: Vec<String>,
    cwd: &Path,
    start: StartMode,
    expected: Option<ExpectedContract>,
) -> ProcessSpec {
    ProcessSpec::new(
        name,
        make_run(extra),
        cwd.to_path_buf(),
        start,
        "0.2.0-test".to_owned(),
        expected,
        parser(),
    )
}

fn expected_from_args(name: &str, extra: Vec<String>, cwd: &Path) -> ExpectedContract {
    let iface = describe_process(
        name,
        &make_run(extra),
        cwd,
        Duration::from_secs(5),
        parser(),
    )
    .unwrap_or_else(|e| panic!("describe_process failed: {e}"));
    let digest = byard_project::controllers::digest(&iface);
    ExpectedContract {
        interface: iface,
        digest,
        file: format!("controllers/{name}.json"),
        package: None,
        calls: Vec::new(),
    }
}

fn start_and_attach(spec: ProcessSpec) -> (Relay, Arc<ProcessController>) {
    let relay = Relay::new().unwrap_or_else(|e| panic!("Relay::new failed: {e}"));
    let ctrl = ProcessController::start(spec)
        .unwrap_or_else(|e| panic!("ProcessController::start failed: {e}"));
    let handle = relay.io_handle();
    let tx = relay.io_result_sender();
    ctrl.attach(&handle, &tx);
    (relay, ctrl)
}

fn dispatch_call(
    relay: &Relay,
    ctrl: &ProcessController,
    cont_id: u64,
    method: &str,
    mut args: Vec<HostValue>,
) -> byard_core::bridge::CallHandle {
    let handle = relay.io_handle();
    let tx = relay.io_result_sender();
    let ctx = DispatchContext {
        handle: &handle,
        tx: &tx,
        continuation_id: cont_id,
        timed: false,
    };
    ctrl.dispatch_call(ctx, method, &mut args)
        .unwrap_or_else(|| panic!("expected CallHandle from dispatch_call({method})"))
}

fn dispatch_stream(
    relay: &Relay,
    ctrl: &ProcessController,
    cont_id: u64,
    method: &str,
    mut args: Vec<HostValue>,
) -> byard_core::bridge::CallHandle {
    let handle = relay.io_handle();
    let tx = relay.io_result_sender();
    let ctx = DispatchContext {
        handle: &handle,
        tx: &tx,
        continuation_id: cont_id,
        timed: false,
    };
    ctrl.dispatch_stream(ctx, method, &mut args)
        .unwrap_or_else(|| panic!("expected CallHandle from dispatch_stream({method})"))
}

fn recv_io(relay: &Relay, timeout: Duration) -> IoResult {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(msg) = relay.try_recv_io_result() {
            return msg;
        }
        assert!(
            Instant::now() < deadline,
            "timed out after {} ms waiting for IoResult",
            timeout.as_millis()
        );
        thread::sleep(Duration::from_millis(2));
    }
}

fn recv_call_reply(relay: &Relay, timeout: Duration) -> ControllerReply {
    let msg = recv_io(relay, timeout);
    *msg.downcast::<ControllerReply>()
        .unwrap_or_else(|_| panic!("expected ControllerReply, got another IoResult"))
}

fn recv_stream_item(relay: &Relay, timeout: Duration) -> StreamItem {
    let msg = recv_io(relay, timeout);
    *msg.downcast::<StreamItem>()
        .unwrap_or_else(|_| panic!("expected StreamItem, got another IoResult"))
}

fn recv_stream_error(relay: &Relay, timeout: Duration) -> StreamError {
    let msg = recv_io(relay, timeout);
    *msg.downcast::<StreamError>()
        .unwrap_or_else(|_| panic!("expected StreamError, got another IoResult"))
}

fn recv_stream_end(relay: &Relay, timeout: Duration) -> StreamEnd {
    let msg = recv_io(relay, timeout);
    *msg.downcast::<StreamEnd>()
        .unwrap_or_else(|_| panic!("expected StreamEnd, got another IoResult"))
}

fn err_kind(v: &HostValue) -> Option<&str> {
    match v.field("kind") {
        Some(HostValue::Str(s)) => Some(s.as_str()),
        _ => None,
    }
}

fn wait_for_log_line(path: &Path, needle: &str, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(text) = fs::read_to_string(path)
            && text.lines().any(|line| line == needle)
        {
            return;
        }
        if Instant::now() >= deadline {
            let content = fs::read_to_string(path).unwrap_or_default();
            panic!(
                "timed out waiting for log line `{needle}` in {}; got:\n{content}",
                path.display()
            );
        }
        thread::sleep(Duration::from_millis(5));
    }
}

fn wait_for_log_lines_count(path: &Path, expected: usize, timeout: Duration) -> usize {
    let deadline = Instant::now() + timeout;
    loop {
        let count = fs::read_to_string(path)
            .ok()
            .map_or(0, |text| text.lines().count());
        if count >= expected {
            return count;
        }
        if Instant::now() >= deadline {
            return count;
        }
        thread::sleep(Duration::from_millis(5));
    }
}

fn read_boot_count(path: &Path) -> u64 {
    fs::read_to_string(path)
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(0)
}

fn wait_for_file(path: &Path, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        if path.exists() {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for file {}",
            path.display()
        );
        thread::sleep(Duration::from_millis(5));
    }
}

// ── 1. Handshake & version negotiation ────────────────────────────────────────

fn assert_handshake_rejection_cases(cwd: &Path) {
    // Bad JSON in hello rejected.
    let bad_json = make_spec(
        "TestCtrl".to_owned(),
        vec!["--behavior".to_owned(), "bad-hello-json".to_owned()],
        cwd,
        StartMode::First,
        None,
    );
    assert!(matches!(
        ProcessController::start(bad_json),
        Err(HandshakeError::Protocol { .. })
    ));

    // Wrong descriptor name rejected.
    let wrong_desc = make_spec(
        "TestCtrl".to_owned(),
        vec!["--behavior".to_owned(), "wrong-descriptor".to_owned()],
        cwd,
        StartMode::First,
        None,
    );
    assert!(matches!(
        ProcessController::start(wrong_desc),
        Err(HandshakeError::Protocol { .. })
    ));

    // StartMode::First descriptor mismatch returns HandshakeError::Mismatch.
    let expected = expected_from_args("TestCtrl", vec![], cwd);
    let mismatch_spec = make_spec(
        "TestCtrl".to_owned(),
        vec!["--omit-method".to_owned(), "add".to_owned()],
        cwd,
        StartMode::First,
        Some(expected),
    );
    assert!(matches!(
        ProcessController::start(mismatch_spec),
        Err(HandshakeError::Mismatch(_))
    ));
}

#[test]
fn handshake_versions_and_errors() {
    let tmp = TempDir::new("handshake");

    // Normal handshake with extra future field in hello and higher minor version.
    let spec = make_spec(
        "TestCtrl".to_owned(),
        vec![
            "--protocol".to_owned(),
            "1.3".to_owned(),
            "--extra-hello-field".to_owned(),
        ],
        &tmp.path,
        StartMode::First,
        None,
    );
    let (relay, ctrl) = start_and_attach(spec);
    let _h = dispatch_call(
        &relay,
        &ctrl,
        1,
        "add",
        vec![HostValue::Int(2), HostValue::Int(40)],
    );
    let reply = recv_call_reply(&relay, Duration::from_secs(5));
    assert_eq!(reply.result, Ok(HostValue::Int(42)));
    ctrl.shutdown();

    // Major version mismatch rejected.
    let bad_ver = make_spec(
        "TestCtrl".to_owned(),
        vec!["--protocol".to_owned(), "2.0".to_owned()],
        &tmp.path,
        StartMode::First,
        None,
    );
    let res = ProcessController::start(bad_ver);
    assert!(matches!(res, Err(HandshakeError::Protocol { .. })));

    // Silent process times out with stderr tail.
    let mut silent = make_spec(
        "TestCtrl".to_owned(),
        vec![
            "--behavior".to_owned(),
            "silent".to_owned(),
            "--stderr-line".to_owned(),
            "waiting-forever".to_owned(),
        ],
        &tmp.path,
        StartMode::First,
        None,
    );
    silent.handshake_timeout = Duration::from_millis(250);
    match ProcessController::start(silent) {
        Err(HandshakeError::Timeout { stderr, .. }) => {
            assert!(
                stderr.contains("waiting-forever"),
                "expected stderr tail, got: {stderr}"
            );
        }
        Err(other) => panic!("expected Timeout, got {other:?}"),
        Ok(_) => panic!("expected Timeout, got Ok"),
    }

    // Exit on start captures stderr tail.
    let exit_spec = make_spec(
        "TestCtrl".to_owned(),
        vec![
            "--behavior".to_owned(),
            "exit-on-start".to_owned(),
            "--stderr-line".to_owned(),
            "fatal-boot".to_owned(),
        ],
        &tmp.path,
        StartMode::First,
        None,
    );
    match ProcessController::start(exit_spec) {
        Err(HandshakeError::Protocol { stderr, .. }) => {
            assert!(
                stderr.contains("fatal-boot"),
                "expected stderr tail, got: {stderr}"
            );
        }
        Err(other) => panic!("expected Protocol error, got {other:?}"),
        Ok(_) => panic!("expected Protocol error, got Ok"),
    }

    assert_handshake_rejection_cases(&tmp.path);
}

// ── 2. Values (§5) ────────────────────────────────────────────────────────────

fn build_sample_record() -> HostValue {
    HostValue::Record(vec![
        ("name".to_owned(), HostValue::Str("alpha".to_owned())),
        ("note".to_owned(), HostValue::Unit),
        ("count".to_owned(), HostValue::Int(7)),
        ("ratio".to_owned(), HostValue::Float(1.5)),
        (
            "tags".to_owned(),
            HostValue::List(vec![
                HostValue::Str("a".to_owned()),
                HostValue::Str("b".to_owned()),
            ]),
        ),
        (
            "scores".to_owned(),
            HostValue::List(vec![HostValue::Record(vec![
                ("key".to_owned(), HostValue::Str("k1".to_owned())),
                ("value".to_owned(), HostValue::Int(9)),
            ])]),
        ),
        ("extra".to_owned(), HostValue::Bool(true)),
    ])
}

#[test]
fn value_encoding_validation_and_edge_cases() {
    let tmp = TempDir::new("values");
    let spec = make_spec(
        "TestCtrl".to_owned(),
        vec![],
        &tmp.path,
        StartMode::First,
        None,
    );
    let (relay, ctrl) = start_and_attach(spec);

    // Int > 2^53, i64::MAX, i64::MIN roundtrip through a typed Int method.
    for n in [9_007_199_254_740_993_i64, i64::MAX, i64::MIN] {
        let _h = dispatch_call(
            &relay,
            &ctrl,
            1,
            "add",
            vec![HostValue::Int(n), HostValue::Int(0)],
        );
        let reply = recv_call_reply(&relay, Duration::from_secs(5));
        assert_eq!(reply.result, Ok(HostValue::Int(n)));
    }

    // Float 3.0 returned where Int is expected -> bad_reply.
    let _h = dispatch_call(&relay, &ctrl, 2, "badReply", vec![]);
    let reply = recv_call_reply(&relay, Duration::from_secs(5));
    match reply.result {
        Err(e) => assert_eq!(err_kind(&e), Some("bad_reply")),
        Ok(v) => panic!("expected bad_reply, got {v:?}"),
    }

    // Special floats: NaN, Infinity, -Infinity, -0.0 through a typed Float field.
    let roundtrip_ratio = |ratio: f64, id: u64| -> f64 {
        let sample = HostValue::Record(vec![
            ("name".to_owned(), HostValue::Str("flt".to_owned())),
            ("note".to_owned(), HostValue::Unit),
            ("count".to_owned(), HostValue::Int(0)),
            ("ratio".to_owned(), HostValue::Float(ratio)),
            ("tags".to_owned(), HostValue::List(vec![])),
            ("scores".to_owned(), HostValue::List(vec![])),
        ]);
        let _h = dispatch_call(&relay, &ctrl, id, "roundtrip", vec![sample]);
        match recv_call_reply(&relay, Duration::from_secs(5)).result {
            Ok(HostValue::Record(fields)) => match fields.into_iter().find(|(k, _)| k == "ratio") {
                Some((_, HostValue::Float(f))) => f,
                other => panic!("expected Float `ratio` field, got {other:?}"),
            },
            other => panic!("expected Record reply for ratio {ratio}, got {other:?}"),
        }
    };
    assert!(roundtrip_ratio(f64::NAN, 3).is_nan(), "expected NaN");
    assert_eq!(
        roundtrip_ratio(f64::INFINITY, 4).to_bits(),
        f64::INFINITY.to_bits()
    );
    assert_eq!(
        roundtrip_ratio(f64::NEG_INFINITY, 5).to_bits(),
        f64::NEG_INFINITY.to_bits()
    );
    let neg_zero = roundtrip_ratio(-0.0, 6);
    assert!(neg_zero.is_sign_negative() && neg_zero == 0.0);

    // Record roundtrip with Map<Str, Int> and Set<Str>; extra field dropped.
    let _h = dispatch_call(&relay, &ctrl, 7, "roundtrip", vec![build_sample_record()]);
    match recv_call_reply(&relay, Duration::from_secs(5)).result {
        Ok(HostValue::Record(fields)) => {
            assert!(fields.iter().any(|(k, _)| k == "name"));
            assert!(!fields.iter().any(|(k, _)| k == "extra"));
            assert!(!fields.iter().any(|(k, _)| k == "serverExtra"));
        }
        other => panic!("expected Record reply, got {other:?}"),
    }

    // Bytes rejected as bad_argument.
    let _h = dispatch_call(
        &relay,
        &ctrl,
        8,
        "echo",
        vec![HostValue::Bytes(vec![1, 2, 3].into())],
    );
    match recv_call_reply(&relay, Duration::from_secs(5)).result {
        Err(e) => assert_eq!(err_kind(&e), Some("bad_argument")),
        Ok(v) => panic!("expected bad_argument for Bytes, got {v:?}"),
    }

    // Int range check: bounded(300) rejected against 0..=255.
    let _h = dispatch_call(&relay, &ctrl, 9, "bounded", vec![HostValue::Int(300)]);
    match recv_call_reply(&relay, Duration::from_secs(5)).result {
        Err(e) => assert_eq!(err_kind(&e), Some("bad_argument")),
        Ok(v) => panic!("expected bad_argument for out-of-range Int, got {v:?}"),
    }
    let _h = dispatch_call(&relay, &ctrl, 10, "bounded", vec![HostValue::Int(255)]);
    assert_eq!(
        recv_call_reply(&relay, Duration::from_secs(5)).result,
        Ok(HostValue::Int(255))
    );

    ctrl.shutdown();
}

// ── 3. Limits (§6) ────────────────────────────────────────────────────────────

#[test]
fn depth_size_and_concurrency_limits() {
    let tmp = TempDir::new("limits");
    let mut spec = make_spec(
        "TestCtrl".to_owned(),
        vec![],
        &tmp.path,
        StartMode::First,
        None,
    );
    spec.restart_delays = vec![];
    spec.max_failures_in_window = 0;
    let (relay, ctrl) = start_and_attach(spec);

    // 33 levels of nesting in args -> too_large.
    let mut deep = HostValue::Int(1);
    for _ in 0..MAX_DEPTH {
        deep = HostValue::List(vec![deep]);
    }
    let _h = dispatch_call(&relay, &ctrl, 1, "echo", vec![deep]);
    match recv_call_reply(&relay, Duration::from_secs(5)).result {
        Err(e) => assert_eq!(err_kind(&e), Some("too_large")),
        Ok(v) => panic!("expected too_large for deep args, got {v:?}"),
    }

    // > 16 MiB arg -> too_large.
    let huge = HostValue::Str("a".repeat(MAX_MESSAGE_BYTES + 1));
    let _h = dispatch_call(&relay, &ctrl, 2, "echo", vec![huge]);
    match recv_call_reply(&relay, Duration::from_secs(5)).result {
        Err(e) => assert_eq!(err_kind(&e), Some("too_large")),
        Ok(v) => panic!("expected too_large for huge arg, got {v:?}"),
    }

    // > 16 MiB reply -> too_large.
    let _h = dispatch_call(&relay, &ctrl, 3, "hugeReply", vec![]);
    match recv_call_reply(&relay, Duration::from_secs(10)).result {
        Err(e) => assert_eq!(err_kind(&e), Some("too_large")),
        Ok(v) => panic!("expected too_large for hugeReply, got {v:?}"),
    }

    // 34-level deep reply -> too_large.
    let _h = dispatch_call(&relay, &ctrl, 4, "deepReply", vec![]);
    match recv_call_reply(&relay, Duration::from_secs(5)).result {
        Err(e) => assert_eq!(err_kind(&e), Some("too_large")),
        Ok(v) => panic!("expected too_large for deepReply, got {v:?}"),
    }

    // Stream item > 16 MiB -> StreamItem then StreamError(too_large).
    let _sh = dispatch_stream(&relay, &ctrl, 5, "streamTooLarge", vec![]);
    let first = recv_stream_item(&relay, Duration::from_secs(5));
    assert_eq!(first.item, HostValue::Str("ok-first".to_owned()));
    let err = recv_stream_error(&relay, Duration::from_secs(10));
    assert_eq!(err_kind(&err.error), Some("too_large"));

    // > 1,024 in-flight -> busy.
    let gate = tmp.file("never-created.gate");
    let mut handles = Vec::with_capacity(MAX_IN_FLIGHT);
    for i in 0..MAX_IN_FLIGHT {
        handles.push(dispatch_call(
            &relay,
            &ctrl,
            100 + i as u64,
            "stall",
            vec![HostValue::Str(path_arg(&gate))],
        ));
    }
    let _over = dispatch_call(
        &relay,
        &ctrl,
        9999,
        "stall",
        vec![HostValue::Str(path_arg(&gate))],
    );
    match recv_call_reply(&relay, Duration::from_secs(5)).result {
        Err(e) => assert_eq!(err_kind(&e), Some("busy")),
        Ok(v) => panic!("expected busy past MAX_IN_FLIGHT, got {v:?}"),
    }
    drop(handles);
    ctrl.shutdown();
}

// ── 4. Protocol resilience (§14 / §18) ────────────────────────────────────────

#[test]
fn protocol_resilience_unknown_and_corrupt_lines() {
    let tmp = TempDir::new("resilience");
    let log = tmp.file("ctrl.log");
    let spec = make_spec(
        "TestCtrl".to_owned(),
        vec!["--log".to_owned(), path_arg(&log)],
        &tmp.path,
        StartMode::First,
        None,
    );
    let (relay, ctrl) = start_and_attach(spec);

    // Unknown id ignored, unknown tag answered with `unknown`, real reply delivered.
    let _h = dispatch_call(&relay, &ctrl, 1, "unknownId", vec![]);
    let reply = recv_call_reply(&relay, Duration::from_secs(5));
    assert_eq!(reply.result, Ok(HostValue::Str("real".to_owned())));
    wait_for_log_line(&log, "unknown:futurePing", Duration::from_secs(5));
    ctrl.shutdown();

    // Broken JSON line disconnects.
    let mut broken = make_spec(
        "TestCtrl".to_owned(),
        vec![],
        &tmp.path,
        StartMode::First,
        None,
    );
    broken.restart_delays = vec![];
    broken.max_failures_in_window = 0;
    let (relay, ctrl) = start_and_attach(broken);
    let _h = dispatch_call(&relay, &ctrl, 2, "brokenLine", vec![]);
    match recv_call_reply(&relay, Duration::from_secs(5)).result {
        Err(e) => assert_eq!(err_kind(&e), Some("disconnected")),
        Ok(v) => panic!("expected disconnected after brokenLine, got {v:?}"),
    }
    ctrl.shutdown();

    // Half line before EOF disconnects.
    let mut half = make_spec(
        "TestCtrl".to_owned(),
        vec![],
        &tmp.path,
        StartMode::First,
        None,
    );
    half.restart_delays = vec![];
    half.max_failures_in_window = 0;
    let (relay, ctrl) = start_and_attach(half);
    let _h = dispatch_call(&relay, &ctrl, 3, "halfLine", vec![]);
    match recv_call_reply(&relay, Duration::from_secs(5)).result {
        Err(e) => assert_eq!(err_kind(&e), Some("disconnected")),
        Ok(v) => panic!("expected disconnected after halfLine, got {v:?}"),
    }
    ctrl.shutdown();

    // Line > 64 MiB disconnects.
    let mut too_long = make_spec(
        "TestCtrl".to_owned(),
        vec![],
        &tmp.path,
        StartMode::First,
        None,
    );
    too_long.restart_delays = vec![];
    too_long.max_failures_in_window = 0;
    let (relay, ctrl) = start_and_attach(too_long);
    let _h = dispatch_call(&relay, &ctrl, 4, "tooLong", vec![]);
    match recv_call_reply(&relay, Duration::from_secs(15)).result {
        Err(e) => assert_eq!(err_kind(&e), Some("disconnected")),
        Ok(v) => panic!("expected disconnected after tooLong, got {v:?}"),
    }
    ctrl.shutdown();
}

// ── 5. Streams & credit (§11) ─────────────────────────────────────────────────

#[test]
fn stream_credit_backpressure() {
    let tmp = TempDir::new("credit");
    let emit_log = tmp.file("emit.log");
    let spec = make_spec(
        "TestCtrl".to_owned(),
        vec![],
        &tmp.path,
        StartMode::First,
        None,
    );
    let (relay, ctrl) = start_and_attach(spec);

    let _sh = dispatch_stream(
        &relay,
        &ctrl,
        1,
        "fastStream",
        vec![HostValue::Int(80), HostValue::Str(path_arg(&emit_log))],
    );

    // Hold all 64 received StreamItems so no credit is returned yet.
    let mut held = Vec::with_capacity(64);
    for expected in 0..64_i64 {
        let item = recv_stream_item(&relay, Duration::from_secs(5));
        assert_eq!(item.item, HostValue::Int(expected));
        held.push(item);
    }

    // Verify controller emitted at most 64 items while all are held.
    let count = wait_for_log_lines_count(&emit_log, 65, Duration::from_millis(200));
    assert_eq!(count, 64, "stream must stop at initial credit 64");

    // Dropping held items returns credit and allows the remaining 16 items through.
    drop(held);
    for expected in 64..80_i64 {
        let item = recv_stream_item(&relay, Duration::from_secs(5));
        assert_eq!(item.item, HostValue::Int(expected));
    }
    let end = recv_stream_end(&relay, Duration::from_secs(5));
    assert_eq!(end.continuation_id, 1);

    // `latest` stream starts with credit 1.
    let _lh = dispatch_stream(&relay, &ctrl, 2, "latestTicks", vec![HostValue::Int(3)]);
    let first = recv_stream_item(&relay, Duration::from_secs(5));
    assert_eq!(first.item, HostValue::Int(0));
    drop(first);
    let second = recv_stream_item(&relay, Duration::from_secs(5));
    assert_eq!(second.item, HostValue::Int(1));
    drop(second);
    let third = recv_stream_item(&relay, Duration::from_secs(5));
    assert_eq!(third.item, HostValue::Int(2));
    drop(third);
    let _ = recv_stream_end(&relay, Duration::from_secs(5));

    ctrl.shutdown();
}

// ── 6. Cancel, modes & quit (§10 / §12) ───────────────────────────────────────

#[test]
fn cancel_modes_and_ignore_bye_grace() {
    let tmp = TempDir::new("cancel");
    let log = tmp.file("ctrl.log");
    let gate = tmp.file("gate.txt");
    let spec = make_spec(
        "TestCtrl".to_owned(),
        vec!["--log".to_owned(), path_arg(&log)],
        &tmp.path,
        StartMode::First,
        None,
    );
    let (relay, ctrl) = start_and_attach(spec);

    // Dropping a normal call handle sends `cancel`.
    let h_normal = dispatch_call(
        &relay,
        &ctrl,
        1,
        "stall",
        vec![HostValue::Str(path_arg(&gate))],
    );
    wait_for_log_line(&log, "start:1:stall", Duration::from_secs(5));
    drop(h_normal);
    wait_for_log_line(&log, "cancel:1", Duration::from_secs(5));

    // Dropping a `complete` call handle does NOT send `cancel`.
    let h_complete = dispatch_call(
        &relay,
        &ctrl,
        2,
        "stallComplete",
        vec![HostValue::Str(path_arg(&gate))],
    );
    wait_for_log_line(&log, "start:2:stallComplete", Duration::from_secs(5));
    drop(h_complete);

    // Unblock `stallComplete` and verify it completes with its reply.
    fs::write(&gate, b"go").unwrap_or_else(|e| panic!("failed writing gate: {e}"));
    let reply = recv_call_reply(&relay, Duration::from_secs(5));
    assert_eq!(reply.continuation_id, 2);
    assert_eq!(
        reply.result,
        Ok(HostValue::Str("unblocked:stallComplete".to_owned()))
    );
    let log_text = fs::read_to_string(&log).unwrap_or_default();
    assert!(!log_text.lines().any(|l| l == "cancel:2"));

    // Quit cancels read calls immediately and shuts down cleanly.
    let gate2 = tmp.file("gate2.txt");
    let h_read = dispatch_call(
        &relay,
        &ctrl,
        3,
        "stallRead",
        vec![HostValue::Str(path_arg(&gate2))],
    );
    wait_for_log_line(&log, "start:3:stallRead", Duration::from_secs(5));
    relay.finish_calls();
    wait_for_log_line(&log, "cancel:3", Duration::from_secs(5));
    drop(h_read);
    ctrl.shutdown();

    // `ignore-bye` process is killed after configured `shutdown_grace`.
    let bye_log = tmp.file("ignore-bye.log");
    let mut ignore_spec = make_spec(
        "TestCtrl".to_owned(),
        vec![
            "--behavior".to_owned(),
            "ignore-bye".to_owned(),
            "--log".to_owned(),
            path_arg(&bye_log),
        ],
        &tmp.path,
        StartMode::First,
        None,
    );
    ignore_spec.shutdown_grace = Duration::from_millis(150);
    let (_relay2, ctrl2) = start_and_attach(ignore_spec);
    let started = Instant::now();
    ctrl2.shutdown();
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(5),
        "shutdown hung instead of killing ignore-bye child ({elapsed:?})"
    );
    wait_for_log_line(&bye_log, "bye", Duration::from_secs(5));
}

// ── 7. Death & restart (§12) ──────────────────────────────────────────────────

fn wait_for_down_after_fourth_death(relay: &Relay, ctrl: &Arc<ProcessController>) {
    let mut saw_state_disconnected = false;
    let mut saw_after_down = false;
    let _after_down = dispatch_call(
        relay,
        ctrl,
        99,
        "add",
        vec![HostValue::Int(1), HostValue::Int(2)],
    );
    let down_deadline = Instant::now() + Duration::from_secs(5);
    while !saw_state_disconnected || !saw_after_down {
        let remain = down_deadline.saturating_duration_since(Instant::now());
        assert!(
            !remain.is_zero(),
            "timed out: state_disconnected={saw_state_disconnected}, after_down={saw_after_down}"
        );
        let msg = recv_io(relay, remain);
        match msg.downcast::<StreamError>() {
            Ok(err) => {
                assert_eq!(err.continuation_id, 1);
                assert_eq!(err_kind(&err.error), Some("disconnected"));
                saw_state_disconnected = true;
            }
            Err(msg) => {
                if let Ok(reply) = msg.downcast::<ControllerReply>()
                    && reply.continuation_id == 99
                {
                    match reply.result {
                        Err(e) => assert_eq!(err_kind(&e), Some("disconnected")),
                        Ok(v) => panic!("expected disconnected while down, got {v:?}"),
                    }
                    saw_after_down = true;
                }
            }
        }
    }
}

#[test]
fn death_no_replay_backoff_and_state_stream_reopen() {
    assert_eq!(
        DEFAULT_RESTART_DELAYS,
        [
            Duration::from_millis(250),
            Duration::from_secs(1),
            Duration::from_secs(4),
        ]
    );
    assert_eq!(DEFAULT_FAILURE_WINDOW, Duration::from_secs(60));
    assert_eq!(DEFAULT_MAX_FAILURES, 4);

    let tmp = TempDir::new("restart");
    let log = tmp.file("ctrl.log");
    let counter = tmp.file("boot.count");
    let gate = tmp.file("gate.txt");
    let mut spec = make_spec(
        "TestCtrl".to_owned(),
        vec![
            "--log".to_owned(),
            path_arg(&log),
            "--boot-counter".to_owned(),
            path_arg(&counter),
        ],
        &tmp.path,
        StartMode::First,
        None,
    );
    spec.restart_delays = vec![
        Duration::from_millis(20),
        Duration::from_millis(20),
        Duration::from_millis(20),
    ];
    spec.failure_window = Duration::from_secs(30);
    spec.max_failures_in_window = 4;

    let (relay, ctrl) = start_and_attach(spec);

    // Open `state` stream and confirm boot-1.
    let _state_h = dispatch_stream(&relay, &ctrl, 1, "status", vec![]);
    let boot1 = recv_stream_item(&relay, Duration::from_secs(5));
    assert_eq!(boot1.item, HostValue::Str("boot-1".to_owned()));
    drop(boot1);

    // Start an in-flight call, then crash the child.
    let _stall_h = dispatch_call(
        &relay,
        &ctrl,
        2,
        "stall",
        vec![HostValue::Str(path_arg(&gate))],
    );
    wait_for_log_line(&log, "start:2:stall", Duration::from_secs(5));
    let _die_h = dispatch_call(&relay, &ctrl, 3, "dieNow", vec![]);

    // Both non-state calls fail with disconnected and state stream delivers boot-2.
    let mut disconnected = 0;
    let mut saw_boot2 = false;
    let deadline = Instant::now() + Duration::from_secs(5);
    while disconnected < 2 || !saw_boot2 {
        let remain = deadline.saturating_duration_since(Instant::now());
        assert!(
            !remain.is_zero(),
            "timed out: disconnected={disconnected}, saw_boot2={saw_boot2}"
        );
        let msg = recv_io(&relay, remain);
        match msg.downcast::<ControllerReply>() {
            Ok(reply) => match reply.result {
                Err(e) => {
                    assert_eq!(err_kind(&e), Some("disconnected"));
                    disconnected += 1;
                }
                Ok(v) => panic!("unexpected ok after death: {v:?}"),
            },
            Err(msg) => {
                if let Ok(item) = msg.downcast::<StreamItem>() {
                    assert_eq!(item.continuation_id, 1);
                    assert_eq!(item.item, HostValue::Str("boot-2".to_owned()));
                    saw_boot2 = true;
                }
            }
        }
    }

    // Verify `stall` was NEVER replayed.
    let log_text = fs::read_to_string(&log).unwrap_or_default();
    let stall_starts = log_text.lines().filter(|l| l.ends_with(":stall")).count();
    assert_eq!(stall_starts, 1, "call must never be sent twice");

    // Trigger deaths until max_failures_in_window (4) leaves the controller down.
    for round in 0..3 {
        let _d = dispatch_call(&relay, &ctrl, 20 + round, "dieNow", vec![]);
        let _ = recv_io(&relay, Duration::from_secs(5));
        if round < 2 {
            // Reopened state stream delivers next boot item.
            let item = recv_stream_item(&relay, Duration::from_secs(5));
            assert!(matches!(item.item, HostValue::Str(_)));
            drop(item);
        }
    }
    // The 4th death leaves the controller down, ending the open state stream too.
    wait_for_down_after_fourth_death(&relay, &ctrl);

    ctrl.shutdown();
}

// ── 8. Lazy start ─────────────────────────────────────────────────────────────

#[test]
fn lazy_start_and_mismatch() {
    let tmp = TempDir::new("lazy");
    let marker = tmp.file("started.marker");
    let expected = expected_from_args("TestCtrl", vec![], &tmp.path);
    let spec = make_spec(
        "TestCtrl".to_owned(),
        vec!["--touch-marker".to_owned(), path_arg(&marker)],
        &tmp.path,
        StartMode::Lazy,
        Some(expected),
    );
    let (relay, ctrl) = start_and_attach(spec);
    assert!(
        !marker.exists(),
        "lazy controller must not spawn before first call"
    );

    let _h = dispatch_call(
        &relay,
        &ctrl,
        1,
        "add",
        vec![HostValue::Int(10), HostValue::Int(20)],
    );
    let reply = recv_call_reply(&relay, Duration::from_secs(5));
    assert_eq!(reply.result, Ok(HostValue::Int(30)));
    wait_for_file(&marker, Duration::from_secs(5));
    ctrl.shutdown();

    // Lazy start with descriptor mismatch fails calls with `incompatible`.
    let expected_bad = expected_from_args("TestCtrl", vec![], &tmp.path);
    let bad_spec = make_spec(
        "TestCtrl".to_owned(),
        vec!["--omit-method".to_owned(), "add".to_owned()],
        &tmp.path,
        StartMode::Lazy,
        Some(expected_bad),
    );
    let (relay2, ctrl2) = start_and_attach(bad_spec);
    let _h2 = dispatch_call(
        &relay2,
        &ctrl2,
        2,
        "add",
        vec![HostValue::Int(1), HostValue::Int(2)],
    );
    let reply2 = recv_call_reply(&relay2, Duration::from_secs(5));
    match reply2.result {
        Err(e) => assert_eq!(err_kind(&e), Some("incompatible")),
        Ok(v) => panic!("expected incompatible, got {v:?}"),
    }
    ctrl2.shutdown();
}

// ── 9. restart() (dev file change) ────────────────────────────────────────────

#[test]
fn manual_restart_reopens_state_stream() {
    check_manual_restart(false);
}

#[test]
fn manual_restart_retries_a_failed_handshake() {
    check_manual_restart(true);
}

fn check_manual_restart(fail_second: bool) {
    let tmp = TempDir::new(if fail_second {
        "manual-retry"
    } else {
        "manual-restart"
    });
    let counter = tmp.file("boot.count");
    let mut args = vec!["--boot-counter".to_owned(), path_arg(&counter)];
    if fail_second {
        args.push("--behavior".to_owned());
        args.push("exit-on-second-start".to_owned());
    }
    let expected = if fail_second { "boot-3" } else { "boot-2" };
    let spec = make_spec(
        "TestCtrl".to_owned(),
        args,
        &tmp.path,
        StartMode::First,
        None,
    );
    let (relay, ctrl) = start_and_attach(spec);

    let _state_h = dispatch_stream(&relay, &ctrl, 1, "status", vec![]);
    let boot1 = recv_stream_item(&relay, Duration::from_secs(5));
    assert_eq!(boot1.item, HostValue::Str("boot-1".to_owned()));
    drop(boot1);

    ctrl.restart();

    let boot2 = recv_stream_item(&relay, Duration::from_secs(5));
    assert_eq!(boot2.continuation_id, 1);
    assert_eq!(boot2.item, HostValue::Str(expected.to_owned()));
    drop(boot2);
    ctrl.shutdown();
}

// ── 10. update_expected() ─────────────────────────────────────────────────────

#[test]
fn update_expected_compatible_and_incompatible_without_restart() {
    let tmp = TempDir::new("update-expected");
    let counter = tmp.file("boot.count");
    let spec = make_spec(
        "TestCtrl".to_owned(),
        vec![
            "--boot-counter".to_owned(),
            path_arg(&counter),
            "--widen-param".to_owned(),
        ],
        &tmp.path,
        StartMode::First,
        None,
    );
    let (_relay, ctrl) = start_and_attach(spec);
    assert_eq!(read_boot_count(&counter), 1);

    // Compatible contract (255 <= 1000) succeeds without restart.
    let compat = expected_from_args("TestCtrl", vec![], &tmp.path);
    assert!(ctrl.update_expected(Some(compat)).is_ok());
    assert_eq!(read_boot_count(&counter), 1);

    // Incompatible contract (narrowed vs expected) fails without restart.
    let narrow_spec = make_spec(
        "TestCtrl".to_owned(),
        vec![
            "--boot-counter".to_owned(),
            path_arg(&counter),
            "--narrow-param".to_owned(),
        ],
        &tmp.path,
        StartMode::First,
        None,
    );
    let (_relay2, ctrl2) = start_and_attach(narrow_spec);
    let boot_before = read_boot_count(&counter);
    let wide_expected = expected_from_args("TestCtrl", vec!["--widen-param".to_owned()], &tmp.path);
    assert!(ctrl2.update_expected(Some(wide_expected)).is_err());
    assert_eq!(read_boot_count(&counter), boot_before);

    ctrl.shutdown();
    ctrl2.shutdown();
}

// ── 11. describe_process ──────────────────────────────────────────────────────

#[test]
fn describe_process_returns_interface_and_sends_bye() {
    let tmp = TempDir::new("describe");
    let log = tmp.file("describe.log");
    let run = make_run(vec!["--log".to_owned(), path_arg(&log)]);
    let iface = describe_process(
        "TestCtrl",
        &run,
        &tmp.path,
        Duration::from_secs(5),
        parser(),
    )
    .unwrap_or_else(|e| panic!("describe_process failed: {e}"));
    assert_eq!(iface.name.as_ref(), "TestCtrl");
    assert!(iface.method("add").is_some());
    assert!(iface.method("status").is_some());
    wait_for_log_line(&log, "bye", Duration::from_secs(5));
}

// ── 12. Fault 3–5 regressions & stress test ──────────────────────────────────

#[cfg(unix)]
#[test]
fn fault3_closed_stdin_resolves_all_calls_once() {
    let tmp = TempDir::new("fault3-closed-stdin");
    let ready = tmp.file("stdin-closed.ready");
    let stop = tmp.file("child.stop");
    let script = tmp.file("close_stdin.sh");
    let script_body = format!(
        "#!/bin/sh\n\
         IFS= read -r _\n\
         printf '%s\\n' '{{\"t\":\"hello\",\"protocol\":[1,0],\"sdk\":\"sh\",\"descriptor\":{{\"format\":[1,0],\"name\":\"TestCtrl\",\"version\":1,\"needs\":[],\"types\":{{}},\"methods\":{{\"add\":{{\"params\":[{{\"name\":\"a\",\"type\":\"Int\"}},{{\"name\":\"b\",\"type\":\"Int\"}}],\"ok\":\"Int\",\"mode\":\"read\"}}}}}}}}'\n\
         exec <&-\n\
         printf 'closed\\n' > '{}'\n\
         while [ ! -e '{}' ]; do sleep 0.05; done\n",
        ready.display(),
        stop.display()
    );
    fs::write(&script, script_body).unwrap_or_else(|e| panic!("failed to write script: {e}"));

    let mut spec = ProcessSpec::new(
        "TestCtrl".to_owned(),
        vec!["sh".to_owned(), path_arg(&script)],
        PathBuf::from(tmp.path.as_path()),
        StartMode::First,
        "0.2.0-test".to_owned(),
        None,
        parser(),
    );
    spec.restart_delays = vec![Duration::from_secs(5)];
    spec.max_failures_in_window = 1;
    let (relay, ctrl) = start_and_attach(spec);

    wait_for_file(&ready, Duration::from_secs(5));

    let count: u64 = 24;
    let mut handles = Vec::with_capacity(24);
    for id in 1..=count {
        handles.push(dispatch_call(
            &relay,
            &ctrl,
            id,
            "add",
            vec![HostValue::Int(1), HostValue::Int(2)],
        ));
    }

    let mut answered = std::collections::HashMap::<u64, usize>::new();
    let deadline = Instant::now() + Duration::from_secs(5);
    while answered.len() < 24 {
        let remain = deadline.saturating_duration_since(Instant::now());
        assert!(
            !remain.is_zero(),
            "timed out waiting for failed writes: got {}/24",
            answered.len()
        );
        let reply = recv_call_reply(&relay, remain);
        match reply.result {
            Err(e) => assert_eq!(err_kind(&e), Some("disconnected")),
            Ok(v) => panic!("expected disconnected after closed stdin, got {v:?}"),
        }
        *answered.entry(reply.continuation_id).or_insert(0) += 1;
    }
    for id in 1..=count {
        assert_eq!(answered.get(&id), Some(&1), "call {id} answered != 1");
    }
    assert_eq!(ctrl.in_flight_count(), 0);
    let _ = fs::write(&stop, b"stop\n");
    drop(handles);
    ctrl.shutdown();
}

#[test]
fn fault4_restart_and_shutdown_cancel_backoff_immediately() {
    let tmp = TempDir::new("fault4-backoff");
    let counter = tmp.file("boot.count");
    let mut spec = make_spec(
        "TestCtrl".to_owned(),
        vec!["--boot-counter".to_owned(), path_arg(&counter)],
        &tmp.path,
        StartMode::First,
        None,
    );
    spec.restart_delays = vec![Duration::from_secs(5), Duration::from_secs(5)];
    spec.max_failures_in_window = 5;
    let (relay, ctrl) = start_and_attach(spec);

    let _state = dispatch_stream(&relay, &ctrl, 1, "status", vec![]);
    let boot1 = recv_stream_item(&relay, Duration::from_secs(5));
    assert_eq!(boot1.item, HostValue::Str("boot-1".to_owned()));
    drop(boot1);

    // Crash the child so the supervisor enters the 5 s restart backoff.
    let _die = dispatch_call(&relay, &ctrl, 2, "dieNow", vec![]);
    let reply = recv_call_reply(&relay, Duration::from_secs(5));
    assert!(reply.result.is_err());

    // Manual restart must cancel the 5 s backoff immediately and deliver boot-2.
    let restart_started = Instant::now();
    ctrl.restart();
    let boot2 = recv_stream_item(&relay, Duration::from_secs(2));
    assert_eq!(boot2.item, HostValue::Str("boot-2".to_owned()));
    assert!(
        restart_started.elapsed() < Duration::from_secs(2),
        "restart waited for backoff: {:?}",
        restart_started.elapsed()
    );
    drop(boot2);

    // Crash again and verify shutdown cancels the 5 s backoff promptly.
    let _die2 = dispatch_call(&relay, &ctrl, 3, "dieNow", vec![]);
    let reply2 = recv_call_reply(&relay, Duration::from_secs(5));
    assert!(reply2.result.is_err());

    let shutdown_started = Instant::now();
    ctrl.shutdown();
    assert!(
        shutdown_started.elapsed() < Duration::from_secs(2),
        "shutdown waited for backoff: {:?}",
        shutdown_started.elapsed()
    );
    assert_eq!(ctrl.in_flight_count(), 0);
}

#[test]
fn fault5_writer_encoding_limit_error_replies_and_recovers() {
    let tmp = TempDir::new("fault5-encode");
    let spec = make_spec(
        "TestCtrl".to_owned(),
        vec![],
        &tmp.path,
        StartMode::First,
        None,
    );
    let (relay, ctrl) = start_and_attach(spec);

    let mut deep = HostValue::Int(1);
    for _ in 0..=MAX_DEPTH {
        deep = HostValue::List(vec![deep]);
    }
    let _bad = dispatch_call(&relay, &ctrl, 1, "echo", vec![deep]);
    match recv_call_reply(&relay, Duration::from_secs(5)).result {
        Err(e) => assert_eq!(err_kind(&e), Some("too_large")),
        Ok(v) => panic!("expected too_large, got {v:?}"),
    }

    // Controller must remain healthy for subsequent calls and have zero leaked entries.
    let _ok = dispatch_call(
        &relay,
        &ctrl,
        2,
        "add",
        vec![HostValue::Int(20), HostValue::Int(22)],
    );
    assert_eq!(
        recv_call_reply(&relay, Duration::from_secs(5)).result,
        Ok(HostValue::Int(42))
    );
    assert_eq!(ctrl.in_flight_count(), 0);
    ctrl.shutdown();
}

fn drain_until_boot(
    relay: &Relay,
    expected_ids: &[u64],
    answered: &mut std::collections::HashMap<u64, usize>,
    boot_label: &str,
    timeout: Duration,
) {
    let mut saw_boot = false;
    let deadline = Instant::now() + timeout;
    while answered.len() < expected_ids.len() || !saw_boot {
        let remain = deadline.saturating_duration_since(Instant::now());
        assert!(
            !remain.is_zero(),
            "stress timed out waiting for {boot_label}: answered={}/{}, saw_boot={saw_boot}",
            answered.len(),
            expected_ids.len()
        );
        let msg = recv_io(relay, remain);
        match msg.downcast::<ControllerReply>() {
            Ok(reply) => {
                *answered.entry(reply.continuation_id).or_insert(0) += 1;
            }
            Err(msg) => {
                if let Ok(item) = msg.downcast::<StreamItem>()
                    && item.continuation_id == 1
                    && item.item == HostValue::Str(boot_label.to_owned())
                {
                    saw_boot = true;
                }
            }
        }
    }
}

fn assert_single_dispatch(
    expected_ids: &[u64],
    answered: &std::collections::HashMap<u64, usize>,
    log: &Path,
) {
    for id in expected_ids {
        assert_eq!(
            answered.get(id),
            Some(&1),
            "call {id} received {:?} answers (expected 1)",
            answered.get(id)
        );
    }

    let log_text = fs::read_to_string(log).unwrap_or_default();
    let mut start_counts = std::collections::HashMap::<String, usize>::new();
    for line in log_text.lines() {
        if let Some(rest) = line.strip_prefix("start:")
            && !rest.ends_with(":status")
        {
            let key = rest.split(':').next().unwrap_or(rest).to_owned();
            *start_counts.entry(key).or_insert(0) += 1;
        }
    }
    for (wire_id, count) in start_counts {
        assert_eq!(
            count, 1,
            "wire id {wire_id} was dispatched {count} times across restarts"
        );
    }
}

#[test]
fn stress_concurrent_calls_streams_crashes_and_restarts() {
    let tmp = TempDir::new("stress");
    let log = tmp.file("stress.log");
    let counter = tmp.file("boot.count");
    let gate = tmp.file("release.gate");
    let mut spec = make_spec(
        "TestCtrl".to_owned(),
        vec![
            "--log".to_owned(),
            path_arg(&log),
            "--boot-counter".to_owned(),
            path_arg(&counter),
        ],
        &tmp.path,
        StartMode::First,
        None,
    );
    spec.restart_delays = vec![Duration::from_millis(50), Duration::from_millis(50)];
    spec.failure_window = Duration::from_secs(30);
    spec.max_failures_in_window = 20;
    let (relay, ctrl) = start_and_attach(spec);

    let state_h = dispatch_stream(&relay, &ctrl, 1, "status", vec![]);
    let boot1 = recv_stream_item(&relay, Duration::from_secs(5));
    assert_eq!(boot1.item, HostValue::Str("boot-1".to_owned()));
    drop(boot1);

    let mut handles = Vec::new();
    let mut expected_ids = Vec::new();
    let mut answered = std::collections::HashMap::<u64, usize>::new();

    for i in 0..80_i64 {
        let id = 100 + u64::try_from(i).unwrap_or(0);
        expected_ids.push(id);
        handles.push(dispatch_call(
            &relay,
            &ctrl,
            id,
            "add",
            vec![HostValue::Int(i), HostValue::Int(1)],
        ));
    }
    for i in 0..20_u64 {
        let id = 200 + i;
        expected_ids.push(id);
        handles.push(dispatch_call(
            &relay,
            &ctrl,
            id,
            "stall",
            vec![HostValue::Str(path_arg(&gate))],
        ));
    }
    let stream_a = dispatch_stream(
        &relay,
        &ctrl,
        300,
        "fastStream",
        vec![HostValue::Int(5), HostValue::Str(String::new())],
    );
    expected_ids.push(400);
    handles.push(dispatch_call(&relay, &ctrl, 400, "dieNow", vec![]));

    drain_until_boot(
        &relay,
        &expected_ids,
        &mut answered,
        "boot-2",
        Duration::from_secs(15),
    );

    for i in 0..100_i64 {
        let id = 500 + u64::try_from(i).unwrap_or(0);
        expected_ids.push(id);
        handles.push(dispatch_call(
            &relay,
            &ctrl,
            id,
            "add",
            vec![HostValue::Int(i), HostValue::Int(2)],
        ));
    }
    ctrl.restart();
    let _ = fs::write(&gate, b"go\n");

    drain_until_boot(
        &relay,
        &expected_ids,
        &mut answered,
        "boot-3",
        Duration::from_secs(15),
    );

    assert_single_dispatch(&expected_ids, &answered, &log);

    drop(stream_a);
    drop(state_h);
    drop(handles);
    ctrl.shutdown();
    assert_eq!(ctrl.in_flight_count(), 0);
}
