//! RFC-0070 §4: a native view's commands, called from byld as
//! `name.method(args)`.
//!
//! The view here dispatches its own commands, the way the generated one does,
//! so these tests are about the language and the logic-thread path: the name
//! resolves to the element, the declaration decides what exists, the call runs
//! between frames, and its answer reaches the arm that asked for it.

use std::sync::atomic::{AtomicBool, Ordering};

use byard_compiler::interp::eval::{Interpreter, RenderNode};
use byard_compiler::parser::parse;
use byard_core::bridge::HostValue;
use byard_core::frame::RenderFrame;
use byard_core::render::{
    Layout, NativeCommand, NativePropType, NativeProps, NativeView, NativeViewInfo, NativeViewMeta,
    RenderCtx,
};

/// Set while the interpreter's `render` runs, so a command can prove it did
/// not run inside one.
static IN_RENDER: AtomicBool = AtomicBool::new(false);

#[derive(Default)]
struct Panel {
    renders: u32,
}

impl NativeProps for Panel {}

impl NativeView for Panel {
    fn render(&mut self, _layout: Layout, _cx: &mut RenderCtx<'_>) {
        self.renders += 1;
    }

    fn commands() -> &'static [NativeCommand]
    where
        Self: Sized,
    {
        &[
            NativeCommand {
                name: "ping",
                args: &[],
                returns: Some(NativePropType::Str),
            },
            NativeCommand {
                name: "add",
                args: &[NativePropType::Int],
                returns: Some(NativePropType::Int),
            },
            NativeCommand {
                name: "fail",
                args: &[],
                returns: None,
            },
            NativeCommand {
                name: "echo",
                args: &[NativePropType::Float],
                returns: Some(NativePropType::Float),
            },
        ]
    }

    fn invoke_command(&mut self, name: &str, args: Vec<HostValue>) -> Result<HostValue, HostValue> {
        assert!(
            !IN_RENDER.load(Ordering::SeqCst),
            "a command must never run inside render"
        );
        match name {
            "ping" => Ok(HostValue::Str("pong".into())),
            "add" => match args.first() {
                Some(HostValue::Int(n)) => Ok(HostValue::Int(n + 1)),
                _ => Ok(HostValue::Int(0)),
            },
            "echo" => Ok(args.into_iter().next().unwrap_or(HostValue::Unit)),
            "fail" => Err(HostValue::Record(vec![
                ("kind".into(), HostValue::Str("boom".into())),
                ("message".into(), HostValue::Str("it broke".into())),
            ])),
            other => Err(HostValue::Record(vec![
                ("kind".into(), HostValue::Str("unknown_command".into())),
                (
                    "message".into(),
                    HostValue::Str(format!("no command {other}")),
                ),
            ])),
        }
    }
}

impl NativeViewMeta for Panel {
    const INFO: NativeViewInfo = NativeViewInfo {
        name: "CommandPanel",
        props: &[],
        events: &[],
        commands: &[],
    };

    fn create() -> Box<dyn NativeView> {
        Box::new(Self::default())
    }
}

/// One command test at a time: [`IN_RENDER`] is process-wide, and so is the
/// registry.
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn registered() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        byard_core::render::registry::register::<Panel>();
    });
}

/// Lowers and renders one view, then taps at `at` and runs the tick that
/// applies the command, drawing again. Returns the interpreter and the text
/// of the final frame.
fn tap(source: &str, at: (f32, f32)) -> (Interpreter, Vec<String>) {
    send(source, &[byard_core::platform::EventKind::Tap], at)
}

/// [`tap`] with the events of `kinds` sent at `at`, one by one, in place of one
/// tap.
fn send(
    source: &str,
    kinds: &[byard_core::platform::EventKind],
    at: (f32, f32),
) -> (Interpreter, Vec<String>) {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    registered();
    let parsed = parse(source);
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    let mut interp = Interpreter::new();
    interp.load_views(&parsed.views);
    let known: Vec<&str> = parsed.views.iter().map(|v| v.name.as_str()).collect();
    let tree = interp.lower_view(&parsed.views[0], &known);
    interp.tick();
    let mut frame = RenderFrame::new();
    rendered(&mut interp, &tree, &mut frame);

    for (kind, time_ms) in kinds.iter().zip(1..) {
        interp.dispatch_events(&[byard_core::InputEvent {
            kind: *kind,
            pos: at,
            time_ms,
            ..byard_core::InputEvent::default()
        }]);
        interp.tick();
        frame = RenderFrame::new();
        rendered(&mut interp, &tree, &mut frame);
    }
    let texts = frame.texts().iter().map(|t| t.text.clone()).collect();
    (interp, texts)
}

