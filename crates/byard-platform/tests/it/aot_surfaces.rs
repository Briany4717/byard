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
    frame.texts()[0].text.clone()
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
    assert!(matches!(frame.drag_regions(), []));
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

mod menus {
    use super::*;
    use byard_core::KeyChord;
    use byard_core::menu::{
        MenuBarDesc, MenuChange, MenuCommand, MenuDesc, MenuEntry, MenuId, MenuItemDesc, MenuItemId,
    };

    struct Popup(usize);
    impl View for Popup {
        fn draw(&self, column: &mut Column<'_>) {
            use byard_platform::aot::{Area, Event};
            column.area(
                &Area {
                    id: Some(3),
                    ..Area::default()
                },
                [(Event::Context, 3)],
            );
            column.open(&Style {
                width: Some(100.),
                height: Some(40.),
                ..Style::default()
            });
            column.text(format_args!("{}", self.0), &Style::default());
            column.close();
        }
        fn context_menu(&self, owner: usize) -> Option<byard_core::menu::ContextMenuDesc> {
            assert_eq!(owner, 3);
            Some(byard_core::menu::ContextMenuDesc {
                enabled: true,
                entries: vec![MenuEntry::Item(MenuItemDesc::new(MenuItemId(4), "Pin"))],
            })
        }
        fn activate(&mut self, action: usize, _: &Details<'_>) -> Option<std::ops::Range<u32>> {
            assert_eq!(action, 4);
            self.0 += 1;
            None
        }
    }
    #[test]
    fn context_commands_only_reach_the_open_owner_on_its_surface() {
        let surface = SurfaceId::new(6);
        let mut rt = Runtime::for_surface(Popup(0), (180., 90.), surface);
        assert_eq!(read(&mut rt, &[]), "0");
        let press = |pos| InputEvent {
            surface,
            kind: EventKind::PointerDown,
            pos,
            button: Some(byard_core::PointerButton::Right),
            ..Default::default()
        };
        assert_eq!(
            read(&mut rt, &[choose(surface, 4), press((152., 60.))]),
            "0"
        );
        assert!(matches!(rt.take_menu_changes().as_slice(), []));
        assert_eq!(read(&mut rt, &[press((33., 21.))]), "0");
        assert!(
            matches!(rt.take_menu_changes().as_slice(),[MenuChange::OpenContextMenu{surface:id,pos,menu}] if *id==surface && *pos==(33.,21.) && menu.entries.len()==1)
        );
        assert!(matches!(rt.take_menu_changes().as_slice(), []));
        assert_eq!(
            read(&mut rt, &[choose(SurfaceId::MAIN, 4), choose(surface, 7)]),
            "0"
        );
        assert_eq!(
            read(&mut rt, &[choose(surface, 4), choose(surface, 4)]),
            "1"
        );
    }

    #[test]
    fn secondary_press_does_not_fire_the_primary_action() {
        struct Buttons(usize);
        impl View for Buttons {
            fn draw(&self, column: &mut Column<'_>) {
                use byard_platform::aot::{Area, Event};
                column.area(
                    &Area {
                        id: Some(1),
                        ..Area::default()
                    },
                    [(Event::Tap, 1), (Event::Secondary, 2)],
                );
                column.open(&Style {
                    width: Some(100.),
                    height: Some(48.),
                    ..Style::default()
                });
                column.text(format_args!("{}", self.0), &Style::default());
                column.close();
            }
            fn activate(&mut self, id: usize, _: &Details<'_>) -> Option<std::ops::Range<u32>> {
                self.0 += id;
                None
            }
        }
        let mut runtime = Runtime::new(Buttons(0), (200., 80.));
        assert_eq!(read(&mut runtime, &[]), "0");
        let event = |kind| InputEvent {
            kind,
            pos: (15., 20.),
            button: Some(byard_core::PointerButton::Right),
            ..Default::default()
        };
        assert_eq!(
            read(
                &mut runtime,
                &[event(EventKind::PointerDown), event(EventKind::PointerUp)]
            ),
            "2"
        );
    }

