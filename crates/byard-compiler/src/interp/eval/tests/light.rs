//! The light of an edge (RFC-0085): what it holds at rest and how it answers a
//! hand.

use super::*;
use byard_core::frame::RenderFrame;
use byard_core::light::{Light, LightLook};
use byard_core::platform::EventKind as K;

fn start(src: &str) -> (Interpreter, Vec<RenderNode>) {
    let (mut interp, tree) = lower_named(src, "V");
    assert!(interp.errors().is_empty(), "{:?}", interp.errors());
    interp.set_now_ms(0);
    interp.tick();
    (interp, tree)
}

fn at(interp: &mut Interpreter, tree: &[RenderNode], ms: u32) -> RenderFrame {
    interp.set_now_ms(ms);
    let mut frame = RenderFrame::new();
    interp.render(tree, &mut frame, 400.0, 300.0);
    frame
}

fn only(frame: &RenderFrame) -> Light {
    assert_eq!(frame.lights().len(), 1, "{:?}", frame.lights());
    frame.lights()[0]
}

const HAND: &str = "View V() {
        Box #[bg: 0x191E26, width: 200, height: 100, radius: 20, hand_light: true, tap => {}] {}
    }";

#[test]
fn a_light_takes_the_shape_of_its_element_and_sits_over_its_background() {
    let (mut interp, tree) = start(
        "View V() {
            Box #[bg: 0x193959, light: 0x2E9BFF, width: 200, height: 100, radius: 20] {}
        }",
    );
    let frame = at(&mut interp, &tree, 10);
    let light = only(&frame);
    assert_eq!(light.look, LightLook::Lit);
    assert!((light.color[3] - 1.0).abs() < 1e-6);
    let entry = frame
        .decorated()
        .iter()
        .find(|d| d.light.is_some())
        .unwrap();
    assert_eq!(entry.base.rect, [0.0, 0.0, 200.0, 100.0]);
    assert_eq!(entry.base.radii, [20.0; 4]);
    let i = frame
        .decorated()
        .iter()
        .position(|d| d.light.is_some())
        .unwrap();
    assert!(
        frame.decorated_depths()[i] < frame.solid_depths()[0],
        "nearer than the background"
    );
    assert!(
        !interp.has_active_animations(),
        "at rest it asks for no frame"
    );
}

#[test]
fn a_light_with_no_alpha_paints_nothing() {
    let (mut interp, tree) = start(
        "View V() {
            Box #[bg: 0x193959, light: (0x2E9BFF).alpha(0.0), width: 200, height: 100] {}
        }",
    );
    assert_eq!(at(&mut interp, &tree, 10).lights(), []);
}

#[test]
fn a_light_gathers_where_it_is_told() {
    let (mut interp, tree) = start(
        "View V() {
            Box #[light: 0x2E9BFF, light_at: (0.75, 0.5), light_reach: (40, 60),
                  width: 200, height: 100] {}
        }",
    );
    let light = only(&at(&mut interp, &tree, 10));
    assert_eq!(light.look, LightLook::Gathered);
    assert_eq!(light.at, [50.0, 0.0], "from the centre");
    assert_eq!(light.reach, [40.0, 60.0]);
}

#[test]
fn an_edge_answers_the_pointer_near_it_and_lets_go() {
    let (mut interp, tree) = start(HAND);
    assert!(
        at(&mut interp, &tree, 10).lights().is_empty(),
        "no hand yet"
    );

    // Outside the box, 22 px from its right edge: half of the reach.
    interp.dispatch_events(&[pointer(K::PointerMove, 222.0, 50.0, 20)]);
    let _ = at(&mut interp, &tree, 20);
    assert!(interp.has_active_animations(), "it fades in");
    let light = only(&at(&mut interp, &tree, 400));
    assert_eq!(light.hand, [122.0, 0.0]);
    assert!((light.heat - 0.575).abs() < 0.01, "{}", light.heat);
    assert!(
        !interp.has_active_animations(),
        "a still pointer costs no frame"
    );

    interp.dispatch_events(&[pointer(K::PointerMove, 390.0, 290.0, 410)]);
    let _ = at(&mut interp, &tree, 410);
    let _ = at(&mut interp, &tree, 800);
    assert_eq!(at(&mut interp, &tree, 810).lights(), []);
    assert!(interp.hand_lights.is_empty(), "and it is forgotten");
}

