//! Element `cursor:` attribute, defaults, hit-testing and native view cursor
//! tests (RFC-0073 §4).

use byard_compiler::diagnostics::CompileError;
use byard_compiler::interp::eval::Interpreter;
use byard_compiler::parser::parse;
use byard_core::SurfaceId;
use byard_core::frame::RenderFrame;
use byard_core::platform::{CursorIcon, EventKind, InputEvent, KeyModifiers};
use byard_core::render::{
    Event as ViewEvent, EventCtx, Handled, Layout, NativeProps, NativeView, NativeViewInfo,
    NativeViewMeta, RenderCtx,
};

fn compile_and_lower(src: &str) -> (Interpreter, Vec<byard_compiler::interp::eval::RenderNode>) {
    let parsed = parse(src);
    assert!(
        parsed.errors.is_empty(),
        "parse errors: {:?}",
        parsed.errors
    );
    let mut interp = Interpreter::new();
    interp.load_views(&parsed.views);
    let known: Vec<&str> = parsed.views.iter().map(|v| v.name.as_str()).collect();
    let tree = interp.lower_view(&parsed.views[0], &known);
    assert!(
        interp.errors().is_empty(),
        "lower errors: {:?}",
        interp.errors()
    );
    (interp, tree)
}

fn pointer_event(kind: EventKind, pos: (f32, f32), time_ms: u64) -> InputEvent {
    InputEvent {
        surface: SurfaceId::MAIN,
        kind,
        pos,
        delta: (0.0, 0.0),
        payload: None,
        time_ms,
        mods: KeyModifiers::default(),
        ..Default::default()
    }
}

fn wheel_event(pos: (f32, f32), dy: f32, time_ms: u64) -> InputEvent {
    InputEvent {
        surface: SurfaceId::MAIN,
        kind: EventKind::Wheel,
        pos,
        delta: (0.0, dy),
        payload: None,
        time_ms,
        mods: KeyModifiers::default(),
        ..Default::default()
    }
}

fn step(
    interp: &mut Interpreter,
    tree: &[byard_compiler::interp::eval::RenderNode],
    events: &[InputEvent],
) -> CursorIcon {
    if !events.is_empty() {
        interp.dispatch_events(events);
        interp.tick();
    }
    let mut frame = RenderFrame::new();
    interp.render(tree, &mut frame, 400.0, 300.0);
    frame.pointer_cursor()
}

#[test]
fn cursor_attribute_accepts_every_keyword_and_rejects_unknown_with_hint() {
    for &kw in &CursorIcon::KEYWORDS {
        let src = format!("View Main() {{ Box #[width: 40, height: 40, cursor: {kw}] }}");
        let _ = compile_and_lower(&src);
    }

    // Accepted on diverse element kinds: Text, Button, TextField, Image, Canvas, ScrollView, Overlay.
    let multi_src = r#"
        View Main() {
            Column #[cursor: default] {
                Text("link") #[cursor: pointer]
                Button("Go") #[cursor: pointer]
                TextField #[cursor: vertical_text]
                Canvas #[width: 20, height: 20, cursor: crosshair] {}
                ScrollView #[width: 100, height: 50, cursor: grab] {
                    Box #[width: 100, height: 100]
                }
                Overlay #[modal: false, cursor: alias] {
                    Box #[width: 20, height: 20]
                }
            }
        }
    "#;
    let _ = compile_and_lower(multi_src);

    // Invalid keyword produces AttributeTypeMismatch with a closest-match suggestion.
    let bad = "View Main() { Box #[width: 40, height: 40, cursor: pointr] }";
    let parsed = parse(bad);
    let mut interp = Interpreter::new();
    interp.load_views(&parsed.views);
    let known: Vec<&str> = parsed.views.iter().map(|v| v.name.as_str()).collect();
    let _ = interp.lower_view(&parsed.views[0], &known);
    assert!(
        interp.errors().iter().any(|e| matches!(
            e,
            CompileError::AttributeTypeMismatch { expected, .. } if expected.contains("pointer")
        )),
        "expected AttributeTypeMismatch hinting `pointer`, got: {:?}",
        interp.errors()
    );
}