    struct Tabs(usize);
    impl View for Tabs {
        fn draw(&self, column: &mut Column<'_>) {
            column.text(format_args!("{}", self.0), &Style::default());
        }
        fn menu_bar(&self) -> Option<MenuBarDesc> {
            if self.0 == 0 {
                return None;
            }
            let mut close = MenuItemDesc::new(MenuItemId(7), format!("Close {}", self.0))
                .with_shortcut(KeyChord::parse("mod+w").unwrap());
            close.enabled = self.0 > 1;
            close.checked = Some(self.0 == 2);
            let mut nested = MenuDesc::new(MenuId(2), "Tabs")
                .with(MenuEntry::Item(close))
                .with(MenuEntry::Separator)
                .with(MenuEntry::Item(MenuItemDesc::new(MenuItemId(8), "Clear")));
            nested.enabled = self.0 != 4;
            Some(MenuBarDesc {
                menus: vec![MenuDesc::new(MenuId(1), "File").with(MenuEntry::Submenu(nested))],
            })
        }
        fn activate(&mut self, action: usize, _: &Details<'_>) -> Option<std::ops::Range<u32>> {
            match action {
                7 => self.0 -= 1,
                8 => self.0 = 0,
                _ => panic!("stale action {action}"),
            }
            None
        }
    }
    fn choose(surface: SurfaceId, id: u32) -> InputEvent {
        InputEvent {
            surface,
            kind: EventKind::MenuCommand,
            payload: Some(InputPayload::Menu(MenuCommand::Activate(MenuItemId(id)))),
            ..Default::default()
        }
    }
    #[test]
    fn menu_tracks_its_surface_and_rechecks_enabled_in_the_same_batch() {
        let id = SurfaceId::new(9);
        let mut rt = Runtime::for_surface(Tabs(2), (160., 80.), id);
        assert_eq!(read(&mut rt, &[]), "2");
        assert!(
            matches!(rt.take_menu_changes().as_slice(),[MenuChange::SetMenuBar{surface,bar:Some(_)}] if *surface==id)
        );
        assert_eq!(
            read(&mut rt, &[choose(SurfaceId::MAIN, 8), choose(id, 99)]),
            "2"
        );
        assert!(matches!(rt.take_menu_changes().as_slice(), []));
        assert_eq!(read(&mut rt, &[choose(id, 7), choose(id, 7)]), "1");
        let changes = rt.take_menu_changes();
        let [MenuChange::SetMenuBar { bar: Some(bar), .. }] = changes.as_slice() else {
            panic!("missing update")
        };
        let MenuEntry::Submenu(nested) = &bar.menus[0].entries[0] else {
            panic!()
        };
        assert!(
            matches!(&nested.entries[0],MenuEntry::Item(item) if item.label=="Close 1" && !item.enabled && item.checked==Some(false))
        );
        assert_eq!(read(&mut rt, &[choose(id, 8), choose(id, 7)]), "0");
        assert!(matches!(
            rt.take_menu_changes().as_slice(),
            [MenuChange::SetMenuBar { bar: None, .. }]
        ));
        let mut disabled = Runtime::for_surface(Tabs(4), (160., 80.), id);
        assert_eq!(read(&mut disabled, &[choose(id, 8)]), "4");
    }

    #[test]
    fn multi_window_menus_are_published_and_activated_independently() {
        use byard_core::{SurfaceSpec, relay::Relay};
        use byard_platform::aot::{WindowProgram, WindowRuntime};
        struct Pair;
        impl WindowProgram for Pair {
            type Key = usize;
            type Content = Tabs;
            fn revision(&self) -> u64 {
                0
            }
            fn windows(&self, mut visit: impl FnMut(usize, SurfaceSpec)) {
                for key in 0..2 {
                    visit(key, SurfaceSpec::window("Tabs"));
                }
            }
            fn mount(&self, _: &usize) -> Tabs {
                Tabs(2)
            }
            fn close(&mut self, _: &usize) {}
        }
        let relay = Relay::new().unwrap();
        let mut runtime = WindowRuntime::new(Pair);
        let right = SurfaceId::new(1);
        runtime.evaluate_surfaces(&relay, &[]);
        let changes = runtime.take_menu_changes();
        assert_eq!(
            changes.iter().map(MenuChange::surface).collect::<Vec<_>>(),
            [SurfaceId::MAIN, right]
        );
        runtime.evaluate_surfaces(&relay, &[choose(right, 7)]);
        assert!(
            matches!(runtime.take_menu_changes().as_slice(),[MenuChange::SetMenuBar{surface,..}] if *surface==right)
        );
        assert_eq!(
            relay.current_for(SurfaceId::MAIN).unwrap().texts()[0].text,
            "2"
        );
        assert_eq!(relay.current_for(right).unwrap().texts()[0].text, "1");
        assert!(matches!(runtime.take_menu_changes().as_slice(), []));
    }

