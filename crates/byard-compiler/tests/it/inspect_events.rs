//! RFC-0077 §6 on the interpreter: a tool that watches telemetry is told each
//! place the program faulted at and each reload, and nothing is built for it
//! while no tool watches.

use std::sync::Arc;
use std::time::Instant;

use byard_compiler::interp::eval::{AppliedReload, Interpreter};
use byard_compiler::parser::parse;
use byard_core::frame::RenderFrame;
use byard_core::inspect::{Answer, InspectChannel, NO_FILE};

const FAULTS: &str = r#"
View Main() {
    var zero = 0
    Text("{10 / zero}")
}
"#;

fn running(src: &str) -> (Interpreter, Arc<InspectChannel>) {
    let parsed = parse(src);
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    let channel = Arc::new(InspectChannel::detached());
    let mut interp = Interpreter::new();
    interp.enable_inspect(Arc::clone(&channel));
    interp.load_views(&parsed.views);
    let tree = interp.lower_view(&parsed.views[0], &["Main"]);
    interp.tick();
    interp.render(&tree, &mut RenderFrame::new(), 400.0, 300.0);
    (interp, channel)
}

fn drained(channel: &InspectChannel) -> Vec<Answer> {
    std::iter::from_fn(|| channel.take_answer()).collect()
}

#[test]
fn a_fault_is_told_to_a_tool_that_watches_telemetry() {
    let (mut interp, channel) = running(FAULTS);
    channel.telemetry().set_watched(true);
    let faults = interp.take_faults();
    assert_eq!(faults.len(), 1, "{faults:?}");
    let answers = drained(&channel);
    let [Answer::Fault(fault)] = answers.as_slice() else {
        panic!("one fault: {answers:?}");
    };
    assert_eq!(fault.message, faults[0].headline());
    assert_eq!(fault.kind, "DivisionByZero");
    let span = fault.span.expect("a span");
    assert_eq!(span.file, NO_FILE, "a program parsed from one string");
    assert_eq!(&FAULTS[span.start as usize..span.end as usize], "10 / zero");
}

#[test]
fn a_fault_is_not_sent_while_no_tool_watches() {
    let (mut interp, channel) = running(FAULTS);
    assert_eq!(interp.take_faults().len(), 1, "the host is told as before");
    assert_eq!(drained(&channel), []);
}

#[test]
fn a_tool_that_starts_watching_is_told_the_faults_before_it() {
    let (mut interp, channel) = running(FAULTS);
    assert_eq!(interp.take_faults().len(), 1, "told to the host first");
    assert_eq!(drained(&channel), []);
    channel.telemetry().set_watched(true);
    // Nothing new faulted, and the tool is still told the place.
    assert_eq!(interp.take_faults(), []);
    let answers = drained(&channel);
    assert!(
        matches!(answers.as_slice(), [Answer::Fault(f)] if f.kind == "DivisionByZero"),
        "{answers:?}"
    );
    // Once, not every frame.
    assert_eq!(interp.take_faults(), []);
    assert_eq!(drained(&channel), []);
}

#[test]
fn a_reload_says_which_views_changed_and_whether_state_was_kept() {
    // A view is compared as it is written, where it is written included,
    // as the reload itself compares it: `Item` comes first so that an edit
    // to `Main` does not move it.
    let old = parse(
        "View Item() { Text(\"a\") }\nView Main() { var n = 0\n Item() }\nView Gone() { Text(\"x\") }",
    );
    let text = parse(
        "View Item() { Text(\"b\") }\nView Main() { var n = 0\n Item() }\nView Gone() { Text(\"x\") }",
    );
    let shape =
        parse("View Item() { Text(\"b\") }\nView Main() { var n = 0\n var m = 1\n Item() }");
    let (interp, channel) = running("View Main() { Text(\"x\") }");
    let applied = AppliedReload {
        started: Instant::now(),
        deferred: false,
    };

    interp.inspect_note_reload(&old.views, &text.views, applied);
    assert!(
        drained(&channel).is_empty(),
        "nothing while no tool watches"
    );

    channel.telemetry().set_watched(true);
    interp.inspect_note_reload(&old.views, &text.views, applied);
    let answers = drained(&channel);
    let [Answer::Reload(reload)] = answers.as_slice() else {
        panic!("one reload: {answers:?}");
    };
    assert_eq!(reload.views, ["Item"], "only what changed");
    assert!(!reload.remount, "a text change keeps state");
    assert!(!reload.deferred);

    interp.inspect_note_reload(
        &text.views,
        &shape.views,
        AppliedReload {
            deferred: true,
            ..applied
        },
    );
    let answers = drained(&channel);
    let [Answer::Reload(reload)] = answers.as_slice() else {
        panic!("one reload: {answers:?}");
    };
    assert_eq!(reload.views, ["Main", "Gone"]);
    assert!(reload.remount, "a new var and a removed view remount");
    assert!(reload.deferred);
}
