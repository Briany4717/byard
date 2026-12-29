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
                "{} {} {} {} {:?}",
                w.width, w.focused, w.system_dark, w.reduced_motion, w.safe_insets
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
    let insets = |edges| InputEvent {
        surface: id,
        kind: EventKind::SafeInsets,
        payload: Some(InputPayload::Insets(edges)),
        ..Default::default()
    };
    let events = [
        insets(byard_core::SafeInsets {
            top: 2.0,
            left: 71.5,
            bottom: 1.0,
            right: 4.0,
        }),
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
    assert_eq!(
        read(&mut main, &events),
        "400 false true true [0.0, 0.0, 0.0, 0.0]"
    );
    assert_eq!(
        read(&mut other, &events),
        "720 true true true [2.0, 71.5, 1.0, 4.0]"
    );
    assert_eq!(
        read(&mut other, &[insets(byard_core::SafeInsets::ZERO)]),
        "720 true true true [0.0, 0.0, 0.0, 0.0]"
    );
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

#[derive(Default)]
struct DragSource(bool);

impl View for DragSource {
    fn draw(&self, column: &mut Column<'_>) {
        use byard_platform::aot::{Area, Event};
        column.area(
            &Area {
                id: Some(3),
                ..Area::default()
            },
            [(Event::DragOut, 3)],
        );
        column.open(&Style {
            width: Some(100.0),
            height: Some(40.0),
            ..Style::default()
        });
        column.close();
    }

    fn activate(&mut self, action: usize, _: &Details<'_>) -> Option<std::ops::Range<u32>> {
        assert_eq!(action, 3);
        self.0 = true;
        None
    }

    fn take_drag_out(&mut self) -> Option<(&'static str, String)> {
        std::mem::take(&mut self.0).then(|| ("text", "a tab".to_owned()))
    }
}

#[test]
fn a_drag_offers_once_per_press_only_after_crossing_its_surface() {
    use byard_core::{DragOutKind, DragOutRequest, PointerButton};
    let surface = SurfaceId::new(9);
    let mut runtime = Runtime::for_surface(DragSource::default(), (160.0, 120.0), surface);
    let mut frame = RenderFrame::new();
    runtime.evaluate_tick(&mut frame, &[], &[]);
    let event = |kind, x| InputEvent {
        surface,
        kind,
        pos: (x, 20.0),
        button: (kind != EventKind::PointerMove).then_some(PointerButton::Left),
        ..Default::default()
    };
    for _ in 0..2 {
        runtime.evaluate_tick(
            &mut frame,
            &[
                event(EventKind::PointerDown, 10.0),
                event(EventKind::PointerMove, 150.0),
            ],
            &[],
        );
        assert!(runtime.take_drag_out().is_none());
        runtime.evaluate_tick(&mut frame, &[event(EventKind::PointerMove, 165.0)], &[]);
        assert_eq!(
            runtime.take_drag_out(),
            Some(DragOutRequest {
                surface,
                kind: DragOutKind::Text,
                value: "a tab".to_owned()
            })
        );
        runtime.evaluate_tick(
            &mut frame,
            &[
                event(EventKind::PointerMove, 10.0),
                event(EventKind::PointerMove, -20.0),
                event(EventKind::PointerUp, -20.0),
            ],
            &[],
        );
        assert!(runtime.take_drag_out().is_none());
    }
}

#[derive(Default)]
struct Receiver(String);

impl View for Receiver {
    fn draw(&self, column: &mut Column<'_>) {
        use byard_platform::aot::{Area, Event};
        column.area(
            &Area {
                id: Some(1),
                drop_accept: [true, false, false, false],
                ..Area::default()
            },
            [
                (Event::DragOver, 1),
                (Event::Drop, 2),
                (Event::DragLeave, 3),
            ],
        );
        column.open(&Style {
            width: Some(120.0),
            height: Some(60.0),
            ..Style::default()
        });
        column.text(format_args!("log{}", self.0), &Style::default());
        column.close();
    }

    fn activate(&mut self, action: usize, details: &Details<'_>) -> Option<std::ops::Range<u32>> {
        if action != 3 {
            assert_eq!((details.x, details.y), (22.0, 18.0));
            assert_eq!(details.files, ["a b", "niño"]);
            assert_eq!(details.text, Some("note"));
        }
        self.0.push_str(match action {
            1 => " over",
            2 => " drop",
            3 => " leave",
            _ => unreachable!(),
        });
        None
    }
}

#[test]
fn incoming_drops_filter_kinds_and_leave_once_on_the_receiving_surface() {
    let id = SurfaceId::new(2);
    let mut runtime = Runtime::for_surface(Receiver::default(), (200.0, 100.0), id);
    let offer = |surface, kind, files: bool| InputEvent {
        surface,
        kind,
        pos: (22.0, 18.0),
        payload: Some(InputPayload::Drop(byard_core::DropData {
            files: if files {
                vec!["a b".into(), "niño".into()]
            } else {
                vec![]
            },
            text: Some("note".into()),
            at: (22.0, 18.0),
            ..Default::default()
        })),
        ..Default::default()
    };
    let over = |files| offer(id, EventKind::DragOver, files);
    assert_eq!(read(&mut runtime, &[]), "log");
    assert_eq!(
        read(
            &mut runtime,
            &[offer(SurfaceId::new(1), EventKind::Drop, true), over(false)]
        ),
        "log"
    );
    assert_eq!(
        read(&mut runtime, &[over(true), over(false)]),
        "log over leave"
    );
    assert_eq!(
        read(
            &mut runtime,
            &[
                over(true),
                offer(id, EventKind::Drop, true),
                InputEvent {
                    surface: id,
                    kind: EventKind::DragLeave,
                    ..Default::default()
                }
            ]
        ),
        "log over leave over drop leave"
    );
}

struct TitleBar(bool);

impl View for TitleBar {
    fn draw(&self, column: &mut Column<'_>) {
        use byard_platform::aot::Area;
        column.area(
            &Area {
                id: Some(1),
                drag_region: self.0,
                ..Area::default()
            },
            [],
        );
        column.open(&Style {
            width: Some(240.0),
            height: Some(40.0),
            ..Style::default()
        });
        column.button(
            format_args!("Edit"),
            true,
            2,
            &Style {
                width: Some(65.0),
                height: Some(36.0),
                ..Style::default()
            },
        );
        column.close();
    }
    fn activate(&mut self, action: usize, _: &Details<'_>) -> Option<std::ops::Range<u32>> {
        assert_eq!(action, 2);
        self.0 = false;
        None
    }
}

#[test]
fn title_bar_moves_the_window_only_outside_controls_until_disabled() {
    let mut runtime = Runtime::new(TitleBar(true), (300.0, 120.0));
    let mut frame = RenderFrame::new();
    runtime.evaluate_tick(&mut frame, &[], &[]);
    assert_eq!(frame.drag_regions().len(), 1);
    assert!(frame.starts_window_drag(188.0, 16.0));
    assert!(!frame.starts_window_drag(25.0, 16.0));
    assert!(!frame.starts_window_drag(188.0, 41.0));
    let tap = [EventKind::PointerDown, EventKind::PointerUp].map(|kind| InputEvent {
        kind,
        pos: (25.0, 16.0),
        button: Some(byard_core::PointerButton::Left),
        ..Default::default()
    });
    frame.clear();
    runtime.evaluate_tick(&mut frame, &tap, &[]);
    assert!(frame.drag_regions().is_empty());
    assert!(!frame.starts_window_drag(188.0, 16.0));
}

#[derive(Default)]
struct Release(String);

impl View for Release {
    fn draw(&self, column: &mut Column<'_>) {
        use byard_platform::aot::{Area, Event};
        column.area(
            &Area {
                id: Some(1),
                ..Area::default()
            },
            [(Event::DragEnd, 1)],
        );
        column.open(&Style {
            width: Some(80.0),
            height: Some(40.0),
            ..Style::default()
        });
        column.text(format_args!("end{}", self.0), &Style::default());
        column.close();
    }
    fn activate(&mut self, action: usize, d: &Details<'_>) -> Option<std::ops::Range<u32>> {
        assert_eq!(action, 1);
        self.0 = format!(" {} {} {} {}", d.outside, d.screen_x, d.screen_y, d.dx);
        None
    }
}

#[test]
fn drag_end_uses_the_owning_windows_origin_and_the_release_point() {
    let surface = SurfaceId::new(4);
    let mut runtime = Runtime::for_surface(Release::default(), (160.0, 120.0), surface);
    let event = |kind, x| InputEvent {
        surface,
        kind,
        pos: (x, 10.0),
        button: (kind != EventKind::PointerMove).then_some(byard_core::PointerButton::Left),
        ..Default::default()
    };
    let moved = |surface, x| InputEvent {
        surface,
        kind: EventKind::WindowPosition,
        pos: (x, 43.5),
        ..Default::default()
    };
    assert_eq!(read(&mut runtime, &[]), "end");
    for (x, expected) in [
        (160.0, "end false -40 53.5 150"),
        (161.0, "end true -39 53.5 151"),
    ] {
        assert_eq!(
            read(
                &mut runtime,
                &[
                    event(EventKind::PointerDown, 10.0),
                    event(EventKind::PointerMove, 180.0),
                    moved(surface, -200.0),
                    moved(SurfaceId::MAIN, 600.0),
                    event(EventKind::PointerUp, x)
                ]
            ),
            expected
        );
    }
}
