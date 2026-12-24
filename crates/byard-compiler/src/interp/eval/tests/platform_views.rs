//! Platform views in the interpreter (RFC-0069 §2 to §4): the element mounts a
//! main-thread view, its props are sent only when they change, its placement
//! follows layout and clip, it is hidden rather than destroyed when it stops
//! drawing, and it is destroyed when the tree is lowered again.

use super::*;
use byard_core::raw_window_handle as handles;
use byard_core::render::{
    Host, Image, NativeProp, NativePropType, PlatformView, PlatformViewChange, PlatformViewError,
    PlatformViewInfo, PlatformViewMeta,
};

#[derive(Default)]
struct Probe {
    label: String,
    session: String,
}

impl byard_core::render::NativeProps for Probe {
    fn set_prop(&mut self, name: &str, value: &byard_core::bridge::HostValue) {
        if let byard_core::bridge::HostValue::Str(s) = value {
            match name {
                "label" => self.label.clone_from(s),
                "session" => self.session.clone_from(s),
                _ => {}
            }
        }
    }
}

impl PlatformView for Probe {
    fn create(&mut self, _host: &mut Host<'_>) -> Result<(), PlatformViewError> {
        Ok(())
    }

    fn destroy(&mut self, host: &mut Host<'_>) {
        host.emitter().emit(
            "session",
            byard_core::bridge::HostValue::Str("final-blob".into()),
        );
    }
}

struct TestWindow;

impl handles::HasWindowHandle for TestWindow {
    fn window_handle(&self) -> Result<handles::WindowHandle<'_>, handles::HandleError> {
        Err(handles::HandleError::NotSupported)
    }
}

impl handles::HasDisplayHandle for TestWindow {
    fn display_handle(&self) -> Result<handles::DisplayHandle<'_>, handles::HandleError> {
        Err(handles::HandleError::NotSupported)
    }
}

impl PlatformViewMeta for Probe {
    const INFO: PlatformViewInfo = PlatformViewInfo {
        name: "Probe",
        props: &[
            NativeProp {
                name: "label",
                ty: NativePropType::Str,
                layout: false,
            },
            NativeProp {
                name: "session",
                ty: NativePropType::Str,
                layout: false,
            },
        ],
        events: &["picked", "session"],
        commands: &[
            byard_core::render::NativeCommand {
                name: "doThing",
                args: &[NativePropType::Int],
                returns: None,
            },
            byard_core::render::NativeCommand {
                name: "moveTo",
                args: &[NativePropType::Float],
                returns: None,
            },
        ],
    };

    fn create() -> Box<dyn PlatformView> {
        Box::new(Self::default())
    }
}

fn register_probe() {
    byard_core::render::platform::register::<Probe>();
}

/// An interpreter with a change queue, so a platform view can be mounted.
fn wired(
    src: &str,
) -> (
    Interpreter,
    Vec<RenderNode>,
    byard_core::relay::PlatformChangeSender,
) {
    let (interp, tree, changes, _input, _sender) = wired_input(src);
    (interp, tree, changes)
}

/// [`wired`], also handing back the input queue a platform view's OS half
/// raises events into.
fn wired_input(
    src: &str,
) -> (
    Interpreter,
    Vec<RenderNode>,
    byard_core::relay::PlatformChangeSender,
    crossbeam_channel::Receiver<byard_core::InputEvent>,
    byard_core::relay::InputSender,
) {
    register_probe();
    let parsed = crate::parser::parse(src);
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    let mut interp = Interpreter::new();
    interp.load_views(&parsed.views);
    let changes = byard_core::relay::PlatformChangeSender::new();
    let (input, input_rx) = crossbeam_channel::unbounded();
    let sender = byard_core::relay::InputSender::new(input);
    // Lowering makes the entry; the first frame the element is drawn on asks
    // for its OS view, since only then is its surface known.
    interp.set_platform_channels(changes.clone(), sender.clone());
    let known: Vec<&str> = parsed.views.iter().map(|v| v.name.as_str()).collect();
    let view = parsed
        .views
        .iter()
        .find(|v| v.name.as_str() == "V")
        .unwrap();
    let tree = interp.lower_view(view, &known);
    (interp, tree, changes, input_rx, sender)
}

fn render(interp: &mut Interpreter, tree: &[RenderNode]) -> byard_core::frame::RenderFrame {
    let mut frame = byard_core::frame::RenderFrame::new();
    interp.render(tree, &mut frame, 300.0, 200.0);
    frame
}

fn drain(changes: &byard_core::relay::PlatformChangeSender) -> Vec<PlatformViewChange> {
    changes.drain()
}

fn signal(interp: &mut Interpreter, name: &str) -> SignalId {
    let value = interp
        .env
        .lookup(&crate::symbol::Symbol::intern(name))
        .cloned()
        .unwrap_or_else(|| panic!("{name} is in scope"));
    let Value::Signal(sig) = value else {
        panic!("a var is a signal, got {value:?}");
    };
    sig
}

#[test]
fn an_ancestor_the_os_view_cannot_follow_is_warned_about_at_check_time() {
    register_probe();
    let (interp, _tree) = lower_named(
        "View V() {
            Box #[scale: 2] {
                Probe #[width: 10, height: 10]
            }
        }",
        "V",
    );
    assert!(
        interp.errors().iter().any(|e| matches!(
            e,
            CompileError::PlatformViewApproximated { view, attribute, .. }
                if view == "Probe" && attribute == "scale"
        )),
        "a scaled ancestor is approximated: {:?}",
        interp.errors()
    );
    // One warning per attribute, not one per frame or per path.
    assert_eq!(
        interp
            .errors()
            .iter()
            .filter(|e| matches!(e, CompileError::PlatformViewApproximated { .. }))
            .count(),
        1
    );
}

#[test]
fn a_plain_platform_view_has_nothing_approximated() {
    register_probe();
    let (interp, _tree) = lower_named(
        "View V() {
            Column {
                Probe #[width: 10, height: 10]
            }
        }",
        "V",
    );
    assert!(
        !interp
            .errors()
            .iter()
            .any(|e| matches!(e, CompileError::PlatformViewApproximated { .. })),
        "{:?}",
        interp.errors()
    );
}

#[test]
fn a_platform_view_mounts_and_follows_its_layout_rect() {
    let (mut interp, tree, rx) = wired(
        "View V() {
            Column #[m: 20] {
                Probe #[label: \"hello\", width: 100, height: 50]
            }
        }",
    );
    assert!(interp.errors().is_empty(), "{:?}", interp.errors());
    let frame = render(&mut interp, &tree);

    let changes = drain(&rx);
    assert!(
        changes
            .iter()
            .any(|c| matches!(c, PlatformViewChange::Create { name, .. } if name == "Probe")),
        "the element asks the main thread for its OS view: {changes:?}"
    );
    assert!(
        changes.iter().any(
            |c| matches!(c, PlatformViewChange::Props { name, value, .. }
            if name == "label" && *value == byard_core::bridge::HostValue::Str("hello".into()))
        ),
        "its prop is sent: {changes:?}"
    );

    let placements = frame.placements();
    assert_eq!(placements.len(), 1, "{placements:?}");
    let p = &placements[0];
    assert!(p.visible);
    assert!((p.rect.x - 20.0).abs() < 0.5, "{:?}", p.rect);
    assert!((p.rect.y - 20.0).abs() < 0.5, "{:?}", p.rect);
    assert!((p.rect.width - 100.0).abs() < 0.5, "{:?}", p.rect);
    assert!((p.rect.height - 50.0).abs() < 0.5, "{:?}", p.rect);
}

