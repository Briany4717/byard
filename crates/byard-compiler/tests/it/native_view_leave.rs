//! A native view is told that the pointer left it, and one that asks for the keys
//! nobody has the focus for gets them.

use std::sync::Mutex;

use byard_compiler::interp::eval::Interpreter;
use byard_compiler::parser::parse;
use byard_core::bridge::HostValue;
use byard_core::frame::RenderFrame;
use byard_core::render::{
    Event, EventCtx, Handled, Layout, NativeProp, NativePropType, NativeProps, NativeView,
    NativeViewInfo, NativeViewMeta, RenderCtx,
};
use byard_core::{EventKind, InputEvent, InputPayload, KeyModifiers, SurfaceId};

/// A view by its name, what it was offered, and where.
type Heard = (String, EventKind, (f32, f32));

/// What each view was offered.
static LOG: Mutex<Vec<Heard>> = Mutex::new(Vec::new());

/// The tests share what the views write to, so they take turns.
static TURN: Mutex<()> = Mutex::new(());

#[derive(Default)]
struct Ear {
    name: String,
    loose: bool,
}

impl NativeProps for Ear {
    fn set_prop(&mut self, name: &str, value: &HostValue) {
        match (name, value) {
            ("name", HostValue::Str(name)) => name.clone_into(&mut self.name),
            ("loose", HostValue::Bool(loose)) => self.loose = *loose,
            _ => {}
        }
    }

    fn takes_loose_keys(&self) -> bool {
        self.loose
    }
}

impl NativeView for Ear {
    fn render(&mut self, _layout: Layout, _cx: &mut RenderCtx<'_>) {}

    fn on_event(&mut self, event: &Event, _layout: Layout, _cx: &mut EventCtx) -> Handled {
        LOG.lock()
            .expect("the log")
            .push((self.name.clone(), event.kind, event.local));
        // A chord is the program's.
        if event.modifiers.alt {
            Handled::No
        } else {
            Handled::Yes
        }
    }
}

impl NativeViewMeta for Ear {
    const INFO: NativeViewInfo = NativeViewInfo {
        name: "TestEar",
        props: &[
            NativeProp {
                name: "name",
                ty: NativePropType::Str,
                layout: false,
            },
            NativeProp {
                name: "loose",
                ty: NativePropType::Bool,
                layout: false,
            },
        ],
        events: &[],
        commands: &[],
    };

