//! Previews (RFC-0077 §7): parsed, checked as a view call is, and run with
//! their `answer` clauses standing in for the controllers.

use byard_compiler::CompileError;
use byard_compiler::interp::eval::{Interpreter, RenderNode};
use byard_compiler::interp::reload::ReloadKind;
use byard_compiler::preview::{self, Preview, Scheme};
use byard_compiler::resolve::{PackageProvider, ResolvedProgram, SourceFile, resolve_program};
use byard_core::frame::RenderFrame;

struct NoPackages;

impl PackageProvider for NoPackages {
    fn package_files(&mut self, _: &str, _: &str) -> Result<Vec<SourceFile>, String> {
        Err("no packages".to_string())
    }
}

fn resolve(source: &str) -> ResolvedProgram {
    resolve_program(
        vec![SourceFile {
            name: "main.byd".to_string(),
            source: source.to_string(),
        }],
        &mut NoPackages,
    )
}

fn kinds(program: &ResolvedProgram) -> Vec<&'static str> {
    program.errors.iter().map(CompileError::kind).collect()
}

/// A preview of a program that checks, running on the app clock.
struct Run {
    interp: Interpreter,
    tree: Vec<RenderNode>,
    frame: RenderFrame,
    now: u32,
}

impl Run {
    fn new(program: &ResolvedProgram, address: &str) -> Self {
        assert!(program.errors.is_empty(), "{:?}", program.errors);
        let picked: &Preview = preview::find(&program.previews, address).expect("the preview");
        let mut interp = Interpreter::new();
        interp.load_views(&program.views);
        interp.use_preview(picked);
        let known: Vec<&str> = program.views.iter().map(|v| v.name.as_str()).collect();
        let tree = interp.lower_view(&picked.root, &known);
        let mut run = Self {
            interp,
            tree,
            frame: RenderFrame::new(),
            now: 0,
        };
        run.frame();
        run
    }

    /// One 16 ms frame.
    fn frame(&mut self) {
        self.interp.set_now_ms(self.now);
        self.interp.tick();
        self.frame.clear();
        self.interp
            .render(&self.tree, &mut self.frame, 400.0, 400.0);
        self.now += 16;
    }

    fn run_to(&mut self, ms: u32) {
        while self.now <= ms {
            self.frame();
        }
    }

    fn texts(&self) -> Vec<String> {
        self.frame.texts().iter().map(|t| t.text.clone()).collect()
    }
}

#[test]
fn a_preview_is_checked_and_listed_with_its_address_and_options() {
    let program = resolve(
        r#"
View Main() { Badge(label: "x") }
View Badge(label: Str, count: Int = 0) { Text("{label} {count}") }
preview "sale" #[size: (200, 120), scheme: dark] { Badge(label: "Sale", count: 3) }
preview "plain" { Badge(label: "New") }
"#,
    );
    assert!(program.errors.is_empty(), "{:?}", program.errors);
    let addresses: Vec<&str> = program
        .previews
        .iter()
        .map(|p| p.address.as_str())
        .collect();
    assert_eq!(addresses, ["Badge/sale", "Badge/plain"]);
    let sale = &program.previews[0];
    assert_eq!(sale.size, (200, 120));
    assert_eq!(sale.scheme, Some(Scheme::Dark));
    assert_eq!(sale.view.as_str(), "Badge");
    let plain = &program.previews[1];
    assert_eq!(plain.size, preview::DEFAULT_SIZE);
    assert_eq!(plain.scheme, None);
    // The previews are no views of the program: an app runs what it ran
    // before it had any.
    let views: Vec<&str> = program.views.iter().map(|v| v.name.as_str()).collect();
    assert_eq!(views, ["Main", "Badge"]);
}

#[test]
fn a_preview_with_a_wrong_argument_is_the_error_a_call_would_be() {
    let program = resolve(
        r#"
View Main() { Badge(label: "x") }
View Badge(label: Str) { Text(label) }
preview "wrong" { Badge(label: 3) }
"#,
    );
    assert_eq!(kinds(&program), ["ArgumentTypeMismatch"]);
    let span = program.errors[0].span();
    let preview = &program.previews[0];
    assert!(preview.span.start <= span.start && span.end <= preview.span.end);
}

#[test]
fn a_preview_of_a_view_that_is_not_there_is_an_unknown_view() {
    let program = resolve(
        r#"
View Main() { Text("hi") }
preview "gone" { Bagde(label: "x") }
"#,
    );
    // As for any call: the resolver knows only the program's own views, and
    // lowering, which knows the built-in ones too, tells it.
    assert!(program.errors.is_empty(), "{:?}", program.errors);
    let mut interp = Interpreter::new();
    interp.load_views(&program.views);
    let known: Vec<&str> = program.views.iter().map(|v| v.name.as_str()).collect();
    let _ = interp.lower_view(&program.previews[0].root, &known);
    let found: Vec<&str> = interp.errors().iter().map(CompileError::kind).collect();
    assert_eq!(found, ["UnknownView"]);
}