#[test]
fn a_translated_ancestor_moves_the_os_view() {
    // The path a NavStack transition takes: the screen slides through an
    // inherited transform, and the OS view has to slide with it.
    let (mut interp, tree, _rx) = wired(
        "View V() {
            Box #[translate: (x: 30, y: 10)] {
                Probe #[width: 50, height: 50]
            }
        }",
    );
    let frame = render(&mut interp, &tree);
    let p = frame.placements().first().expect("a placement");
    assert!((p.rect.x - 30.0).abs() < 0.5, "{:?}", p.rect);
    assert!((p.rect.y - 10.0).abs() < 0.5, "{:?}", p.rect);
}

#[test]
fn an_unchanged_prop_is_sent_once() {
    let (mut interp, tree, rx) = wired(
        "View V() {
            Probe #[label: \"same\", width: 80, height: 40]
        }",
    );
    render(&mut interp, &tree);
    let first = drain(&rx);
    assert!(
        first
            .iter()
            .any(|c| matches!(c, PlatformViewChange::Props { .. }))
    );
    // A second frame with the same value queues nothing: the main thread
    // already has it.
    render(&mut interp, &tree);
    assert!(
        !drain(&rx)
            .iter()
            .any(|c| matches!(c, PlatformViewChange::Props { .. })),
        "an unchanged prop must not be sent again"
    );
}

#[test]
fn a_platform_view_in_a_scroll_view_follows_the_scroll_and_the_clip() {
    let (mut interp, tree, _rx) = wired(
        "View V() {
            ScrollView #[height: 100, offset: (y: 10)] {
                Probe #[width: 50, height: 50]
                Box #[width: 50, height: 400] {}
            }
        }",
    );
    let frame = render(&mut interp, &tree);
    let p = frame
        .placements()
        .iter()
        .find(|p| p.visible)
        .expect("the probe is in view");
    // Scrolled up by ten: the OS view moves with the content.
    assert!((p.rect.y + 10.0).abs() < 0.5, "{:?}", p.rect);
    let clip = p.clip.expect("a ScrollView clips what it shows");
    assert!((clip.rect.height - 100.0).abs() < 0.5, "{:?}", clip.rect);
}

#[test]
fn a_view_scrolled_out_of_its_scroll_view_is_hidden() {
    let (mut interp, tree, _rx) = wired(
        "View V() {
            var y = 0
            ScrollView #[height: 100, offset: (y: y)] {
                Probe #[width: 50, height: 50]
                Box #[width: 50, height: 1000] {}
            }
        }",
    );
    let first = render(&mut interp, &tree);
    assert!(first.placements().iter().any(|p| p.visible));
    let y = signal(&mut interp, "y");
    interp.ctx.write_signal(y, Value::Float(500.0));
    let gone = render(&mut interp, &tree);
    let p = gone
        .placements()
        .iter()
        .find(|p| !p.visible)
        .expect("the culled view is hidden");
    assert_eq!(p.view, first.placements()[0].view, "same view, hidden");
}

#[test]
fn lowering_again_destroys_the_os_view() {
    let src = "View V() {
        Probe #[width: 50, height: 50]
    }";
    let (mut interp, tree, rx) = wired(src);
    render(&mut interp, &tree);
    let created = drain(&rx)
        .into_iter()
        .find_map(|c| match c {
            PlatformViewChange::Create { view, .. } => Some(view),
            _ => None,
        })
        .expect("created");
    // The same view lowered again: the previous tree's views are retired.
    let parsed = crate::parser::parse(src);
    let view = parsed.views.first().expect("V");
    let _ = interp.lower_view(view, &["V"]);
    let destroyed: Vec<_> = drain(&rx)
        .into_iter()
        .filter_map(|c| match c {
            PlatformViewChange::Destroy { view } => Some(view),
            _ => None,
        })
        .collect();
    assert_eq!(destroyed, [created], "the old OS view is destroyed");
}

/// With no window, the element still takes its box and draws a faint panel
/// there, named, with the `str` props it was given (RFC-0069 §11).
#[test]
fn headless_draws_the_placeholder_at_the_elements_rect() {
    register_probe();
    let (mut interp, tree) = lower_named(
        "View V() {
            Column #[m: 20] {
                Probe #[label: \"hello\", width: 100, height: 50]
            }
        }",
        "V",
    );
    let frame = render(&mut interp, &tree);
    let panel = frame
        .instances()
        .iter()
        .find(|b| b.rect[0] >= 20.0)
        .expect("a placeholder panel");
    assert!((panel.rect[0] - 20.0).abs() < 0.5, "{:?}", panel.rect);
    assert!((panel.rect[1] - 20.0).abs() < 0.5, "{:?}", panel.rect);
    assert!((panel.rect[2] - 100.0).abs() < 0.5, "{:?}", panel.rect);
    assert!((panel.rect[3] - 50.0).abs() < 0.5, "{:?}", panel.rect);
    let ink = crate::interp::intrinsics::color_to_rgba(interp.theme.on_surface(), false);
    assert_eq!(panel.color[..3], ink[..3], "in the colour of the text");
    assert!(panel.color[3] > 0.0 && panel.color[3] < 0.1, "and faint");
    let texts: Vec<&str> = frame.texts().iter().map(|t| t.text.as_str()).collect();
    assert!(texts.contains(&"Probe"), "{texts:?}");
    assert!(texts.contains(&"label: hello"), "{texts:?}");
}

/// A linked view that can draw itself replaces the placeholder with its
/// snapshot, which the shot uploads as a texture.
#[test]
fn a_snapshot_is_drawn_instead_of_the_placeholder() {
    struct Pictured;

    impl byard_core::render::NativeProps for Pictured {}

    impl PlatformView for Pictured {
        fn create(&mut self, _host: &mut Host<'_>) -> Result<(), PlatformViewError> {
            Ok(())
        }

        fn snapshot(&self) -> Option<Image> {
            Some(Image::solid(2, 2, [1, 2, 3, 255]))
        }
    }

    impl PlatformViewMeta for Pictured {
        const INFO: PlatformViewInfo = PlatformViewInfo {
            name: "PicturedProbe",
            props: &[],
            events: &[],
            commands: &[],
        };

        fn create() -> Box<dyn PlatformView> {
            Box::new(Self)
        }
    }
    byard_core::render::platform::register::<Pictured>();
    let (mut interp, tree) =
        lower_named("View V() { PicturedProbe #[width: 30, height: 20] }", "V");
    let frame = render(&mut interp, &tree);
    let textures = frame.textures();
    assert_eq!(textures.len(), 1, "one snapshot quad");
    assert_eq!(textures[0].rect, [0.0, 0.0, 30.0, 20.0]);
    let snapshots = interp.take_snapshots();
    assert_eq!(snapshots.len(), 1);
    assert_eq!(snapshots[0].1, Image::solid(2, 2, [1, 2, 3, 255]));
    assert!(interp.take_snapshots().is_empty(), "taken once");
}

