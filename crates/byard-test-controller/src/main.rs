//! Test process controller binary speaking the RFC-0080 §14 JSON-line protocol
//! over standard input and output.

use std::collections::HashMap;
use std::env;
use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, BufReader, BufWriter, Stdout, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread;
use std::time::Duration;

use serde_json::{Map, Number, Value};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Behavior {
    Normal,
    Silent,
    ExitOnStart,
    ExitOnSecondStart,
    BadHelloJson,
    WrongDescriptor,
    IgnoreBye,
}

struct Config {
    name: String,
    version: u32,
    protocol: [u16; 2],
    behavior: Behavior,
    stderr_lines: Vec<String>,
    log_path: Option<PathBuf>,
    boot_counter: Option<PathBuf>,
    touch_marker: Option<PathBuf>,
    omit_methods: Vec<String>,
    narrow_param: bool,
    widen_param: bool,
    sdk: String,
    extra_hello_field: bool,
}

impl Config {
    fn from_args() -> Result<Self, String> {
        let mut cfg = Self {
            name: "TestCtrl".to_owned(),
            version: 1,
            protocol: [1, 0],
            behavior: Behavior::Normal,
            stderr_lines: Vec::new(),
            log_path: None,
            boot_counter: None,
            touch_marker: None,
            omit_methods: Vec::new(),
            narrow_param: false,
            widen_param: false,
            sdk: "byard-test-controller 0.1.0".to_owned(),
            extra_hello_field: false,
        };

        let mut args = env::args().skip(1);
        while let Some(flag) = args.next() {
            match flag.as_str() {
                "--name" => {
                    cfg.name = next_val(&mut args, "--name")?;
                }
                "--version" => {
                    let v = next_val(&mut args, "--version")?;
                    cfg.version = v
                        .parse::<u32>()
                        .map_err(|e| format!("invalid --version `{v}`: {e}"))?;
                }
                "--protocol" => {
                    let v = next_val(&mut args, "--protocol")?;
                    cfg.protocol = parse_protocol(&v)?;
                }
                "--behavior" => {
                    let v = next_val(&mut args, "--behavior")?;
                    cfg.behavior = match v.as_str() {
                        "normal" => Behavior::Normal,
                        "silent" => Behavior::Silent,
                        "exit-on-start" => Behavior::ExitOnStart,
                        "exit-on-second-start" => Behavior::ExitOnSecondStart,
                        "bad-hello-json" => Behavior::BadHelloJson,
                        "wrong-descriptor" => Behavior::WrongDescriptor,
                        "ignore-bye" => Behavior::IgnoreBye,
                        _ => return Err(format!("unknown --behavior `{v}`")),
                    };
                }
                "--stderr-line" => {
                    cfg.stderr_lines.push(next_val(&mut args, "--stderr-line")?);
                }
                "--log" => {
                    cfg.log_path = Some(PathBuf::from(next_val(&mut args, "--log")?));
                }
                "--boot-counter" => {
                    cfg.boot_counter = Some(PathBuf::from(next_val(&mut args, "--boot-counter")?));
                }
                "--touch-marker" => {
                    cfg.touch_marker = Some(PathBuf::from(next_val(&mut args, "--touch-marker")?));
                }
                "--omit-method" => {
                    cfg.omit_methods.push(next_val(&mut args, "--omit-method")?);
                }
                "--narrow-param" => {
                    cfg.narrow_param = true;
                }
                "--widen-param" => {
                    cfg.widen_param = true;
                }
                "--sdk" => {
                    cfg.sdk = next_val(&mut args, "--sdk")?;
                }
                "--extra-hello-field" => {
                    cfg.extra_hello_field = true;
                }
                other => return Err(format!("unknown flag `{other}`")),
            }
        }
        Ok(cfg)
    }
}

fn next_val(args: &mut impl Iterator<Item = String>, flag: &str) -> Result<String, String> {
    args.next()
        .ok_or_else(|| format!("missing value for {flag}"))
}