    #[test]
    fn menu_shortcuts_do_not_repeat_until_released() {
        let mut rt = Runtime::new(Tabs(3), (160., 80.));
        read(&mut rt, &[]);
        rt.take_menu_changes();
        let chord = KeyChord::parse("mod+w").unwrap();
        let key = |kind| InputEvent {
            kind,
            mods: chord.mods,
            payload: Some(InputPayload::Key("w".into())),
            ..Default::default()
        };
        assert_eq!(
            read(&mut rt, &[key(EventKind::KeyDown), key(EventKind::KeyDown)]),
            "2"
        );
        assert_eq!(
            read(&mut rt, &[key(EventKind::KeyUp), key(EventKind::KeyDown)]),
            "1"
        );
    }
}

mod windows {
    use super::*;
    use byard_core::relay::Relay;
    use byard_core::{SurfaceChange, SurfaceSpec};
    use byard_platform::aot::{WindowProgram, WindowRuntime};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

    // The low two bits select the windows. Each click advances the shared value.
    use byard_core::bridge::{ControllerRegistry, Dispatcher, HostValue};
    use byard_platform::aot::{Delivery, Order, Reply};

    struct Startup {
        phase: u64,
        pending: Option<u64>,
    }

    impl WindowProgram for Startup {
        type Key = ();
        type Content = Counter;
        fn revision(&self) -> u64 {
            self.phase
        }
        fn windows(&self, mut visit: impl FnMut((), SurfaceSpec)) {
            if self.phase == 1 {
                let mut spec = SurfaceSpec::window("Editor");
                spec.handles_close = true;
                visit((), spec);
            }
        }
        fn mount(&self, (): &()) -> Counter {
            Counter::default()
        }
        fn close(&mut self, (): &()) {
            self.pending = Some(2);
        }
        fn take_orders(&mut self) -> Vec<Order> {
            let Some(id) = self.pending.take() else {
                return Vec::new();
            };
            vec![Order::Start {
                id,
                slot: 0,
                controller: "Json",
                method: "parse",
                args: vec![HostValue::Str(id.to_string())],
                stream: false,
            }]
        }
        fn answer(&mut self, batch: Vec<Delivery>) {
            let [(id, 0, Reply::Value(HostValue::Int(value)))] = batch.as_slice() else {
                panic!("expected one JSON integer");
            };
            assert_eq!(i64::try_from(*id), Ok(*value));
            self.phase = *id;
        }
    }

