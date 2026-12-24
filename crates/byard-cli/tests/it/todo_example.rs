//! Guards the committed RFC-0027 todo example: the whole app is pure `byld`
//! (no `.rs`), so it must (1) `byard check` clean and (2) actually run, add 3
//! tasks, toggle 1, remove 1, driven headlessly through the real interpreter,
//! proving `push`/`filter`/`map` + records reach the reactive tree end to end.

use std::path::PathBuf;
use std::process::Command;

use byard_compiler::interp::env::Value;
use byard_compiler::interp::eval::{Interpreter, RenderNode};
use byard_compiler::interp::events::EventKind as CompKind;
use byard_compiler::symbol::Symbol;
use byard_core::frame::RenderFrame;
use byard_core::{EventKind, InputEvent};

const W: f32 = 800.0;
const H: f32 = 900.0;

fn example_dir() -> PathBuf {
    crate::example::dir("todo")
}

#[test]
fn todo_example_checks_clean() {
    let out = Command::new(env!("CARGO_BIN_EXE_byard-cli"))
        .arg("check")
        .arg(example_dir())
        .output()
        .expect("run `byard check`");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "check failed:\n{stdout}\n{stderr}");
    assert!(
        stdout.contains("0 errors"),
        "expected a clean check, got:\n{stdout}"
    );
}

fn pointer(kind: EventKind, pos: (f32, f32), t: u64) -> InputEvent {
    InputEvent {
        surface: byard_core::SurfaceId::MAIN,
        kind,
        pos,
        delta: (0.0, 0.0),
        payload: None,
        time_ms: t,
        mods: byard_core::KeyModifiers::default(),
        ..byard_core::InputEvent::default()
    }
}

/// One runner frame: dispatch inputs, tick, render (re-registering hit rects).
fn frame(interp: &mut Interpreter, tree: &[RenderNode], inputs: &[InputEvent]) {
    interp.dispatch_events(inputs);
    interp.tick();
    let mut f = RenderFrame::new();
    interp.render(tree, &mut f, W, H);
}

/// A tap = down on one frame, up on the next (as in the real app).
fn tap(interp: &mut Interpreter, tree: &[RenderNode], center: (f32, f32), t: u64) {
    frame(interp, tree, &[pointer(EventKind::PointerDown, center, t)]);
    frame(
        interp,
        tree,
        &[pointer(EventKind::PointerUp, center, t + 30)],
    );
}

/// All live `Tap` handler rects (center points), in registration = document
/// order.
fn tap_centers(interp: &Interpreter) -> Vec<(f32, f32)> {
    interp
        .router
        .handler_rects()
        .into_iter()
        .filter(|(_, k, _)| matches!(k, CompKind::Tap))
        .map(|(_, _, r)| (r.x + r.w / 2.0, r.y + r.h / 2.0))
        .collect()
}

/// The tasks as `(text, done)`, in the order of the list.
fn tasks(interp: &Interpreter) -> Vec<(String, bool)> {
    let sig = interp.var_signal(&Symbol::intern("todos")).unwrap();
    let Value::List(xs) = interp.peek(sig) else {
        panic!("todos should be a List");
    };
    let read = |task: &Value, name: &str| {
        let Value::Record(fields) = task else {
            panic!("a task should be a Record, got {task:?}");
        };
        let name = Symbol::intern(name);
        let found = fields.iter().find(|(key, _)| *key == name);
        found.map_or_else(|| panic!("no `{name:?}`"), |(_, value)| value.shown())
    };
    xs.iter()
        .map(|task| (read(task, "text"), read(task, "done") == "true"))
        .collect()
}

/// Whether `words` are on the screen.
fn shows(interp: &mut Interpreter, tree: &[RenderNode], words: &str) -> bool {
    let mut f = RenderFrame::new();
    interp.render(tree, &mut f, W, H);
    f.texts().iter().any(|t| t.text == words)
}

#[test]
fn todo_add_toggle_remove_drives_the_reactive_list() {
    let (mut interp, tree) = crate::example::start("todo");
    interp.tick();
    frame(&mut interp, &tree, &[]);
    assert_eq!(tasks(&interp).len(), 3, "it starts with three");

    // The window's button at the top, a row and its cross for each task, and
    // Add at the bottom.
    let mut all = tap_centers(&interp);
    all.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.total_cmp(&b.0)));
    assert_eq!(all.len(), 1 + 3 * 2 + 1, "{all:?}");
    let add = all[all.len() - 1];
    let (flip_second, remove_first) = (all[3], all[2]);

    // `draft` is written as the field would. Taps are more than a double tap's
    // time apart.
    let draft = interp.var_signal(&Symbol::intern("draft")).unwrap();
    interp.write_var(draft, Value::Str("  Call home ".to_string()));
    tap(&mut interp, &tree, add, 100);
    assert_eq!(tasks(&interp)[3], ("Call home".to_string(), false));
    assert!(shows(&mut interp, &tree, "Call home"));

    // The field was emptied, and an empty one adds nothing.
    tap(&mut interp, &tree, add, 1100);
    assert_eq!(tasks(&interp).len(), 4);

    // `map` flips one record and leaves the others.
    tap(&mut interp, &tree, flip_second, 2100);
    let done: Vec<bool> = tasks(&interp).iter().map(|(_, done)| *done).collect();
    assert_eq!(done, [true, true, false, false]);

    // The cross takes the task away and does not flip it as well.
    tap(&mut interp, &tree, remove_first, 3100);
    let left = tasks(&interp);
    assert_eq!(left.len(), 3);
    assert_eq!(left[0], ("Review the pull request".to_string(), true));
    assert!(!shows(&mut interp, &tree, "Buy coffee"));
}
