//! RFC-0069 §10c: a focusable native view takes keyboard focus, receives keys,
//! text and input-method composition with the full event, and can place the IME
//! candidate window.

use std::sync::Mutex;

use byard_compiler::interp::eval::Interpreter;
use byard_compiler::parser::parse;
use byard_core::frame::{RenderFrame, TextInputState};
use byard_core::render::{
    Event, Handled, Layout, NativeProps, NativeView, NativeViewInfo, NativeViewMeta, RenderCtx,
};
use byard_core::{
    EventKind, GesturePhase, ImeEvent, InputEvent, InputPayload, KeyModifiers, PhysicalKey,
    PointerButton, PointerId, SurfaceId,
};

/// Every event the probe was offered, in order.
static EVENTS: Mutex<Vec<Event>> = Mutex::new(Vec::new());

/// A focusable view that takes everything and asks the IME to sit at a fixed
/// spot inside itself.
#[derive(Default)]
struct InputProbe;

impl NativeProps for InputProbe {
    fn focusable(&self) -> bool {
        true
    }
}

impl NativeView for InputProbe {
    fn render(&mut self, _layout: Layout, cx: &mut RenderCtx<'_>) {
        cx.set_ime_area([4.0, 6.0, 2.0, 18.0]);
    }

    fn on_event(
        &mut self,
        event: &Event,
        _layout: Layout,
        _cx: &mut byard_core::render::EventCtx,
    ) -> Handled {
        EVENTS
            .lock()
            .expect("the probe's event log")
            .push(event.clone());
        // Tab is the window's to move focus with, as a button lets it.
        if matches!(event.kind, EventKind::KeyDown | EventKind::KeyUp)
            && matches!(&event.payload, Some(InputPayload::Key(k)) if k == "Tab")
        {
            return Handled::No;
        }
        Handled::Yes
    }
}

impl NativeViewMeta for InputProbe {
    const INFO: NativeViewInfo = NativeViewInfo {
        name: "TestInputProbe",
        props: &[],
        events: &[],
        commands: &[],
    };

    fn create() -> Box<dyn NativeView> {
        Box::new(Self)
    }
}

struct App {
    interp: Interpreter,
    tree: Vec<byard_compiler::interp::eval::RenderNode>,
    frame: RenderFrame,
    t: u64,
}

impl App {
    fn new() -> Self {
        byard_core::render::registry::register::<InputProbe>();
        let source = "View Main() { var text = \"\" Column #[width: 400, height: 300, p: 10, gap: 10] { \
            Row #[width: 300, height: 100, bg: 0x00FF00] { \
            on focus_within { bg: 0xFF0000 } \
            TestInputProbe #[width: 100, height: 40] } \
            TextField #[bind: text, width: 200, height: 40] } }";
        let parsed = parse(source);
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        let mut interp = Interpreter::new();
        interp.load_views(&parsed.views);
        let known: Vec<&str> = parsed.views.iter().map(|v| v.name.as_str()).collect();
        let tree = interp.lower_view(&parsed.views[0], &known);
        assert!(interp.errors().is_empty(), "{:?}", interp.errors());
        let mut app = Self {
            interp,
            tree,
            frame: RenderFrame::new(),
            t: 0,
        };
        app.tick_render();
        app
    }

    fn tick_render(&mut self) {
        self.interp.set_now_ms(u32::try_from(self.t).unwrap());
        self.interp.tick();
        self.frame.clear();
        self.interp
            .render(&self.tree, &mut self.frame, 400.0, 300.0);
    }

    fn send(&mut self, events: &[InputEvent]) {
        self.t += 10;
        self.interp.set_now_ms(u32::try_from(self.t).unwrap());
        self.interp.dispatch_events(events);
        self.tick_render();
    }

    fn key_tab(&mut self) {
        self.send(&[event(EventKind::KeyDown, Some(key("Tab")))]);
    }

    fn text_input(&self) -> Option<TextInputState> {
        self.frame.text_input()
    }
}

fn event(kind: EventKind, payload: Option<InputPayload>) -> InputEvent {
    InputEvent::new(
        SurfaceId::MAIN,
        kind,
        (0.0, 0.0),
        (0.0, 0.0),
        payload,
        0,
        KeyModifiers::default(),
    )
}

fn key(name: &str) -> InputPayload {
    InputPayload::Key(name.to_string())
}

fn last_event() -> Event {
    EVENTS
        .lock()
        .expect("the probe's event log")
        .last()
        .cloned()
        .expect("the probe was offered an event")
}