/// A command on an element's `as` name reaches the platform view's queue and
/// is recorded in order (RFC-0070 §4).
#[test]
fn a_command_on_an_elements_name_is_sent_and_recorded() {
    let (mut interp, tree, rx) = wired(
        "View V() {
            Probe #[label: \"x\"] as probe
            on mount => probe.doThing(3)
        }",
    );
    render(&mut interp, &tree);
    interp.tick();
    assert_eq!(
        interp.platform_commands("probe").unwrap(),
        ["doThing(3)"],
        "recorded for a test"
    );
    let changes = drain(&rx);
    let sent: Vec<&str> = changes
        .iter()
        .filter_map(|c| match c {
            PlatformViewChange::Command { name, .. } => Some(name.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(sent, ["doThing"], "sent to the main thread too");
}

#[test]
fn an_overlay_over_a_platform_view_is_promoted_into_a_child_surface() {
    let (mut interp, tree, _rx) = wired(
        "View V() {
            Column {
                Probe #[width: 100, height: 100]
                Overlay #[modal: false] {
                    Box #[at: (x: 10, y: 10), width: 50, height: 50, bg: 0xFFFFFF] {}
                }
            }
        }",
    );
    assert!(interp.errors().is_empty(), "{:?}", interp.errors());
    let frame = render(&mut interp, &tree);
    assert_eq!(frame.promoted().len(), 1, "the overlay is promoted");
    let promoted = &frame.promoted()[0];
    assert!(!promoted.modal);
    // The surface covers the menu (clamped to the window, so it starts at 0
    // when the shadow allowance would reach outside it).
    assert!(promoted.rect.x <= 10.0, "{:?}", promoted.rect);
    assert!(promoted.rect.y <= 10.0, "{:?}", promoted.rect);
    assert!(
        promoted.rect.x + promoted.rect.width >= 60.0,
        "{:?}",
        promoted.rect
    );
    // The copy lives in the child surface's space: the menu was painted at
    // the window's coordinates and moved by the surface origin.
    let box_copy = promoted.frame.instances().first().expect("the box copy");
    assert!(
        (box_copy.transform.translate[0] - (10.0 - promoted.rect.x)).abs() < 0.5,
        "{:?}",
        box_copy.transform
    );
    // The window's own frame still has the overlay's primitives for the parts
    // outside the platform view, and its placement.
    assert!(frame.placements().iter().any(|p| p.visible));
}

/// With no host the view is a placeholder in the window's surface, and so is what
/// opens above it: a child surface would be drawn nowhere.
#[test]
fn an_overlay_over_a_placeholder_is_drawn_by_the_window() {
    register_probe();
    let (mut interp, tree) = lower_named(
        "View V() {
            Column {
                Probe #[width: 100, height: 100]
                Overlay #[modal: false] {
                    Box #[at: (x: 10, y: 10), width: 50, height: 50, bg: 0xFF0000] {}
                }
            }
        }",
        "V",
    );
    let frame = render(&mut interp, &tree);
    assert!(frame.promoted().is_empty());
    let menu = frame
        .instances()
        .iter()
        .find(|b| (b.rect[2] - 50.0).abs() < 0.5)
        .unwrap();
    assert!(menu.color[0] > 0.9 && menu.color[2] < 0.1, "{menu:?}");
}

#[test]
fn an_overlay_that_misses_every_platform_view_is_not_promoted() {
    let (mut interp, tree, _rx) = wired(
        "View V() {
            Column {
                Probe #[width: 100, height: 100]
                Overlay #[modal: false] {
                    Box #[at: (x: 200, y: 150), width: 40, height: 30, bg: 0xFFFFFF] {}
                }
            }
        }",
    );
    let frame = render(&mut interp, &tree);
    assert!(
        frame.promoted().is_empty(),
        "a menu away from the OS view stays in the window's surface"
    );
}

#[test]
fn a_modal_overlays_scrim_is_promoted_over_the_platform_view_it_dims() {
    let (mut interp, tree, _rx) = wired(
        "View V() {
            Column {
                Probe #[width: 100, height: 100]
                Overlay {
                    Box #[anchor: center, width: 80, height: 60, bg: 0xFFFFFF] {}
                }
            }
        }",
    );
    let frame = render(&mut interp, &tree);
    let promoted = frame.promoted().first().expect("a modal is promoted");
    assert!(promoted.modal);
    // The scrim covers the viewport, so the child surface is the window.
    assert_eq!(
        promoted.rect,
        byard_core::frame::Rect::new(0.0, 0.0, 300.0, 200.0)
    );
    // The scrim is in the copy, with alpha, so the OS view under it is dimmed.
    assert!(
        promoted
            .frame
            .instances()
            .iter()
            .any(|b| b.rect[2] >= 300.0 && b.color[3] > 0.0 && b.color[3] < 1.0),
        "the scrim is part of the promoted surface"
    );
}

#[test]
fn a_non_overlay_drawn_over_a_platform_view_is_warned_about() {
    let (mut interp, tree, _rx) = wired(
        "View V() {
            ZStack {
                Probe #[width: 100, height: 100]
                Box #[width: 50, height: 50, bg: 0xFF0000] {}
            }
        }",
    );
    let _ = render(&mut interp, &tree);
    assert!(
        interp.perf_warnings().iter().any(|w| matches!(
            w,
            super::super::PerfWarning::DrawnUnderPlatformView { element, view }
                if element == "Box" && view == "Probe"
        )),
        "{:?}",
        interp.perf_warnings()
    );
    // Once, not once a frame: the next frame reports it no more.
    let _ = render(&mut interp, &tree);
    assert!(
        !interp
            .perf_warnings()
            .iter()
            .any(|w| matches!(w, super::super::PerfWarning::DrawnUnderPlatformView { .. })),
        "{:?}",
        interp.perf_warnings()
    );
}

#[test]
fn an_element_behind_a_platform_view_is_not_warned_about() {
    let (mut interp, tree, _rx) = wired(
        "View V() {
            ZStack {
                Box #[width: 50, height: 50, bg: 0xFF0000] {}
                Probe #[width: 100, height: 100]
            }
        }",
    );
    let _ = render(&mut interp, &tree);
    assert!(
        !interp
            .perf_warnings()
            .iter()
            .any(|w| matches!(w, super::super::PerfWarning::DrawnUnderPlatformView { .. })),
        "painted before the OS view is behind it by design: {:?}",
        interp.perf_warnings()
    );
}

#[test]
fn an_overlay_over_a_platform_view_is_not_warned_about() {
    let (mut interp, tree, _rx) = wired(
        "View V() {
            Column {
                Probe #[width: 100, height: 100]
                Overlay #[modal: false] {
                    Box #[at: (x: 10, y: 10), width: 50, height: 50, bg: 0xFFFFFF] {}
                }
            }
        }",
    );
    let _ = render(&mut interp, &tree);
    assert!(
        !interp
            .perf_warnings()
            .iter()
            .any(|w| matches!(w, super::super::PerfWarning::DrawnUnderPlatformView { .. })),
        "an overlay is the one thing allowed above a platform view: {:?}",
        interp.perf_warnings()
    );
}

#[test]
fn an_event_from_the_view_reaches_the_elements_handler() {
    let (mut interp, tree, _rx) = wired(
        "View V() {
            var count = 0
            Probe #[picked(v) => count = v]
        }",
    );
    interp.tick();
    render(&mut interp, &tree);
    let view = interp
        .platform
        .as_ref()
        .and_then(|p| p.views.iter().flatten().next())
        .map(|e| e.id)
        .expect("mounted");
    let event = byard_core::InputEvent {
        surface: byard_core::SurfaceId::MAIN,
        kind: byard_core::EventKind::PlatformEvent,
        pos: (0.0, 0.0),
        delta: (0.0, 0.0),
        payload: Some(byard_core::InputPayload::Platform {
            view,
            event: "picked".to_string(),
            value: byard_core::bridge::HostValue::Int(7),
        }),
        time_ms: 0,
        mods: byard_core::KeyModifiers::default(),
        ..byard_core::platform::InputEvent::default()
    };
    interp.dispatch_events(&[event]);
    let count = signal(&mut interp, "count");
    assert_eq!(interp.ctx.read_signal(count), Value::Int(7));
}

