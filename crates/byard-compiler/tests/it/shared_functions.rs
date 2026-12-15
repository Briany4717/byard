//! A function body that depends only on its parameters is lowered once per
//! `fn_table` entry and shared across call sites.

use std::fmt::Write as _;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use byard_compiler::CompileError;
use byard_compiler::interp::env::Value;
use byard_compiler::interp::eval::{Interpreter, RenderNode};
use byard_compiler::parser::parse;
use byard_compiler::resolve::{PackageProvider, SourceFile, resolve_program};
use byard_compiler::symbol::Symbol;
use byard_core::bridge::{BoxFuture, Controller, ControllerRegistry, Dispatcher, HostValue};
use byard_core::frame::RenderFrame;
use byard_core::relay::Relay;
use byard_core::{EventKind, InputEvent};

struct NoPackages;

impl PackageProvider for NoPackages {
    fn package_files(&mut self, _: &str, _: &str) -> Result<Vec<SourceFile>, String> {
        Err("no packages in this test".to_string())
    }
}

struct App {
    interp: Interpreter,
    tree: Vec<RenderNode>,
    frame: RenderFrame,
    t: u64,
}

impl App {
    fn start(src: &str) -> Self {
        let parsed = parse(src);
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        let mut interp = Interpreter::new();
        interp.load_views(&parsed.views);
        let known: Vec<&str> = parsed.views.iter().map(|v| v.name.as_str()).collect();
        let root = byard_compiler::parser::ast::root_view(&parsed.views).unwrap();
        let tree = interp.lower_view(root, &known);
        assert!(interp.errors().is_empty(), "{:?}", interp.errors());
        let mut app = Self {
            interp,
            tree,
            frame: RenderFrame::new(),
            t: 0,
        };
        app.step(&[]);
        app
    }

    fn start_resolved(files: &[(&str, &str)]) -> Self {
        let resolved = resolve_program(
            files
                .iter()
                .map(|(name, source)| SourceFile {
                    name: (*name).to_string(),
                    source: (*source).to_string(),
                })
                .collect(),
            &mut NoPackages,
        );
        assert!(resolved.errors.is_empty(), "{:?}", resolved.errors);
        let mut interp = Interpreter::new();
        interp.load_views(&resolved.views);
        let known: Vec<&str> = resolved.views.iter().map(|v| v.name.as_str()).collect();
        let root = byard_compiler::parser::ast::root_view(&resolved.views).unwrap();
        let tree = interp.lower_view(root, &known);
        assert!(interp.errors().is_empty(), "{:?}", interp.errors());
        let mut app = Self {
            interp,
            tree,
            frame: RenderFrame::new(),
            t: 0,
        };
        app.step(&[]);
        app
    }

    fn step(&mut self, events: &[InputEvent]) {
        self.interp.dispatch_events(events);
        self.interp.tick();
        self.frame.clear();
        self.interp
            .render(&self.tree, &mut self.frame, 400.0, 800.0);
    }

    fn tap(&mut self, label: &str) {
        let line = self
            .frame
            .texts()
            .iter()
            .find(|t| t.text == label)
            .unwrap_or_else(|| panic!("a text `{label}` in {:?}", self.texts()));
        let pos = (line.x + 2.0, line.y + 1.0);
        for kind in [EventKind::PointerDown, EventKind::PointerUp] {
            self.t += 50;
            self.step(&[InputEvent {
                surface: byard_core::SurfaceId::MAIN,
                kind,
                pos,
                time_ms: self.t,
                ..InputEvent::default()
            }]);
        }
        self.step(&[]);
    }

    fn texts(&self) -> Vec<String> {
        self.frame.texts().iter().map(|t| t.text.clone()).collect()
    }
}

#[test]
fn a_function_called_at_fifty_sites_is_lowered_once() {
    let mut calls = String::new();
    for i in 0..50 {
        let _ = writeln!(calls, "        Text(format_item(\"item\", {i}))");
    }
    let src = format!(
        r#"
fn format_item(label: Str, n: Int) -> Str => "{{label}} #{{n}}"

View Main() {{
    Column {{
{calls}    }}
}}
"#
    );
    let app = App::start(&src);
    let texts = app.texts();
    assert_eq!(texts.len(), 50);
    assert_eq!(texts[0], "item #0");
    assert_eq!(texts[49], "item #49");
    assert_eq!(
        app.interp.functions_lowered(),
        1,
        "50 call sites of the same function should lower its body once"
    );
}

