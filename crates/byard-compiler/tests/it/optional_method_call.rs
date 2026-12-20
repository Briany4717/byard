//! `x?.method(args)` (RFC-0065): nothing when `x` is nothing, `x.method(args)`
//! otherwise, checked as the plain call is.
//!
//! The call used to reach no branch of the interpreter and lower to nothing,
//! so `x?.trim() ?? "nothing"` was always "nothing", and the checker never
//! looked at it, so `x?.nosuch()` checked clean.

use byard_compiler::CompileError;
use byard_compiler::edition::Edition;
use byard_compiler::interp::eval::Interpreter;
use byard_compiler::parser::parse;
use byard_compiler::resolve::{PackageProvider, SourceFile, resolve_program_in};
use byard_core::frame::RenderFrame;

/// The texts of the first frame of `source`, and the faults it reported.
fn run(source: &str) -> (Vec<String>, Vec<CompileError>) {
    let parsed = parse(source);
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    let mut interp = Interpreter::new();
    interp.load_views(&parsed.views);
    let known: Vec<&str> = parsed.views.iter().map(|v| v.name.as_str()).collect();
    let tree = interp.lower_view(&parsed.views[0], &known);
    assert!(interp.errors().is_empty(), "{:?}", interp.errors());
    interp.tick();
    let mut frame = RenderFrame::new();
    interp.render(&tree, &mut frame, 400.0, 400.0);
    interp.tick();
    frame.clear();
    interp.render(&tree, &mut frame, 400.0, 400.0);
    let texts = frame.texts().iter().map(|t| t.text.clone()).collect();
    (texts, interp.take_faults())
}

struct NoPackages;

impl PackageProvider for NoPackages {
    fn package_files(&mut self, _: &str, _: &str) -> Result<Vec<SourceFile>, String> {
        Err("no packages in this test".to_string())
    }
}

/// What `byard check` says of `source`, written in `edition`.
fn check(source: &str, edition: Edition) -> Vec<CompileError> {
    resolve_program_in(
        vec![SourceFile {
            name: "main.byd".to_string(),
            source: source.to_string(),
        }],
        &mut NoPackages,
        edition,
    )
    .errors
}

fn kinds(errors: &[CompileError]) -> Vec<&'static str> {
    errors.iter().map(CompileError::kind).collect()
}

const SCENARIO: &str = r#"
type Item = { name: Str }
View Main() {
    var x: Str? = "  hi  "
    var item: Item? = { name: "  box  " }
    var xs: List<Int>? = [3, 1, 2]
    var out = "unset"
    on mount => { out = x?.trim() ?? "nothing" }
    Column {
        Text("a[{x?.trim() ?? "nothing"}]")
        Text("b[{x?.toUpper() ?? "nothing"}]")
        Text("c[{x?.len ?? 0}]")
        Text("d[{(x ?? "").trim()}]")
        Text("e[{item?.name?.trim() ?? "nothing"}]")
        Text("f[{xs?.first() ?? 0}]")
        Text("g[{xs?.reverse()?.len ?? 0}]")
        Text("out[{out}]")
    }
}
"#;

#[test]
fn a_method_through_optional_chaining_gives_the_value_when_there_is_one() {
    let (texts, faults) = run(SCENARIO);
    assert_eq!(
        texts,
        [
            "a[hi]",
            "b[  HI  ]",
            "c[6]",
            "d[hi]",
            "e[box]",
            "f[3]",
            "g[3]",
            "out[hi]"
        ]
    );
    assert!(faults.is_empty(), "{faults:?}");
}

#[test]
fn the_scenario_checks_clean_in_both_editions() {
    for edition in Edition::ALL {
        let errors = check(SCENARIO, edition);
        assert!(errors.is_empty(), "{edition:?}: {errors:?}");
    }
}

