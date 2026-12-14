//! What a running program does that has no right answer is told: once per
//! place, with the span that did it, while the program carries on. And what
//! only asks whether there is something there is not told.

use byard_compiler::diagnostics::CompileError;
use byard_compiler::interp::eval::{Interpreter, RenderNode};
use byard_compiler::parser::parse;
use byard_core::frame::RenderFrame;

struct App {
    interp: Interpreter,
    tree: Vec<RenderNode>,
    texts: Vec<String>,
}

impl App {
    fn new(src: &str) -> Self {
        let parsed = parse(src);
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        let mut interp = Interpreter::new();
        interp.load_views(&parsed.views);
        let root = byard_compiler::parser::ast::root_view(&parsed.views).expect("a view");
        let known: Vec<&str> = parsed.views.iter().map(|v| v.name.as_str()).collect();
        let tree = interp.lower_view(root, &known);
        assert!(interp.errors().is_empty(), "{:?}", interp.errors());
        let mut app = Self {
            interp,
            tree,
            texts: Vec::new(),
        };
        app.frame();
        app
    }

    fn frame(&mut self) {
        let mut frame = RenderFrame::new();
        self.interp.tick();
        self.interp.render(&self.tree, &mut frame, 400.0, 400.0);
        self.texts = frame.texts().iter().map(|t| t.text.clone()).collect();
    }

    fn faults(&mut self) -> Vec<CompileError> {
        self.interp.take_faults()
    }
}

/// The kinds of the faults of `src`'s first two frames, with the text each
/// one's span covers.
fn faults_of(src: &str) -> Vec<(&'static str, String)> {
    let mut app = App::new(src);
    app.frame();
    app.faults()
        .iter()
        .map(|f| {
            let at = f.span();
            (
                f.kind(),
                src[at.start as usize..at.end as usize].to_string(),
            )
        })
        .collect()
}

fn one(kind: &'static str, at: &str) -> Vec<(&'static str, String)> {
    vec![(kind, at.to_string())]
}

#[test]
fn a_division_by_zero_is_told_once_and_the_program_goes_on() {
    let mut app = App::new("View Main() {\n    var n = 0\n    Text(\"got {10 / n}\")\n}");
    app.frame();
    app.frame();
    let faults = app.faults();
    assert_eq!(faults.len(), 1, "{faults:?}");
    assert_eq!(faults[0].kind(), "DivisionByZero");
    assert_eq!(app.texts, ["got 0"]);
    app.frame();
    assert!(app.faults().is_empty(), "a place is told once");
}

#[test]
fn a_remainder_of_a_float_by_zero_is_told() {
    let src = "View Main() {\n    var n = 0.0\n    Text(\"{1.5 % n}\")\n}";
    assert_eq!(faults_of(src), one("DivisionByZero", "1.5 % n"));
}

#[test]
fn an_int_past_its_range_is_told() {
    let src = "View Main() {\n    var big = 9223372036854775807\n    Text(\"{big + 1}\")\n}";
    assert_eq!(faults_of(src), one("IntOverflow", "big + 1"));
}

#[test]
fn an_index_past_the_end_is_told() {
    let src = "View Main() {\n    var i = 3\n    let xs = [1, 2, 3]\n    Text(\"{xs[i]}\")\n}";
    assert_eq!(faults_of(src), one("IndexOutOfRange", "xs[i]"));
}

#[test]
fn a_field_of_what_an_index_did_not_find_is_one_fault() {
    let src = "type Item = { name: Str }\n\
               View Main() {\n    var i = 4\n    let xs = [Item(name: \"a\")]\n    \
               Text(\"{xs[i].name}\")\n}";
    assert_eq!(faults_of(src), one("IndexOutOfRange", "xs[i]"));
}

#[test]
fn asking_whether_something_is_there_is_not_a_fault() {
    let src = "type Item = { name: Str }\n\
               View Main() {\n    var i = 4\n    let xs = [Item(name: \"a\")]\n    \
               Text(\"{xs[i]?.name ?? \"nobody\"}\")\n    \
               when xs[i] == none { Text(\"none\") }\n}";
    assert_eq!(faults_of(src), Vec::new());
}

#[test]
fn a_branch_that_is_not_taken_does_not_fault() {
    let src = "View Main() {\n    var n = 0\n    Text(\"{n != 0 ? 10 / n : 0}\")\n    \
               when n != 0 { Text(\"{10 / n}\") }\n}";
    assert_eq!(faults_of(src), Vec::new());
}

#[test]
fn a_branch_that_closes_does_not_fault_on_its_way_out() {
    // The row's text reads `xs[i]` and its branch is what keeps `i` inside
    // the list: shrinking the list closes the branch before it is read again.
    let src = "View Main() {\n    var xs = [1, 2]\n    let i = 1\n    \
               Column #[width: 200, height: 200] {\n        \
               Button(\"drop\") #[width: 100, height: 40, tap => xs = [1]]\n        \
               when xs.len > i { Text(\"{xs[i]}\") }\n    }\n}";
    let mut app = App::new(src);
    let tap = |kind| byard_core::InputEvent {
        surface: byard_core::SurfaceId::MAIN,
        kind,
        pos: (20.0, 20.0),
        delta: (0.0, 0.0),
        payload: None,
        time_ms: 1,
        mods: byard_core::KeyModifiers::default(),
        ..byard_core::InputEvent::default()
    };
    app.interp.dispatch_events(&[
        tap(byard_core::EventKind::PointerDown),
        tap(byard_core::EventKind::PointerUp),
    ]);
    app.frame();
    app.frame();
    assert_eq!(app.texts, ["drop"]);
    assert_eq!(app.faults(), Vec::new());
}

