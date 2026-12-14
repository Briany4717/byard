//! RFC-0073 §2: drops reach the element that accepts them, a drop target
//! styles while it hovers, and a drag that ends outside says where on screen.

use byard_compiler::interp::env::Value;
use byard_compiler::interp::eval::Interpreter;
use byard_compiler::interp::events::EventKind as CompKind;
use byard_compiler::parser::parse;
use byard_compiler::symbol::Symbol;
use byard_core::frame::RenderFrame;
use byard_core::{DropData, EventKind, InputEvent, InputPayload};

fn ev(kind: EventKind, pos: (f32, f32), payload: Option<InputPayload>) -> InputEvent {
    InputEvent {
        surface: byard_core::SurfaceId::MAIN,
        kind,
        pos,
        delta: (0.0, 0.0),
        payload,
        time_ms: 10,
        mods: byard_core::KeyModifiers::default(),
        ..Default::default()
    }
}

/// Lowers and renders a view once, so the router has its regions.
fn ready(src: &str) -> (Interpreter, Vec<byard_compiler::interp::eval::RenderNode>) {
    let parsed = parse(src);
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    let view = parsed.views[0].clone();
    let mut interp = Interpreter::new();
    let tree = interp.lower_view(&view, &[]);
    interp.tick();
    let mut frame = RenderFrame::new();
    interp.render(&tree, &mut frame, 400.0, 400.0);
    (interp, tree)
}

fn var(interp: &Interpreter, name: &str) -> Value {
    let sig = interp.var_signal(&Symbol::intern(name)).expect("a var");
    interp.peek(sig)
}

const DROP_SRC: &str = "
View Main() {
    var file = \"none\"
    var url = \"none\"
    var text = \"none\"
    var overs = 0
    var leaves = 0

    Row {
        Box #[width: 100, height: 100, drop_accept: [.files, .urls, .text],
              drag_over(d) => overs = overs + 1,
              drag_leave => leaves = leaves + 1,
              drop(d) => { file = d.files[0] ?? \"none\"  url = d.urls[0] ?? \"none\"  text = d.text ?? \"none\" }] {}
        Box #[width: 100, height: 100, drop_accept: [.text],
              drag_over(d) => overs = overs + 100] {}
    }
}
";

#[test]
fn a_file_drop_arrives_as_its_path() {
    let (mut interp, _) = ready(DROP_SRC);
    interp.dispatch_events(&[ev(
        EventKind::Drop,
        (50.0, 50.0),
        Some(InputPayload::Drop(DropData {
            files: vec!["/tmp/a.txt".into()],
            at: (50.0, 50.0),
            ..DropData::default()
        })),
    )]);
    interp.tick();
    assert_eq!(var(&interp, "file"), Value::Str("/tmp/a.txt".into()));
}

#[test]
fn urls_and_text_arrive_with_their_type() {
    let (mut interp, _) = ready(DROP_SRC);
    interp.dispatch_events(&[ev(
        EventKind::Drop,
        (50.0, 50.0),
        Some(InputPayload::Drop(DropData {
            urls: vec!["https://byard.dev".into()],
            text: Some("hello".into()),
            at: (50.0, 50.0),
            ..DropData::default()
        })),
    )]);
    interp.tick();
    assert_eq!(var(&interp, "url"), Value::Str("https://byard.dev".into()));
    assert_eq!(var(&interp, "text"), Value::Str("hello".into()));
}

#[test]
fn a_drop_that_carries_no_accepted_kind_is_ignored() {
    let (mut interp, _) = ready(DROP_SRC);
    // The second box takes text only; a file drop over it reaches nothing.
    interp.dispatch_events(&[ev(
        EventKind::Drop,
        (150.0, 50.0),
        Some(InputPayload::Drop(DropData {
            files: vec!["a.txt".into()],
            at: (150.0, 50.0),
            ..DropData::default()
        })),
    )]);
    interp.tick();
    assert_eq!(
        var(&interp, "file"),
        Value::Str("none".into()),
        "no handler ran"
    );
}

#[test]
fn drag_over_styles_the_accepting_element_and_leaves_the_other() {
    let (mut interp, _) = ready(DROP_SRC);
    let elem = |interp: &Interpreter, kind| {
        interp
            .router
            .handler_rects()
            .into_iter()
            .find(|(_, k, _)| *k == kind)
            .map(|(e, _, _)| e)
            .expect("a handler")
    };
    let over = elem(&interp, CompKind::DragOver);
    let other = interp
        .router
        .handler_rects()
        .into_iter()
        .filter(|(_, k, _)| *k == CompKind::DragOver)
        .map(|(e, _, _)| e)
        .find(|e| *e != over)
        .expect("the second target's handler");

    let data = some_files();
    interp.dispatch_events(&[ev(EventKind::DragOver, (50.0, 50.0), Some(data.clone()))]);
    assert!(
        interp
            .router
            .style_state(over)
            .contains(byard_compiler::interp::events::StyleState::DROP_TARGET)
    );
    assert!(
        !interp
            .router
            .style_state(other)
            .contains(byard_compiler::interp::events::StyleState::DROP_TARGET)
    );

    // Moving over the text-only target leaves the first one.
    interp.dispatch_events(&[ev(EventKind::DragOver, (150.0, 50.0), Some(data))]);
    assert!(
        !interp
            .router
            .style_state(over)
            .contains(byard_compiler::interp::events::StyleState::DROP_TARGET)
    );
    interp.tick();
    assert_eq!(var(&interp, "leaves"), Value::Int(1));
    assert_eq!(
        var(&interp, "overs"),
        Value::Int(1),
        "the text target took none"
    );
}