#[test]
fn arguments_that_differ_per_call_site_share_one_body() {
    let src = r#"
fn calc(a: Int, b: Int = a + 10, tag: Str = "v") -> Str => "{tag}:{a * 2 + b}"

View Main() {
    Column {
        Text(calc(1))
        Text(calc(2, 3))
        Text(calc(tag: "named", a: 5))
        Text(calc(3, tag: "custom"))
        Text(calc(calc(1).len, 1, "nested"))
    }
}
"#;
    let app = App::start(src);
    assert_eq!(
        app.texts(),
        ["v:13", "v:7", "named:25", "custom:19", "nested:9"]
    );
    assert_eq!(app.interp.functions_lowered(), 1);
}

#[test]
fn a_function_called_inside_a_keyed_for_uses_each_rows_value() {
    let src = r#"
type Row = { id: Int, name: Str, count: Int }

fn badge(row: Row, prefix: Str) -> Str => "{prefix}:{row.name} ({row.count})"
fn bump(rows: List<Row>, id: Int) -> List<Row> =>
    rows.map(r => r.id == id ? { ..r, count: r.count + 1 } : r)

View Main() {
    var rows: List<Row> = [
        { id: 1, name: "ann", count: 0 },
        { id: 2, name: "bob", count: 5 },
        { id: 3, name: "cy", count: 9 },
    ]
    var picked = "none"
    let select = (row: Row) => {
        picked = badge(row, "picked")
        rows = bump(rows, row.id)
    }
    Column {
        Text("sel={picked}")
        for row in rows key row.id {
            Box #[height: 30, width: 200, tap => select(row)] {
                Text(badge(row, "row"))
            }
        }
    }
}
"#;
    let mut app = App::start(src);
    assert_eq!(
        app.texts(),
        ["sel=none", "row:ann (0)", "row:bob (5)", "row:cy (9)"]
    );
    // `badge`, `bump`, and `select` each lower once across all rows and calls.
    assert_eq!(app.interp.functions_lowered(), 3);

    app.tap("row:bob (5)");
    assert_eq!(
        app.texts(),
        [
            "sel=picked:bob (5)",
            "row:ann (0)",
            "row:bob (6)",
            "row:cy (9)"
        ]
    );
    app.tap("row:ann (0)");
    assert_eq!(
        app.texts(),
        [
            "sel=picked:ann (0)",
            "row:ann (1)",
            "row:bob (6)",
            "row:cy (9)"
        ]
    );
    // Row re-lowering on update still reuses the shared bodies.
    assert_eq!(app.interp.functions_lowered(), 3);
}

#[test]
fn a_function_receiving_a_signal_backed_value_sees_its_update() {
    let src = r#"
fn format_scaled(x: Int, offset: Int) -> Str => "{x * 10 + offset}"

View Main() {
    var count = 1
    var bias = 2
    fn plus_bias(v: Int) -> Str => format_scaled(v, bias)
    Column {
        Text(format_scaled(count, 5))
        Text(plus_bias(count))
        Button("inc") #[width: 100, height: 30] => {
            count = count + 1
            bias = bias + 3
        }
    }
}
"#;
    let mut app = App::start(src);
    assert_eq!(app.texts(), ["15", "12", "inc"]);
    assert_eq!(app.interp.functions_lowered(), 2);

    app.tap("inc");
    assert_eq!(app.texts(), ["25", "25", "inc"]);

    let count = app.interp.var_signal(&Symbol::intern("count")).unwrap();
    app.interp.write_var(count, Value::Int(7));
    app.step(&[]);
    assert_eq!(app.texts(), ["75", "75", "inc"]);
}

#[test]
fn nested_calls_share_each_callee_body() {
    let app = App::start_resolved(&[
        (
            "helpers.byd",
            r#"
fn leaf(x: Int) -> Int => x + 1
fn mid(x: Int) -> Int => leaf(x) * 2
fn outer(x: Int) -> Str => "out={mid(x) + leaf(x)}"
"#,
        ),
        (
            "main.byd",
            r#"
View Main() {
    Column {
        Text(outer(1))
        Text(outer(4))
        Text("{mid(10)}")
        Text("{leaf(20)}")
    }
}
"#,
        ),
    ]);
    assert_eq!(app.texts(), ["out=6", "out=15", "22", "21"]);
    assert_eq!(
        app.interp.functions_lowered(),
        3,
        "each of outer, mid, and leaf is lowered once"
    );
}