/// Draws one frame with [`IN_RENDER`] held, the flag a command asserts against:
/// a command that ran inside the render call would see it set.
fn rendered(interp: &mut Interpreter, tree: &[RenderNode], frame: &mut RenderFrame) {
    IN_RENDER.store(true, Ordering::SeqCst);
    interp.render(tree, frame, 400.0, 300.0);
    IN_RENDER.store(false, Ordering::SeqCst);
}

/// A view with `decls` at its top and `body` in a fixed-size column, so a tap
/// coordinate is known.
fn program(decls: &str, body: &str) -> String {
    format!("View Main() {{\n{decls}\n    Column #[width: 400, height: 300] {{\n{body}\n    }}\n}}")
}

/// The button is the first child, so it is at the top-left.
const ON_BUTTON: (f32, f32) = (50.0, 20.0);

/// Declarations, a button that runs `action`, and the panel it talks to. The
/// panel is written after the button on purpose: a command resolves its name
/// through the view's declarations, so the element does not have to be first.
fn with_panel(decls: &str, action: &str) -> String {
    program(
        decls,
        &format!(
            r"        Box #[width: 100, height: 40, bg: 0x333333] => {action}
        CommandPanel #[width: 100, height: 50] as panel"
        ),
    )
}

fn texts(src: &str) -> Vec<String> {
    tap(src, ON_BUTTON).1
}

#[test]
fn a_command_return_value_reaches_the_ok_arm_in_the_same_tick() {
    let found = texts(&with_panel(
        r#"var answer = ""
        Text("{answer}")"#,
        r"panel.ping() ok s => { answer = s }",
    ));
    assert_eq!(found, ["pong"], "the arm ran and the frame shows its write");
}

#[test]
fn a_command_with_arguments_gets_them_converted() {
    let found = texts(&with_panel(
        r#"var answer = 0
        Text("{answer}")"#,
        r"panel.add(41) ok n => { answer = n }",
    ));
    assert_eq!(found, ["42"]);
}

#[test]
fn a_command_given_a_payload_field_receives_its_value() {
    // The arguments used to be lowered without the handler's payload, so
    // `e.x` reached the command as `Unit`.
    let source = program(
        r#"var answer = -1.0
        Text("{answer}")"#,
        r"        Box #[width: 100, height: 40, bg: 0x333333,
              pointer_down(e) => panel.echo(e.x) ok n => { answer = n }]
        CommandPanel #[width: 100, height: 50] as panel",
    );
    let (interp, found) = send(
        &source,
        &[byard_core::platform::EventKind::PointerDown],
        ON_BUTTON,
    );
    assert!(interp.errors().is_empty(), "{:?}", interp.errors());
    assert_eq!(found, ["50"], "the command was given the press's x");
}

#[test]
fn a_command_error_reaches_err_with_its_kind_and_message() {
    let found = texts(&with_panel(
        r#"var answer = ""
        Text(answer)"#,
        r#"panel.fail() err e => { answer = "{e.kind}: {e.message}" }"#,
    ));
    assert_eq!(found, ["boom: it broke"]);
}

#[test]
fn a_command_on_an_element_that_is_not_mounted_is_an_err_reply() {
    let found = texts(&program(
        r#"    var shown = false
    var answer = """#,
        r#"        Box #[width: 100, height: 40, bg: 0x333333] =>
            panel.ping() ok s => { answer = s } err e => { answer = e.kind }
        when shown { CommandPanel as panel }
        Text("{answer}")"#,
    ));
    // The `when` branch never lowered, so the name has no instance.
    assert_eq!(found, ["not_mounted"]);
}

#[test]
fn a_command_reaches_an_element_shown_after_its_action_was_read() {
    let source = program(
        r#"    var shown = false
    var answer = """#,
        r#"        Box #[width: 100, height: 40, bg: 0x333333] => {
            if shown { panel.ping() ok s => { answer = s } err e => { answer = e.kind } }
            shown = true
        }
        when shown { CommandPanel #[width: 100, height: 50] as panel }
        Text("{answer}")"#,
    );
    let tap = byard_core::platform::EventKind::Tap;
    let (_, found) = send(&source, &[tap, tap], ON_BUTTON);
    assert_eq!(found, ["pong"]);
}

#[test]
fn a_command_reaches_an_element_of_a_window() {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    registered();
    let source = r#"View Main() {
    var answer = ""
    Window #[title: answer, width: 300, height: 200] {
        Column {
            Box #[width: 100, height: 40, bg: 0x333333] =>
                panel.ping() ok s => { answer = s } err e => { answer = e.kind }
            CommandPanel #[width: 100, height: 50] as panel
        }
    }
}"#;
    let parsed = parse(source);
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    let relay = byard_core::relay::Relay::new().expect("relay");
    let mut interp = Interpreter::new();
    interp.enable_surfaces();
    interp.load_views(&parsed.views);
    let tree = interp.lower_view(&parsed.views[0], &["Main"]);
    interp.tick();
    interp.render_surfaces_to(&tree, &relay);
    let window = interp.surface_ids()[0];
    interp.dispatch_events(&[byard_core::InputEvent {
        surface: window,
        kind: byard_core::platform::EventKind::Tap,
        pos: ON_BUTTON,
        ..byard_core::InputEvent::default()
    }]);
    interp.tick();
    interp.render_surfaces_to(&tree, &relay);
    let title = interp.surface_spec(window).map(|spec| spec.title.as_str());
    assert_eq!(title, Some("pong"));
}

