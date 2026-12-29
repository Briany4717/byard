//! Independent native windows can consume the same input batch.
use byard_core::frame::RenderFrame;
use byard_core::{EventKind, InputEvent, InputPayload, LogicRuntime, SurfaceId};
use byard_platform::aot::{Column, Details, Runtime, Style, Update, View, Window};

#[derive(Default)]
struct Probe(Window);

impl View for Probe {
    fn window(&mut self, window: Window) -> Option<Update> {
        self.0 = window;
        Some(Update {
            changed: true,
            overflow: None,
        })
    }

    fn draw(&self, column: &mut Column<'_>) {
        let w = self.0;
        column.text(
            format_args!(
                "{} {} {} {}",
                w.width, w.focused, w.system_dark, w.reduced_motion
            ),
            &Style::default(),
        );
    }

    fn activate(&mut self, _: usize, _: &Details<'_>) -> Option<std::ops::Range<u32>> {
        None
    }
}

fn read(runtime: &mut Runtime<impl View>, events: &[InputEvent]) -> String {
    let mut frame = RenderFrame::new();
    runtime.evaluate_tick(&mut frame, events, &[]);
    assert_eq!(frame.texts().len(), 1);
    frame.texts()[0].text.to_string()
}

#[test]
fn focus_and_size_are_local_but_system_preferences_reach_every_window() {
    let size = (400.0, 300.0);
    let id = SurfaceId::new(7);
    let mut main = Runtime::new(Probe::default(), size);
    let mut other = Runtime::for_surface(Probe::default(), size, id);
    let events = [
        InputEvent {
            surface: id,
            kind: EventKind::SurfaceResized,
            pos: (720.0, 480.0),
            ..Default::default()
        },
        InputEvent {
            kind: EventKind::WindowFocus,
            payload: Some(InputPayload::Bool(false)),
            ..Default::default()
        },
        InputEvent {
            kind: EventKind::SystemScheme,
            payload: Some(InputPayload::Bool(true)),
            ..Default::default()
        },
        InputEvent {
            kind: EventKind::ReducedMotion,
            payload: Some(InputPayload::Bool(true)),
            ..Default::default()
        },
        InputEvent {
            surface: SurfaceId::new(6),
            kind: EventKind::SurfaceResized,
            pos: (1.0, 1.0),
            ..Default::default()
        },
    ];
    assert_eq!(read(&mut main, &events), "400 false true true");
    assert_eq!(read(&mut other, &events), "720 true true true");
}

#[derive(Default)]
struct Counter(usize);

impl View for Counter {
    fn draw(&self, column: &mut Column<'_>) {
        column.button(
            format_args!("{}", self.0),
            true,
            0,
            &Style {
                width: Some(100.0),
                height: Some(60.0),
                ..Style::default()
            },
        );
    }

    fn activate(&mut self, action: usize, _: &Details<'_>) -> Option<std::ops::Range<u32>> {
        assert_eq!(action, 0);
        self.0 += 1;
        None
    }
}

#[test]
fn the_same_action_number_on_two_surfaces_receives_only_its_own_taps() {
    let size = (200.0, 100.0);
    let left_id = SurfaceId::new(1);
    let right_id = SurfaceId::new(2);
    let mut left = Runtime::for_surface(Counter::default(), size, left_id);
    let mut right = Runtime::for_surface(Counter::default(), size, right_id);
    let tap = |surface| {
        [EventKind::PointerDown, EventKind::PointerUp].map(|kind| InputEvent {
            surface,
            kind,
            pos: (25.0, 25.0),
            button: Some(byard_core::PointerButton::Left),
            ..Default::default()
        })
    };
    assert_eq!(read(&mut left, &[]), "0");
    assert_eq!(read(&mut right, &[]), "0");
    let events = tap(right_id);
    assert_eq!(read(&mut left, &events), "0");
    assert_eq!(read(&mut right, &events), "1");
    let events = tap(left_id);
    assert_eq!(read(&mut left, &events), "1");
    assert_eq!(read(&mut right, &events), "1");
}