#[test]
fn a_recursive_function_still_reports_recursive_function_across_calls() {
    let src = r#"
fn fact(n: Int) -> Int => n <= 1 ? 1 : n * fact(n - 1)
fn ping(n: Int) -> Int => pong(n)
fn pong(n: Int) -> Int => ping(n)

View Main() {
    Column {
        Text("{fact(5)}")
        Text("{fact(6)}")
        Text("{ping(1)}")
        Text("{pong(2)}")
    }
}
"#;
    let parsed = parse(src);
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    let mut interp = Interpreter::new();
    interp.load_views(&parsed.views);
    let known: Vec<&str> = parsed.views.iter().map(|v| v.name.as_str()).collect();
    let _ = interp.lower_view(&parsed.views[0], &known);
    let recursive: Vec<&str> = interp
        .errors()
        .iter()
        .filter_map(|e| match e {
            CompileError::RecursiveFunction { name, .. } => Some(name.as_str()),
            _ => None,
        })
        .collect();
    assert!(recursive.contains(&"fact"), "{recursive:?}");
    assert!(recursive.contains(&"ping"), "{recursive:?}");
    assert!(recursive.contains(&"pong"), "{recursive:?}");
}

#[test]
fn a_function_used_in_both_an_action_and_a_derived_value() {
    let src = r#"
fn tag(prefix: Str, n: Int) -> Str => "{prefix}:{n}"

View Main() {
    var n = 1
    var action_out = tag("init", 0)
    let derived = tag("derived", n)
    Column {
        Text(derived)
        Text(action_out)
        Button("go") #[width: 100, height: 30] => {
            n = n + 1
            action_out = tag("act", n)
        }
    }
}
"#;
    let mut app = App::start(src);
    assert_eq!(app.texts(), ["derived:1", "init:0", "go"]);
    assert_eq!(app.interp.functions_lowered(), 1);

    app.tap("go");
    assert_eq!(app.texts(), ["derived:2", "act:2", "go"]);
    assert_eq!(app.interp.functions_lowered(), 1);
}