fn parse_protocol(text: &str) -> Result<[u16; 2], String> {
    let Some((maj, min)) = text.split_once('.') else {
        return Err(format!("invalid --protocol `{text}`, expected M.m"));
    };
    let major = maj
        .parse::<u16>()
        .map_err(|e| format!("invalid protocol major `{maj}`: {e}"))?;
    let minor = min
        .parse::<u16>()
        .map_err(|e| format!("invalid protocol minor `{min}`: {e}"))?;
    Ok([major, minor])
}

struct EventLog {
    file: Option<Mutex<std::fs::File>>,
}

impl EventLog {
    fn open(path: Option<&Path>) -> Self {
        let file = path.and_then(|p| {
            if let Some(parent) = p.parent()
                && !parent.as_os_str().is_empty()
            {
                let _ = fs::create_dir_all(parent);
            }
            OpenOptions::new()
                .create(true)
                .append(true)
                .open(p)
                .ok()
                .map(Mutex::new)
        });
        Self { file }
    }

    fn write(&self, line: &str) {
        if let Some(m) = &self.file
            && let Ok(mut f) = m.lock()
        {
            let _ = writeln!(f, "{line}");
            let _ = f.flush();
        }
    }
}

fn bump_boot_counter(path: Option<&Path>) -> u64 {
    let Some(p) = path else {
        return 1;
    };
    if let Some(parent) = p.parent()
        && !parent.as_os_str().is_empty()
    {
        let _ = fs::create_dir_all(parent);
    }
    let prev = fs::read_to_string(p)
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(0);
    let next = prev + 1;
    let _ = fs::write(p, format!("{next}\n"));
    next
}

struct Writer {
    out: Mutex<BufWriter<Stdout>>,
}

impl Writer {
    fn new() -> Self {
        Self {
            out: Mutex::new(BufWriter::new(io::stdout())),
        }
    }

    fn send_value(&self, val: &Value) {
        if let Ok(line) = serde_json::to_vec(val)
            && let Ok(mut guard) = self.out.lock()
        {
            let _ = guard.write_all(&line);
            let _ = guard.write_all(b"\n");
            let _ = guard.flush();
        }
    }

    fn send_raw(&self, bytes: &[u8]) {
        if let Ok(mut guard) = self.out.lock() {
            let _ = guard.write_all(bytes);
            let _ = guard.flush();
        }
    }

    fn send_ok(&self, id: u64, value: Value) {
        let mut map = Map::new();
        map.insert("t".to_owned(), Value::String("ok".to_owned()));
        map.insert("id".to_owned(), Value::from(id));
        map.insert("value".to_owned(), value);
        self.send_value(&Value::Object(map));
    }

    fn send_err(&self, id: u64, kind: String, message: String) {
        let mut err = Map::new();
        err.insert("kind".to_owned(), Value::String(kind));
        err.insert("message".to_owned(), Value::String(message));
        let mut map = Map::new();
        map.insert("t".to_owned(), Value::String("err".to_owned()));
        map.insert("id".to_owned(), Value::from(id));
        map.insert("error".to_owned(), Value::Object(err));
        self.send_value(&Value::Object(map));
    }

    fn send_item(&self, id: u64, value: Value) {
        let mut map = Map::new();
        map.insert("t".to_owned(), Value::String("item".to_owned()));
        map.insert("id".to_owned(), Value::from(id));
        map.insert("value".to_owned(), value);
        self.send_value(&Value::Object(map));
    }

    fn send_done(&self, id: u64) {
        let mut map = Map::new();
        map.insert("t".to_owned(), Value::String("done".to_owned()));
        map.insert("id".to_owned(), Value::from(id));
        self.send_value(&Value::Object(map));
    }
}

struct CreditState {
    credit: u64,
    cancelled: bool,
}

struct StreamHandle {
    lock: Mutex<CreditState>,
    cv: Condvar,
}

impl StreamHandle {
    fn new(initial_credit: u64) -> Self {
        Self {
            lock: Mutex::new(CreditState {
                credit: initial_credit,
                cancelled: false,
            }),
            cv: Condvar::new(),
        }
    }

    fn add_credit(&self, n: u64) {
        if let Ok(mut s) = self.lock.lock() {
            s.credit = s.credit.saturating_add(n);
            self.cv.notify_all();
        }
    }

