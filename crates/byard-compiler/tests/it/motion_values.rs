//! The numbers of a curve worked out as the program runs: a spring a person
//! tunes, or the speed of everything in one place.

use byard_compiler::CompileError;
use byard_compiler::interp::env::Value;
use byard_compiler::interp::eval::{Interpreter, RenderNode};
use byard_compiler::parser::parse;
use byard_compiler::symbol::Symbol;
use byard_core::frame::RenderFrame;

struct App {
    interp: Interpreter,
    tree: Vec<RenderNode>,
    frame: RenderFrame,
}

impl App {
    fn new(src: &str) -> Self {
        let parsed = parse(src);
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        let mut interp = Interpreter::new();
        interp.load_views(&parsed.views);
        let tree = interp.lower_view(&parsed.views[0], &["Main"]);
        assert!(interp.errors().is_empty(), "{:?}", interp.errors());
        let mut app = Self {
            interp,
            tree,
            frame: RenderFrame::new(),
        };
        app.at(0);
        app
    }

    /// Draws the frame of the millisecond `ms`, and says how wide the scale of
    /// each box makes it.
    fn at(&mut self, ms: u32) -> Vec<f32> {
        self.interp.set_now_ms(ms);
        self.interp.tick();
        self.frame.clear();
        self.interp
            .render(&self.tree, &mut self.frame, 400.0, 300.0);
        let scales = self.frame.instances().iter().map(|b| b.transform.scale[0]);
        scales.collect()
    }

    fn set(&mut self, name: &str, value: Value) {
        let sig = self.interp.var_signal(&Symbol::intern(name)).unwrap();
        self.interp.write_var(sig, value);
    }
}

fn same(boxes: &[f32]) -> bool {
    boxes.len() == 2 && (boxes[0] - boxes[1]).abs() < 1e-4
}

#[test]
fn a_spring_of_values_is_the_spring_of_their_numbers() {
    let mut app = App::new(
        r"
View Main() {
    var big = false
    var stiff = 200.0
    var bounce = 4
    Box #[width: 10, height: 10, bg: 0xFF0000,
          scale: big ? 2 : 1 with anim.spring(stiffness: 200, damping_ratio: 0.6)] {}
    Box #[width: 10, height: 10, bg: 0xFF0000,
          scale: big ? 2 : 1 with anim.spring(stiffness: stiff, damping_ratio: 1.0 - bounce * 0.1)] {}
}
",
    );
    app.set("big", Value::Bool(true));
    let _ = app.at(100);
    let mut over = 0.0_f32;
    for ms in (110..1000).step_by(30) {
        let now = app.at(ms);
        assert!(same(&now), "{now:?} at {ms}");
        over = over.max(now[0]);
    }
    assert!(over > 2.05, "it bounces: {over}");

    // The person wants no bounce: the next move has none.
    app.set("bounce", Value::Int(0));
    app.at(3000);
    app.set("big", Value::Bool(false));
    app.at(3010);
    let low = (3020..4000)
        .step_by(20)
        .map(|ms| app.at(ms)[1])
        .fold(f32::MAX, f32::min);
    assert!((0.999..1.001).contains(&low), "{low}");
}

#[test]
fn a_length_of_time_is_worked_out_in_every_curve() {
    let mut app = App::new(
        r"
View Main() {
    var big = false
    var ms = 300
    var step = 100
    Box #[width: 10, height: 10, bg: 0xFF0000,
          scale: big ? 2 : 1 with anim.stagger(linear(300ms), 100ms, 2)] {}
    Box #[width: 10, height: 10, bg: 0xFF0000,
          scale: big ? 2 : 1 with anim.stagger(linear(ms), step, 2)] {}
    Row #[width: 1, height: 1] {
        Box #[width: 10, height: 10, bg: 0xFF0000,
              scale: anim.keyframes(0%: 1, 100%: 3, duration: ms * 2, loop: true)] {}
        Box #[width: 10, height: 10, bg: 0xFF0000,
              scale: big ? 2 : 1 with anim.easeOut(duration: ms)] {}
    }
}
",
    );
    app.set("big", Value::Bool(true));
    let start = app.at(600);
    assert_eq!(start.len(), 4, "{start:?}");
    for ms in (600..1200).step_by(50) {
        let now = app.at(ms);
        assert!(same(&now[..2]), "{now:?} at {ms}");
    }
    let eased = app.at(1300)[3];
    assert!((eased - 2.0).abs() < 1e-3);
    // Half way through a turn of 600 ms.
    assert!((app.at(1500)[2] - 2.0).abs() < 0.02, "{:?}", app.at(1500));
}

#[test]
fn a_spring_that_would_never_arrive_arrives() {
    let mut app = App::new(
        r"
View Main() {
    var big = false
    var stiff = -5
    Box #[width: 10, height: 10, bg: 0xFF0000,
          scale: big ? 2 : 1 with anim.spring(stiffness: stiff, damping_ratio: stiff)] {}
}
",
    );
    app.set("big", Value::Bool(true));
    app.at(100);
    app.at(200_000);
    assert!(!app.interp.has_active_animations());
}

#[test]
fn what_is_no_number_is_told() {
    let refused = |curve: &str| {
        let src =
            format!("View Main() {{\n var s = 1\n Box #[scale: s with anim.{curve}] {{}}\n}}");
        let parsed = parse(&src);
        let mut interp = Interpreter::new();
        interp.load_views(&parsed.views);
        let _ = interp.lower_view(&parsed.views[0], &["Main"]);
        interp
            .errors()
            .iter()
            .any(|e| matches!(e, CompileError::InvalidAnimation { .. }))
    };
    assert!(refused("spring(stiffness: \"stiff\")"));
    assert!(refused("linear(\"slow\")"));
    assert!(refused("linear(200.5)"));
    assert!(!refused("spring(stiffness: s * 2, damping: s)"));
    assert!(!refused("linear(s)"));

    let parsed = parse(
        r#"
View Main() {
    var name = "a"
    Box #[scale: 1 with anim.spring(stiffness: name)] {}
}
"#,
    );
    let told = byard_compiler::infer::check_views(&parsed.views).errors;
    assert_eq!(told.len(), 1, "{told:?}");
}