#[test]
fn rows_of_a_list_that_shrank_do_not_fault() {
    let src = "View Main() {\n    var xs = [1, 2, 3]\n    \
               Column #[width: 200, height: 200] {\n        \
               Button(\"drop\") #[width: 100, height: 40, tap => xs = [9]]\n        \
               for i, x in xs { Text(\"{x} {xs[i]}\") }\n    }\n}";
    let mut app = App::new(src);
    let tap = |kind| byard_core::InputEvent {
        surface: byard_core::SurfaceId::MAIN,
        kind,
        pos: (20.0, 20.0),
        delta: (0.0, 0.0),
        payload: None,
        time_ms: 1,
        mods: byard_core::KeyModifiers::default(),
        ..byard_core::InputEvent::default()
    };
    app.interp.dispatch_events(&[
        tap(byard_core::EventKind::PointerDown),
        tap(byard_core::EventKind::PointerUp),
    ]);
    app.frame();
    app.frame();
    assert_eq!(app.faults(), Vec::new(), "{:?}", app.texts);
}

#[test]
fn a_row_on_its_way_out_does_not_fault() {
    let src = "View Main() {\n    var xs = [1, 2, 3]\n    \
               Column #[width: 200, height: 200] {\n        \
               Button(\"drop\") #[width: 100, height: 40, tap => xs = [9]]\n        \
               for i, x in xs {\n            \
               Box #[width: 100, height: 20, opacity: 1.0 with anim.linear(200ms)] {\n                \
               on leave { opacity: 0.0 }\n                Text(\"{xs[i]}\")\n            }\n        \
               }\n    }\n}";
    let mut app = App::new(src);
    let tap = |kind| byard_core::InputEvent {
        surface: byard_core::SurfaceId::MAIN,
        kind,
        pos: (20.0, 20.0),
        delta: (0.0, 0.0),
        payload: None,
        time_ms: 1,
        mods: byard_core::KeyModifiers::default(),
        ..byard_core::InputEvent::default()
    };
    app.interp.dispatch_events(&[
        tap(byard_core::EventKind::PointerDown),
        tap(byard_core::EventKind::PointerUp),
    ]);
    app.frame();
    app.frame();
    assert_eq!(app.faults(), Vec::new(), "{:?}", app.texts);
}

#[test]
fn the_side_a_condition_does_not_reach_does_not_fault() {
    let src = "View Main() {\n    var n = 0\n    var xs = [1]\n    var i = 3\n    \
               Text(\"{n != 0 && 10 / n > 1}\")\n    \
               Text(\"{n == 0 || 10 / n > 1}\")\n    \
               Text(\"{i < xs.len && xs[i] > 0}\")\n    \
               Text(match n { 0 => \"none\", else => \"{10 / n}\" })\n}";
    assert_eq!(faults_of(src), Vec::new());
}

#[test]
fn a_fault_in_an_action_is_told_when_it_runs() {
    let src = "View Main() {\n    var n = 0\n    \
               Column #[width: 200, height: 200] {\n        \
               Button(\"go\") #[width: 100, height: 40, tap => n = 10 / n]\n    }\n}";
    let mut app = App::new(src);
    assert_eq!(app.faults(), Vec::new());
    let tap = |kind| byard_core::InputEvent {
        surface: byard_core::SurfaceId::MAIN,
        kind,
        pos: (20.0, 20.0),
        delta: (0.0, 0.0),
        payload: None,
        time_ms: 1,
        mods: byard_core::KeyModifiers::default(),
        ..byard_core::InputEvent::default()
    };
    app.interp.dispatch_events(&[
        tap(byard_core::EventKind::PointerDown),
        tap(byard_core::EventKind::PointerUp),
    ]);
    app.frame();
    let faults = app.faults();
    assert_eq!(faults.len(), 1, "{faults:?}");
    assert_eq!(faults[0].kind(), "DivisionByZero");
}

#[test]
fn what_on_mount_fills_in_the_same_frame_does_not_fault() {
    let src = "View Main() {\n    var xs: List<Int> = []\n    let first = xs[0]\n    \
               on mount => { xs = [7] }\n    Text(\"{xs[0]} {first}\")\n}";
    let mut app = App::new(src);
    app.frame();
    assert_eq!(app.faults(), Vec::new(), "{:?}", app.texts);
    assert_eq!(app.texts, ["7 7"]);
}

#[test]
fn what_is_still_wrong_after_on_mount_is_told() {
    let src = "View Main() {\n    var xs: List<Int> = []\n    \
               on mount => { xs = [7] }\n    Text(\"{xs[1]}\")\n}";
    assert_eq!(faults_of(src), one("IndexOutOfRange", "xs[1]"));
}

#[test]
fn a_field_read_from_nothing_is_told() {
    // `byard check` holds an optional to a default; what it cannot see, a
    // reply of no declared shape among it, reaches the program as this.
    let src = "View Main() {\n    var user = none\n    Text(\"{user.name}\")\n}";
    assert_eq!(faults_of(src), one("ReadOfNothing", "user.name"));
}
