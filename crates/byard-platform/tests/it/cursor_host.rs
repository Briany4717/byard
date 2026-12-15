//! End-to-end cursor tests through the `PlatformHost` seam and `CursorTracker`
//! call-counting deduplication (RFC-0073 §4).

use byard_compiler::interp::eval::Interpreter;
use byard_compiler::parser::parse;
use byard_core::frame::RenderFrame;
use byard_core::platform::{
    CursorIcon, EventKind, InputEvent, KeyModifiers, PlatformHost, WindowSize,
};
use byard_core::{ByardError, SurfaceId};
use byard_platform::{CursorSink, CursorTracker};

struct TestHost {
    interp: Interpreter,
    tree: Vec<byard_compiler::interp::eval::RenderNode>,
    frame: RenderFrame,
    time_ms: u64,
}

impl TestHost {
    fn new(src: &str) -> Self {
        let parsed = parse(src);
        assert!(
            parsed.errors.is_empty(),
            "parse errors: {:?}",
            parsed.errors
        );
        let mut interp = Interpreter::new();
        interp.load_views(&parsed.views);
        let known: Vec<&str> = parsed.views.iter().map(|v| v.name.as_str()).collect();
        let tree = interp.lower_view(&parsed.views[0], &known);
        assert!(
            interp.errors().is_empty(),
            "lower errors: {:?}",
            interp.errors()
        );
        let mut host = Self {
            interp,
            tree,
            frame: RenderFrame::new(),
            time_ms: 0,
        };
        let _ = host.on_redraw(SurfaceId::MAIN);
        host
    }
}

impl PlatformHost for TestHost {
    fn on_resume(
        &mut self,
        _instance: &wgpu::Instance,
        _surface: wgpu::Surface<'static>,
        _size: WindowSize,
        _waker: byard_core::relay::FrameWaker,
    ) -> Result<(), ByardError> {
        Ok(())
    }

    fn on_resize(&mut self, _surface: SurfaceId, _size: WindowSize) {}

    fn on_redraw(&mut self, _surface: SurfaceId) -> Result<(), ByardError> {
        self.frame.clear();
        self.interp
            .render(&self.tree, &mut self.frame, 400.0, 300.0);
        Ok(())
    }

    fn on_cursor_moved(&mut self, surface: SurfaceId, x: f32, y: f32) {
        self.time_ms += 10;
        self.interp.dispatch_events(&[InputEvent {
            surface,
            kind: EventKind::PointerMove,
            pos: (x, y),
            delta: (0.0, 0.0),
            payload: None,
            time_ms: self.time_ms,
            mods: KeyModifiers::default(),
            ..InputEvent::default()
        }]);
        self.interp.tick();
    }

    fn on_wheel(
        &mut self,
        surface: SurfaceId,
        dx: f32,
        dy: f32,
        x: f32,
        y: f32,
        phase: byard_core::GesturePhase,
        precise: bool,
    ) {
        self.time_ms += 10;
        self.interp.dispatch_events(&[InputEvent {
            surface,
            kind: EventKind::Wheel,
            pos: (x, y),
            delta: (dx, dy),
            payload: Some(byard_core::InputPayload::Wheel { phase, precise }),
            time_ms: self.time_ms,
            mods: KeyModifiers::default(),
            ..InputEvent::default()
        }]);
        self.interp.tick();
    }

    fn cursor(&self, _surface: SurfaceId) -> CursorIcon {
        self.frame.pointer_cursor()
    }
}

#[derive(Default)]
struct CountingSink {
    icon_calls: Vec<CursorIcon>,
    visibility_calls: Vec<bool>,
}

impl CursorSink for CountingSink {
    fn set_icon(&mut self, icon: CursorIcon) {
        self.icon_calls.push(icon);
    }

    fn set_visible(&mut self, visible: bool) {
        self.visibility_calls.push(visible);
    }
}

fn move_and_sync(
    host: &mut TestHost,
    tracker: &mut CursorTracker,
    sink: &mut CountingSink,
    x: f32,
    y: f32,
) {
    host.on_cursor_moved(SurfaceId::MAIN, x, y);
    host.on_redraw(SurfaceId::MAIN).expect("redraw");
    tracker.sync(host.cursor(SurfaceId::MAIN), sink);
}

