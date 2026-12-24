use super::*;
use crate::parser::ast::ElementNode;
use crate::parser::parse;

mod animation;
mod canvas;
mod colour_motion;
mod controls;
mod fusion;
mod instance;
mod layout;
mod light;
mod lowering;
mod overlay;
mod paint;
mod platform_views;
mod props;
mod retire;
mod scroll;
mod states;

fn element(m: &Member) -> &ElementNode {
    match m {
        Member::Element(e) => e,
        _ => panic!("expected element"),
    }
}

// ── user-view registry & call-site recognition ──────────────────

/// Loads a multi-view file and lowers the named view to a render tree.
/// The linear value of an sRGB byte, for tests that identify a primitive by the
/// colour it was written with.
///
/// A colour literal is written encoded (`0x5B8DEF` is what the design tool
/// says) and reaches the frame decoded, because everything past the compiler
/// blends in linear light. A test comparing against `byte / 255` is comparing
/// the two spaces, which is exactly the mistake the double-encoding hid.
fn linear(byte: u8) -> f32 {
    crate::interp::intrinsics::srgb_to_linear(f32::from(byte) / 255.0)
}

/// Lowers the view `V` of `src` under `theme`.
fn lower_themed(src: &str, theme: crate::interp::theme::Theme) -> (Interpreter, Vec<RenderNode>) {
    lower_with(src, "V", Some(theme))
}

fn lower_named(src: &str, name: &str) -> (Interpreter, Vec<RenderNode>) {
    lower_with(src, name, None)
}

fn lower_with(
    src: &str,
    name: &str,
    theme: Option<crate::interp::theme::Theme>,
) -> (Interpreter, Vec<RenderNode>) {
    let parsed = parse(src);
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    let mut interp = Interpreter::new();
    if let Some(theme) = theme {
        interp.set_theme(theme);
    }
    interp.load_views(&parsed.views);
    let known: Vec<&str> = parsed.views.iter().map(|v| v.name.as_str()).collect();
    let view = parsed
        .views
        .iter()
        .find(|v| v.name.as_str() == name)
        .unwrap();
    let tree = interp.lower_view(view, &known);
    (interp, tree)
}

fn pointer(
    kind: byard_core::platform::EventKind,
    x: f32,
    y: f32,
    t: u64,
) -> byard_core::platform::InputEvent {
    byard_core::platform::InputEvent {
        surface: byard_core::SurfaceId::MAIN,
        kind,
        pos: (x, y),
        delta: (0.0, 0.0),
        payload: None,
        time_ms: t,
        mods: byard_core::KeyModifiers::default(),
        ..byard_core::InputEvent::default()
    }
}