#[test]
fn what_a_preview_writes_wrong_is_told_at_it() {
    let cases = [
        (r#"preview "" { Main() }"#, "InvalidPreviewName"),
        (r#"preview "two" { Main() Main() }"#, "PreviewCallCount"),
        (r#"preview "none" { }"#, "PreviewCallCount"),
        (
            r#"preview "dark" #[theme: dark] { Main() }"#,
            "UnknownPreviewAttribute",
        ),
        (
            r#"preview "flat" #[size: (0, 10)] { Main() }"#,
            "InvalidPreviewAttribute",
        ),
        (
            r#"preview "blue" #[scheme: blue] { Main() }"#,
            "InvalidPreviewAttribute",
        ),
        (
            r#"preview "size" #[size: (10, 10), size: (20, 20)] { Main() }"#,
            "DuplicateAttribute",
        ),
        (
            "preview \"p\" {\n answer Http.get(url) => ok(\"\")\n Main()\n}",
            "InvalidAnswerPattern",
        ),
        (
            "preview \"p\" {\n answer Weather.today() => ok(1)\n Main()\n}",
            "UnknownAnswerController",
        ),
        (
            "preview \"p\" {\n answer Http.fetch(_) => ok(\"\")\n Main()\n}",
            "UnknownAnswerMethod",
        ),
        (
            "preview \"a\" { Main() }\npreview \"a\" { Main() }",
            "DuplicatePreview",
        ),
    ];
    for (preview, kind) in cases {
        let program = resolve(&format!("View Main() {{ Text(\"hi\") }}\n{preview}\n"));
        assert_eq!(kinds(&program), [kind], "{preview}");
    }
    // `Theme` is injected, but it is the engine's context: nothing answers.
    let program = resolve(
        "View Main() {\n inject Theme as t\n Text(\"hi\")\n}\n\
         preview \"p\" {\n answer Theme.primary() => ok(1)\n Main()\n}\n",
    );
    assert_eq!(kinds(&program), ["UnknownAnswerController"]);
}

#[test]
fn an_answer_may_name_a_controller_a_view_injects() {
    let program = resolve(
        r#"
View Main() {
    inject Weather as weather
    var temp = 0
    on mount => { weather.today() ok t => { temp = t } }
    Text("{temp}")
}
preview "warm" {
    answer Weather.today() => ok(21)
    Main()
}
"#,
    );
    assert!(program.errors.is_empty(), "{:?}", program.errors);
    assert!(
        program.previews[0]
            .controllers
            .iter()
            .any(|c| c.as_str() == "Weather")
    );
}

#[test]
fn an_answer_arrives_after_its_delay_on_the_app_clock() {
    let program = resolve(
        r#"
View Main() {
    inject Weather as weather
    var temp = "loading"
    on mount => {
        weather.today("Oslo")
            ok t => { temp = "{t}" }
            err e => { temp = e }
    }
    Text(temp)
}
preview "warm" {
    answer Weather.today("Bergen") => ok(9)
    answer Weather.today(_) after 200 => ok(21)
    Main()
}
preview "down" {
    answer Weather.today(_) => err("offline")
    Main()
}
"#,
    );
    let mut warm = Run::new(&program, "Main/warm");
    warm.run_to(150);
    assert_eq!(warm.texts(), ["loading"]);
    assert_eq!(warm.interp.next_virtual_timer_ms(), Some(200));
    warm.run_to(220);
    assert_eq!(
        warm.texts(),
        ["21"],
        "the first clause that matches answers"
    );
    assert_eq!(warm.interp.not_run_in_preview(), []);

    let mut down = Run::new(&program, "Main/down");
    down.run_to(40);
    assert_eq!(down.texts(), ["offline"]);
}

#[test]
fn an_unanswered_call_waits_and_is_listed_as_not_run() {
    let program = resolve(
        r#"
View Main() {
    inject Http as http
    var status = "waiting"
    on mount => { http.get("https://example.com") ok r => { status = "loaded" } }
    Text(status)
}
preview "offline" { Main() }
"#,
    );
    let mut run = Run::new(&program, "Main/offline");
    run.run_to(1000);
    assert_eq!(run.texts(), ["waiting"]);
    let not_run = run.interp.not_run_in_preview();
    assert_eq!(not_run.len(), 1);
    assert_eq!(not_run[0].controller.as_str(), "Http");
    assert_eq!(not_run[0].method, "get");
    assert_eq!(
        run.interp.outstanding_continuations(),
        1,
        "the call still waits"
    );
}

#[test]
fn an_unanswered_store_is_an_empty_one_of_the_previews_own() {
    let program = resolve(
        r#"
View Main() {
    inject Store as store
    var shown = "?"
    on mount => {
        store.set("city", "Oslo")
        store.get("city", "nowhere") ok c => { shown = c }
    }
    Text(shown)
}
preview "kept" { Main() }
"#,
    );
    let mut run = Run::new(&program, "Main/kept");
    run.run_to(40);
    assert_eq!(run.texts(), ["Oslo"]);
    assert_eq!(run.interp.not_run_in_preview(), []);
}

#[test]
fn items_answer_a_stream_one_at_a_time() {
    let program = resolve(
        r#"
View Main() {
    inject Feed as feed
    var seen = ""
    on mount => { feed.ticks() each n => { seen = seen + "{n}" } }
    Text("[{seen}]")
}
preview "ticking" {
    answer Feed.ticks() => items([1, 2, 3]) every 100
    Main()
}
"#,
    );
    let mut run = Run::new(&program, "Main/ticking");
    run.run_to(50);
    assert_eq!(run.texts(), ["[1]"]);
    run.run_to(150);
    assert_eq!(run.texts(), ["[12]"]);
    run.run_to(250);
    assert_eq!(run.texts(), ["[123]"]);
}

/// A preview whose program changed goes on: its controllers are still there,
/// and what it holds is what it held.
#[test]
fn a_reload_keeps_the_controllers_and_the_state() {
    let program = |label: &str| {
        resolve(&format!(
            r#"
View Main() {{
    inject Weather as weather
    var city = "none"
    on mount => {{
        weather.city()
            ok name => {{ city = name }}
            err e => {{}}
    }}
    Text("{label} {{city}}")
}}

preview "it" {{
    answer Weather.city() => ok("Oslo")
    Main()
}}
"#
        ))
    };
    let before = program("in");
    let mut run = Run::new(&before, "Main/it");
    run.run_to(100);
    assert_eq!(run.texts(), ["in Oslo"]);
    let after = program("at");
    let picked = preview::find(&after.previews, "Main/it").unwrap();
    run.interp.keep_instance_state(true);
    run.interp
        .reload(&picked.root, ReloadKind::ReactiveCompatible);
    run.interp.load_views(&after.views);
    run.tree = run.interp.lower_view(&picked.root, &["Main"]);
    assert!(run.interp.errors().is_empty(), "{:?}", run.interp.errors());
    run.run_to(200);
    assert_eq!(run.texts(), ["at Oslo"]);
}

#[test]
fn an_answer_reads_the_programs_constants() {
    let program = resolve(
        r#"
let sample = "from a constant"
View Main() {
    inject Weather as weather
    var said = ""
    on mount => { weather.summary() ok s => { said = s } }
    Text(said)
}
preview "constant" {
    answer Weather.summary() => ok(sample)
    Main()
}
"#,
    );
    let mut run = Run::new(&program, "Main/constant");
    run.run_to(40);
    assert_eq!(run.texts(), ["from a constant"]);
}

#[test]
fn an_answer_calls_the_programs_functions_and_a_pattern_is_a_literal() {
    let program = resolve(
        r#"
fn celsius(n: Int) -> Str => "{n} C"
fn city() -> Str => "Oslo"
View Main() {
    inject Weather as weather
    var here = ""
    var there = ""
    on mount => {
        weather.today("Oslo") ok s => { here = s }
        weather.today("Bergen") ok s => { there = s }
    }
    Text("{here} / {there}")
}
preview "two cities" {
    answer Weather.today(city()) => ok(celsius(21))
    answer Weather.today(_) => ok(celsius(9))
    Main()
}
"#,
    );
    assert_eq!(kinds(&program), ["InvalidAnswerPattern"]);
    let program = resolve(
        r#"
fn celsius(n: Int) -> Str => "{n} C"
View Main() {
    inject Weather as weather
    var here = ""
    var there = ""
    on mount => {
        weather.today("Oslo") ok s => { here = s }
        weather.today("Bergen") ok s => { there = s }
    }
    Text("{here} / {there}")
}
preview "two cities" {
    answer Weather.today("Oslo") => ok(celsius(21))
    answer Weather.today(_) => ok(celsius(9))
    Main()
}
"#,
    );
    let mut run = Run::new(&program, "Main/two cities");
    run.run_to(40);
    assert_eq!(run.texts(), ["21 C / 9 C"]);
}