#[test]
fn cursor_is_reactive_to_ternary_and_var_changes() {
    let src = r#"
        View Main() {
            var busy = false
            var custom = "grab"
            Column {
                Box #[width: 100, height: 50, cursor: busy ? wait : pointer, tap => busy = !busy]
                Box #[width: 100, height: 50, cursor: custom, tap => custom = "zoom_in"]
            }
        }
    "#;
    let (mut interp, tree) = compile_and_lower(src);
    let _ = step(&mut interp, &tree, &[]);

    assert_eq!(
        step(
            &mut interp,
            &tree,
            &[pointer_event(EventKind::PointerMove, (50.0, 25.0), 1)]
        ),
        CursorIcon::Pointer
    );

    // Tap toggles `busy = true` under the still pointer -> cursor becomes Wait.
    let _ = step(
        &mut interp,
        &tree,
        &[
            pointer_event(EventKind::PointerDown, (50.0, 25.0), 10),
            pointer_event(EventKind::PointerUp, (50.0, 25.0), 20),
        ],
    );
    assert_eq!(step(&mut interp, &tree, &[]), CursorIcon::Wait);

    // Second box uses a bound `var` string.
    assert_eq!(
        step(
            &mut interp,
            &tree,
            &[pointer_event(EventKind::PointerMove, (50.0, 75.0), 30)]
        ),
        CursorIcon::Grab
    );
    let _ = step(
        &mut interp,
        &tree,
        &[
            pointer_event(EventKind::PointerDown, (50.0, 75.0), 40),
            pointer_event(EventKind::PointerUp, (50.0, 75.0), 50),
        ],
    );
    assert_eq!(step(&mut interp, &tree, &[]), CursorIcon::ZoomIn);
}

#[test]
fn text_field_defaults_to_text_and_disabled_shows_own_or_default() {
    let src = r"
        View Main() {
            Column #[cursor: pointer] {
                TextField #[width: 120, height: 30]
                TextField #[width: 120, height: 30, disabled: true]
                TextField #[width: 120, height: 30, disabled: true, cursor: not_allowed]
                Box #[width: 120, height: 30, disabled: true]
                Box #[width: 120, height: 30, disabled: true, cursor: help]
                Box #[width: 120, height: 30]
            }
        }
    ";
    let (mut interp, tree) = compile_and_lower(src);
    let _ = step(&mut interp, &tree, &[]);

    // 1. Enabled TextField -> Text
    assert_eq!(
        step(
            &mut interp,
            &tree,
            &[pointer_event(EventKind::PointerMove, (40.0, 15.0), 1)]
        ),
        CursorIcon::Text
    );
    // 2. Disabled TextField without cursor -> Default (neither Text nor parent's Pointer)
    assert_eq!(
        step(
            &mut interp,
            &tree,
            &[pointer_event(EventKind::PointerMove, (40.0, 45.0), 2)]
        ),
        CursorIcon::Default
    );
    // 3. Disabled TextField with explicit cursor -> NotAllowed
    assert_eq!(
        step(
            &mut interp,
            &tree,
            &[pointer_event(EventKind::PointerMove, (40.0, 75.0), 3)]
        ),
        CursorIcon::NotAllowed
    );
    // 4. Disabled Box inside pointer parent without cursor -> Default
    assert_eq!(
        step(
            &mut interp,
            &tree,
            &[pointer_event(EventKind::PointerMove, (40.0, 105.0), 4)]
        ),
        CursorIcon::Default
    );
    // 5. Disabled Box with explicit cursor -> Help
    assert_eq!(
        step(
            &mut interp,
            &tree,
            &[pointer_event(EventKind::PointerMove, (40.0, 135.0), 5)]
        ),
        CursorIcon::Help
    );
    // 6. Enabled Box without cursor inside pointer parent -> inherits Pointer
    assert_eq!(
        step(
            &mut interp,
            &tree,
            &[pointer_event(EventKind::PointerMove, (40.0, 165.0), 6)]
        ),
        CursorIcon::Pointer
    );
}

