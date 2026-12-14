//! Platform views in the interpreter (RFC-0069 §2 to §4): the element mounts a
//! main-thread view, its props are sent only when they change, its placement
//! follows layout and clip, it is hidden rather than destroyed when it stops
//! drawing, and it is destroyed when the tree is lowered again.

use super::*;
use byard_core::render::{
    Host, NativeProp, NativePropType, PlatformView, PlatformViewChange, PlatformViewError,
    PlatformViewInfo, PlatformViewMeta,
};

#[derive(Default)]
struct Probe {
    label: String,
}

impl byard_core::render::NativeProps for Probe {
    fn set_prop(&mut self, name: &str, value: &byard_core::bridge::HostValue) {
        if name == "label" {
            if let byard_core::bridge::HostValue::Str(s) = value {
                self.label.clone_from(s);
            }
        }
    }
}

impl PlatformView for Probe {
    fn create(&mut self, _host: &mut Host<'_>) -> Result<(), PlatformViewError> {
        Ok(())
    }
}

impl PlatformViewMeta for Probe {
    const INFO: PlatformViewInfo = PlatformViewInfo {
        name: "Probe",
        props: &[NativeProp {
            name: "label",
            ty: NativePropType::Str,
            layout: false,
        }],
        events: &["picked"],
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
    register_probe();
    let parsed = crate::parser::parse(src);
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    let mut interp = Interpreter::new();
    interp.load_views(&parsed.views);
    let changes = byard_core::relay::PlatformChangeSender::new();
    let (input, _input_rx) = crossbeam_channel::unbounded();
    // Before lowering: mounting a platform view is what asks for its OS view.
    interp.set_platform_channels(changes.clone(), byard_core::relay::InputSender::new(input));
    let known: Vec<&str> = parsed.views.iter().map(|v| v.name.as_str()).collect();
    let view = parsed
        .views
        .iter()
        .find(|v| v.name.as_str() == "V")
        .unwrap();
    let tree = interp.lower_view(view, &known);
    (interp, tree, changes)
}

fn render(interp: &mut Interpreter, tree: &[RenderNode]) -> byard_core::frame::RenderFrame {
    let mut frame = byard_core::frame::RenderFrame::new();
    interp.render(tree, &mut frame, 300.0, 200.0);
    frame
}

fn drain(rx: &byard_core::relay::PlatformChangeSender) -> Vec<PlatformViewChange> {
    rx.drain()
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
