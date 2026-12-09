//! A `Button` shows a label or children, and `=> action` may follow them.

use byard_compiler::CompileError;
use byard_compiler::interp::env::Value;
use byard_compiler::interp::eval::Interpreter;
use byard_compiler::parser::parse;
use byard_compiler::symbol::Symbol;
use byard_core::frame::RenderFrame;
use byard_core::{EventKind, InputEvent, KeyModifiers, SurfaceId};

fn errors_of(src: &str) -> Vec<CompileError> {
    let parsed = parse(src);
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    let mut interp = Interpreter::new();
    interp.load_views(&parsed.views);
    let _ = interp.lower_view(&parsed.views[0], &["Main"]);
    interp.errors().to_vec()
}

#[test]
fn a_button_of_children_is_pressed_anywhere_and_named_by_its_text() {
    let parsed = parse(
        r#"View Main() {
            var n = 0
            Button #[width: 200, height: 60] {
                Row #[gap: 8] {
                    Box #[width: 16, height: 16]
                    Text("Save")
                }
            } => n++
        }"#,
    );
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    let mut interp = Interpreter::new();
    interp.load_views(&parsed.views);
    let tree = interp.lower_view(&parsed.views[0], &["Main"]);
    assert!(interp.errors().is_empty(), "{:?}", interp.errors());
    let mut frame = RenderFrame::new();
    frame.set_access_wanted(true);
    interp.tick();
    interp.render(&tree, &mut frame, 300.0, 200.0);
    let text = frame.access().expect("a tree").to_text();
    assert!(text.starts_with("Button \"Save\" [focusable]"), "{text}");
    assert_eq!(text.lines().count(), 1, "{text}");

    // A press in a corner, and one on what is inside.
    for (at, time) in [((190.0, 50.0), 0), ((100.0, 30.0), 1000)] {
        for (kind, later) in [(EventKind::PointerDown, 0), (EventKind::PointerUp, 20)] {
            interp.dispatch_events(&[InputEvent {
                surface: SurfaceId::MAIN,
                kind,
                pos: at,
                delta: (0.0, 0.0),
                payload: None,
                time_ms: time + later,
                mods: KeyModifiers::default(),
                ..byard_core::InputEvent::default()
            }]);
        }
        interp.tick();
    }
    let n = interp.var_signal(&Symbol::intern("n")).unwrap();
    assert_eq!(interp.peek(n), Value::Int(2));
}

#[test]
fn a_label_and_children_together_are_one_error() {
    let errors = errors_of(r#"View Main() { Button("Save") { Text("x") } }"#);
    assert!(
        matches!(&errors[..], [CompileError::UnexpectedChildren { name, .. }] if name == "Button"),
        "{errors:?}"
    );
}

#[test]
fn a_label_style_on_a_button_of_children_is_an_error() {
    let errors = errors_of(r#"View Main() { Button #[color: 0xFFFFFF] { Text("x") } }"#);
    assert!(
        matches!(&errors[..], [CompileError::LabelAttributeWithoutLabel { attr, .. }] if attr == "color"),
        "{errors:?}"
    );
    // A shared style may carry it, and `align` places the children.
    let errors = errors_of(
        r#"View Main() {
            let primary = style { color: 0xFFFFFF, radius: 8 }
            Button #[..primary, align: start] { Text("x") }
        }"#,
    );
    assert!(errors.is_empty(), "{errors:?}");
}

#[test]
fn a_button_with_neither_still_wants_its_label() {
    let errors = errors_of("View Main() { Button #[radius: 4] }");
    assert!(
        matches!(&errors[..], [CompileError::ArityMismatch { .. }]),
        "{errors:?}"
    );
}

#[test]
fn an_action_after_braces_is_refused_where_it_would_never_run() {
    let errors = errors_of(r#"View Main() { var n = 0  Overlay { Text("x") } => n++ }"#);
    assert!(
        matches!(&errors[..], [CompileError::ViewCallAction { .. }]),
        "{errors:?}"
    );
}

#[test]
fn the_formatter_keeps_an_action_after_braces() {
    let src = "View Main() {\n    var n = 0\n    Button {\n        Text(\"x\")\n    } => n++\n}\n";
    let formatted = byard_compiler::fmt::format(src).expect("formats");
    assert_eq!(formatted, src);
}
