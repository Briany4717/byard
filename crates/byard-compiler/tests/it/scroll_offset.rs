//! RFC-0005: a `ScrollView` is moved by the pointer along each axis whose
//! `offset` names a `var`, however that axis is written.

use byard_compiler::interp::env::Value;
use byard_compiler::interp::eval::Interpreter;
use byard_compiler::parser::parse;
use byard_compiler::symbol::Symbol;
use byard_core::frame::RenderFrame;
use byard_core::{EventKind, InputEvent, KeyModifiers, SurfaceId};

/// Wheels both ways over a view with `offset` written as given, and says where
/// `x` and `y` ended up.
fn wheeled(offset: &str) -> (f64, f64) {
    let src = format!(
        r"View Main() {{
            var x = 0.0
            var y = 0.0
            ScrollView #[width: 100, height: 100, axis: both, {offset}] {{
                Column {{ Box #[width: 400, height: 400] }}
            }}
        }}"
    );
    let parsed = parse(&src);
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    let mut interp = Interpreter::new();
    interp.load_views(&parsed.views);
    let tree = interp.lower_view(&parsed.views[0], &["Main"]);
    assert!(interp.errors().is_empty(), "{:?}", interp.errors());
    let mut frame = RenderFrame::new();
    interp.tick();
    interp.render(&tree, &mut frame, 400.0, 600.0);
    interp.dispatch_events(&[InputEvent {
        surface: SurfaceId::MAIN,
        kind: EventKind::Wheel,
        pos: (50.0, 50.0),
        delta: (-1.0, -2.0),
        payload: None,
        time_ms: 16,
        mods: KeyModifiers::default(),
        ..byard_core::InputEvent::default()
    }]);
    interp.tick();
    let read = |name: &str| {
        let sig = interp.var_signal(&Symbol::intern(name)).unwrap();
        match interp.peek(sig) {
            Value::Float(v) => v,
            other => panic!("{name} is {other:?}"),
        }
    };
    (read("x"), read("y"))
}

#[test]
fn each_way_of_writing_an_axis_moves_it() {
    assert_eq!(wheeled("offset: (x, y)"), (40.0, 80.0));
    assert_eq!(wheeled("offset: (x: x, y: y)"), (40.0, 80.0));
    assert_eq!(wheeled("offset: (y: y, x: x)"), (40.0, 80.0));
    assert_eq!(wheeled("offset.x: x, offset.y: y"), (40.0, 80.0));
}

#[test]
fn an_axis_written_alone_is_the_only_one_that_moves() {
    assert_eq!(wheeled("offset: (y: y)"), (0.0, 80.0));
    assert_eq!(wheeled("offset: (x: x)"), (40.0, 0.0));
    assert_eq!(wheeled("offset.y: y"), (0.0, 80.0));
    assert_eq!(wheeled("offset.x: x"), (40.0, 0.0));
}

#[test]
fn an_axis_of_its_own_is_said_over_the_pair() {
    assert_eq!(wheeled("offset: (x, 0), offset.y: y"), (40.0, 80.0));
    assert_eq!(wheeled("offset: (x, y), offset.y: 5"), (40.0, 0.0));
}