#[test]
fn moving_within_one_element_makes_no_platform_cursor_call() {
    let mut host = TestHost::new(
        r"
        View Main() {
            Column {
                Box #[width: 200, height: 60, cursor: pointer]
                TextField #[width: 200, height: 40]
                Box #[width: 200, height: 40, disabled: true]
                Box #[width: 200, height: 40, cursor: none]
            }
        }
        ",
    );
    let mut tracker = CursorTracker::new();
    let mut sink = CountingSink::default();

    // Enter pointer box -> 1 platform call.
    move_and_sync(&mut host, &mut tracker, &mut sink, 20.0, 20.0);
    assert_eq!(sink.icon_calls, vec![CursorIcon::Pointer]);

    // Move repeatedly within the same pointer box -> 0 additional calls.
    move_and_sync(&mut host, &mut tracker, &mut sink, 50.0, 25.0);
    move_and_sync(&mut host, &mut tracker, &mut sink, 120.0, 40.0);
    move_and_sync(&mut host, &mut tracker, &mut sink, 180.0, 55.0);
    assert_eq!(
        sink.icon_calls.len(),
        1,
        "moving within one element must make no platform call"
    );

    // Move into TextField -> 1 platform call for Text; moving inside makes 0.
    move_and_sync(&mut host, &mut tracker, &mut sink, 30.0, 75.0);
    move_and_sync(&mut host, &mut tracker, &mut sink, 90.0, 80.0);
    assert_eq!(sink.icon_calls, vec![CursorIcon::Pointer, CursorIcon::Text]);

    // Move into disabled box -> 1 platform call for Default.
    move_and_sync(&mut host, &mut tracker, &mut sink, 30.0, 120.0);
    move_and_sync(&mut host, &mut tracker, &mut sink, 80.0, 125.0);
    assert_eq!(
        sink.icon_calls,
        vec![CursorIcon::Pointer, CursorIcon::Text, CursorIcon::Default]
    );

    // Move into `cursor: none` -> hides cursor once; moving inside makes 0 calls.
    move_and_sync(&mut host, &mut tracker, &mut sink, 30.0, 160.0);
    move_and_sync(&mut host, &mut tracker, &mut sink, 90.0, 165.0);
    assert_eq!(sink.visibility_calls, vec![false]);
    assert_eq!(sink.icon_calls.len(), 3);

    // Move back into pointer box -> sets icon and restores visibility.
    move_and_sync(&mut host, &mut tracker, &mut sink, 30.0, 20.0);
    assert_eq!(sink.visibility_calls, vec![false, true]);
    assert_eq!(
        sink.icon_calls,
        vec![
            CursorIcon::Pointer,
            CursorIcon::Text,
            CursorIcon::Default,
            CursorIcon::Pointer,
        ]
    );
}

#[test]
fn host_seam_resolves_overlay_and_scroll_view_cursors() {
    let mut host = TestHost::new(
        r"
        View Main() {
            var off = 0.0
            Column {
                ScrollView #[width: 120, height: 40, offset.y: off] {
                    Column {
                        Box #[width: 120, height: 40, cursor: grab]
                        Box #[width: 120, height: 40, cursor: resize_col]
                    }
                }
                Overlay #[modal: false] {
                    Box #[width: 60, height: 30, cursor: alias]
                }
            }
        }
        ",
    );
    let mut tracker = CursorTracker::new();
    let mut sink = CountingSink::default();

    // Non-modal overlay at (0..60, 0..30) sits above ScrollView -> Alias.
    host.on_cursor_moved(SurfaceId::MAIN, 20.0, 15.0);
    host.on_redraw(SurfaceId::MAIN).expect("redraw");
    tracker.sync(host.cursor(SurfaceId::MAIN), &mut sink);
    assert_eq!(host.cursor(SurfaceId::MAIN), CursorIcon::Alias);

    // Outside overlay, over ScrollView (80, 20) -> Grab.
    host.on_cursor_moved(SurfaceId::MAIN, 80.0, 20.0);
    host.on_redraw(SurfaceId::MAIN).expect("redraw");
    tracker.sync(host.cursor(SurfaceId::MAIN), &mut sink);
    assert_eq!(host.cursor(SurfaceId::MAIN), CursorIcon::Grab);

    // Wheel-scroll under still pointer at (80, 20) -> ResizeCol.
    host.on_wheel(
        SurfaceId::MAIN,
        0.0,
        -2.0,
        80.0,
        20.0,
        byard_core::GesturePhase::Changed,
        false,
    );
    host.on_redraw(SurfaceId::MAIN).expect("redraw");
    tracker.sync(host.cursor(SurfaceId::MAIN), &mut sink);
    assert_eq!(host.cursor(SurfaceId::MAIN), CursorIcon::ResizeCol);
    assert_eq!(
        sink.icon_calls,
        vec![CursorIcon::Alias, CursorIcon::Grab, CursorIcon::ResizeCol]
    );
}
