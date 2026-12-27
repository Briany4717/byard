//! A native view that moves by itself gets the frames it asks for with
//! `RenderCtx::request_repaint` (RFC-0032, RFC-0039), and no more than those.

use std::cell::Cell;

use byard_compiler::interp::eval::{Interpreter, RenderNode};
use byard_compiler::parser::parse;
use byard_core::bridge::{ControllerRegistry, Dispatcher, HostValue};
use byard_core::frame::{RenderFrame, Transform};
use byard_core::relay::Relay;
use byard_core::render::{
    Layout, NativeProp, NativePropType, NativeProps, NativeView, NativeViewInfo, NativeViewMeta,
    RenderCtx,
};

thread_local! {
    /// How many times a `Walker` was drawn in this test.
    static DRAWN: Cell<u32> = const { Cell::new(0) };
}

/// Takes `steps` frames to get where it is going, and asks for each of them.
#[derive(Default)]
struct Walker {
    steps: i64,
    taken: i64,
}

impl NativeProps for Walker {
    fn set_prop(&mut self, name: &str, value: &HostValue) {
        if let ("steps", HostValue::Int(steps)) = (name, value) {
            self.steps = *steps;
        }
    }
}

impl NativeView for Walker {
    fn render(&mut self, layout: Layout, cx: &mut RenderCtx<'_>) {
        DRAWN.set(DRAWN.get() + 1);
        if self.taken < self.steps {
            self.taken += 1;
            cx.request_repaint();
        }
        let pipeline = cx.pipeline::<byard_core::encoder::SolidBoxPipeline>();
        cx.emit(
            pipeline,
            &[byard_core::frame::BoxInstance {
                rect: layout.rect,
                color: [1.0, 0.0, 0.0, 1.0],
                radii: [0.0; 4],
                transform: Transform::IDENTITY,
                smooth: 0.0,
            }],
        );
    }
}

impl NativeViewMeta for Walker {
    const INFO: NativeViewInfo = NativeViewInfo {
        name: "Walker",
        props: &[NativeProp {
            name: "steps",
            ty: NativePropType::Int,
            layout: false,
        }],
        events: &[],
        commands: &[],
    };

    fn create() -> Box<dyn NativeView> {
        Box::new(Self::default())
    }
}

/// `src` with its first view lowered, in windows of its own if it has them.
fn open(src: &str, windows: bool) -> (Interpreter, Vec<RenderNode>, Relay) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        byard_core::render::registry::register::<Walker>();
    });
    DRAWN.set(0);
    let parsed = parse(src);
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    let relay = Relay::new().unwrap();
    let mut interp = Interpreter::new();
    interp.set_dispatcher(Dispatcher::new(
        ControllerRegistry::new(),
        relay.io_handle(),
        relay.io_result_sender(),
    ));
    if windows {
        interp.enable_surfaces();
    }
    let known: Vec<&str> = parsed.views.iter().map(|v| v.name.as_str()).collect();
    interp.load_views(&parsed.views[..]);
    let tree = interp.lower_view(&parsed.views[0], &known);
    interp.tick();
    (interp, tree, relay)
}

/// Draws as a host does with nothing else going on: once, and then for as
/// long as the program says it wants another frame. Says how many it drew.
fn run(interp: &mut Interpreter, tree: &[RenderNode]) -> u32 {
    let mut frame = RenderFrame::default();
    let mut drawn = 0;
    loop {
        frame.clear();
        interp.render(tree, &mut frame, 200.0, 120.0);
        drawn += 1;
        assert!(drawn < 50, "it never comes to rest");
        if !interp.needs_another_frame() {
            return drawn;
        }
        assert!(
            interp.needs_another_frame_besides_loops(),
            "what moves by itself is no loop of the clock's, so a shot steps through it"
        );
    }
}

#[test]
fn a_view_that_moves_by_itself_gets_every_frame_it_asks_for_and_then_rests() {
    let (mut interp, tree, _relay) = open(
        "View Main() { Walker #[steps: 6, width: 100, height: 60] }",
        false,
    );
    // The six it asked, and the one that shows the last step.
    assert_eq!(run(&mut interp, &tree), 7);
    assert_eq!(DRAWN.get(), 7);
    assert!(interp.is_at_rest());
}

#[test]
fn a_view_that_asks_for_nothing_costs_one_frame() {
    let (mut interp, tree, _relay) = open(
        "View Main() { Walker #[steps: 0, width: 100, height: 60] }",
        false,
    );
    assert_eq!(run(&mut interp, &tree), 1);
}

#[test]
fn a_view_out_of_sight_asks_for_no_frame() {
    let (mut interp, tree, _relay) = open(
        "View Main() {
            ScrollView #[width: 200, height: 120] {
                Column {
                    Box #[width: 100, height: 4000]
                    Walker #[steps: 1000, width: 100, height: 60]
                }
            }
        }",
        false,
    );
    assert!(run(&mut interp, &tree) < 3);
    assert_eq!(DRAWN.get(), 0);
}

#[test]
fn only_the_window_it_is_in_is_drawn_again() {
    let (mut interp, tree, relay) = open(
        r#"View Main() {
            Window #[title: "Moves", width: 200, height: 120] {
                Walker #[steps: 4, width: 100, height: 60]
            }
            Window #[title: "Still", width: 200, height: 120] { Text("unchanged") }
        }"#,
        true,
    );
    assert_eq!(interp.render_surfaces_to(&tree, &relay).painted, 2);
    for step in 1..=4 {
        assert!(interp.needs_another_frame(), "step {step}");
        assert_eq!(interp.render_surfaces_to(&tree, &relay).painted, 1);
    }
    assert!(!interp.needs_another_frame());
    assert_eq!(interp.render_surfaces_to(&tree, &relay).painted, 0);
    assert_eq!(DRAWN.get(), 5);
}