#[test]
fn nothing_runs_the_method_or_its_arguments() {
    // `1 / zero` would fault: it is not evaluated when there is nothing to
    // call the method on, and it is when there is.
    let (texts, faults) = run(r#"
View Main() {
    var n: Str? = none
    var x: Str? = "hi"
    var zero = 0
    Column {
        Text("{n?.trim() ?? "n"}")
        Text("{n?.slice(0, 1 / zero) ?? "safe"}")
        Text("{x?.slice(0, 1 / zero) ?? "safe"}")
    }
}
"#);
    assert_eq!(texts[..2], ["n", "safe"]);
    assert_eq!(
        kinds(&faults),
        ["DivisionByZero"],
        "only the third line ran it"
    );
}

#[test]
fn an_unknown_method_is_the_error_the_plain_call_gives() {
    let through = |edition| {
        check(
            r#"View Main() {
    var x: Str? = "hi"
    Text("{x?.nosuch() ?? "n"}")
}"#,
            edition,
        )
    };
    let plain = check(
        r#"View Main() {
    var x: Str = "hi"
    Text("{x.nosuch()}")
}"#,
        Edition::BASELINE,
    );
    let said = |errors: &[CompileError]| -> Vec<(String, String, Option<String>)> {
        errors
            .iter()
            .filter_map(|e| match e {
                CompileError::UnknownMethod {
                    recv_ty,
                    name,
                    hint,
                    ..
                } => Some((recv_ty.clone(), name.clone(), hint.clone())),
                _ => None,
            })
            .collect()
    };
    assert_eq!(said(&plain).len(), 1, "{plain:?}");
    for edition in Edition::ALL {
        let errors = through(edition);
        assert_eq!(kinds(&errors), ["UnknownMethod"], "{edition:?}: {errors:?}");
        assert_eq!(said(&errors), said(&plain), "{edition:?}");
    }
}

#[test]
fn the_arguments_are_checked_as_the_plain_calls_are() {
    // A `filter` predicate has to be a `Bool`, through `?.` as without it.
    for edition in Edition::ALL {
        let errors = check(
            r#"View Main() {
    var xs: List<Int>? = [1]
    Text("{xs?.filter(n => n + 1)?.len ?? 0}")
}"#,
            edition,
        );
        assert_eq!(
            kinds(&errors),
            ["PredicateNotBool"],
            "{edition:?}: {errors:?}"
        );
    }
}

#[test]
fn what_it_gives_is_optional_and_must_be_answered_from_2027() {
    let bare = r#"View Main() {
    var x: Str? = "hi"
    Text(x?.trim())
}"#;
    let errors = check(bare, Edition::E2027);
    assert_eq!(kinds(&errors), ["NoneNotHandled"], "{errors:?}");
    assert!(
        errors[0].headline().contains("?.trim()"),
        "{}",
        errors[0].headline()
    );
    assert_eq!(check(bare, Edition::E2026), []);
    let answered = r#"View Main() {
    var x: Str? = "hi"
    Text(x?.trim() ?? "")
    when let t = x?.trim() { Text(t) }
}"#;
    for edition in Edition::ALL {
        let errors = check(answered, edition);
        assert!(errors.is_empty(), "{edition:?}: {errors:?}");
    }
}

/// The errors of lowering `source`, with `Http` declared as a controller.
fn lowering_errors(source: &str) -> Vec<CompileError> {
    let parsed = parse(source);
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    let mut interp = Interpreter::new();
    interp.declare_controllers(&["Http"]);
    interp.load_views(&parsed.views);
    let tree = interp.lower_view(&parsed.views[0], &["Main"]);
    interp.tick();
    interp.render(&tree, &mut RenderFrame::new(), 400.0, 400.0);
    interp.errors().to_vec()
}

#[test]
fn a_handle_is_never_nothing_and_the_error_says_to_drop_the_question_mark() {
    for (action, name) in [
        (r#"http?.get("x")"#, "http"),
        (r#"http?.get("x") ok r => { q = "y" }"#, "http"),
        ("field?.focus()", "field"),
    ] {
        let errors = lowering_errors(&format!(
            r#"View Main() {{
    inject Http as http
    var q = ""
    Column {{
        TextField #[bind: q] as field
        Button("go") => {action}
    }}
}}"#
        ));
        assert_eq!(kinds(&errors), ["NeverNone"], "{action}: {errors:?}");
        let said = errors[0].headline();
        assert!(
            said.contains("drop the `?`") && said.contains(&format!("`{name}.")),
            "{said}"
        );
    }
}
