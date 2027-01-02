//! RFC-0039: what a native view writes and what it tells its element.

use byard_compiler::interp::env::Value;
use byard_compiler::interp::eval::Interpreter;
use byard_compiler::parser::parse;
use byard_compiler::symbol::Symbol;
use byard_core::SharedClipboard;
use byard_core::bridge::HostValue;
use byard_core::frame::{RenderFrame, TextLine};
use byard_core::platform::{EventKind, InputEvent};
use byard_core::render::{
    AttachCtx, Event, EventCtx, Handled, Layout, NativeProp, NativePropType, NativeProps,
    NativeView, NativeViewInfo, NativeViewMeta, RenderCtx, TextStyle,
};

/// A view that writes two lines, one under the other, and says how it was
/// pressed and how wide its first line is.
#[derive(Default)]
struct Label {
    told: bool,
    clipboard: SharedClipboard,
}

impl NativeProps for Label {
    fn focusable(&self) -> bool {
        true
    }
}

impl NativeView for Label {
    fn attach(&mut self, cx: &AttachCtx<'_>) {
        self.clipboard = cx.clipboard();
        assert!(cx.pool().is_none(), "nothing runs here");
    }

    fn render(&mut self, layout: Layout, cx: &mut RenderCtx<'_>) {
        let style = TextStyle {
            size: 20.0,
            weight: 700,
            color: [1.0; 4],
            ..TextStyle::default()
        };
        let (width, height) = cx.measure_text("first", style);
        let [x, y, ..] = layout.rect;
        cx.text([x, y], "first", style);
        cx.text([x, y + height], "second", style);
        cx.text([x, y], "", style);
        if cx.focused() {
            cx.text([x, y], "focused", style);
        }
        if !std::mem::replace(&mut self.told, true) {
            cx.raise("drawn", HostValue::Float(width.into()));
        }
    }

    fn on_event(&mut self, event: &Event, _: Layout, cx: &mut EventCtx) -> Handled {
        if event.kind == EventKind::PointerDown {
            let pasted = self.clipboard.borrow_mut().read_text();
            cx.raise("pressed", HostValue::Str(pasted.unwrap_or_default()));
            cx.raise("nobody_listens", HostValue::Int(1));
        }
        Handled::Yes
    }
}

impl NativeViewMeta for Label {
    const INFO: NativeViewInfo = NativeViewInfo {
        name: "TestLabel",
        props: &[NativeProp {
            name: "focusable",
            ty: NativePropType::Bool,
            layout: false,
        }],
        events: &["drawn", "pressed", "nobody_listens"],
        commands: &[],
    };

    fn create() -> Box<dyn NativeView> {
        Box::new(Self::default())
    }
}

#[test]
fn a_view_writes_and_tells_its_element_what_happened() {
    byard_core::render::registry::register::<Label>();
    let source = "View Main() { var how = \"\" var wide = 0.0 var on = false \
        Column #[p: 10] { \
            TestLabel #[width: 100, height: 40, focused: on, pressed(at) => how = at, drawn(w) => wide = w] \
        } }";
    let parsed = parse(source);
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    let mut interp = Interpreter::new();
    let mut clipboard = byard_core::MemoryClipboard::new();
    byard_core::Clipboard::write_text(&mut clipboard, "copied");
    interp.set_clipboard(Box::new(clipboard));
    interp.load_views(&parsed.views);
    let tree = interp.lower_view(&parsed.views[0], &["Main"]);
    assert!(interp.errors().is_empty(), "{:?}", interp.errors());
    let how = interp.var_signal(&Symbol::intern("how")).unwrap();
    let wide = interp.var_signal(&Symbol::intern("wide")).unwrap();
    let on = interp.var_signal(&Symbol::intern("on")).unwrap();
    interp.tick();
    let mut frame = RenderFrame::new();
    interp.render(&tree, &mut frame, 400.0, 300.0);

    let [first, second] = frame.texts() else {
        panic!("two lines are drawn, not {:?}", frame.texts());
    };
    let said = |line: &TextLine| (line.text.clone(), line.font_size.to_bits(), line.weight);
    assert_eq!(said(first), ("first".into(), 20.0_f32.to_bits(), 700));
    assert_eq!((first.x, first.y), (10.0, 10.0));
    let (measured, height) = interp.measure_line(first, None);
    assert!((second.y - first.y - height).abs() < 0.01);

    let clip = frame.text_clips()[0].map(|at| frame.clips()[usize::from(at)].rect);
    let clip = clip.map(|r| [r.x, r.y, r.width, r.height]);
    assert_eq!(
        clip,
        Some([10.0, 10.0, 100.0, 40.0]),
        "text stays in the box"
    );

    let Value::Float(told) = interp.peek(wide) else {
        panic!("the width is told as a number");
    };
    assert!((told - f64::from(measured)).abs() < 0.01);
    assert!(
        interp.needs_another_frame(),
        "what the handler wrote is shown"
    );

    interp.tick();
    let press = InputEvent {
        kind: EventKind::PointerDown,
        pos: (20.0, 20.0),
        ..InputEvent::default()
    };
    interp.dispatch_events(&[press]);
    frame.clear();
    interp.render(&tree, &mut frame, 400.0, 300.0);
    assert_eq!(interp.peek(how), Value::Str("copied".into()));
    assert_eq!(interp.peek(on), Value::Bool(true));
    let drawn: Vec<&str> = frame.texts().iter().map(|t| t.text.as_str()).collect();
    assert_eq!(
        drawn,
        ["first", "second", "focused"],
        "the press focused it"
    );
}

#[test]
fn a_view_that_takes_the_keyboard_can_have_it_from_the_start() {
    byard_core::render::registry::register::<Label>();
    let source = "View Main() { var on = false Column #[p: 10] { \
        TestLabel #[width: 100, height: 40, focused: on, autofocus: true] } }";
    let parsed = parse(source);
    let mut interp = Interpreter::new();
    interp.load_views(&parsed.views);
    let tree = interp.lower_view(&parsed.views[0], &["Main"]);
    assert!(interp.errors().is_empty(), "{:?}", interp.errors());
    let on = interp.var_signal(&Symbol::intern("on")).unwrap();
    let mut frame = RenderFrame::new();
    for _ in 0..2 {
        interp.tick();
        frame.clear();
        interp.render(&tree, &mut frame, 400.0, 300.0);
    }
    assert_eq!(interp.peek(on), Value::Bool(true));
}
