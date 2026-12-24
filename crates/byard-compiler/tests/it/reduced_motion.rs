//! A person who asked their system for less motion: what would travel is at its
//! goal, what only changes colour still fades, and a program can read it.

use byard_compiler::interp::eval::{Interpreter, RenderNode};
use byard_compiler::parser::parse;
use byard_core::frame::RenderFrame;
use byard_core::{EventKind, InputEvent, InputPayload};

struct Run {
    interp: Interpreter,
    tree: Vec<RenderNode>,
}

impl Run {
    fn of(source: &str) -> Self {
        let parsed = parse(source);
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        let mut interp = Interpreter::new();
        interp.load_views(&parsed.views);
        let tree = interp.lower_view(&parsed.views[0], &["Main"]);
        assert!(interp.errors().is_empty(), "{:?}", interp.errors());
        interp.set_now_ms(0);
        Self { interp, tree }
    }

    fn at(&mut self, ms: u32) -> RenderFrame {
        self.interp.set_now_ms(ms);
        self.interp.tick();
        let mut frame = RenderFrame::new();
        self.interp.render(&self.tree, &mut frame, 400.0, 300.0);
        frame
    }

    /// What the host says when the person changes the setting.
    fn ask(&mut self, less: bool) {
        self.interp.dispatch_events(&[InputEvent {
            kind: EventKind::ReducedMotion,
            payload: Some(InputPayload::Bool(less)),
            ..InputEvent::default()
        }]);
    }

    fn set(&mut self, name: &str, value: bool) {
        let name = byard_compiler::symbol::Symbol::intern(name);
        let signal = self.interp.var_signal(&name).unwrap();
        self.interp
            .write_var(signal, byard_compiler::interp::env::Value::Bool(value));
    }
}

const MOVING: &str = "View Main() {
    var on = false
    Column {
        Box #[bg: on ? 0xFFFFFF : 0x000000 with anim.linear(1000), height: 20,
              width: on ? 200.0 : 100.0 with anim.linear(1000)] {}
    }
}";

fn width_and_light(frame: &RenderFrame) -> (f32, f32) {
    let (rect, color) = frame
        .instances()
        .first()
        .map(|i| (i.rect, i.color))
        .or_else(|| {
            frame
                .decorated()
                .first()
                .map(|d| (d.base.rect, d.base.color))
        })
        .unwrap_or_default();
    (rect[2], color[0])
}

#[test]
fn a_size_is_at_its_goal_and_a_colour_still_fades() {
    let mut run = Run::of(MOVING);
    run.ask(true);
    run.at(0);
    run.set("on", true);
    run.at(1);
    let (width, light) = width_and_light(&run.at(500));
    assert!((width - 200.0).abs() < 0.5, "{width}");
    assert!((0.01..0.9).contains(&light), "{light}");
    let (_, light) = width_and_light(&run.at(1200));
    assert!(light > 0.99, "{light}");
    assert!(!run.interp.has_active_animations());
}

#[test]
fn what_was_on_its_way_arrives_when_the_setting_changes_and_moves_again_after() {
    let mut run = Run::of(MOVING);
    run.at(0);
    run.set("on", true);
    run.at(1);
    let (width, _) = width_and_light(&run.at(400));
    assert!((110.0..190.0).contains(&width), "{width}");
    run.ask(true);
    let (width, _) = width_and_light(&run.at(416));
    assert!((width - 200.0).abs() < 0.5, "{width}");
    // Asked for motion again, it starts from where it is.
    run.ask(false);
    let (width, _) = width_and_light(&run.at(432));
    assert!((width - 200.0).abs() < 0.5, "{width}");
    run.set("on", false);
    run.at(448);
    let (width, _) = width_and_light(&run.at(948));
    assert!((110.0..190.0).contains(&width), "{width}");
}

#[test]
fn a_loop_rests_and_asks_for_no_frame() {
    let mut run = Run::of(
        "View Main() {
            Box #[bg: 0xFFFFFF, width: 20, height: 20,
                  rotate: 360deg with anim.linear(1000, from: 0deg, repeat: infinite)] {}
        }",
    );
    run.at(0);
    run.at(300);
    assert!(run.interp.has_active_animations());
    run.ask(true);
    run.at(316);
    run.at(332);
    assert!(!run.interp.has_active_animations());
}

#[test]
fn a_sequence_is_where_it_ends_and_an_endless_one_where_it_starts() {
    let opacity = |repeat: &str| {
        let mut run = Run::of(&format!(
            "View Main() {{
                Box #[bg: 0xFFFFFF, width: 20, height: 20, opacity: anim.keyframes(
                    0%: 0.25, 100%: 0.75, duration: 1000ms{repeat})] {{}}
            }}"
        ));
        run.ask(true);
        run.at(0);
        let frame = run.at(100);
        assert!(!run.interp.has_active_animations());
        frame.decorated()[0].opacity
    };
    assert!((opacity("") - 0.75).abs() < 1e-3);
    assert!((opacity(", repeat: infinite") - 0.25).abs() < 1e-3);
}

#[test]
fn a_program_reads_it() {
    let mut run = Run::of("View Main() { Text(window.reduced_motion ? \"still\" : \"moving\") }");
    assert_eq!(run.at(0).texts()[0].text, "moving");
    run.ask(true);
    assert_eq!(run.at(16).texts()[0].text, "still");
    run.ask(false);
    assert_eq!(run.at(32).texts()[0].text, "moving");
}
