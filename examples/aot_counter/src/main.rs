//! Run with `cargo run -p aot-counter`.
include!(concat!(env!("OUT_DIR"), "/window.rs"));

// The controller macro only needs the engine's bridge.
extern crate byard_core as byard;

#[derive(Clone)]
struct History {
    label: &'static str,
}

#[byard_macro::byard_controller]
impl History {
    fn reset(&self, count: i64) {
        println!("{} reset from {count}", self.label);
    }
}

fn main() -> Result<(), byard_core::ByardError> {
    use byard_platform::aot;
    let mut registry = services();
    registry.insert(std::sync::Arc::new(History { label: "Counter" }));
    let app = aot::App {
        title: "Counter",
        size: (480, 360),
        ..APP
    };
    app.run(View::with_clock(aot::local_now), registry)
}

#[cfg(test)]
mod tests {
    use super::View;
    use byard_core::frame::RenderFrame;
    use byard_core::{EventKind, InputEvent, InputPayload, LogicRuntime, PointerButton, PointerId};
    use byard_platform::aot::Runtime;

    fn draw(runtime: &mut Runtime<View>, events: &[InputEvent]) -> RenderFrame {
        let mut frame = RenderFrame::new();
        runtime.evaluate_tick(&mut frame, events, &[]);
        frame
    }

    fn pointer(kind: EventKind, pos: (f32, f32)) -> InputEvent {
        InputEvent {
            kind,
            pos,
            button: Some(PointerButton::Left),
            ..Default::default()
        }
    }

    fn key(name: &str) -> InputEvent {
        InputEvent {
            kind: EventKind::KeyDown,
            payload: Some(InputPayload::Key(name.into())),
            ..Default::default()
        }
    }

    fn let_go(name: &str) -> InputEvent {
        InputEvent {
            kind: EventKind::KeyUp,
            ..key(name)
        }
    }

    fn labels(frame: &RenderFrame) -> Vec<&str> {
        frame
            .texts()
            .iter()
            .map(|text| text.text.as_str())
            .collect()
    }

    /// Where its two buttons are, by the background each has.
    fn buttons(frame: &RenderFrame) -> [[f32; 4]; 2] {
        let [.., add, reset] = frame.instances() else {
            panic!("the counter has two buttons");
        };
        [add.rect, reset.rect]
    }

    #[test]
    fn horizontal_controls_share_bounds_with_the_hit_tester() {
        let mut runtime = Runtime::new(View::default(), (480.0, 360.0));
        let frame = draw(&mut runtime, &[]);
        let [[x, y, w, h], [right, top, _, _]] = buttons(&frame);
        assert!((top - y).abs() < f32::EPSILON && right > x + w);
        assert!((frame.texts()[0].font_size - 20.).abs() < f32::EPSILON);
        for (left, expected) in [(x, "Count 1"), (x + w + 2.0, "Count 1"), (right, "Count 0")] {
            let point = (left + 1.0, y + h / 2.0);
            let frame = draw(
                &mut runtime,
                &[
                    pointer(EventKind::PointerDown, point),
                    pointer(EventKind::PointerUp, point),
                ],
            );
            assert_eq!(labels(&frame)[0], expected);
        }
    }

    #[test]
    fn compiled_counter_updates_every_label_and_resets_from_the_keyboard() {
        let mut runtime = Runtime::new(View::default(), (480.0, 360.0));
        let frame = draw(&mut runtime, &[]);
        let [[x, y, w, h], _] = buttons(&frame);
        let pos = (x + w / 2.0, y + h / 2.0);
        let frame = draw(
            &mut runtime,
            &[
                pointer(EventKind::PointerDown, pos),
                pointer(EventKind::PointerUp, pos),
            ],
        );
        assert_eq!(
            labels(&frame),
            ["Count 1", "Add one", "Reset", "North: 1", "South: 1"]
        );
        let frame = draw(&mut runtime, &[key("Tab"), key("Enter"), let_go("Enter")]);
        assert_eq!(
            labels(&frame),
            ["Count 0", "Add one", "Reset", "North: 0", "South: 0"]
        );
        let mut tab = key("Tab");
        tab.mods.shift = true;
        let mut repeat = key("Enter");
        repeat.repeat = true;
        let frame = draw(&mut runtime, &[tab, key("Space"), repeat]);
        assert_eq!(labels(&frame)[0], "Count 1");
    }

    #[test]
    fn compiled_labels_reuse_frame_buffers() {
        let mut runtime = Runtime::new(View::default(), (480.0, 360.0));
        let mut frame = draw(&mut runtime, &[]);
        let addresses: Vec<_> = frame
            .texts()
            .iter()
            .map(|line| line.text.as_ptr())
            .collect();
        frame.clear();
        runtime.evaluate_tick(&mut frame, &[key("Tab"), key("Enter")], &[]);
        assert_eq!(labels(&frame)[0], "Count 1");
        assert!(
            frame
                .texts()
                .iter()
                .map(|line| line.text.as_ptr())
                .eq(addresses)
        );
    }

    #[test]
    fn pointer_capture_and_resize_do_not_misroute_an_action() {
        let mut runtime = Runtime::new(View::default(), (480.0, 360.0));
        let frame = draw(&mut runtime, &[]);
        let [[x, y, w, h], _] = buttons(&frame);
        let pos = (x + w / 2.0, y + h / 2.0);
        let down = || pointer(EventKind::PointerDown, pos);
        let up = || pointer(EventKind::PointerUp, pos);
        let mut other = up();
        other.pointer = PointerId(99);
        let blur = InputEvent {
            kind: EventKind::WindowFocus,
            payload: Some(InputPayload::Bool(false)),
            ..Default::default()
        };
        let resize = InputEvent {
            kind: EventKind::SurfaceResized,
            pos: (180.0, 360.0),
            ..Default::default()
        };
        let frame = draw(
            &mut runtime,
            &[
                down(),
                other,
                blur,
                up(),
                down(),
                pointer(EventKind::PointerUp, (0.0, 0.0)),
                down(),
                resize,
                up(),
            ],
        );
        assert_eq!(labels(&frame)[0], "Count 0");
        let [[x, _, w, _], _] = buttons(&frame);
        assert!(x + w <= 180.0);
        let outside = (300.0, y + h / 2.0);
        let frame = draw(
            &mut runtime,
            &[
                pointer(EventKind::PointerDown, outside),
                pointer(EventKind::PointerUp, outside),
            ],
        );
        assert_eq!(labels(&frame)[0], "Count 0");
    }
}