/// A command given a field of its handler's payload is sent the value, not
/// `Unit`: the arguments are lowered with the payload name like every other
/// expression in the action.
#[test]
fn a_command_given_a_payload_field_is_sent_its_value() {
    let (mut interp, tree, _rx) = wired(
        "View V() {
            Column #[width: 300, height: 200] {
                Box #[width: 200, height: 50, pointer_down(e) => probe.moveTo(e.x)]
                Probe #[label: \"x\", picked(v) => probe.doThing(v)] as probe
            }
        }",
    );
    assert!(interp.errors().is_empty(), "{:?}", interp.errors());
    interp.tick();
    render(&mut interp, &tree);
    interp.dispatch_events(&[press(40.0, 10.0)]);
    interp.tick();
    let view = probe(&interp).0;
    interp.dispatch_events(&[byard_core::InputEvent {
        surface: byard_core::SurfaceId::MAIN,
        kind: byard_core::EventKind::PlatformEvent,
        payload: Some(byard_core::InputPayload::Platform {
            view,
            event: "picked".to_string(),
            value: byard_core::bridge::HostValue::Int(7),
        }),
        ..byard_core::platform::InputEvent::default()
    }]);
    interp.tick();
    assert_eq!(
        interp.platform_commands("probe").unwrap(),
        ["moveTo(40)", "doThing(7)"]
    );
}

// Focus and keyboard (RFC-0069 §7)

/// A page with a field, the platform view, and another field: Tab reaches
/// them in that order.
const FOCUS_PAGE: &str = "View V() {
    var a = \"\"
    var b = \"\"
    Column #[width: 300, height: 300] {
        TextField #[bind: a, width: 200, height: 30]
        Box #[width: 200, height: 80] {
            on focus_within { bg: 0xFF0000 }
            Probe #[width: 100, height: 50]
        }
        TextField #[bind: b, width: 200, height: 30]
    }
}";

fn key_event(kind: byard_core::EventKind, name: &str, shift: bool) -> byard_core::InputEvent {
    byard_core::InputEvent::new(
        byard_core::SurfaceId::MAIN,
        kind,
        (0.0, 0.0),
        (0.0, 0.0),
        Some(byard_core::InputPayload::Key(name.to_string())),
        0,
        byard_core::KeyModifiers {
            shift,
            ..byard_core::KeyModifiers::default()
        },
    )
}

fn focus_event(
    view: byard_core::render::PlatformViewId,
    change: byard_core::platform::PlatformFocusChange,
) -> byard_core::InputEvent {
    byard_core::InputEvent::new(
        byard_core::SurfaceId::MAIN,
        byard_core::EventKind::PlatformFocus,
        (0.0, 0.0),
        (0.0, 0.0),
        Some(byard_core::InputPayload::PlatformFocus { view, change }),
        0,
        byard_core::KeyModifiers::default(),
    )
}

fn press(x: f32, y: f32) -> byard_core::InputEvent {
    let mut ev = pointer(byard_core::EventKind::PointerDown, x, y, 10);
    ev.button = Some(byard_core::PointerButton::Left);
    ev
}

/// The view id and element index of the mounted probe.
fn probe(interp: &Interpreter) -> (byard_core::render::PlatformViewId, u32) {
    let entry = interp
        .platform
        .as_ref()
        .expect("platform")
        .views
        .iter()
        .flatten()
        .next()
        .expect("mounted");
    (entry.id, entry.elem.expect("drawn once"))
}

fn focus_changes(rx: &byard_core::relay::PlatformChangeSender) -> Vec<PlatformViewChange> {
    drain(rx)
        .into_iter()
        .filter(|c| {
            matches!(
                c,
                PlatformViewChange::Focus { .. } | PlatformViewChange::Blur { .. }
            )
        })
        .collect()
}

#[test]
fn tab_enters_at_the_start_and_shift_tab_at_the_end() {
    let (mut interp, tree, rx) = wired(FOCUS_PAGE);
    render(&mut interp, &tree);
    drain(&rx);
    let (id, _) = probe(&interp);

    // Tab: the field, then the platform view.
    interp.dispatch_events(&[key_event(byard_core::EventKind::KeyDown, "Tab", false)]);
    render(&mut interp, &tree);
    assert!(
        focus_changes(&rx).is_empty(),
        "the field is not a platform view"
    );
    interp.dispatch_events(&[key_event(byard_core::EventKind::KeyDown, "Tab", false)]);
    render(&mut interp, &tree);
    assert!(
        matches!(
            focus_changes(&rx).as_slice(),
            [PlatformViewChange::Focus {
                view,
                from: byard_core::render::FocusFrom::Start,
            }] if *view == id
        ),
        "Tab enters at the first control"
    );

    // Tab again: out to the last field, and the OS view is told.
    interp.dispatch_events(&[key_event(byard_core::EventKind::KeyDown, "Tab", false)]);
    render(&mut interp, &tree);
    assert!(
        matches!(
            focus_changes(&rx).as_slice(),
            [PlatformViewChange::Blur { view }] if *view == id
        ),
        "Tab leaves, so the OS view gives focus back"
    );
    // Shift+Tab: back in, from the last control.
    interp.dispatch_events(&[key_event(byard_core::EventKind::KeyDown, "Tab", true)]);
    render(&mut interp, &tree);
    assert!(
        matches!(
            focus_changes(&rx).as_slice(),
            [PlatformViewChange::Focus {
                view,
                from: byard_core::render::FocusFrom::End,
            }] if *view == id
        ),
        "Shift+Tab enters at the last control"
    );
}

#[test]
fn a_tab_the_os_view_lets_go_moves_to_the_next_or_previous_stop() {
    let (mut interp, tree, rx) = wired(FOCUS_PAGE);
    render(&mut interp, &tree);
    drain(&rx);
    let (id, elem) = probe(&interp);

    // Two Tabs put focus in the platform view.
    for _ in 0..2 {
        interp.dispatch_events(&[key_event(byard_core::EventKind::KeyDown, "Tab", false)]);
        render(&mut interp, &tree);
    }
    assert_eq!(interp.router.focused(), Some(elem));
    drain(&rx);

    // The OS view let Tab go past its end.
    interp.dispatch_events(&[focus_event(
        id,
        byard_core::platform::PlatformFocusChange::LeftForward,
    )]);
    render(&mut interp, &tree);
    assert_ne!(interp.router.focused(), Some(elem), "focus moved on");
    assert!(matches!(
        focus_changes(&rx).as_slice(),
        [PlatformViewChange::Blur { view }] if *view == id
    ));

    // Shift+Tab goes back in from the end, and letting it go backwards moves
    // to the previous stop.
    interp.dispatch_events(&[key_event(byard_core::EventKind::KeyDown, "Tab", true)]);
    render(&mut interp, &tree);
    assert_eq!(interp.router.focused(), Some(elem), "focus came back");
    assert!(matches!(
        focus_changes(&rx).as_slice(),
        [PlatformViewChange::Focus {
            view,
            from: byard_core::render::FocusFrom::End,
        }] if *view == id
    ));
    interp.dispatch_events(&[focus_event(
        id,
        byard_core::platform::PlatformFocusChange::LeftBackward,
    )]);
    render(&mut interp, &tree);
    assert_ne!(interp.router.focused(), Some(elem), "focus went back");
    assert!(matches!(
        focus_changes(&rx).as_slice(),
        [PlatformViewChange::Blur { view }] if *view == id
    ));
}