#[test]
fn an_error_inside_a_function_body_reports_at_the_body_span() {
    // 1) A compile-time lowering error inside a view-level function body points
    //    at the expression inside the body, not at the call site.
    let src_err = r#"
View Main() {
    inject Theme as t
    fn bad(x: Int) -> Int => t.noSuchToken + x
    Column {
        Text("{bad(1)}")
        Text("{bad(2)}")
    }
}
"#;
    let parsed = parse(src_err);
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    let mut interp = Interpreter::new();
    interp.set_theme(byard_compiler::interp::theme::Theme::default());
    interp.load_views(&parsed.views);
    let known: Vec<&str> = parsed.views.iter().map(|v| v.name.as_str()).collect();
    let _ = interp.lower_view(&parsed.views[0], &known);
    let token_pos = src_err.find("t.noSuchToken").unwrap();
    let token_end = token_pos + "t.noSuchToken".len();
    let spans: Vec<(usize, usize)> = interp
        .errors()
        .iter()
        .filter_map(|e| match e {
            CompileError::UnknownThemeToken { span, .. } => {
                Some((span.start as usize, span.end as usize))
            }
            _ => None,
        })
        .collect();
    assert_eq!(spans.len(), 2, "both calls report: {:?}", interp.errors());
    for (start, end) in spans {
        assert!(
            start >= token_pos && end <= token_end,
            "expected span inside `t.noSuchToken` ({token_pos}..{token_end}), got {start}..{end}"
        );
    }

    // 2) A compile-time lowering error inside a top-level function body also
    //    points at the offending span inside the function body.
    let src_top_err = r#"
fn bad_top(x: Int) -> Int => {
    return
    x
}

View Main() {
    Column {
        Text("{bad_top(1)}")
        Text("{bad_top(2)}")
    }
}
"#;
    let parsed = parse(src_top_err);
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    let mut interp = Interpreter::new();
    interp.load_views(&parsed.views);
    let known: Vec<&str> = parsed.views.iter().map(|v| v.name.as_str()).collect();
    let _ = interp.lower_view(&parsed.views[0], &known);
    let ret_pos = src_top_err.find("return").unwrap();
    let ret_end = ret_pos + "return".len();
    let ret_spans: Vec<(usize, usize)> = interp
        .errors()
        .iter()
        .filter_map(|e| match e {
            CompileError::EffectInPureContext { span, .. } => {
                Some((span.start as usize, span.end as usize))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        ret_spans.len(),
        2,
        "both calls report: {:?}",
        interp.errors()
    );
    for (start, end) in ret_spans {
        assert_eq!(
            (start, end),
            (ret_pos, ret_end),
            "expected span at `return` inside `bad_top`"
        );
    }
}

#[test]
fn a_runtime_fault_inside_a_function_body_reports_at_the_body_span() {
    // A runtime fault inside a function body points at the body span, while
    // a call guarded by `??` keeps probing so it does not fault.
    //    a call guarded by `??` keeps probing so it does not fault.
    let src_fault = r#"
fn first_or_boom(xs: List<Str>) -> Str => xs[0]

View Main() {
    let empty: List<Str> = []
    Column {
        Text(first_or_boom(empty) ?? "safe")
        Text(first_or_boom(empty))
    }
}
"#;
    let parsed = parse(src_fault);
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    let mut interp = Interpreter::new();
    interp.load_views(&parsed.views);
    let known: Vec<&str> = parsed.views.iter().map(|v| v.name.as_str()).collect();
    let tree = interp.lower_view(&parsed.views[0], &known);
    interp.tick();
    let mut frame = RenderFrame::new();
    interp.render(&tree, &mut frame, 400.0, 400.0);
    let texts: Vec<String> = frame.texts().iter().map(|t| t.text.clone()).collect();
    assert_eq!(texts, ["safe", ""]);
    let faults = interp.take_faults();
    let idx_pos = src_fault.find("xs[0]").unwrap();
    let idx_end = idx_pos + "xs[0]".len();
    assert_eq!(faults.len(), 1, "only the unprobed call faults: {faults:?}");
    let span = faults[0].span();
    assert_eq!(
        (span.start as usize, span.end as usize),
        (idx_pos, idx_end),
        "fault span must point at `xs[0]` inside the function body"
    );
}

#[test]
fn shadowing_a_free_variable_at_one_call_site_does_not_leak_to_another() {
    let src = r#"
View Main() {
    var x = 10
    var out = 0
    fn add_x(y: Int) -> Int => x + y
    Column {
        Text("base={add_x(1)}")
        for x in [100] {
            Text("loop={add_x(1)}")
        }
        Text("after={add_x(2)}")
        Button("act") #[width: 100, height: 30] => {
            let x = 500
            out = add_x(3)
        }
        Text("out={out}")
    }
}
"#;
    let mut app = App::start(src);
    assert_eq!(
        app.texts(),
        ["base=11", "loop=101", "after=12", "act", "out=0"]
    );
    app.tap("act");
    assert_eq!(
        app.texts(),
        ["base=11", "loop=101", "after=12", "act", "out=503"]
    );
}

struct Echo(Arc<AtomicUsize>);

impl Controller for Echo {
    fn type_name(&self) -> &'static str {
        "Echo"
    }

    fn invoke(
        &self,
        _method: &str,
        args: Vec<HostValue>,
    ) -> BoxFuture<'static, Result<HostValue, HostValue>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        let out = Ok(HostValue::Record(vec![(
            "text".to_string(),
            args.into_iter().next().unwrap_or(HostValue::Unit),
        )]));
        Box::pin(async move { out })
    }
}

#[test]
fn a_controller_calling_action_keeps_inlining_and_captures_its_argument() {
    let relay = Relay::new().expect("relay");
    let calls = Arc::new(AtomicUsize::new(0));
    let mut registry = ControllerRegistry::new();
    registry.insert(Arc::new(Echo(Arc::clone(&calls))));
    let dispatcher = Dispatcher::new(registry, relay.io_handle(), relay.io_result_sender());

    let src = r#"
fn decorate(s: Str) -> Str => "[{s}]"

View Main() {
    inject Echo as echo
    var word = "first"
    var heard = "none"
    let ask = (w: Str) => {
        echo.say(decorate(w)) ok r => { heard = "{w} -> {r.text}" }
    }
    Column {
        Text(heard)
        Button("go") #[width: 100, height: 40] => {
            ask(word)
            word = "second"
        }
    }
}
"#;
    let parsed = parse(src);
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    let mut interp = Interpreter::new();
    interp.set_dispatcher(dispatcher);
    interp.load_views(&parsed.views);
    let known: Vec<&str> = parsed.views.iter().map(|v| v.name.as_str()).collect();
    let tree = interp.lower_view(&parsed.views[0], &known);
    interp.tick();
    let mut frame = RenderFrame::new();
    interp.render(&tree, &mut frame, 400.0, 400.0);

    for (kind, time_ms) in [(EventKind::PointerDown, 0), (EventKind::PointerUp, 10)] {
        interp.dispatch_events(&[InputEvent {
            surface: byard_core::SurfaceId::MAIN,
            kind,
            pos: (50.0, 30.0),
            time_ms,
            ..InputEvent::default()
        }]);
        interp.tick();
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    let mut results = Vec::new();
    while results.is_empty() && std::time::Instant::now() < deadline {
        while let Some(r) = relay.try_recv_io_result() {
            results.push(r);
        }
        std::thread::yield_now();
    }
    assert!(interp.apply_io_results(results));
    interp.tick();
    frame.clear();
    interp.render(&tree, &mut frame, 400.0, 400.0);
    assert_eq!(frame.texts()[0].text, "first -> [first]");
}