    fn create() -> Box<dyn NativeView> {
        Box::<Self>::default()
    }
}

fn mounted(source: &str) -> Interpreter {
    byard_core::render::registry::register::<Ear>();
    let parsed = parse(source);
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    let mut interp = Interpreter::new();
    interp.load_views(&parsed.views);
    let tree = interp.lower_view(&parsed.views[0], &["Main"]);
    assert!(interp.errors().is_empty(), "{:?}", interp.errors());
    let mut frame = RenderFrame::new();
    interp.tick();
    interp.render(&tree, &mut frame, 400.0, 300.0);
    interp
}

fn heard(interp: &mut Interpreter, event: InputEvent) -> Vec<Heard> {
    LOG.lock().expect("the log").clear();
    interp.dispatch_events(&[event]);
    std::mem::take(&mut *LOG.lock().expect("the log"))
}

fn at(kind: EventKind, pos: (f32, f32)) -> InputEvent {
    InputEvent::new(
        SurfaceId::MAIN,
        kind,
        pos,
        (0.0, 0.0),
        None,
        0,
        KeyModifiers::default(),
    )
}

fn key(name: &str, mods: KeyModifiers) -> InputEvent {
    InputEvent::new(
        SurfaceId::MAIN,
        EventKind::KeyDown,
        (0.0, 0.0),
        (0.0, 0.0),
        Some(InputPayload::Key(name.to_string())),
        0,
        mods,
    )
}

#[test]
fn a_view_is_told_that_the_pointer_left_it() {
    use EventKind::{PointerExit, PointerMove};

    let _turn = TURN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut interp = mounted(
        "View Main() { Row #[width: 400, height: 100] { \
            TestEar #[width: 100, height: 100, name: \"a\"] \
            TestEar #[width: 100, height: 100, name: \"b\"] } }",
    );
    let mut moved = |x| {
        heard(&mut interp, at(PointerMove, (x, 50.0)))
            .into_iter()
            .map(|(name, kind, (x, _))| (name, kind, x))
            .collect::<Vec<_>>()
    };
    assert_eq!(moved(40.0), [("a".to_string(), PointerMove, 40.0)]);
    assert_eq!(moved(50.0), [("a".to_string(), PointerMove, 50.0)]);
    assert_eq!(
        moved(130.0),
        [
            ("b".to_string(), PointerMove, 30.0),
            ("a".to_string(), PointerExit, 130.0),
        ],
        "it left one for the other"
    );
    assert_eq!(moved(300.0), [("b".to_string(), PointerExit, 200.0)]);
    assert_eq!(moved(310.0), [], "it is told once");
}

#[test]
fn a_press_out_of_every_view_is_not_a_views_until_it_ends() {
    use EventKind::{PointerDown, PointerMove, PointerUp};

    let _turn = TURN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut interp = mounted(
        "View Main() { var far = 0.0 \
            Column #[width: 200, drag(e) => far = e.dy] { \
            Box #[width: 200, height: 20] {} \
            TestEar #[width: 200, height: 100, name: \"a\"] } }",
    );
    // All of them may come between two frames.
    LOG.lock().expect("the log").clear();
    interp.dispatch_events(&[
        at(PointerDown, (50.0, 10.0)),
        at(PointerMove, (50.0, 30.0)),
        at(PointerMove, (50.0, 60.0)),
        at(PointerUp, (50.0, 60.0)),
    ]);
    assert_eq!(std::mem::take(&mut *LOG.lock().expect("the log")), []);
    let far = interp
        .var_signal(&byard_compiler::symbol::Symbol::intern("far"))
        .expect("the var");
    assert_eq!(
        interp.peek(far),
        byard_compiler::interp::env::Value::Float(50.0),
        "the drag went on over the view"
    );
    let kinds = |heard: Vec<Heard>| {
        heard
            .into_iter()
            .map(|(_, kind, _)| kind)
            .collect::<Vec<_>>()
    };
    for kind in [PointerMove, PointerDown, PointerUp] {
        assert_eq!(kinds(heard(&mut interp, at(kind, (50.0, 60.0)))), [kind]);
    }
}

#[test]
fn keys_nobody_has_go_to_the_view_that_asks_for_them() {
    let _turn = TURN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut interp = mounted(
        "View Main() { var text = \"\" var ran = 0 shortcut \"alt+k\" => ran += 1 \
            Column { \
            TestEar #[width: 100, height: 40, name: \"deaf\"] \
            TestEar #[width: 100, height: 40, name: \"loose\", loose: true] \
            TextField #[bind: text, width: 200, height: 40] } }",
    );
    let value = |interp: &Interpreter, name: &str| {
        let signal = interp
            .var_signal(&byard_compiler::symbol::Symbol::intern(name))
            .expect("the var");
        interp.peek(signal)
    };
    let plain = KeyModifiers::default();
    let alt = KeyModifiers { alt: true, ..plain };
    let names = |heard: Vec<Heard>| heard.into_iter().map(|(name, ..)| name).collect::<Vec<_>>();

    assert_eq!(names(heard(&mut interp, key("k", plain))), ["loose"]);
    assert_eq!(
        names(heard(&mut interp, key("Tab", plain))),
        ["loose"],
        "it moves no focus either"
    );
    assert_eq!(names(heard(&mut interp, key("k", alt))), ["loose"]);
    assert_eq!(
        value(&interp, "ran"),
        byard_compiler::interp::env::Value::Int(1),
        "what the view leaves is a shortcut"
    );
    let mut unnamed = at(EventKind::KeyDown, (0.0, 0.0));
    unnamed.physical = byard_core::PhysicalKey::Code(42);
    assert_eq!(names(heard(&mut interp, unnamed)), ["loose"]);
    let mut blurred = at(EventKind::WindowFocus, (0.0, 0.0));
    blurred.payload = Some(InputPayload::Bool(false));
    assert_eq!(
        heard(&mut interp, blurred)
            .into_iter()
            .map(|(name, kind, _)| (name, kind))
            .collect::<Vec<_>>(),
        [("loose".to_string(), EventKind::WindowFocus)]
    );

    // A field with the focus has its keys.
    interp.dispatch_events(&[
        at(EventKind::PointerDown, (50.0, 100.0)),
        at(EventKind::PointerUp, (50.0, 100.0)),
    ]);
    assert_eq!(names(heard(&mut interp, key("k", plain))), [""; 0]);
}