#[test]
fn cursor_follows_topmost_hit_element_including_overlay_and_scroll_view() {
    let src = r"
        View Main() {
            var show_modal = false
            var off = 0.0
            Column {
                ScrollView #[width: 120, height: 40, offset.y: off] {
                    Column {
                        Box #[width: 120, height: 40, cursor: pointer]
                        Box #[width: 120, height: 40, cursor: crosshair]
                    }
                }
                Box #[width: 120, height: 40, cursor: move, tap => show_modal = true]
                when show_modal {
                    Overlay #[modal: true] {
                        Box #[width: 60, height: 40, cursor: help]
                    }
                }
            }
        }
    ";
    let (mut interp, tree) = compile_and_lower(src);
    let _ = step(&mut interp, &tree, &[]);

    // Top item in ScrollView is visible at y=20 -> Pointer.
    assert_eq!(
        step(
            &mut interp,
            &tree,
            &[pointer_event(EventKind::PointerMove, (30.0, 20.0), 1)]
        ),
        CursorIcon::Pointer
    );
    // Below ScrollView (y=60) is the Move box, NOT the clipped second ScrollView item!
    assert_eq!(
        step(
            &mut interp,
            &tree,
            &[pointer_event(EventKind::PointerMove, (30.0, 60.0), 2)]
        ),
        CursorIcon::Move
    );
    // Move back into ScrollView at y=20, then wheel-scroll down without moving pointer.
    assert_eq!(
        step(
            &mut interp,
            &tree,
            &[pointer_event(EventKind::PointerMove, (30.0, 20.0), 3)]
        ),
        CursorIcon::Pointer
    );
    assert_eq!(
        step(&mut interp, &tree, &[wheel_event((30.0, 20.0), -2.0, 4)]),
        CursorIcon::Crosshair,
        "scrolling under a still pointer must resolve the newly exposed item's cursor"
    );

    // Tap the Move box to open the modal Overlay.
    let _ = step(
        &mut interp,
        &tree,
        &[
            pointer_event(EventKind::PointerDown, (30.0, 60.0), 10),
            pointer_event(EventKind::PointerUp, (30.0, 60.0), 20),
        ],
    );
    let _ = step(&mut interp, &tree, &[]);

    // Inside the modal overlay's box (0..60, 0..40) -> Help.
    assert_eq!(
        step(
            &mut interp,
            &tree,
            &[pointer_event(EventKind::PointerMove, (20.0, 20.0), 30)]
        ),
        CursorIcon::Help
    );
    // On the modal scrim over the Move box (30, 60) -> Default (modal floor blocks Move).
    assert_eq!(
        step(
            &mut interp,
            &tree,
            &[pointer_event(EventKind::PointerMove, (30.0, 60.0), 40)]
        ),
        CursorIcon::Default
    );
}

#[test]
fn pressed_element_keeps_its_cursor_while_dragging_outside_until_release() {
    let src = r"
        View Main() {
            Column {
                Box #[width: 80, height: 80, cursor: grab] {
                    on pressed { cursor: grabbing }
                }
                Box #[width: 80, height: 80, cursor: pointer]
            }
        }
    ";
    let (mut interp, tree) = compile_and_lower(src);
    let _ = step(&mut interp, &tree, &[]);

    assert_eq!(
        step(
            &mut interp,
            &tree,
            &[pointer_event(EventKind::PointerMove, (40.0, 40.0), 1)]
        ),
        CursorIcon::Grab
    );
    // Press down on the grab box -> switches to Grabbing.
    assert_eq!(
        step(
            &mut interp,
            &tree,
            &[pointer_event(EventKind::PointerDown, (40.0, 40.0), 10)]
        ),
        CursorIcon::Grabbing
    );
    // Drag outside onto the pointer box -> stays Grabbing while held.
    assert_eq!(
        step(
            &mut interp,
            &tree,
            &[pointer_event(EventKind::PointerMove, (40.0, 120.0), 20)]
        ),
        CursorIcon::Grabbing
    );
    // Release over the pointer box -> resolves to Pointer.
    assert_eq!(
        step(
            &mut interp,
            &tree,
            &[pointer_event(EventKind::PointerUp, (40.0, 120.0), 30)]
        ),
        CursorIcon::Pointer
    );
}

#[test]
fn layout_change_under_a_still_pointer_updates_cursor() {
    let src = r"
        View Main() {
            var expanded = false
            Column {
                when expanded {
                    Box #[width: 100, height: 60, cursor: resize_ns]
                }
                Box #[width: 100, height: 60, cursor: pointer, tap => expanded = true]
            }
        }
    ";
    let (mut interp, tree) = compile_and_lower(src);
    let _ = step(&mut interp, &tree, &[]);

    // Pointer sits at (50, 30) over the Pointer box, taps it -> ResizeNs box inserts above it!
    assert_eq!(
        step(
            &mut interp,
            &tree,
            &[pointer_event(EventKind::PointerMove, (50.0, 30.0), 1)]
        ),
        CursorIcon::Pointer
    );
    let _ = step(
        &mut interp,
        &tree,
        &[
            pointer_event(EventKind::PointerDown, (50.0, 30.0), 10),
            pointer_event(EventKind::PointerUp, (50.0, 30.0), 20),
        ],
    );
    // Without moving the pointer, the cursor updates to ResizeNs.
    assert_eq!(step(&mut interp, &tree, &[]), CursorIcon::ResizeNs);
}

#[derive(Default)]
struct CursorProbeView;

impl NativeProps for CursorProbeView {}