#[test]
fn a_click_on_either_side_moves_focus_and_focus_within_follows() {
    let (mut interp, tree, rx) = wired(FOCUS_PAGE);
    render(&mut interp, &tree);
    drain(&rx);
    let (id, elem) = probe(&interp);
    let parent = interp
        .atlas
        .parent_node(interp.atlas.node_at(elem).expect("the probe's node"))
        .and_then(|n| interp.atlas.node_index(n))
        .expect("its container");
    let within = |interp: &mut Interpreter| {
        interp
            .element_style_state(parent)
            .contains(crate::interp::events::StyleState::FOCUS_WITHIN)
    };
    assert!(!within(&mut interp), "nothing has focus yet");

    // A click on the OS view: its element takes Byard's focus too.
    interp.dispatch_events(&[focus_event(
        id,
        byard_core::platform::PlatformFocusChange::Gained,
    )]);
    render(&mut interp, &tree);
    assert_eq!(interp.router.focused(), Some(elem));
    assert!(within(&mut interp), "focus_within holds on its container");

    // A click on Byard content: the OS view is told it lost focus.
    interp.dispatch_events(&[press(20.0, 20.0)]);
    render(&mut interp, &tree);
    assert_ne!(interp.router.focused(), Some(elem));
    assert!(!within(&mut interp));
    assert!(matches!(
        focus_changes(&rx).as_slice(),
        [PlatformViewChange::Blur { view }] if *view == id
    ));

    // A click on the platform view's place: it focuses like a button.
    interp.dispatch_events(&[press(50.0, 75.0)]);
    render(&mut interp, &tree);
    assert_eq!(interp.router.focused(), Some(elem));
    assert!(within(&mut interp));
    assert!(matches!(
        focus_changes(&rx).as_slice(),
        [PlatformViewChange::Focus { view, .. }] if *view == id
    ));

    // A click on unfocusable Byard content (outside every focusable) also
    // takes focus back from the OS view.
    interp.dispatch_events(&[press(250.0, 250.0)]);
    render(&mut interp, &tree);
    assert_eq!(interp.router.focused(), None);
    assert!(!within(&mut interp));
    assert!(matches!(
        focus_changes(&rx).as_slice(),
        [PlatformViewChange::Blur { view }] if *view == id
    ));
}

#[test]
fn a_key_the_os_view_does_not_take_comes_back_to_byard() {
    let (mut interp, tree, _changes, input, sender) = wired_input(
        "View V() {
            var last = \"\"
            Probe #[key_down(k) => last = k, width: 100, height: 50]
        }",
    );
    render(&mut interp, &tree);
    // Tab puts Byard's focus on the platform view, as the OS view has it.
    interp.dispatch_events(&[key_event(byard_core::EventKind::KeyDown, "Tab", false)]);
    render(&mut interp, &tree);
    let (id, _) = probe(&interp);
    assert!(interp.router.focused().is_some());

    // A chord the OS view did not consume is offered back by its Rust half,
    // with the modifiers and the physical key, and reaches Byard as any key.
    let emitter = byard_core::render::PlatformEmitter::new(id, byard_core::SurfaceId::MAIN, sender);
    emitter.key(
        true,
        "l",
        byard_core::KeyModifiers {
            meta: true,
            ..byard_core::KeyModifiers::default()
        },
        byard_core::PhysicalKey::Named("KeyL"),
        false,
    );
    let event = input.try_recv().expect("the key is offered back");
    assert_eq!(event.kind, byard_core::EventKind::KeyDown);
    assert!(event.mods.meta);
    interp.dispatch_events(&[event]);
    let last = signal(&mut interp, "last");
    assert_eq!(interp.ctx.read_signal(last), Value::Str("l".into()));
}

#[test]
fn only_the_focus_owners_side_has_the_ime() {
    let (mut interp, tree, _rx) = wired(FOCUS_PAGE);
    let mut frame = render(&mut interp, &tree);
    assert_eq!(frame.text_input(), None, "nothing is focused yet");

    // The field: Byard's IME is on.
    interp.dispatch_events(&[key_event(byard_core::EventKind::KeyDown, "Tab", false)]);
    frame = render(&mut interp, &tree);
    assert!(
        frame.text_input().is_some(),
        "the focused field places the IME"
    );

    // The platform view: Byard's IME goes off, the OS view's is its own.
    interp.dispatch_events(&[key_event(byard_core::EventKind::KeyDown, "Tab", false)]);
    frame = render(&mut interp, &tree);
    assert_eq!(frame.text_input(), None, "one IME client at a time");

    // Back to the field, then a composition, then into the view: Byard's
    // pending preedit is dropped (RFC-0040 §6), the platform commits or
    // cancels the OS view's own on blur.
    interp.dispatch_events(&[key_event(byard_core::EventKind::KeyDown, "Tab", true)]);
    render(&mut interp, &tree);
    let preedit = byard_core::InputEvent::new(
        byard_core::SurfaceId::MAIN,
        byard_core::EventKind::Composition,
        (0.0, 0.0),
        (0.0, 0.0),
        Some(byard_core::InputPayload::Preedit {
            text: "に".into(),
            cursor: Some((3, 3)),
        }),
        0,
        byard_core::KeyModifiers::default(),
    );
    interp.dispatch_events(&[preedit]);
    assert_eq!(
        interp.composition_text(),
        Some("に"),
        "the field is composing"
    );
    interp.dispatch_events(&[key_event(byard_core::EventKind::KeyDown, "Tab", false)]);
    assert_eq!(
        interp.composition_text(),
        None,
        "focus leaving the field drops its preedit"
    );
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
#[test]
fn rounded_clip_and_opacity_warn_on_linux() {
    register_probe();
    let (mut interp, tree, _rx) = wired(
        "View V() {
            Box #[rrect: 8] {
                Probe #[width: 50, height: 50, opacity: 0.5]
            }
        }",
    );
    assert!(
        interp.errors().iter().any(|e| matches!(
            e,
            CompileError::PlatformViewApproximated { attribute, .. } if attribute == "rounded clip"
        )),
        "{:?}",
        interp.errors()
    );
    assert!(
        interp.errors().iter().any(|e| matches!(
            e,
            CompileError::PlatformViewApproximated { attribute, .. } if attribute == "opacity"
        )),
        "{:?}",
        interp.errors()
    );

    let _frame = render(&mut interp, &tree);
    assert!(
        interp.perf_warnings().iter().any(|w| matches!(
            w,
            PerfWarning::PlatformViewApproximated { attribute, .. }
                if attribute == "rounded clip" || attribute == "opacity"
        )),
        "{:?}",
        interp.perf_warnings()
    );
}

#[test]
fn an_idle_window_with_a_static_platform_view_has_zero_logic_wakes() {
    let (mut interp, tree, _rx) = wired(
        "View V() {
            Probe #[label: \"idle\", width: 100, height: 50]
        }",
    );
    let _frame = render(&mut interp, &tree);
    let _ = interp.wake_hub.take();
    assert!(!interp.wake_hub.has_pending());

    // One second of real time with a static platform view must produce 0 wakes.
    std::thread::sleep(std::time::Duration::from_secs(1));
    assert!(!interp.wake_hub.has_pending());
    assert_eq!(interp.wake_hub.take(), (false, false));
    assert!(
        interp.platform.as_ref().is_none_or(|p| p
            .views
            .iter()
            .flatten()
            .all(|e| !e.wake_slot.is_dirty()))
    );
}