    #[test]
    fn controller_replies_open_the_first_window_and_finish_a_deferred_close() {
        let relay = Relay::new().unwrap();
        let mut registry = ControllerRegistry::new();
        registry.insert(Arc::new(byard_core::cap::Json));
        let dispatcher = Dispatcher::new(registry, relay.io_handle(), relay.io_result_sender());
        let mut runtime = WindowRuntime::new(Startup {
            phase: 0,
            pending: Some(1),
        })
        .with_dispatcher(dispatcher);
        let reply = || {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            loop {
                if let Some(result) = relay.try_recv_io_result() {
                    return vec![result];
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "controller did not reply"
                );
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        };
        assert_eq!(runtime.evaluate_surfaces(&relay, &[]).painted, 0);
        assert!(!runtime.quit_requested());
        assert!(runtime.apply_io_results(reply()));
        assert_eq!(runtime.evaluate_surfaces(&relay, &[]).painted, 1);
        runtime.evaluate_surfaces(&relay, &[close(SurfaceId::MAIN)]);
        assert!(!runtime.quit_requested());
        assert!(relay.current_for(SurfaceId::MAIN).is_some());
        assert!(runtime.apply_io_results(reply()));
        runtime.evaluate_surfaces(&relay, &[]);
        assert!(runtime.quit_requested());
        assert!(relay.current_for(SurfaceId::MAIN).is_none());
    }

    struct Bar(Arc<AtomicU64>);
    impl WindowProgram for Bar {
        const HAS_PANELS: bool = true;
        type Key = ();
        type Content = Content;
        fn revision(&self) -> u64 {
            self.0.load(Relaxed)
        }
        fn windows(&self, mut visit: impl FnMut((), SurfaceSpec)) {
            let mut bar = byard_platform::aot::panel_spec(
                "bar".into(),
                [true, true, false, true],
                ["Top", "None", "Auto", "Thickness"],
                [8, 12, 0, 12],
            );
            match self.revision() {
                0 => return,
                1 => (),
                _ => bar.size.1 = 52.0,
            }
            if let Some(layer) = &mut bar.layer {
                use byard_core::surface::InputMode;
                layer.input = match self.revision() {
                    3 => InputMode::None,
                    4 => InputMode::All,
                    _ => InputMode::Auto,
                };
            }
            visit((), bar);
        }
        fn mount(&self, (): &()) -> Content {
            Content(Arc::clone(&self.0), 1)
        }
        fn close(&mut self, (): &()) {}
    }

    #[test]
    fn panel_measures_content_waits_for_width_and_survives_unmount() {
        use byard_core::surface::InputRegion;
        let relay = Relay::new().unwrap();
        let state = Arc::new(AtomicU64::new(1));
        let mut rt = WindowRuntime::new(Bar(Arc::clone(&state)));
        assert_eq!(rt.evaluate_surfaces(&relay, &[]).painted, 0);
        assert!(
            matches!(relay.drain_surface_changes().next(),Some(SurfaceChange::Create{spec,..}) if spec.size==(0.0,40.0) && spec.layer.as_ref().unwrap().margin.left==12)
        );
        let resize = InputEvent {
            kind: EventKind::SurfaceResized,
            surface: SurfaceId::MAIN,
            pos: (1280.0, 40.0),
            ..Default::default()
        };
        assert_eq!(rt.evaluate_surfaces(&relay, &[resize]).painted, 1);
        assert_eq!(
            relay.current_for(SurfaceId::MAIN).unwrap().ground(),
            [0.0; 4]
        );
        let changes: Vec<_> = relay.drain_surface_changes().collect();
        assert!(
            matches!(changes.as_slice(),
            [SurfaceChange::InputRegion {region:byard_core::surface::InputRegion::Rects(rects),..}]
            if rects==&[byard_core::surface::Rect::new(0,0,100,40)]),
            "{changes:?}"
        );
        state.store(2, Relaxed);
        assert_eq!(rt.evaluate_surfaces(&relay, &[]).painted, 1);
        assert!(
            matches!(relay.drain_surface_changes().next(),Some(SurfaceChange::Configure{spec,..}) if spec.size==(0.0,52.0))
        );
        // The expanded touch target now fits below the 40px button.
        assert!(
            matches!(relay.drain_surface_changes().collect::<Vec<_>>().as_slice(),
            [SurfaceChange::InputRegion{region:InputRegion::Rects(rects),..}]
            if rects==&[byard_core::surface::Rect::new(0,0,100,44)])
        );
        for (rev, want) in [(3, InputRegion::None), (4, InputRegion::All)] {
            state.store(rev, Relaxed);
            rt.evaluate_surfaces(&relay, &[]);
            let changes = relay.drain_surface_changes().collect::<Vec<_>>();
            assert!(
                matches!(changes.as_slice(),[SurfaceChange::Configure{..},SurfaceChange::InputRegion{region,..}] if *region==want),
                "{changes:?}"
            );
        }
        state.store(0, Relaxed);
        assert_eq!(rt.evaluate_surfaces(&relay, &[]).painted, 0);
        assert!(!rt.quit_requested());
        assert!(relay.current_for(SurfaceId::MAIN).is_none());
    }

    struct Program(Arc<AtomicU64>);
    struct Content(Arc<AtomicU64>, u64);

    impl View for Content {
        fn draw(&self, column: &mut Column<'_>) {
            column.button(
                format_args!("{}:{}", self.1, self.0.load(Relaxed) >> 2),
                true,
                1,
                &Style {
                    width: Some(100.0),
                    height: Some(40.0),
                    ..Style::default()
                },
            );
        }
        fn activate(&mut self, _: usize, _: &Details<'_>) -> Option<std::ops::Range<u32>> {
            self.0.fetch_add(4, Relaxed);
            None
        }
    }

    impl WindowProgram for Program {
        type Key = u64;
        type Content = Content;
        fn revision(&self) -> u64 {
            self.0.load(Relaxed)
        }
        fn windows(&self, mut visit: impl FnMut(u64, SurfaceSpec)) {
            let rev = self.revision();
            for key in [1, 2] {
                if rev & key == 0 {
                    continue;
                }
                let mut spec = SurfaceSpec::window(format!("Page {}", rev >> 2));
                spec.handles_close = key == 2;
                spec.size = if rev < 4 {
                    (300.0, 200.0)
                } else {
                    (600.0, 300.0)
                };
                visit(key, spec);
            }
        }
        fn mount(&self, key: &u64) -> Content {
            Content(Arc::clone(&self.0), *key)
        }
        fn close(&mut self, key: &u64) {
            assert_eq!(*key, 2);
            self.0.fetch_and(!key, Relaxed);
        }
    }

    fn close(surface: SurfaceId) -> InputEvent {
        InputEvent {
            surface,
            kind: EventKind::CloseRequest,
            ..Default::default()
        }
    }

    #[test]
    fn wait_for_first_window_replace_without_quitting_and_ignore_stale_close() {
        let relay = Relay::new().unwrap();
        let state = Arc::new(AtomicU64::new(0));
        let mut runtime = WindowRuntime::new(Program(Arc::clone(&state)));
        assert!(runtime.multi_surface());
        assert_eq!(runtime.evaluate_surfaces(&relay, &[]).painted, 0);
        assert!(!runtime.quit_requested());
        state.store(1, Relaxed);
        assert_eq!(runtime.evaluate_surfaces(&relay, &[]).painted, 1);
        assert_eq!(relay.drain_surface_changes().count(), 1);
        state.store(2, Relaxed);
        assert_eq!(runtime.evaluate_surfaces(&relay, &[]).painted, 1);
        let changes = relay.drain_surface_changes().collect::<Vec<_>>();
        let new = SurfaceId::new(1);
        assert!(
            matches!(changes.as_slice(),[SurfaceChange::Create{id,..}, SurfaceChange::Destroy{id:SurfaceId::MAIN}] if *id == new)
        );
        assert!(relay.current_for(SurfaceId::MAIN).is_none());
        assert!(!runtime.quit_requested());
        assert_eq!(
            runtime
                .evaluate_surfaces(&relay, &[close(SurfaceId::MAIN)])
                .painted,
            0
        );
        assert!(relay.current_for(new).is_some());
        runtime.evaluate_surfaces(&relay, &[close(new)]);
        assert!(runtime.quit_requested());
        assert_eq!(relay.extra_surface_count(), 0);
        assert_eq!(
            relay.drain_surface_changes().collect::<Vec<_>>(),
            [SurfaceChange::Destroy { id: new }]
        );
    }

    #[test]
    fn input_updates_both_windows_before_paint_and_unhandled_close_ends_the_program() {
        let relay = Relay::new().unwrap();
        let state = Arc::new(AtomicU64::new(3));
        let mut runtime = WindowRuntime::new(Program(Arc::clone(&state)));
        assert_eq!(runtime.evaluate_surfaces(&relay, &[]).painted, 2);
        assert_eq!(relay.drain_surface_changes().count(), 2);
        assert_eq!(runtime.evaluate_surfaces(&relay, &[]).painted, 0);
        let second = SurfaceId::new(1);
        let tap = [EventKind::PointerDown, EventKind::PointerUp].map(|kind| InputEvent {
            surface: second,
            kind,
            pos: (25.0, 20.0),
            button: Some(byard_core::PointerButton::Left),
            ..Default::default()
        });
        assert_eq!(runtime.evaluate_surfaces(&relay, &tap).painted, 2);
        assert_eq!(state.load(Relaxed), 7);
        for (id, label) in [(SurfaceId::MAIN, "1:1"), (second, "2:1")] {
            assert_eq!(relay.current_for(id).unwrap().texts()[0].text, label);
        }
        let changes = relay.drain_surface_changes().collect::<Vec<_>>();
        assert_eq!(changes.len(), 2);
        assert!(
            changes
                .iter()
                .all(|c| matches!(c,SurfaceChange::Configure{spec,..}
            if spec.title=="Page 1" && spec.size==(300.0,200.0)))
        );
        runtime.evaluate_surfaces(&relay, &[close(SurfaceId::MAIN)]);
        assert!(runtime.quit_requested());
        assert_eq!(relay.drain_surface_changes().count(), 2);
        assert!(relay.current_for(SurfaceId::MAIN).is_none());
        assert!(relay.current_for(second).is_none());
    }

    #[test]
    fn closing_a_window_discards_same_batch_and_late_events_without_affecting_others() {
        let relay = Relay::new().unwrap();
        let state = Arc::new(AtomicU64::new(3));
        let mut runtime = WindowRuntime::new(Program(Arc::clone(&state)));
        assert_eq!(runtime.evaluate_surfaces(&relay, &[]).painted, 2);
        relay.drain_surface_changes().for_each(drop);
        let second = SurfaceId::new(1);
        let tap_for = |surface| {
            [EventKind::PointerDown, EventKind::PointerUp].map(|kind| InputEvent {
                surface,
                kind,
                pos: (25.0, 20.0),
                button: Some(byard_core::PointerButton::Left),
                ..Default::default()
            })
        };
        // Window 2 handles close synchronously and drops key 2 immediately.
        // A tap placed after CloseRequest in the very same batch must NOT run.
        let [down, up] = tap_for(second);
        let batch = [close(second), down, up];
        runtime.evaluate_surfaces(&relay, &batch);
        assert!(!runtime.quit_requested());
        assert_eq!(state.load(Relaxed), 1);
        assert!(relay.current_for(second).is_none());
        assert!(relay.current_for(SurfaceId::MAIN).is_some());
        let changes: Vec<_> = relay.drain_surface_changes().collect();
        assert!(
            matches!(changes.as_slice(), [SurfaceChange::Destroy { id }] if *id == second),
            "{changes:?}"
        );

        // Late events after the window is gone do nothing to window 1 or state.
        let [late_down, late_up] = tap_for(second);
        runtime.evaluate_surfaces(&relay, &[late_down, late_up, close(second)]);
        assert!(!runtime.quit_requested());
        assert_eq!(state.load(Relaxed), 1);

        // Window 1 remains interactive and keeps its own state.
        let [w1_down, w1_up] = tap_for(SurfaceId::MAIN);
        assert_eq!(
            runtime.evaluate_surfaces(&relay, &[w1_down, w1_up]).painted,
            1
        );
        assert_eq!(state.load(Relaxed), 5);
        assert_eq!(
            relay.current_for(SurfaceId::MAIN).unwrap().texts()[0].text,
            "1:1"
        );
    }

    #[derive(Default)]
    struct SurfaceProbeState {
        visibility: Vec<(u64, bool)>,
        pressure: Vec<(u64, byard_core::MemoryPressure)>,
    }

    static SURFACE_PROBE_LOG: std::sync::Mutex<Option<SurfaceProbeState>> =
        std::sync::Mutex::new(None);

    fn with_surface_probe<R>(f: impl FnOnce(&mut SurfaceProbeState) -> R) -> R {
        let mut guard = SURFACE_PROBE_LOG
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let state = guard.get_or_insert_with(SurfaceProbeState::default);
        f(state)
    }

    #[derive(Default)]
    struct AotSurfaceLifecycleProbe {
        tag: u64,
    }

    impl byard_core::render::NativeProps for AotSurfaceLifecycleProbe {
        fn set_prop(&mut self, name: &str, value: &byard_core::bridge::HostValue) {
            if name == "tag"
                && let byard_core::bridge::HostValue::Int(tag) = value
            {
                self.tag = u64::try_from(*tag).unwrap_or(0);
            }
        }
    }

    impl byard_core::render::NativeView for AotSurfaceLifecycleProbe {
        fn render(
            &mut self,
            _layout: byard_core::render::Layout,
            _cx: &mut byard_core::render::RenderCtx<'_>,
        ) {
        }

        fn on_visibility(&mut self, visible: bool) {
            with_surface_probe(|s| s.visibility.push((self.tag, visible)));
        }

        fn on_memory_pressure(&mut self, level: byard_core::MemoryPressure) {
            with_surface_probe(|s| s.pressure.push((self.tag, level)));
        }
    }

    impl byard_core::render::registry::NativeViewMeta for AotSurfaceLifecycleProbe {
        const INFO: byard_core::render::registry::NativeViewInfo =
            byard_core::render::registry::NativeViewInfo {
                name: "AotSurfaceLifecycleProbe",
                props: &[byard_core::render::NativeProp {
                    name: "tag",
                    ty: byard_core::render::NativePropType::Int,
                    layout: false,
                }],
                events: &[],
                commands: &[],
            };

        fn create() -> Box<dyn byard_core::render::NativeView> {
            Box::new(Self::default())
        }
    }

    struct SharedMultiModel {
        selected: usize,
        mask: u64,
        pressures: Arc<std::sync::Mutex<Vec<byard_core::MemoryPressure>>>,
        counter: u64,
    }

    impl View for SharedMultiModel {
        fn draw(&self, column: &mut Column<'_>) {
            let key = self.selected;
            column.text(format_args!("w{key}:{}", self.counter), &Style::default());
            column.native_view(
                key,
                "AotSurfaceLifecycleProbe",
                None,
                vec![(
                    "tag".to_owned(),
                    byard_core::bridge::HostValue::Int(i64::try_from(key).unwrap_or(0)),
                )],
                &Style::default(),
            );
        }

        fn activate(&mut self, _: usize, _: &Details<'_>) -> Option<std::ops::Range<u32>> {
            None
        }

        fn memory_pressure(
            &mut self,
            level: byard_core::MemoryPressure,
        ) -> Option<byard_platform::aot::Update> {
            let mut list = self
                .pressures
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            list.push(level);
            self.counter += 1;
            Some(byard_platform::aot::Update {
                changed: true,
                overflow: None,
            })
        }
    }

    impl byard_platform::aot::WindowModel for SharedMultiModel {
        fn roots(&self, mut visit: impl FnMut(usize, SurfaceSpec)) {
            for key in [1_usize, 2_usize, 3_usize] {
                if self.mask & (1_u64 << key) != 0 {
                    let mut spec = SurfaceSpec::window(format!("Win {key}"));
                    spec.size = (240.0, 120.0);
                    visit(key, spec);
                }
            }
        }

        fn select(&mut self, key: usize) {
            self.selected = key;
        }
    }

    struct Swappable {
        inner: byard_platform::aot::SharedProgram<SharedMultiModel>,
        mask: Arc<AtomicU64>,
    }

    impl WindowProgram for Swappable {
        type Key = usize;
        type Content =
            <byard_platform::aot::SharedProgram<SharedMultiModel> as WindowProgram>::Content;
        fn revision(&self) -> u64 {
            self.inner.revision() + self.mask.load(Relaxed)
        }
        fn windows(&self, mut visit: impl FnMut(usize, SurfaceSpec)) {
            let mask = self.mask.load(Relaxed);
            for key in [1_usize, 2_usize, 3_usize] {
                if mask & (1_u64 << key) != 0 {
                    let mut spec = SurfaceSpec::window(format!("Win {key}"));
                    spec.size = (240.0, 120.0);
                    visit(key, spec);
                }
            }
        }
        fn mount(&self, key: &usize) -> Self::Content {
            self.inner.mount(key)
        }
        fn close(&mut self, key: &usize) {
            self.inner.close(key);
        }
        fn memory_pressure(&mut self, level: byard_core::MemoryPressure) {
            self.inner.memory_pressure(level);
        }
    }

    #[test]
    fn hidden_window_pauses_only_that_surface_and_memory_pressure_runs_once_after_main_closes() {
        byard_core::render::registry::register::<AotSurfaceLifecycleProbe>();
        with_surface_probe(|s| {
            s.visibility.clear();
            s.pressure.clear();
        });
        let model_pressures = Arc::new(std::sync::Mutex::new(Vec::new()));
        let mask = Arc::new(AtomicU64::new(1 << 1));
        let shared = byard_platform::aot::SharedProgram::new(SharedMultiModel {
            selected: 1,
            mask: 0,
            pressures: Arc::clone(&model_pressures),
            counter: 0,
        });
        let Ok(relay) = Relay::new() else {
            panic!("relay");
        };
        let mut rt = WindowRuntime::new(Swappable {
            inner: shared,
            mask: Arc::clone(&mask),
        });
        assert_eq!(rt.evaluate_surfaces(&relay, &[]).painted, 1);
        relay.drain_surface_changes().for_each(drop);

        // Close SurfaceId::MAIN (key 1) and open SurfaceId(1) (key 2) and SurfaceId(2) (key 3).
        mask.store((1 << 2) | (1 << 3), Relaxed);
        assert_eq!(rt.evaluate_surfaces(&relay, &[]).painted, 2);
        let win_a = SurfaceId::new(1);
        let win_b = SurfaceId::new(2);
        let changes: Vec<_> = relay.drain_surface_changes().collect();
        assert!(changes.contains(&SurfaceChange::Destroy {
            id: SurfaceId::MAIN
        }));

        with_surface_probe(|s| {
            s.visibility.clear();
            s.pressure.clear();
        });

        // Hide win_a only.
        let hide_a = InputEvent {
            surface: win_a,
            kind: EventKind::SurfaceVisibility,
            payload: Some(InputPayload::Bool(false)),
            ..Default::default()
        };
        assert_eq!(rt.evaluate_surfaces(&relay, &[hide_a]).painted, 0);
        with_surface_probe(|s| assert_eq!(s.visibility, vec![(2, false)]));

        // Deliver memory pressure tagged with already-closed SurfaceId::MAIN.
        let pressure = InputEvent {
            surface: SurfaceId::MAIN,
            kind: EventKind::MemoryPressure,
            payload: Some(InputPayload::MemoryPressure(
                byard_core::MemoryPressure::Moderate,
            )),
            ..Default::default()
        };
        // Only visible win_b repaints; hidden win_a stays paused.
        assert_eq!(rt.evaluate_surfaces(&relay, &[pressure]).painted, 1);
        assert_eq!(
            *model_pressures
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            vec![byard_core::MemoryPressure::Moderate]
        );
        with_surface_probe(|s| {
            let mut tags: Vec<u64> = s.pressure.iter().map(|(t, _)| *t).collect();
            tags.sort_unstable();
            assert_eq!(tags, vec![2, 3]);
            assert!(
                s.pressure
                    .iter()
                    .all(|(_, lvl)| *lvl == byard_core::MemoryPressure::Moderate)
            );
        });
        assert_eq!(
            relay
                .current_for(win_b)
                .unwrap_or_else(|| panic!("win_b frame"))
                .texts()[0]
                .text,
            "w3:1"
        );
        assert_eq!(
            relay
                .current_for(win_a)
                .unwrap_or_else(|| panic!("win_a frame"))
                .texts()[0]
                .text,
            "w2:0"
        );

        // Reveal win_a: it paints once with the updated shared state.
        let reveal_a = InputEvent {
            surface: win_a,
            kind: EventKind::SurfaceVisibility,
            payload: Some(InputPayload::Bool(true)),
            ..Default::default()
        };
        assert_eq!(rt.evaluate_surfaces(&relay, &[reveal_a]).painted, 1);
        assert_eq!(
            relay
                .current_for(win_a)
                .unwrap_or_else(|| panic!("win_a frame after reveal"))
                .texts()[0]
                .text,
            "w2:1"
        );
        with_surface_probe(|s| assert_eq!(s.visibility, vec![(2, false), (2, true)]));
    }
}
