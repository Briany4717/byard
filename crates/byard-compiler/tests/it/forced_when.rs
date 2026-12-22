//! A `when` drawn with a branch a tool forces (RFC-0078 §3, Q7): the other
//! branch is lowered and drawn whatever the condition reads, and giving it
//! back draws what the condition says again.

use byard_compiler::diagnostics::Span;
use byard_compiler::interp::eval::{Interpreter, RenderNode};
use byard_compiler::parser::parse;
use byard_core::frame::RenderFrame;

fn shown(interp: &mut Interpreter, tree: &[RenderNode]) -> Vec<String> {
    interp.tick();
    let mut frame = RenderFrame::new();
    interp.render(tree, &mut frame, 400.0, 200.0);
    frame.texts().iter().map(|t| t.text.clone()).collect()
}

const SOURCE: &str = "\
View Main() {
    var low = false
    when low {
        Text(\"low\")
    } else {
        Text(\"fine\")
    }
    when !low {
        Text(\"second\")
    }
}";

/// The span of the `n`th `when` of `source`, as the parser gives it.
fn when_at(source: &str, n: usize) -> Span {
    let start = source.match_indices("when ").nth(n).unwrap().0;
    Span::new(
        u32::try_from(start).unwrap(),
        u32::try_from(start + 4).unwrap(),
    )
}

#[test]
fn a_forced_branch_is_drawn_and_giving_it_back_reads_the_condition() {
    let program = parse(SOURCE);
    let mut interp = Interpreter::new();
    interp.load_views(&program.views);
    let tree = interp.lower_view(&program.views[0], &["Main"]);
    assert_eq!(shown(&mut interp, &tree), ["fine", "second"]);

    // The first `when`'s other branch, never taken until now: lowered and
    // drawn. The second `when` still reads its condition.
    let first = when_at(SOURCE, 0);
    interp.force_when(first, Some(true));
    assert_eq!(interp.forced_when(first), Some(true));
    assert_eq!(shown(&mut interp, &tree), ["low", "second"]);

    // A `when` with no `else`, forced off, draws nothing.
    interp.force_when(when_at(SOURCE, 1), Some(false));
    assert_eq!(shown(&mut interp, &tree), ["low"]);

    interp.force_when(first, None);
    interp.force_when(when_at(SOURCE, 1), None);
    assert_eq!(interp.forced_when(first), None);
    assert_eq!(shown(&mut interp, &tree), ["fine", "second"]);
}

#[test]
fn a_span_that_names_no_when_forces_nothing() {
    let program = parse(SOURCE);
    let mut interp = Interpreter::new();
    interp.load_views(&program.views);
    let tree = interp.lower_view(&program.views[0], &["Main"]);
    interp.force_when(Span::new(0, 4), Some(true));
    assert_eq!(shown(&mut interp, &tree), ["fine", "second"]);
}

/// The forced branch keeps up with the state it reads, though the condition
/// would hide it.
#[test]
fn a_forced_branch_keeps_reading_its_state() {
    let source = "\
View Main() {
    var low = true
    var n = 1
    when low {
        Text(\"low {n}\")
    } else {
        Text(\"fine {n}\")
    }
}";
    let program = parse(source);
    let mut interp = Interpreter::new();
    interp.load_views(&program.views);
    let tree = interp.lower_view(&program.views[0], &["Main"]);
    assert_eq!(shown(&mut interp, &tree), ["low 1"]);
    interp.force_when(when_at(source, 0), Some(false));
    assert_eq!(shown(&mut interp, &tree), ["fine 1"]);
    let n = interp
        .var_signal(&byard_compiler::Symbol::intern("n"))
        .unwrap();
    interp.write_var(n, byard_compiler::interp::env::Value::Int(2));
    assert_eq!(shown(&mut interp, &tree), ["fine 2"]);
    interp.force_when(when_at(source, 0), None);
    assert_eq!(shown(&mut interp, &tree), ["low 2"]);
}
