//! A drawn line measured as layout measured it: a line that fits its box
//! is as wide as layout made it, and a long one wraps within a width.

use byard_compiler::interp::eval::Interpreter;
use byard_compiler::parser::parse;
use byard_core::frame::RenderFrame;

#[test]
fn a_drawn_line_measures_as_layout_measured_it() {
    let program = parse(
        "View Main() {\n    Column {\n        Text(\"short\")\n        \
         Text(\"a much longer line of text than the other\")\n    }\n}",
    );
    let mut interp = Interpreter::new();
    interp.load_views(&program.views);
    let tree = interp.lower_view(&program.views[0], &["Main"]);
    interp.tick();
    let mut frame = RenderFrame::new();
    interp.render(&tree, &mut frame, 400.0, 200.0);
    let lines = frame.texts();
    let (short, long) = (&lines[0], &lines[1]);
    let (w_short, h_short) = interp.measure_line(short, None);
    let (w_long, _) = interp.measure_line(long, None);
    assert!(
        w_short > 0.0 && w_long > w_short * 3.0,
        "{w_short} {w_long}"
    );
    // Within less than its width the long line wraps: one more line high.
    let (w, h) = interp.measure_line(long, Some(w_long / 2.0 + 1.0));
    assert!(w <= w_long / 2.0 + 1.0, "{w}");
    assert!(h > h_short * 1.5, "{h} {h_short}");
}