#[test]
fn apply_lambda_sample_called_from_many_sites_with_different_k() {
    let mut calls = String::new();
    for k in 0..30 {
        let v = k + 1;
        let _ = writeln!(calls, "        Text(\"s{k}={{apply(x => x + {k}, {v})}}\")");
    }
    let src = format!(
        r#"
fn apply(f: Fn(Int) -> Int, k: Int) -> Int => f(k)

View Main() {{
    var base = 10
    var act_out = 0
    fn add_base(x: Int) -> Int => x + base
    let run = (k: Int) => {{ act_out = apply(x => x + k, 2) }}
    Column {{
{calls}        Text("named={{apply(add_base, 7)}}")
        Text("act={{act_out}}")
        Button("go") #[width: 100, height: 30] => {{
            base = 25
            run(40)
        }}
    }}
}}
"#
    );
    let mut app = App::start(&src);
    let texts = app.texts();
    assert_eq!(texts.len(), 33);
    for (k, text) in texts.iter().enumerate().take(30) {
        assert_eq!(text, &format!("s{k}={}", k + (k + 1)));
    }
    assert_eq!(texts[30], "named=17");
    assert_eq!(texts[31], "act=0");
    assert_eq!(texts[32], "go");

    app.tap("go");
    let texts = app.texts();
    assert_eq!(texts[30], "named=32");
    assert_eq!(texts[31], "act=42");
}

#[test]
fn a_shared_function_that_calls_a_function_taking_a_lambda() {
    let mut calls = String::new();
    for i in 1..=25 {
        let k = i * 100;
        let v = i;
        let _ = writeln!(calls, "        Text(\"c{i}={{plus({k}, {v})}}\")");
    }
    let src = format!(
        r"
fn apply(f: Fn(Int) -> Int, k: Int) -> Int => f(k)
fn plus(k: Int, v: Int) -> Int => apply(x => x + k, v)

View Main() {{
    Column {{
{calls}    }}
}}
"
    );
    let app = App::start(&src);
    let texts = app.texts();
    assert_eq!(texts.len(), 25);
    for i in 1..=25 {
        assert_eq!(texts[i - 1], format!("c{i}={}", i * 100 + i));
    }
    // `plus` is shared and lowered once across all 25 call sites (alongside
    // the one inlined lowering of `apply` and its lambda body inside `plus`).
    assert_eq!(app.interp.functions_lowered(), 3);
}

#[test]
fn a_lambda_argument_read_inside_a_keyed_for() {
    let src = r#"
type Row = { id: Int, k: Int }

fn apply(f: Fn(Int) -> Int, k: Int) -> Int => f(k)
fn plus(k: Int, v: Int) -> Int => apply(x => x + k, v)

View Main() {
    var rows: List<Row> = [
        { id: 1, k: 10 },
        { id: 2, k: 20 },
    ]
    let bump = (id: Int) => {
        rows = rows.map(r => r.id == id ? { ..r, k: r.k + 5 } : r)
    }
    Column {
        for row in rows key row.id {
            Box #[height: 30, width: 250, tap => bump(row.id)] {
                Text("direct={apply(x => x + row.k, 2)} shared={plus(row.k, 3)}")
            }
        }
    }
}
"#;
    let mut app = App::start(src);
    assert_eq!(app.texts(), ["direct=12 shared=13", "direct=22 shared=23"]);
    app.tap("direct=12 shared=13");
    assert_eq!(app.texts(), ["direct=17 shared=18", "direct=22 shared=23"]);
}