#[test]
fn a_platform_view_command_is_checked_for_name_arity_type_and_arms() {
    // Unknown command with suggestion.
    let (interp, _tree, _rx) = wired(
        "View V() {
            Probe #[label: \"x\"] as probe
            on mount => probe.doThng(3)
        }",
    );
    assert!(
        interp.errors().iter().any(|e| {
            e.kind() == "UnknownCommand"
                && matches!(
                    e,
                    CompileError::UnknownCommand { hint: Some(h), .. } if h == "doThing"
                )
        }),
        "{:?}",
        interp.errors()
    );

    // Wrong argument count.
    let (interp, _tree, _rx) = wired(
        "View V() {
            Probe #[label: \"x\"] as probe
            on mount => probe.doThing()
        }",
    );
    assert!(
        interp.errors().iter().any(|e| e.kind() == "ArityMismatch"),
        "{:?}",
        interp.errors()
    );

    // Wrong argument type.
    let (interp, _tree, _rx) = wired(
        "View V() {
            Probe #[label: \"x\"] as probe
            on mount => probe.doThing(\"three\")
        }",
    );
    assert!(
        interp
            .errors()
            .iter()
            .any(|e| e.kind() == "CommandArgumentTypeMismatch"),
        "{:?}",
        interp.errors()
    );

    // `ok` and `err` arms are refused on a platform view command.
    for action in [
        "probe.doThing(3) ok v => {}",
        "probe.doThing(3) err e => {}",
    ] {
        let (interp, _tree, _rx) = wired(&format!(
            "View V() {{
                Probe #[label: \"x\"] as probe
                on mount => {action}
            }}"
        ));
        assert!(
            interp
                .errors()
                .iter()
                .any(|e| e.kind() == "PlatformCommandHasNoReply"),
            "{action}: {:?}",
            interp.errors()
        );
    }

    // `each` arm is refused as NotAStream.
    let (interp, _tree, _rx) = wired(
        "View V() {
            Probe #[label: \"x\"] as probe
            on mount => probe.doThing(3) each v => {}
        }",
    );
    assert!(
        interp.errors().iter().any(|e| e.kind() == "NotAStream"),
        "{:?}",
        interp.errors()
    );

    // Non-data argument is reported at runtime.
    let (mut interp, tree, _rx) = wired(
        "View V() {
            fn helper(n: Int) => n
            Probe #[label: \"x\"] as probe
            on mount => probe.doThing(helper)
        }",
    );
    render(&mut interp, &tree);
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
fn a_platform_view_command_before_its_element_still_reaches_the_view() {
    let (mut interp, tree, rx) = wired(
        "View V() {
            on mount => probe.doThing(7)
            Probe #[label: \"x\"] as probe
        }",
    );
    assert!(interp.errors().is_empty(), "{:?}", interp.errors());
    render(&mut interp, &tree);
    interp.tick();
    assert_eq!(interp.platform_commands("probe").unwrap(), ["doThing(7)"]);
    let changes = drain(&rx);
    assert!(
        changes.iter().any(|c| matches!(
            c,
            PlatformViewChange::Command { name, args, .. }
                if name == "doThing" && *args == HostValue::List(vec![HostValue::Int(7)])
        )),
        "{changes:?}"
    );
}

#[test]
fn a_platform_view_prop_and_event_can_share_a_name() {
    let (mut interp, tree, rx) = wired(
        "View V() {
            var saved = \"\"
            Probe #[session(s) => saved = s, session: \"init\"]
        }",
    );
    assert!(interp.errors().is_empty(), "{:?}", interp.errors());
    render(&mut interp, &tree);
    let changes = drain(&rx);
    assert!(
        changes.iter().any(|c| matches!(
            c,
            PlatformViewChange::Props { name, value, .. }
                if name == "session" && *value == HostValue::Str("init".to_string())
        )),
        "expected session prop change: {changes:?}"
    );
    let view = interp
        .platform
        .as_ref()
        .and_then(|p| p.views.iter().flatten().next())
        .map(|e| e.id)
        .expect("mounted");
    interp.dispatch_events(&[byard_core::InputEvent {
        surface: byard_core::SurfaceId::MAIN,
        kind: byard_core::EventKind::PlatformEvent,
        payload: Some(byard_core::InputPayload::Platform {
            view,
            event: "session".to_string(),
            value: HostValue::Str("next".to_string()),
        }),
        ..byard_core::InputEvent::default()
    }]);
    let saved = signal(&mut interp, "saved");
    assert_eq!(interp.ctx.read_signal(saved), Value::Str("next".into()));
}

fn retired_count(interp: &Interpreter) -> usize {
    interp.platform.as_ref().unwrap().retired_handlers.len()
}

const RETIRING_PROBE: &str = "View V() {
            var items = [1]
            var saved = \"\"
            Column {
                for i in items key i {
                    Probe #[session(s) => saved = s, session: \"init\"]
                }
            }
        }";

#[test]
fn an_event_from_a_retired_platform_view_reaches_its_handler() {
    use byard_core::render::{HostKind, HostParent, PhysicalSize};

    let (mut interp, tree, rx, input, sender) = wired_input(RETIRING_PROBE);
    interp.tick();
    render(&mut interp, &tree);
    let mut host = drain(&rx)
        .into_iter()
        .find_map(|change| {
            let PlatformViewChange::Create {
                surface,
                emitter,
                wake,
                ..
            } = change
            else {
                return None;
            };
            Some(Host::new(
                HostParent::new(std::ptr::NonNull::dangling(), HostKind::Layer),
                byard_core::WindowContext::new(&TestWindow, surface, 1.0),
                PhysicalSize::default(),
                emitter,
                wake,
            ))
        })
        .expect("mounted");
    let view = host.emitter().view();
    let mut probe = Probe::default();
    probe.create(&mut host).unwrap();
    let items = signal(&mut interp, "items");
    interp.ctx.write_signal(items, Value::List(vec![]));
    interp.tick();
    render(&mut interp, &tree);
    let changes = drain(&rx);
    assert!(
        changes
            .iter()
            .any(|c| matches!(c, PlatformViewChange::Destroy { view: v } if *v == view)),
        "unmounting should emit Destroy: {changes:?}"
    );
    // A slow presenter can be several frames behind the logic thread.
    for _ in 0..5 {
        interp.tick();
        render(&mut interp, &tree);
    }
    probe.destroy(&mut host);
    assert!(sender.finish_platform_changes(&changes));
    interp.dispatch_events(&input.try_iter().collect::<Vec<_>>());
    let saved = signal(&mut interp, "saved");
    assert_eq!(
        interp.ctx.read_signal(saved),
        Value::Str("final-blob".into())
    );
    assert_eq!(retired_count(&interp), 0);
}

#[test]
fn retired_handlers_receive_final_events_before_other_windows_release_them() {
    let (mut interp, tree, rx, input, sender) = wired_input(
        r#"View V() {
            var items = [1]
            var saved = ""
            Window #[width: 300, height: 200] {}
            Window #[width: 300, height: 200] {
                for i in items key i {
                    Probe #[session(s) => saved = s, session: "init"]
                }
            }
        }"#,
    );
    interp.enable_surfaces();
    interp.tick();
    interp.render_surfaces(
        &tree,
        &mut byard_core::frame::RenderFrame::new,
        &mut Vec::new(),
    );
    let emitter = drain(&rx)
        .into_iter()
        .find_map(|change| match change {
            PlatformViewChange::Create { emitter, .. } => Some(emitter),
            _ => None,
        })
        .unwrap();
    assert_ne!(emitter.surface(), byard_core::SurfaceId::MAIN);
    let items = signal(&mut interp, "items");
    interp.ctx.write_signal(items, Value::List(vec![]));
    interp.tick();
    interp.render_surfaces(
        &tree,
        &mut byard_core::frame::RenderFrame::new,
        &mut Vec::new(),
    );
    // Start the main window's input group before the secondary window's.
    sender.send(byard_core::InputEvent::default());
    emitter.emit("session", byard_core::bridge::HostValue::Str("last".into()));
    assert!(sender.finish_platform_changes(&drain(&rx)));
    interp.dispatch_events(&input.try_iter().collect::<Vec<_>>());
    let saved = signal(&mut interp, "saved");
    assert_eq!(interp.ctx.read_signal(saved), Value::Str("last".into()));
    assert_eq!(retired_count(&interp), 0);
}

#[test]
fn retired_handlers_wait_only_for_outstanding_destroys() {
    let (mut interp, tree, rx, input, sender) = wired_input(RETIRING_PROBE);
    let items = signal(&mut interp, "items");
    for id in 1..=101 {
        interp
            .ctx
            .write_signal(items, Value::List(vec![Value::Int(id)]));
        interp.tick();
        render(&mut interp, &tree);
        let changes = drain(&rx);
        assert_eq!(sender.finish_platform_changes(&changes), id > 1);
        assert_eq!(retired_count(&interp), usize::from(id > 1));
        interp.dispatch_events(&input.try_iter().collect::<Vec<_>>());
        assert_eq!(retired_count(&interp), 0);
    }
}

