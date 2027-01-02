//! A native view that captures the pointer gets the whole drag, wherever it goes;
//! one that does not loses it where it ends.

use std::sync::Mutex;

use byard_compiler::interp::eval::Interpreter;
use byard_compiler::parser::parse;
use byard_core::bridge::HostValue;
use byard_core::frame::RenderFrame;
use byard_core::render::{
    Event, EventCtx, Handled, Layout, NativeProp, NativePropType, NativeProps, NativeView,
    NativeViewInfo, NativeViewMeta, RenderCtx,
};
use byard_core::{EventKind, InputEvent, KeyModifiers, SurfaceId};

/// Whether the view keeps the pointer, what it was offered and where.
type Heard = (bool, EventKind, (f32, f32));

/// Which view was offered what, and where: `a` captures and `b` does not.
static LOG: Mutex<Vec<Heard>> = Mutex::new(Vec::new());

#[derive(Default)]
struct Pad {
    keeps: bool,
}

impl NativeProps for Pad {
    fn set_prop(&mut self, name: &str, value: &HostValue) {
        if let ("keeps", HostValue::Bool(keeps)) = (name, value) {
            self.keeps = *keeps;
        }
    }
}

impl NativeView for Pad {
    fn render(&mut self, _layout: Layout, _cx: &mut RenderCtx<'_>) {}

    fn on_event(&mut self, event: &Event, _layout: Layout, cx: &mut EventCtx) -> Handled {
        LOG.lock()
            .expect("the log")
            .push((self.keeps, event.kind, event.local));
        if self.keeps && event.kind == EventKind::PointerDown {
            cx.capture_pointer();
        }
        Handled::Yes
    }
}

impl NativeViewMeta for Pad {
    const INFO: NativeViewInfo = NativeViewInfo {
        name: "TestPad",
        props: &[NativeProp {
            name: "keeps",
            ty: NativePropType::Bool,
            layout: false,
        }],
        events: &[],
        commands: &[],
    };

    fn create() -> Box<dyn NativeView> {
        Box::<Self>::default()
    }
}

/// What the views were offered while a pointer was pressed at the first x, moved to
/// the rest and let go at the last.
fn drag(interp: &mut Interpreter, xs: &[f32]) -> Vec<(bool, EventKind, (f32, f32))> {
    LOG.lock().expect("the log").clear();
    let event = |kind, x| {
        InputEvent::new(
            SurfaceId::MAIN,
            kind,
            (x, 50.0),
            (0.0, 0.0),
            None,
            0,
            KeyModifiers::default(),
        )
    };
    interp.dispatch_events(&[event(EventKind::PointerDown, xs[0])]);
    for x in &xs[1..] {
        interp.dispatch_events(&[event(EventKind::PointerMove, *x)]);
    }
    interp.dispatch_events(&[event(EventKind::PointerUp, xs[xs.len() - 1])]);
    std::mem::take(&mut *LOG.lock().expect("the log"))
}

#[test]
fn a_captured_pointer_is_the_views_until_it_is_let_go() {
    use EventKind::{PointerDown, PointerExit, PointerMove, PointerUp};

    byard_core::render::registry::register::<Pad>();
    let source = "View Main() { var taps = 0 Row #[width: 380, height: 100] { \
        TestPad #[width: 100, height: 100, keeps: true] \
        TestPad #[width: 100, height: 100, keeps: false] \
        Box #[width: 100, height: 100, tap => taps += 1] {} Text(\"{taps}\") } }";
    let parsed = parse(source);
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    let mut interp = Interpreter::new();
    interp.load_views(&parsed.views);
    let tree = interp.lower_view(&parsed.views[0], &["Main"]);
    assert!(interp.errors().is_empty(), "{:?}", interp.errors());
    let mut frame = RenderFrame::new();
    interp.tick();
    interp.render(&tree, &mut frame, 400.0, 300.0);

    // Over the other view, over a button and out of the window: all of it, from its
    // own corner.
    assert_eq!(
        drag(&mut interp, &[50.0, 150.0, 250.0, -20.0]),
        [
            (true, PointerDown, (50.0, 50.0)),
            (true, PointerMove, (150.0, 50.0)),
            (true, PointerMove, (250.0, 50.0)),
            (true, PointerMove, (-20.0, 50.0)),
            (true, PointerUp, (-20.0, 50.0)),
        ]
    );
    // It is let go: the next press is of who is under it.
    assert_eq!(
        drag(&mut interp, &[150.0, 50.0]),
        [
            (false, PointerDown, (50.0, 50.0)),
            (true, PointerMove, (50.0, 50.0)),
            (true, PointerUp, (50.0, 50.0)),
        ]
    );
    // One that does not ask for it loses it where it ends, and hears that it did.
    drag(&mut interp, &[150.0, 160.0]);
    assert_eq!(
        drag(&mut interp, &[160.0, 250.0]),
        [
            (false, PointerDown, (60.0, 50.0)),
            (false, PointerExit, (150.0, 50.0)),
        ]
    );
}
