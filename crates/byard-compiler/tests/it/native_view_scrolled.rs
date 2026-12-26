//! A native view goes where what is round it was scrolled or moved to, as a box does.

use std::sync::Mutex;

use byard_compiler::interp::eval::Interpreter;
use byard_compiler::parser::parse;
use byard_core::bridge::HostValue;
use byard_core::frame::RenderFrame;
use byard_core::render::{
    Event, EventCtx, Handled, Layout, NativeProps, NativeView, NativeViewInfo, NativeViewMeta,
    RenderCtx,
};
use byard_core::{EventKind, InputEvent, KeyModifiers, SurfaceId};

/// Where the view was last told to draw.
static DRAWN: Mutex<[f32; 4]> = Mutex::new([0.0; 4]);
/// Where it was last pressed, from its own corner.
static PRESSED: Mutex<Option<(f32, f32)>> = Mutex::new(None);

#[derive(Default)]
struct Mark;

impl NativeProps for Mark {
    fn set_prop(&mut self, _name: &str, _value: &HostValue) {}
}

impl NativeView for Mark {
    fn render(&mut self, layout: Layout, _cx: &mut RenderCtx<'_>) {
        *DRAWN.lock().expect("where it is") = layout.rect;
    }

    fn on_event(&mut self, event: &Event, _layout: Layout, _cx: &mut EventCtx) -> Handled {
        if event.kind == EventKind::PointerDown {
            *PRESSED.lock().expect("where it was pressed") = Some(event.local);
        }
        Handled::No
    }
}

impl NativeViewMeta for Mark {
    const INFO: NativeViewInfo = NativeViewInfo {
        name: "TestMark",
        props: &[],
        events: &[],
        commands: &[],
    };

    fn create() -> Box<dyn NativeView> {
        Box::<Self>::default()
    }
}

/// Where `Main` of `source` draws the view, and where of it a press at `at` lands.
fn drawn_and_pressed(source: &str, at: (f32, f32)) -> ([f32; 4], Option<(f32, f32)>) {
    let parsed = parse(source);
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    let mut interp = Interpreter::new();
    interp.load_views(&parsed.views);
    let tree = interp.lower_view(&parsed.views[0], &["Main"]);
    assert!(interp.errors().is_empty(), "{:?}", interp.errors());
    let mut frame = RenderFrame::new();
    interp.tick();
    interp.render(&tree, &mut frame, 400.0, 300.0);
    interp.dispatch_events(&[InputEvent::new(
        SurfaceId::MAIN,
        EventKind::PointerDown,
        at,
        (0.0, 0.0),
        None,
        0,
        KeyModifiers::default(),
    )]);
    let drawn = *DRAWN.lock().expect("where it is");
    (drawn, PRESSED.lock().expect("where it was pressed").take())
}

#[test]
fn a_view_is_drawn_and_pressed_where_it_was_taken() {
    byard_core::render::registry::register::<Mark>();
    // Scrolled 60 up. It is small, so its target is larger than it is, and still what
    // it is told is from its own corner.
    let scrolled = "View Main() { var at = 60.0 \
        ScrollView #[width: 200, height: 100, offset: (0, at)] { Column #[] { \
        Box #[width: 40, height: 100] {} TestMark #[width: 40, height: 30] \
        Box #[width: 40, height: 200] {} } } }";
    assert_eq!(
        drawn_and_pressed(scrolled, (5.0, 48.0)),
        ([0.0, 40.0, 40.0, 30.0], Some((5.0, 8.0)))
    );
    // Half of it past the edge.
    let cut = scrolled.replace("60.0", "110.0");
    assert_eq!(
        drawn_and_pressed(&cut, (5.0, 6.0)),
        ([0.0, -10.0, 40.0, 30.0], Some((5.0, 16.0)))
    );
    // With what holds it moved.
    let moved = "View Main() { Row #[width: 300, height: 100, translate: (50, 20)] { \
        TestMark #[width: 60, height: 50] } }";
    assert_eq!(
        drawn_and_pressed(moved, (55.0, 28.0)),
        ([50.0, 20.0, 60.0, 50.0], Some((5.0, 8.0)))
    );
    assert_eq!(drawn_and_pressed(moved, (20.0, 10.0)).1, None);
}