    fn cancel(&self) {
        if let Ok(mut s) = self.lock.lock() {
            s.cancelled = true;
            self.cv.notify_all();
        }
    }

    /// Waits for 1 unit of credit, returning `false` if cancelled.
    fn take_one(&self) -> bool {
        let Ok(mut s) = self.lock.lock() else {
            return false;
        };
        while !s.cancelled && s.credit == 0 {
            s = match self.cv.wait(s) {
                Ok(g) => g,
                Err(_) => return false,
            };
        }
        if s.cancelled {
            return false;
        }
        s.credit -= 1;
        true
    }
}

enum ActiveOp {
    Call(Arc<AtomicBool>),
    Stream(Arc<StreamHandle>),
}

struct CompleteJob {
    id: u64,
    method: String,
    args: Vec<Value>,
    cancel: Arc<AtomicBool>,
}

fn param(name: &'static str, ty: &'static str) -> Value {
    let mut m = Map::new();
    m.insert("name".to_owned(), Value::from(name));
    m.insert("type".to_owned(), Value::from(ty));
    Value::Object(m)
}

fn param_int_range(name: &'static str, min: i64, max: i64) -> Value {
    let mut m = Map::new();
    m.insert("name".to_owned(), Value::from(name));
    m.insert("type".to_owned(), Value::String("Int".to_owned()));
    m.insert("min".to_owned(), Value::from(min));
    m.insert("max".to_owned(), Value::from(max));
    Value::Object(m)
}

fn method_once(params: Vec<Value>, ok: &'static str, mode: Option<&'static str>) -> Value {
    let mut m = Map::new();
    m.insert("params".to_owned(), Value::Array(params));
    m.insert("ok".to_owned(), Value::from(ok));
    if let Some(md) = mode {
        m.insert("mode".to_owned(), Value::from(md));
    }
    Value::Object(m)
}

fn method_each(params: Vec<Value>, each: &'static str, mode: Option<&'static str>) -> Value {
    let mut m = Map::new();
    m.insert("params".to_owned(), Value::Array(params));
    m.insert("each".to_owned(), Value::from(each));
    if let Some(md) = mode {
        m.insert("mode".to_owned(), Value::from(md));
    }
    Value::Object(m)
}

fn build_sample_type() -> Value {
    let mut sample_fields = Map::new();
    sample_fields.insert("name".to_owned(), Value::String("Str".to_owned()));
    sample_fields.insert("note".to_owned(), Value::String("Str?".to_owned()));
    sample_fields.insert("count".to_owned(), Value::String("Int".to_owned()));
    sample_fields.insert("ratio".to_owned(), Value::String("Float".to_owned()));
    sample_fields.insert("tags".to_owned(), Value::String("Set<Str>".to_owned()));
    sample_fields.insert(
        "scores".to_owned(),
        Value::String("Map<Str, Int>".to_owned()),
    );
    let mut sample = Map::new();
    sample.insert("record".to_owned(), Value::Object(sample_fields));
    Value::Object(sample)
}

