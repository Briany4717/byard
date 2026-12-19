//! Previews (RFC-0077 §7): parsed, and checked as a view call is.

use byard_compiler::CompileError;
use byard_compiler::interp::eval::Interpreter;
use byard_compiler::preview::{self, Scheme};
use byard_compiler::resolve::{PackageProvider, ResolvedProgram, SourceFile, resolve_program};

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