impl NativeView for CursorProbeView {
    fn render(&mut self, _layout: Layout, _cx: &mut RenderCtx<'_>) {}

    fn on_event(&mut self, event: &ViewEvent, _layout: Layout, cx: &mut EventCtx) -> Handled {
        if event.kind == EventKind::PointerMove {
            if event.local.0 < 50.0 {
                cx.set_cursor(CursorIcon::Crosshair);
            } else {
                cx.set_cursor(CursorIcon::ZoomIn);
            }
            return Handled::Yes;
        }
        Handled::No
    }
}

impl NativeViewMeta for CursorProbeView {
    const INFO: NativeViewInfo = NativeViewInfo {
        name: "CursorProbeView",
        props: &[],
        events: &[],
        commands: &[],
    };

    fn create() -> Box<dyn NativeView> {
        Box::new(Self)
    }
}

#[test]
fn native_view_sets_cursor_from_on_event_while_pointer_is_over_view() {
    byard_core::render::registry::register::<CursorProbeView>();

    let src = r"
        View Main() {
            Column {
                CursorProbeView #[width: 100, height: 60]
                Box #[width: 100, height: 60, cursor: pointer]
            }
        }
    ";
    let (mut interp, tree) = compile_and_lower(src);
    let _ = step(&mut interp, &tree, &[]);

    // Left half of native view -> Crosshair.
    assert_eq!(
        step(
            &mut interp,
            &tree,
            &[pointer_event(EventKind::PointerMove, (20.0, 30.0), 1)]
        ),
        CursorIcon::Crosshair
    );
    // Right half of native view -> ZoomIn.
    assert_eq!(
        step(
            &mut interp,
            &tree,
            &[pointer_event(EventKind::PointerMove, (80.0, 30.0), 2)]
        ),
        CursorIcon::ZoomIn
    );
    // Leaving the native view onto the box below -> Pointer.
    assert_eq!(
        step(
            &mut interp,
            &tree,
            &[pointer_event(EventKind::PointerMove, (50.0, 90.0), 3)]
        ),
        CursorIcon::Pointer
    );
    // Leaving all elements -> Default.
    assert_eq!(
        step(
            &mut interp,
            &tree,
            &[pointer_event(EventKind::PointerMove, (250.0, 250.0), 4)]
        ),
        CursorIcon::Default
    );
}

/// Says a cursor as it draws, by how many times it has.
#[derive(Default)]
struct CursorDrawerView {
    drawn: usize,
}

impl NativeProps for CursorDrawerView {}

impl NativeView for CursorDrawerView {
    fn render(&mut self, _layout: Layout, cx: &mut RenderCtx<'_>) {
        let icons = [CursorIcon::Wait, CursorIcon::None];
        if let Some(icon) = icons.get(self.drawn) {
            cx.set_cursor(*icon);
        }
        self.drawn += 1;
    }
}

impl NativeViewMeta for CursorDrawerView {
    const INFO: NativeViewInfo = NativeViewInfo {
        name: "CursorDrawerView",
        props: &[],
        events: &[],
        commands: &[],
    };

    fn create() -> Box<dyn NativeView> {
        Box::new(Self::default())
    }
}

#[test]
fn native_view_sets_cursor_as_it_draws_under_a_pointer_that_is_still() {
    byard_core::render::registry::register::<CursorDrawerView>();

    let (mut interp, tree) =
        compile_and_lower("View Main() { CursorDrawerView #[width: 100, height: 60] }");
    let to = pointer_event(EventKind::PointerMove, (20.0, 30.0), 1);
    assert_eq!(step(&mut interp, &tree, &[to]), CursorIcon::Wait);
    assert_eq!(step(&mut interp, &tree, &[]), CursorIcon::None);
    // One that says nothing keeps what it said.
    assert_eq!(step(&mut interp, &tree, &[]), CursorIcon::None);
}

#[test]
fn dynamic_cursor_expression_rejects_unknown_keyword_with_hint() {
    let src = r#"
        View Main() {
            var bad_cursor = "pointr"
            Box #[width: 40, height: 40, cursor: bad_cursor]
        }
    "#;
    let (mut interp, tree) = compile_and_lower(src);
    let _ = step(&mut interp, &tree, &[]);
    assert!(
        interp.errors().iter().any(|e| matches!(
            e,
            CompileError::AttributeTypeMismatch { expected, .. }
                if expected.contains("pointer") && expected.contains("pointr")
        )),
        "expected AttributeTypeMismatch hinting `pointer` for runtime `pointr`, got: {:?}",
        interp.errors()
    );
}