fn build_methods(bounded_max: i64, omit_methods: &[String]) -> Map<String, Value> {
    let entries: Vec<(String, Value)> = vec![
        (
            "echo".to_owned(),
            method_once(vec![param("value", "Any")], "Any", None),
        ),
        (
            "add".to_owned(),
            method_once(
                vec![param("a", "Int"), param("b", "Int")],
                "Int",
                Some("read"),
            ),
        ),
        (
            "bounded".to_owned(),
            method_once(
                vec![param_int_range("n", 0, bounded_max)],
                "Int",
                Some("read"),
            ),
        ),
        (
            "write".to_owned(),
            method_once(vec![param("tag", "Str")], "Str", Some("complete")),
        ),
        (
            "fail".to_owned(),
            method_once(
                vec![param("kind", "Str"), param("message", "Str")],
                "Str",
                None,
            ),
        ),
        (
            "stall".to_owned(),
            method_once(vec![param("gateFile", "Str")], "Str", None),
        ),
        (
            "stallRead".to_owned(),
            method_once(vec![param("gateFile", "Str")], "Str", Some("read")),
        ),
        (
            "stallComplete".to_owned(),
            method_once(vec![param("gateFile", "Str")], "Str", Some("complete")),
        ),
        ("dieNow".to_owned(), method_once(vec![], "Str", None)),
        ("brokenLine".to_owned(), method_once(vec![], "Str", None)),
        ("halfLine".to_owned(), method_once(vec![], "Str", None)),
        ("tooLong".to_owned(), method_once(vec![], "Str", None)),
        ("hugeReply".to_owned(), method_once(vec![], "Str", None)),
        ("deepReply".to_owned(), method_once(vec![], "Any", None)),
        ("badReply".to_owned(), method_once(vec![], "Int", None)),
        ("unknownId".to_owned(), method_once(vec![], "Str", None)),
        (
            "fastStream".to_owned(),
            method_each(
                vec![param("n", "Int"), param("logFile", "Str")],
                "Int",
                None,
            ),
        ),
        (
            "latestTicks".to_owned(),
            method_each(vec![param("n", "Int")], "Int", Some("latest")),
        ),
        (
            "status".to_owned(),
            method_each(vec![], "Str", Some("state")),
        ),
        (
            "streamTooLarge".to_owned(),
            method_each(vec![], "Str", None),
        ),
        (
            "roundtrip".to_owned(),
            method_once(vec![param("item", "Sample")], "Sample", None),
        ),
    ];

    let mut methods = Map::new();
    for (name, spec) in entries {
        if !omit_methods.iter().any(|o| o == &name) {
            methods.insert(name, spec);
        }
    }
    methods
}

fn build_descriptor(cfg: &mut Config) -> Value {
    let desc_name = if cfg.behavior == Behavior::WrongDescriptor {
        "WrongName".to_owned()
    } else {
        std::mem::take(&mut cfg.name)
    };
    let bounded_max = if cfg.narrow_param {
        100
    } else if cfg.widen_param {
        1000
    } else {
        255
    };

    let mut types = Map::new();
    types.insert("Sample".to_owned(), build_sample_type());
    let methods = build_methods(bounded_max, &cfg.omit_methods);

    let mut desc = Map::new();
    desc.insert(
        "format".to_owned(),
        Value::Array(vec![Value::from(1), Value::from(0)]),
    );
    desc.insert("name".to_owned(), Value::String(desc_name));
    desc.insert("version".to_owned(), Value::from(cfg.version));
    desc.insert("needs".to_owned(), Value::Array(vec![]));
    desc.insert("types".to_owned(), Value::Object(types));
    desc.insert("methods".to_owned(), Value::Object(methods));
    Value::Object(desc)
}

fn take_string(v: Option<Value>) -> String {
    match v {
        Some(Value::String(s)) => s,
        _ => String::new(),
    }
}

fn json_i64(v: Option<&Value>) -> i64 {
    match v {
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0),
        Some(Value::String(s)) => s.parse::<i64>().unwrap_or(0),
        _ => 0,
    }
}

fn json_str(v: Option<&Value>) -> &str {
    match v {
        Some(Value::String(s)) => s.as_str(),
        _ => "",
    }
}