fn some_files() -> InputPayload {
    InputPayload::Drop(DropData {
        files: vec!["a.txt".into()],
        at: (50.0, 50.0),
        ..DropData::default()
    })
}

const DRAG_SRC: &str = "
View Main() {
    var outside = false
    var sx = 0.0
    var sy = 0.0
    var kind = \"\"
    var value = \"\"

    Box #[width: 100, height: 100,
         drag_out: { kind: .url, value: \"https://byard.dev\" },
         drag_end(e) => { outside = e.outside  sx = e.screen.x  sy = e.screen.y }] {}
    Text(\"{kind}{value}\")
}
";

fn press_drag_release(interp: &mut Interpreter, to: (f32, f32)) {
    interp.dispatch_events(&[
        ev(EventKind::PointerMove, (20.0, 20.0), None),
        ev(EventKind::PointerDown, (20.0, 20.0), None),
        ev(EventKind::PointerMove, (60.0, 60.0), None),
        ev(EventKind::PointerMove, to, None),
        ev(EventKind::PointerUp, to, None),
    ]);
    interp.tick();
}

#[test]
fn a_drag_that_ends_outside_reports_the_screen_point() {
    let (mut interp, _) = ready(DRAG_SRC);
    // The window is at (100, 50) on the desktop.
    interp.dispatch_events(&[ev(EventKind::WindowPosition, (100.0, 50.0), None)]);
    press_drag_release(&mut interp, (500.0, 500.0));
    assert_eq!(var(&interp, "outside"), Value::Bool(true));
    assert_eq!(var(&interp, "sx"), Value::Float(600.0));
    assert_eq!(var(&interp, "sy"), Value::Float(550.0));
}

#[test]
fn a_drag_that_ends_inside_is_not_outside() {
    let (mut interp, _) = ready(DRAG_SRC);
    press_drag_release(&mut interp, (80.0, 80.0));
    assert_eq!(var(&interp, "outside"), Value::Bool(false));
}

#[test]
fn drag_out_is_registered_with_its_kind_and_value() {
    let (interp, _) = ready(DRAG_SRC);
    let elem = interp
        .router
        .handler_rects()
        .into_iter()
        .find(|(_, k, _)| *k == CompKind::DragEnd)
        .map(|(e, _, _)| e)
        .expect("the drag handler");
    let drag = interp
        .router
        .drag_out_of(elem)
        .expect("drag_out registered");
    assert_eq!(drag.kind, byard_compiler::interp::events::DragOutKind::Url);
    assert_eq!(drag.value, "https://byard.dev");
}

#[test]
fn a_drop_target_without_accept_takes_nothing() {
    let (mut interp, _) = ready(
        "View Main() {\n var got = 0\n Box #[width: 100, height: 100, drop(d) => got = 1] {}\n}\n",
    );
    interp.dispatch_events(&[ev(EventKind::Drop, (50.0, 50.0), Some(some_files()))]);
    interp.tick();
    assert_eq!(var(&interp, "got"), Value::Int(0));
}

#[test]
fn dragging_a_drag_out_element_outside_queues_an_os_drag_request() {
    let (mut interp, _) = ready(
        "View Main() {\n Box #[width: 100, height: 100, drag_out: { kind: .file, value: \"/tmp/doc.txt\" }] {}\n}\n",
    );
    // Inside the window: no OS drag request yet.
    interp.dispatch_events(&[
        ev(EventKind::PointerMove, (20.0, 20.0), None),
        ev(EventKind::PointerDown, (20.0, 20.0), None),
        ev(EventKind::PointerMove, (60.0, 60.0), None),
    ]);
    assert!(interp.take_drag_out().is_none());

    // Leaving the window triggers the OS drag-out request once.
    interp.dispatch_events(&[ev(EventKind::PointerMove, (500.0, 60.0), None)]);
    let req = interp.take_drag_out().expect("drag_out request");
    assert_eq!(req.kind, byard_core::DragOutKind::File);
    assert_eq!(req.value, "/tmp/doc.txt");

    // Moving further outside during the same drag does not fire a second time.
    interp.dispatch_events(&[ev(EventKind::PointerMove, (520.0, 60.0), None)]);
    assert!(interp.take_drag_out().is_none());
}

#[test]
fn window_position_attribute_sets_surface_spec_position() {
    let parsed = parse(
        "View Main() {\n Window #[title: \"Torn\", width: 300, height: 200, position: (120, 240)] {}\n}\n",
    );
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    let view = parsed.views[0].clone();
    let mut interp = Interpreter::new();
    interp.enable_surfaces();
    let tree = interp.lower_view(&view, &[]);
    interp.tick();
    let mut out = Vec::new();
    interp.render_surfaces(&tree, &mut RenderFrame::new, &mut out);
    let changes = interp.take_surface_changes();
    let created = changes
        .iter()
        .find_map(|c| match c {
            byard_core::SurfaceChange::Create { spec, .. } => Some(spec),
            _ => None,
        })
        .expect("window created");
    assert_eq!(created.position, Some((120.0, 240.0)));
}