#[test]
fn a_press_runs_once_and_goes_out() {
    let (mut interp, tree) = start(HAND);
    let _ = at(&mut interp, &tree, 0);
    interp.dispatch_events(&[pointer(K::PointerDown, 30.0, 40.0, 10)]);
    let first = only(&at(&mut interp, &tree, 10));
    assert_eq!(first.press, [-70.0, -10.0], "from where the finger is");
    assert!((first.press_alpha - 1.0).abs() < 1e-3);
    let later = only(&at(&mut interp, &tree, 300));
    assert!(later.run > first.run);
    // Still held: the light has run its course and does not start again.
    let held = only(&at(&mut interp, &tree, 1000));
    assert!(held.press_alpha.abs() < f32::EPSILON);
}

#[test]
fn the_keyboard_s_focus_lights_the_whole_edge() {
    let (mut interp, tree) = start(
        "View V() {
            Box #[bg: 0x191E26, width: 200, height: 100, hand_light: true, a11y_role: button,
                  a11y_label: \"Go\", tap => {}] {}
        }",
    );
    let _ = at(&mut interp, &tree, 0);
    let mut tab = pointer(K::KeyDown, 0.0, 0.0, 10);
    tab.payload = Some(byard_core::platform::InputPayload::Key("Tab".to_string()));
    interp.dispatch_events(&[tab]);
    let light = only(&at(&mut interp, &tree, 20));
    assert!((light.ring - 1.0).abs() < f32::EPSILON);
}

#[test]
fn a_look_can_be_chosen_by_a_condition() {
    for (glass, look) in [("true", LightLook::Clear), ("false", LightLook::Lit)] {
        let (mut interp, tree) = start(&format!(
            "View V() {{
                Box #[light: 0x2E9BFF, light_look: {glass} ? clear : lit, width: 200, height: 100] {{}}
            }}"
        ));
        assert_eq!(only(&at(&mut interp, &tree, 10)).look, look);
    }
}

const WORKING: &str = "View V() {
        var on = true
        Box #[bg: 0x07090D, width: 200, height: 100, aurora: on, aurora_light: 3] {}
    }";

#[test]
fn an_aurora_comes_up_stays_and_goes_out() {
    let (mut interp, tree) = start(WORKING);
    assert!(
        at(&mut interp, &tree, 0).lights().is_empty(),
        "it starts out"
    );
    let up = only(&at(&mut interp, &tree, 2000));
    assert_eq!(up.look, LightLook::Aurora);
    assert!(up.color[3] > 0.99, "{:?}", up.color);
    // It starts at the light it is told, goes one further each second, and its
    // edge drifts.
    assert!((up.at[0] - 4.0).abs() < 1e-3, "{:?}", up.at);
    assert!((up.at[1] - 5.0).abs() < 1e-3, "{:?}", up.at);
    assert!(interp.has_active_animations());

    let on = interp.var_signal(&Symbol::intern("on")).unwrap();
    interp.write_var(on, Value::Bool(false));
    interp.tick();
    at(&mut interp, &tree, 2000);
    let leaving = only(&at(&mut interp, &tree, 2300));
    assert!((0.05..0.95).contains(&leaving.color[3]), "{leaving:?}");
    assert_eq!(at(&mut interp, &tree, 8000).lights(), []);
    at(&mut interp, &tree, 8016);
    assert!(!interp.has_active_animations(), "out, it asks for no frame");
}

#[test]
fn an_aurora_stands_still_for_a_person_who_wants_less_motion() {
    let (mut interp, tree) = start(WORKING);
    interp.set_reduced_motion(true);
    let first = only(&at(&mut interp, &tree, 0));
    assert!((first.color[3] - 1.0).abs() < 1e-6);
    assert_eq!(only(&at(&mut interp, &tree, 3000)), first);
    assert!(!interp.has_active_animations());
}

#[test]
fn an_aurora_that_never_was_paints_nothing() {
    let (mut interp, tree) =
        start("View V() { Box #[bg: 0x07090D, width: 200, height: 100, aurora: false] {} }");
    assert_eq!(at(&mut interp, &tree, 10).lights(), []);
    assert!(!interp.has_active_animations());
}