#[test]
fn retired_handlers_are_capped_if_the_host_stalls() {
    let (mut interp, tree, rx) = wired(RETIRING_PROBE);
    let items = signal(&mut interp, "items");
    for id in 1..=101 {
        interp
            .ctx
            .write_signal(items, Value::List(vec![Value::Int(id)]));
        interp.tick();
        render(&mut interp, &tree);
        let _ = drain(&rx);
        assert!(retired_count(&interp) <= 32);
    }
    assert_eq!(retired_count(&interp), 32);
}

#[test]
fn commands_and_events_prefer_the_visible_platform_view_sharing_an_anchor() {
    let (mut interp, tree, rx) = wired(
        "View V() {
            var active = 1
            var noted = \"\"
            Column {
                Box #[width: 300, height: 30, tap => page.doThing(7)] {}
                for id in [1, 2] key id {
                    when id == active {
                        Probe #[width: 100, height: 100, session(s) => noted = \"{id}:{s}\", session: \"init\"] as page
                    }
                }
            }
        }",
    );
    interp.tick();
    render(&mut interp, &tree);
    let _ = drain(&rx);

    let active = signal(&mut interp, "active");
    interp.ctx.write_signal(active, Value::Int(2));
    interp.tick();
    render(&mut interp, &tree);

    let visible_id = interp
        .platform
        .as_ref()
        .and_then(|p| {
            p.views
                .iter()
                .flatten()
                .find(|e| e.shown.as_ref().is_some_and(|s| s.visible))
                .map(|e| e.id)
        })
        .expect("second view is visible");
    let _ = drain(&rx);

    // Commands route to the visible view rather than the hidden first slot.
    let tap_event = |kind| byard_core::platform::InputEvent {
        surface: byard_core::SurfaceId::MAIN,
        kind,
        pos: (10.0, 10.0),
        ..byard_core::InputEvent::default()
    };
    interp.dispatch_events(&[
        tap_event(byard_core::platform::EventKind::PointerDown),
        tap_event(byard_core::platform::EventKind::PointerUp),
    ]);
    interp.tick();
    let changes = drain(&rx);
    assert!(
        changes
            .iter()
            .any(|c| matches!(c, PlatformViewChange::Command { view, name, .. } if *view == visible_id && name == "doThing")),
        "command should target visible view {visible_id:?}: {changes:?}"
    );
    assert_eq!(
        interp.platform_commands("page").unwrap(),
        ["doThing(7)"],
        "platform_commands should inspect the visible view"
    );

    // Test-harness event emission also targets the visible view.
    interp
        .emit_platform_event("page", "session", HostValue::Str("updated".to_string()))
        .expect("emit on visible page");
    let noted = signal(&mut interp, "noted");
    assert_eq!(
        interp.ctx.read_signal(noted),
        Value::Str("2:updated".into())
    );
}

/// Input routed to a view that draws into Byard's surfaces (RFC-0075 §4).
#[cfg(feature = "platform-textures")]
mod routed_input {
    use super::*;

    /// A view whose pixels Byard draws, as a web page's are.
    #[derive(Default)]
    struct Pane;

    impl byard_core::render::NativeProps for Pane {
        fn set_prop(&mut self, _name: &str, _value: &byard_core::bridge::HostValue) {}
    }

    impl PlatformView for Pane {
        fn create(&mut self, _host: &mut Host<'_>) -> Result<(), PlatformViewError> {
            Ok(())
        }

        fn uses_external_texture() -> bool {
            true
        }
    }

    impl PlatformViewMeta for Pane {
        const INFO: PlatformViewInfo = PlatformViewInfo {
            name: "Pane",
            props: &[],
            events: &[],
            commands: &[],
        };

        fn create() -> Box<dyn PlatformView> {
            Box::new(Self)
        }
    }