fn handle_fault_call(id: u64, method: &str, writer: &Writer) -> bool {
    match method {
        "dieNow" => {
            let _ = writeln!(io::stderr(), "boom");
            let _ = io::stderr().flush();
            std::process::exit(1);
        }
        "brokenLine" => {
            writer.send_raw(b"{not json\n");
        }
        "halfLine" => {
            writer.send_raw(br#"{"t":"ok","id":"#);
            std::process::exit(1);
        }
        "tooLong" => {
            let chunk = vec![b'a'; 1024 * 1024];
            if let Ok(mut guard) = writer.out.lock() {
                for _ in 0..65 {
                    if guard.write_all(&chunk).is_err() {
                        break;
                    }
                }
                let _ = guard.flush();
            }
        }
        "hugeReply" => {
            let s = "x".repeat(16 * 1024 * 1024 + 16);
            writer.send_ok(id, Value::String(s));
        }
        "deepReply" => {
            let mut val = Value::from(1);
            for _ in 0..34 {
                val = Value::Array(vec![val]);
            }
            writer.send_ok(id, val);
        }
        "badReply" => {
            let num = Number::from_f64(3.0).map_or(Value::Null, Value::Number);
            writer.send_ok(id, num);
        }
        "unknownId" => {
            writer.send_ok(999_999_999, Value::String("ghost".to_owned()));
            writer.send_raw(br#"{"t":"futurePing","v":1}"#);
            writer.send_raw(b"\n");
            let mut map = Map::new();
            map.insert("t".to_owned(), Value::String("ok".to_owned()));
            map.insert("id".to_owned(), Value::from(id));
            map.insert("value".to_owned(), Value::String("real".to_owned()));
            map.insert("extraField".to_owned(), Value::from(123));
            writer.send_value(&Value::Object(map));
        }
        _ => return false,
    }
    true
}

fn handle_call(
    id: u64,
    method: &str,
    args: Vec<Value>,
    cancel: &AtomicBool,
    writer: &Writer,
    ops: &Mutex<HashMap<u64, ActiveOp>>,
) {
    match method {
        "echo" => {
            let val = args.into_iter().next().unwrap_or(Value::Null);
            writer.send_ok(id, val);
        }
        "add" => {
            let a = json_i64(args.first());
            let b = json_i64(args.get(1));
            writer.send_ok(id, Value::from(a.wrapping_add(b)));
        }
        "bounded" => {
            let n = json_i64(args.first());
            writer.send_ok(id, Value::from(n));
        }
        "write" => {
            let tag = json_str(args.first());
            writer.send_ok(id, Value::String(format!("wrote:{tag}")));
        }
        "fail" => {
            let mut iter = args.into_iter();
            let kind = take_string(iter.next());
            let message = take_string(iter.next());
            writer.send_err(id, kind, message);
        }
        "stall" | "stallRead" | "stallComplete" => {
            let gate = PathBuf::from(json_str(args.first()));
            loop {
                if cancel.load(Ordering::Acquire) {
                    break;
                }
                if gate.exists() {
                    writer.send_ok(id, Value::String(format!("unblocked:{method}")));
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
        }
        "roundtrip" => {
            let mut val = args.into_iter().next().unwrap_or(Value::Null);
            if let Value::Object(ref mut map) = val
                && map.contains_key("extra")
            {
                map.insert("serverExtra".to_owned(), Value::from(42));
            }
            writer.send_ok(id, val);
        }
        other => {
            if !handle_fault_call(id, other, writer) {
                writer.send_err(
                    id,
                    "unknown_method".to_owned(),
                    format!("unknown method `{other}`"),
                );
            }
        }
    }
    if let Ok(mut map) = ops.lock() {
        map.remove(&id);
    }
}

fn handle_stream(
    id: u64,
    method: &str,
    args: &[Value],
    boot: u64,
    handle: &StreamHandle,
    writer: &Writer,
    ops: &Mutex<HashMap<u64, ActiveOp>>,
) {
    match method {
        "fastStream" => {
            let n = json_i64(args.first()).max(0);
            let log_path = json_str(args.get(1));
            let mut log_file = if log_path.is_empty() {
                None
            } else {
                OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(log_path)
                    .ok()
            };
            for i in 0..n {
                if !handle.take_one() {
                    break;
                }
                if let Some(f) = log_file.as_mut() {
                    let _ = writeln!(f, "{i}");
                    let _ = f.flush();
                }
                writer.send_item(id, Value::from(i));
            }
            if let Ok(s) = handle.lock.lock()
                && !s.cancelled
            {
                writer.send_done(id);
            }
        }
        "latestTicks" => {
            let n = json_i64(args.first()).max(0);
            for i in 0..n {
                if !handle.take_one() {
                    break;
                }
                writer.send_item(id, Value::from(i));
            }
            if let Ok(s) = handle.lock.lock()
                && !s.cancelled
            {
                writer.send_done(id);
            }
        }
        "status" => {
            if handle.take_one() {
                writer.send_item(id, Value::String(format!("boot-{boot}")));
            }
            // Keep state stream open until cancelled or stdin closes.
            let _ = handle.take_one();
        }
        "streamTooLarge" => {
            if handle.take_one() {
                writer.send_item(id, Value::String("ok-first".to_owned()));
            }
            if handle.take_one() {
                let big = "y".repeat(16 * 1024 * 1024 + 16);
                writer.send_item(id, Value::String(big));
            }
            if let Ok(s) = handle.lock.lock()
                && !s.cancelled
            {
                writer.send_done(id);
            }
        }
        other => {
            writer.send_err(
                id,
                "unknown_method".to_owned(),
                format!("unknown stream `{other}`"),
            );
        }
    }
    if let Ok(mut map) = ops.lock() {
        map.remove(&id);
    }
}

fn is_complete_method(method: &str) -> bool {
    matches!(method, "write" | "stallComplete")
}

fn is_stream_method(method: &str) -> bool {
    matches!(
        method,
        "fastStream" | "latestTicks" | "status" | "streamTooLarge"
    )
}

struct LoopCtx {
    behavior: Behavior,
    boot: u64,
    log: Arc<EventLog>,
    writer: Arc<Writer>,
    ops: Arc<Mutex<HashMap<u64, ActiveOp>>>,
    complete_tx: mpsc::Sender<CompleteJob>,
}

fn send_hello(cfg: &mut Config, writer: &Writer) -> bool {
    match cfg.behavior {
        Behavior::Silent => {
            thread::sleep(Duration::from_secs(30));
            return false;
        }
        Behavior::BadHelloJson => {
            writer.send_raw(b"{not valid hello\n");
            thread::sleep(Duration::from_secs(5));
            return false;
        }
        Behavior::ExitOnStart => return false,
        Behavior::Normal
        | Behavior::ExitOnSecondStart
        | Behavior::WrongDescriptor
        | Behavior::IgnoreBye => {}
    }

    let mut hello = Map::new();
    hello.insert("t".to_owned(), Value::String("hello".to_owned()));
    hello.insert(
        "protocol".to_owned(),
        Value::Array(vec![
            Value::from(cfg.protocol[0]),
            Value::from(cfg.protocol[1]),
        ]),
    );
    hello.insert(
        "sdk".to_owned(),
        Value::String(std::mem::take(&mut cfg.sdk)),
    );
    hello.insert("descriptor".to_owned(), build_descriptor(cfg));
    if cfg.extra_hello_field {
        hello.insert("futureField".to_owned(), Value::Bool(true));
    }
    writer.send_value(&Value::Object(hello));
    true
}

fn spawn_complete_worker(
    writer: &Arc<Writer>,
    ops: &Arc<Mutex<HashMap<u64, ActiveOp>>>,
) -> mpsc::Sender<CompleteJob> {
    let (complete_tx, complete_rx) = mpsc::channel::<CompleteJob>();
    let writer_c = Arc::clone(writer);
    let ops_c = Arc::clone(ops);
    let _ = thread::Builder::new()
        .name("test-ctrl-complete".to_owned())
        .spawn(move || {
            while let Ok(job) = complete_rx.recv() {
                handle_call(
                    job.id,
                    &job.method,
                    job.args,
                    &job.cancel,
                    &writer_c,
                    &ops_c,
                );
            }
        });
    complete_tx
}

fn handle_start(mut map: Map<String, Value>, ctx: &LoopCtx) {
    let id = map.get("id").and_then(Value::as_u64).unwrap_or(0);
    let method = take_string(map.remove("method"));
    let args = match map.remove("args") {
        Some(Value::Array(items)) => items,
        _ => Vec::new(),
    };
    let credit = map.get("credit").and_then(Value::as_u64).unwrap_or(0);
    ctx.log.write(&format!("start:{id}:{method}"));

    if is_stream_method(&method) {
        let sh = Arc::new(StreamHandle::new(credit));
        if let Ok(mut active) = ctx.ops.lock() {
            active.insert(id, ActiveOp::Stream(Arc::clone(&sh)));
        }
        let writer_s = Arc::clone(&ctx.writer);
        let ops_s = Arc::clone(&ctx.ops);
        let boot = ctx.boot;
        let _ = thread::spawn(move || {
            handle_stream(id, &method, &args, boot, &sh, &writer_s, &ops_s);
        });
    } else if is_complete_method(&method) {
        let cancel = Arc::new(AtomicBool::new(false));
        if let Ok(mut active) = ctx.ops.lock() {
            active.insert(id, ActiveOp::Call(Arc::clone(&cancel)));
        }
        let _ = ctx.complete_tx.send(CompleteJob {
            id,
            method,
            args,
            cancel,
        });
    } else {
        let cancel = Arc::new(AtomicBool::new(false));
        if let Ok(mut active) = ctx.ops.lock() {
            active.insert(id, ActiveOp::Call(Arc::clone(&cancel)));
        }
        let writer_w = Arc::clone(&ctx.writer);
        let ops_w = Arc::clone(&ctx.ops);
        let _ = thread::spawn(move || {
            handle_call(id, &method, args, &cancel, &writer_w, &ops_w);
        });
    }
}

fn run_event_loop(reader: &mut BufReader<io::StdinLock<'_>>, ctx: &LoopCtx) {
    let mut line = String::new();
    let mut saw_bye = false;
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let Ok(Value::Object(mut map)) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        let Some(Value::String(tag)) = map.remove("t") else {
            continue;
        };
        match tag.as_str() {
            "start" => handle_start(map, ctx),
            "cancel" => {
                let id = map.get("id").and_then(Value::as_u64).unwrap_or(0);
                ctx.log.write(&format!("cancel:{id}"));
                if let Ok(active) = ctx.ops.lock()
                    && let Some(op) = active.get(&id)
                {
                    match op {
                        ActiveOp::Call(flag) => flag.store(true, Ordering::Release),
                        ActiveOp::Stream(sh) => sh.cancel(),
                    }
                }
            }
            "credit" => {
                let id = map.get("id").and_then(Value::as_u64).unwrap_or(0);
                let n = map.get("n").and_then(Value::as_u64).unwrap_or(0);
                ctx.log.write(&format!("credit:{id}:{n}"));
                if let Ok(active) = ctx.ops.lock()
                    && let Some(ActiveOp::Stream(sh)) = active.get(&id)
                {
                    sh.add_credit(n);
                }
            }
            "unknown" => {
                let of = json_str(map.get("of"));
                ctx.log.write(&format!("unknown:{of}"));
            }
            "bye" => {
                ctx.log.write("bye");
                if ctx.behavior == Behavior::IgnoreBye {
                    saw_bye = true;
                } else {
                    break;
                }
            }
            _ => {}
        }
    }

    if saw_bye && ctx.behavior == Behavior::IgnoreBye {
        thread::sleep(Duration::from_secs(30));
    }
}

fn main() {
    let mut cfg = match Config::from_args() {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(io::stderr(), "byard-test-controller: {e}");
            std::process::exit(2);
        }
    };

    if let Some(marker) = &cfg.touch_marker {
        if let Some(parent) = marker.parent()
            && !parent.as_os_str().is_empty()
        {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::write(marker, b"started\n");
    }

    for line in &cfg.stderr_lines {
        let _ = writeln!(io::stderr(), "{line}");
    }
    let _ = io::stderr().flush();

    let log = Arc::new(EventLog::open(cfg.log_path.as_deref()));
    let boot = bump_boot_counter(cfg.boot_counter.as_deref());
    if cfg.behavior == Behavior::ExitOnSecondStart && boot == 2 {
        return;
    }

    if cfg.behavior == Behavior::ExitOnStart {
        log.write("exit");
        std::process::exit(1);
    }

    let stdin = io::stdin();
    let mut reader = BufReader::new(stdin.lock());
    let mut first_line = String::new();
    match reader.read_line(&mut first_line) {
        Ok(0) | Err(_) => {
            log.write("exit");
            return;
        }
        Ok(_) => {}
    }
    log.write("hello");

    let writer = Arc::new(Writer::new());
    if !send_hello(&mut cfg, &writer) {
        return;
    }

    let ops = Arc::new(Mutex::new(HashMap::new()));
    let complete_tx = spawn_complete_worker(&writer, &ops);
    let ctx = LoopCtx {
        behavior: cfg.behavior,
        boot,
        log,
        writer,
        ops,
        complete_tx,
    };
    run_event_loop(&mut reader, &ctx);
    ctx.log.write("exit");
}