#[test]
fn a_command_from_a_mount_effect_runs_after_the_frame_not_in_it() {
    let found = texts(&program(
        r#"    var answer = ""
    Text("{answer}")"#,
        r"        CommandPanel #[width: 100, height: 50] as panel
        on mount => panel.ping() ok s => { answer = s }",
    ));
    // The effect ran inside the first render; the command ran in the next
    // tick, and its arm by then.
    assert_eq!(found, ["pong"]);
}

#[test]
fn a_handle_passed_to_a_command_is_reported() {
    let (interp, _) = tap(
        &with_panel(
            r"fn helper(n: Int) => n
        var answer = 0",
            r"panel.add(helper)",
        ),
        ON_BUTTON,
    );
    assert!(
        interp
            .errors()
            .iter()
            .any(|e| e.kind() == "NonDataCommandArg"),
        "{:?}",
        interp.errors()
    );
}

#[test]
fn an_unknown_command_is_reported_with_the_nearest_one() {
    let (interp, _) = tap(&with_panel("var answer = 0", r"panel.pong()"), ON_BUTTON);
    let errors = interp.errors();
    assert!(
        errors.iter().any(|e| {
            e.kind() == "UnknownCommand"
                && matches!(e, byard_compiler::CompileError::UnknownCommand { hint: Some(h), .. } if h == "ping")
        }),
        "{errors:?}"
    );
}

#[test]
fn a_wrong_argument_count_is_reported() {
    let (interp, _) = tap(&with_panel("var answer = 0", r"panel.add()"), ON_BUTTON);
    assert!(
        interp.errors().iter().any(|e| e.kind() == "ArityMismatch"),
        "{:?}",
        interp.errors()
    );
}

#[test]
fn a_wrong_argument_type_is_reported() {
    let (interp, _) = tap(
        &with_panel("var answer = 0", r#"panel.add("many")"#),
        ON_BUTTON,
    );
    assert!(
        interp
            .errors()
            .iter()
            .any(|e| e.kind() == "CommandArgumentTypeMismatch"),
        "{:?}",
        interp.errors()
    );
}

#[test]
fn a_call_through_a_name_that_is_not_a_native_view_is_reported() {
    let (interp, _) = tap(
        &program(
            "",
            r#"        Box #[width: 100, height: 40, bg: 0x333333] => label.ping()
        Text("x") as label"#,
        ),
        ON_BUTTON,
    );
    assert!(
        interp
            .errors()
            .iter()
            .any(|e| e.kind() == "NotACommandTarget"),
        "{:?}",
        interp.errors()
    );
}

#[test]
fn a_command_in_a_value_position_is_an_effect_error() {
    // A prop is a value a pull re-reads, so a command may not be lowered there.
    let (interp, _) = tap(
        &program(
            "",
            r"        Box #[width: panel.ping()] {}
        CommandPanel as panel",
        ),
        ON_BUTTON,
    );
    assert!(
        interp
            .errors()
            .iter()
            .any(|e| e.kind() == "EffectInPureContext"),
        "{:?}",
        interp.errors()
    );
}

#[test]
fn a_command_written_with_each_is_not_a_stream() {
    let (interp, _) = tap(
        &with_panel("var answer = 0", r"panel.ping() each p => { answer = p }"),
        ON_BUTTON,
    );
    assert!(
        interp.errors().iter().any(|e| e.kind() == "NotAStream"),
        "{:?}",
        interp.errors()
    );
}