    /// A page of a pane at (0, 0), 200 by 100, a button under it, and a
    /// shortcut that counts its presses.
    const PAGE: &str = "View V() {
        var hits = 0
        shortcut \"mod+t\" => hits += 1
        Column #[gap: 0] {
            Pane #[width: 200, height: 100]
            Button(\"b\") #[width: 50, height: 30] => {}
        }
    }";

    fn wired_pane(
        src: &str,
    ) -> (
        Interpreter,
        Vec<RenderNode>,
        byard_core::relay::PlatformChangeSender,
    ) {
        byard_core::render::platform::register::<Pane>();
        let (mut interp, tree, rx) = wired(src);
        render(&mut interp, &tree);
        drain(&rx);
        (interp, tree, rx)
    }

    /// What the pane was given, as (kind, position, key).
    fn inputs(
        rx: &byard_core::relay::PlatformChangeSender,
    ) -> Vec<(byard_core::EventKind, (f32, f32), Option<String>)> {
        drain(rx)
            .into_iter()
            .filter_map(|c| match c {
                PlatformViewChange::Input { event, .. } => {
                    let key = match &event.payload {
                        Some(byard_core::InputPayload::Key(k)) => Some(k.clone()),
                        _ => None,
                    };
                    Some((event.kind, event.pos, key))
                }
                _ => None,
            })
            .collect()
    }

    fn ctrl_key(name: &str) -> byard_core::InputEvent {
        let mut ev = key_event(byard_core::EventKind::KeyDown, name, false);
        ev.mods.ctrl = true;
        ev
    }

    /// `name` with the key `mod` names in a shortcut: Command on macOS,
    /// Control elsewhere.
    fn mod_key(name: &str) -> byard_core::InputEvent {
        let mut ev = key_event(byard_core::EventKind::KeyDown, name, false);
        if cfg!(target_os = "macos") {
            ev.mods.meta = true;
        } else {
            ev.mods.ctrl = true;
        }
        ev
    }

    #[test]
    fn each_finger_keeps_its_own_capture_and_page_coordinates() {
        use byard_core::EventKind::{PointerDown, PointerMove, PointerUp};
        let (mut interp, tree, rx) = wired_pane(
            "View V() {
            Column #[gap: 0] {
                Pane #[width: 200, height: 50]
                Pane #[width: 200, height: 50]
            }
        }",
        );
        let touch = |kind, id, y| {
            let mut ev = pointer(kind, 10., y, 20);
            ev.pointer = byard_core::platform::PointerId(id);
            ev
        };
        interp.dispatch_events(&[
            touch(PointerDown, 1, 10.),
            touch(PointerDown, 2, 70.),
            touch(PointerUp, 1, 80.),
            touch(PointerMove, 2, 40.),
            touch(PointerUp, 2, 40.),
        ]);
        render(&mut interp, &tree);
        assert_eq!(
            inputs(&rx),
            [
                (PointerDown, (10., 10.), None),
                (PointerDown, (10., 20.), None),
                (PointerUp, (10., 80.), None),
                (PointerMove, (10., -10.), None),
                (PointerUp, (10., -10.), None)
            ]
        );
    }

    #[test]
    fn a_focused_pane_receives_composition_events() {
        let (mut interp, tree, rx) = wired_pane(PAGE);
        interp.dispatch_events(&[press(30., 40.)]);
        render(&mut interp, &tree);
        drain(&rx);
        interp.dispatch_events(&[byard_core::ImeEvent::Commit("日本".into())
            .into_input(100)
            .unwrap()]);
        render(&mut interp, &tree);
        assert_eq!(
            inputs(&rx),
            [(
                byard_core::EventKind::CompositionCommit,
                (0., 0.),
                Some("日本".into())
            )]
        );
    }

    #[test]
    fn a_press_on_the_view_is_its_own_in_its_own_coordinates_until_the_release() {
        let (mut interp, tree, rx) = wired_pane(PAGE);
        interp.dispatch_events(&[press(30.0, 40.0)]);
        render(&mut interp, &tree);
        assert_eq!(
            inputs(&rx),
            [(byard_core::EventKind::PointerDown, (30.0, 40.0), None)]
        );
        // Dragged out of the view, the press is still the view's.
        interp.dispatch_events(&[
            pointer(byard_core::EventKind::PointerMove, 250.0, 150.0, 20),
            pointer(byard_core::EventKind::PointerUp, 250.0, 150.0, 30),
        ]);
        render(&mut interp, &tree);
        assert_eq!(
            inputs(&rx),
            [
                (byard_core::EventKind::PointerMove, (250.0, 150.0), None),
                (byard_core::EventKind::PointerUp, (250.0, 150.0), None),
            ]
        );
        // Released, a move outside it is not.
        interp.dispatch_events(&[pointer(
            byard_core::EventKind::PointerMove,
            250.0,
            150.0,
            40,
        )]);
        render(&mut interp, &tree);
        assert_eq!(inputs(&rx), []);
    }

    #[test]
    fn a_press_on_the_view_gives_it_focus_and_then_its_keys() {
        let (mut interp, tree, rx) = wired_pane(PAGE);
        interp.dispatch_events(&[press(30.0, 40.0)]);
        render(&mut interp, &tree);
        let (_, elem) = probe(&interp);
        assert_eq!(interp.router.focused(), Some(elem));
        drain(&rx);

        interp.dispatch_events(&[
            key_event(byard_core::EventKind::KeyDown, "a", false),
            key_event(byard_core::EventKind::KeyUp, "a", false),
        ]);
        render(&mut interp, &tree);
        assert_eq!(
            inputs(&rx),
            [
                (byard_core::EventKind::KeyDown, (0.0, 0.0), Some("a".into())),
                (byard_core::EventKind::KeyUp, (0.0, 0.0), Some("a".into())),
            ]
        );
    }

    #[test]
    fn the_programs_shortcut_comes_before_the_view_and_a_chord_it_lacks_goes_on() {
        let (mut interp, tree, rx) = wired_pane(PAGE);
        interp.dispatch_events(&[press(30.0, 40.0)]);
        render(&mut interp, &tree);
        drain(&rx);

        interp.dispatch_events(&[mod_key("t")]);
        render(&mut interp, &tree);
        let hits = signal(&mut interp, "hits");
        assert_eq!(interp.ctx.read_signal(hits), Value::Int(1));
        assert_eq!(inputs(&rx), [], "the shortcut took it");

        // Ctrl+C is the page's: copying its selection.
        interp.dispatch_events(&[ctrl_key("c")]);
        render(&mut interp, &tree);
        assert_eq!(
            inputs(&rx),
            [(byard_core::EventKind::KeyDown, (0.0, 0.0), Some("c".into()))]
        );
    }

    #[test]
    fn tab_moves_byards_focus_out_of_the_view() {
        let (mut interp, tree, rx) = wired_pane(PAGE);
        interp.dispatch_events(&[press(30.0, 40.0)]);
        render(&mut interp, &tree);
        let (_, elem) = probe(&interp);
        drain(&rx);
        interp.dispatch_events(&[key_event(byard_core::EventKind::KeyDown, "Tab", false)]);
        render(&mut interp, &tree);
        assert_ne!(interp.router.focused(), Some(elem));
        assert_eq!(inputs(&rx), []);
    }

    #[test]
    fn a_press_beside_the_view_is_not_its_own() {
        let (mut interp, tree, rx) = wired_pane(PAGE);
        interp.dispatch_events(&[press(25.0, 115.0)]);
        render(&mut interp, &tree);
        assert_eq!(inputs(&rx), []);
    }

    #[test]
    fn subsurface_view_receives_routed_input_ime_and_respects_overlays() {
        use byard_core::frame::{Rect, SurroundingText};
        use byard_core::render::PlatformPresentation;

        byard_core::render::platform::register::<Pane>();
        let (mut interp, tree, rx) = wired(
            "View V() {
                var overlay_hits = 0
                Column #[gap: 0] {
                    Box #[width: 300, height: 40, bg: 0x111111] {}
                    Pane #[width: 200, height: 100]
                }
                Overlay #[open: true, modal: false] {
                    Box #[at: (x: 100, y: 60), width: 60, height: 40, bg: 0x223344, tap => overlay_hits += 1] {}
                }
            }",
        );
        let _ = render(&mut interp, &tree);
        let texture = drain(&rx)
            .into_iter()
            .find_map(|change| match change {
                PlatformViewChange::Create { emitter, .. } => emitter.texture().cloned(),
                _ => None,
            })
            .expect("texture presenter");
        texture.set_subsurface_caps(true, false);
        texture.set_text_input(Some((
            Rect::new(12.0, 18.0, 2.0, 16.0),
            SurroundingText::new("abc", 3, 3).map(std::sync::Arc::new),
        )));

        let frame = render(&mut interp, &tree);
        assert_eq!(frame.placements().len(), 1);
        assert_eq!(
            frame.placements()[0].presentation,
            PlatformPresentation::Subsurface
        );
        assert!(
            !frame.promoted().is_empty(),
            "overlay over subsurface pane must promote"
        );
        drain(&rx);

        // Press over the overlay goes to the overlay, not to the subsurface view.
        interp.dispatch_events(&[
            press(120.0, 75.0),
            pointer(byard_core::EventKind::PointerUp, 120.0, 75.0, 20),
        ]);
        let _ = render(&mut interp, &tree);
        let overlay_hits = signal(&mut interp, "overlay_hits");
        assert_eq!(interp.ctx.read_signal(overlay_hits), Value::Int(1));
        assert_eq!(inputs(&rx), []);

        // Press, move, wheel, and release over the uncovered subsurface region
        // arrive in view-local coordinates (offset by (0, 40)), and focus gives
        // the view IME caret/surrounding forwarding and key/composition events.
        let mut wheel = pointer(byard_core::EventKind::Wheel, 25.0, 65.0, 30);
        wheel.delta = (0.0, -12.0);
        let mut touch_down = pointer(byard_core::EventKind::PointerDown, 50.0, 90.0, 40);
        touch_down.pointer = byard_core::platform::PointerId(7);
        interp.dispatch_events(&[
            press(25.0, 65.0),
            pointer(byard_core::EventKind::PointerMove, 35.0, 80.0, 25),
            wheel,
            pointer(byard_core::EventKind::PointerUp, 35.0, 80.0, 35),
            touch_down,
        ]);
        let frame = render(&mut interp, &tree);
        assert_eq!(
            frame.text_input().map(|t| (t.caret.x, t.caret.y)),
            Some((12.0, 58.0))
        );
        assert_eq!(
            frame.surrounding().as_deref(),
            SurroundingText::new("abc", 3, 3).as_ref()
        );
        assert_eq!(
            inputs(&rx),
            [
                (byard_core::EventKind::PointerDown, (25.0, 25.0), None),
                (byard_core::EventKind::PointerMove, (35.0, 40.0), None),
                (byard_core::EventKind::Wheel, (25.0, 25.0), None),
                (byard_core::EventKind::PointerUp, (35.0, 40.0), None),
                (byard_core::EventKind::PointerDown, (50.0, 50.0), None),
            ]
        );

        interp.dispatch_events(&[
            key_event(byard_core::EventKind::KeyDown, "x", false),
            byard_core::ImeEvent::Commit("ok".into())
                .into_input(50)
                .unwrap(),
        ]);
        let _ = render(&mut interp, &tree);
        assert_eq!(
            inputs(&rx),
            [
                (byard_core::EventKind::KeyDown, (0.0, 0.0), Some("x".into())),
                (
                    byard_core::EventKind::CompositionCommit,
                    (0.0, 0.0),
                    Some("ok".into()),
                ),
            ]
        );
    }
}