/// Whether the frame drew a `w` by `h` box in `rgb`.
fn has_box(frame: &RenderFrame, w: f32, h: f32, rgb: u32) -> bool {
    let lin = |byte: u32| {
        let c = f32::from(u8::try_from(byte).unwrap()) / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    let want = [lin(rgb >> 16 & 255), lin(rgb >> 8 & 255), lin(rgb & 255)];
    frame.instances().iter().any(|b| {
        (b.rect[2] - w).abs() < 0.5
            && (b.rect[3] - h).abs() < 0.5
            && (0..3).all(|i| (b.color[i] - want[i]).abs() < 0.02)
    })
}

fn takes_focus_and_places_ime(app: &mut App) {
    assert!(
        has_box(&app.frame, 300.0, 100.0, 0x0000_FF00),
        "nothing has focus yet"
    );
    assert_eq!(app.text_input(), None, "no view has asked for the IME yet");

    // Tab reaches the view, which joins the order like a button.
    app.key_tab();
    assert!(
        app.interp.router.focused().is_some(),
        "Tab found the focusable view"
    );
    assert!(
        has_box(&app.frame, 300.0, 100.0, 0x00FF_0000),
        "focus_within holds on the ancestor of the focused view"
    );
    let caret = app.text_input().expect("the focused view placed the IME");
    assert_eq!(
        (
            caret.caret.x,
            caret.caret.y,
            caret.caret.width,
            caret.caret.height
        ),
        (14.0, 16.0, 2.0, 18.0),
        "the view's local rect, moved by its layout origin"
    );
}

fn keys_text_and_composition_reach_it(app: &mut App) {
    // A key carries everything the gesture knows, not only its name.
    let mut down = event(EventKind::KeyDown, Some(key("a")));
    down.mods = KeyModifiers {
        shift: true,
        ctrl: false,
        alt: false,
        meta: false,
    };
    down.physical = PhysicalKey::Named("KeyA");
    down.repeat = true;
    down.button = Some(PointerButton::Middle);
    down.pointer = PointerId(4);
    down.clicks = 2;
    app.send(&[down]);
    let seen = last_event();
    assert_eq!(seen.kind, EventKind::KeyDown);
    assert_eq!(seen.payload, Some(key("a")));
    assert!(seen.modifiers.shift && !seen.modifiers.ctrl);
    assert_eq!(seen.physical, PhysicalKey::Named("KeyA"));
    assert!(seen.repeat);
    assert_eq!(seen.button, Some(PointerButton::Middle));
    assert_eq!(seen.pointer, PointerId(4));
    assert_eq!(seen.clicks, 2);

    // A trackpad wheel over the view: its phase and precision reach the view
    // from the payload the host put them in (RFC-0073 §3).
    let mut wheel = event(
        EventKind::Wheel,
        Some(InputPayload::Wheel {
            phase: GesturePhase::Began,
            precise: true,
        }),
    );
    wheel.pos = (20.0, 20.0);
    wheel.delta = (0.0, -12.0);
    app.send(&[wheel]);
    let seen = last_event();
    assert_eq!(seen.kind, EventKind::Wheel);
    assert_eq!(seen.phase, GesturePhase::Began);
    assert!(seen.precise);

    // Text, then a composed CJK string through the host's IME seam.
    app.send(&[event(EventKind::TextInput, Some(key("x")))]);
    assert_eq!(last_event().payload, Some(key("x")));

    let t = app.t;
    let composed: Vec<InputEvent> = [
        ImeEvent::Preedit {
            text: "\u{306b}".into(),
            cursor: Some((3, 3)),
        },
        ImeEvent::Commit("\u{65e5}\u{672c}".into()),
    ]
    .into_iter()
    .filter_map(|e| e.into_input(t))
    .collect();
    app.send(&composed);
    let log = EVENTS.lock().expect("the probe's event log").clone();
    assert!(
        log.iter().any(|e| matches!(
            (&e.kind, &e.payload),
            (
                EventKind::Composition,
                Some(InputPayload::Preedit { text, .. })
            ) if text == "\u{306b}"
        )),
        "the preedit reached the view: {log:?}"
    );
    assert!(
        log.iter().any(|e| matches!(
            (&e.kind, &e.payload),
            (EventKind::CompositionCommit, Some(InputPayload::Key(text)))
                if text == "\u{65e5}\u{672c}"
        )),
        "the committed CJK text reached the view: {log:?}"
    );
}

fn focus_leaves_and_returns(app: &mut App) {
    // A click on the text field takes focus out, and focus_within lets go.
    let mut press = event(EventKind::PointerDown, None);
    press.pos = (20.0, 130.0);
    press.button = Some(PointerButton::Left);
    press.pointer = PointerId(2);
    press.clicks = 1;
    app.send(&[press]);
    assert!(
        has_box(&app.frame, 300.0, 100.0, 0x0000_FF00),
        "focus left the view for the field"
    );

    // A click on the view takes it back, even though the view handles the
    // press itself.
    let mut press = event(EventKind::PointerDown, None);
    press.pos = (20.0, 20.0);
    press.button = Some(PointerButton::Left);
    press.pointer = PointerId(3);
    press.clicks = 1;
    press.mods = KeyModifiers {
        shift: true,
        ..Default::default()
    };
    app.send(&[press]);
    let seen = last_event();
    assert_eq!(seen.kind, EventKind::PointerDown);
    assert_eq!(seen.button, Some(PointerButton::Left));
    assert_eq!(seen.pointer, PointerId(3));
    assert_eq!(seen.clicks, 1);
    assert!(seen.modifiers.shift);
    assert_eq!(seen.phase, GesturePhase::Changed, "a press is no gesture");
    assert!(!seen.precise);
    assert!(
        has_box(&app.frame, 300.0, 100.0, 0x00FF_0000),
        "a click on the view focuses it like a click on a button"
    );

    // The next key reaches it, and Tab leaves it again.
    let mut up = event(EventKind::KeyUp, Some(key("a")));
    up.physical = PhysicalKey::Named("KeyA");
    app.send(&[up]);
    let seen = last_event();
    assert_eq!(seen.kind, EventKind::KeyUp);
    assert_eq!(seen.physical, PhysicalKey::Named("KeyA"));
    assert!(!seen.repeat);
    app.key_tab();
    assert!(
        has_box(&app.frame, 300.0, 100.0, 0x0000_FF00),
        "Tab moved focus out of the view"
    );
}

#[test]
fn a_focusable_view_takes_focus_and_the_full_event() {
    let mut app = App::new();
    takes_focus_and_places_ime(&mut app);
    keys_text_and_composition_reach_it(&mut app);
    focus_leaves_and_returns(&mut app);
}
