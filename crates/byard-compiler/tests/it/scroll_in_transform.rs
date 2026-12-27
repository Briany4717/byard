//! Hit-testing and clipping of targets inside a `ScrollView` that is itself
//! inside a `translate`, `scale`, or `rotate` ancestor.

use std::sync::Mutex;

use byard_compiler::interp::env::Value;
use byard_compiler::interp::eval::{Interpreter, RenderNode};
use byard_compiler::parser::parse;
use byard_compiler::symbol::Symbol;
use byard_core::bridge::HostValue;
use byard_core::frame::RenderFrame;
use byard_core::render::{
    Event, EventCtx, Handled, Layout, NativeProps, NativeView, NativeViewInfo, NativeViewMeta,
    RenderCtx,
};
use byard_core::{EventKind, InputEvent, KeyModifiers, SurfaceId};

struct App {
    interp: Interpreter,
    tree: Vec<RenderNode>,
}

impl App {
    fn new(src: &str) -> Self {
        let parsed = parse(src);
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        let mut interp = Interpreter::new();
        let known: Vec<&str> = parsed.views.iter().map(|v| v.name.as_str()).collect();
        interp.load_views(&parsed.views);
        let tree = interp.lower_view(&parsed.views[0], &known);
        assert!(interp.errors().is_empty(), "{:?}", interp.errors());
        let mut app = Self { interp, tree };
        app.render();
        app
    }

    fn render(&mut self) {
        self.interp.tick();
        let mut frame = RenderFrame::new();
        self.interp.render(&self.tree, &mut frame, 400.0, 400.0);
    }

    fn set_float(&mut self, name: &str, v: f64) {
        let sig = self
            .interp
            .var_signal(&Symbol::intern(name))
            .unwrap_or_else(|| panic!("`{name}` is declared"));
        self.interp.write_var(sig, Value::Float(v));
        self.render();
    }

    fn tap_delta(&mut self, pos: (f32, f32)) -> i64 {
        let before = self.count("hits");
        let ev = |kind, time_ms| InputEvent {
            surface: SurfaceId::MAIN,
            kind,
            pos,
            delta: (0.0, 0.0),
            payload: None,
            time_ms,
            mods: KeyModifiers::default(),
            ..InputEvent::default()
        };
        self.interp
            .dispatch_events(&[ev(EventKind::PointerDown, 0), ev(EventKind::PointerUp, 8)]);
        self.render();
        self.count("hits") - before
    }

    fn press(&mut self, pos: (f32, f32)) {
        self.interp.dispatch_events(&[InputEvent::new(
            SurfaceId::MAIN,
            EventKind::PointerDown,
            pos,
            (0.0, 0.0),
            None,
            0,
            KeyModifiers::default(),
        )]);
        self.render();
    }

    fn count(&self, name: &str) -> i64 {
        let sig = self
            .interp
            .var_signal(&Symbol::intern(name))
            .unwrap_or_else(|| panic!("`{name}` is declared"));
        self.interp.peek(sig).as_int().unwrap_or(-1)
    }
}

#[test]
fn scroll_view_inside_translate_hits_and_clips_every_edge() {
    let src = r"
View Main() {
    var hits = 0
    var at = 20.0
    Box #[width: 200, height: 100, translate: (80, 60)] {
        ScrollView #[width: 200, height: 100, offset: (0, at)] {
            Column #[] {
                Box #[width: 200, height: 60] {}
                Row #[] {
                    Box #[width: 50, height: 10] {}
                    Box #[width: 80, height: 50] => hits++
                }
                Box #[width: 200, height: 200] {}
            }
        }
    }
}
";
    let mut app = App::new(src);
    // Viewport: x in [80, 280], y in [60, 160].
    // Target at offset 20: x in [130, 210], y in [100, 150].
    assert_eq!(app.tap_delta((129.0, 125.0)), 0, "outside target left");
    assert_eq!(app.tap_delta((131.0, 125.0)), 1, "inside target left");
    assert_eq!(app.tap_delta((209.0, 125.0)), 1, "inside target right");
    assert_eq!(app.tap_delta((211.0, 125.0)), 0, "outside target right");
    assert_eq!(app.tap_delta((170.0, 99.0)), 0, "outside target top");
    assert_eq!(app.tap_delta((170.0, 101.0)), 1, "inside target top");
    assert_eq!(app.tap_delta((170.0, 149.0)), 1, "inside target bottom");
    assert_eq!(app.tap_delta((170.0, 151.0)), 0, "outside target bottom");

    // Offset 80: target at y in [40, 90], clipped at viewport top y = 60.
    app.set_float("at", 80.0);
    assert_eq!(
        app.tap_delta((170.0, 59.0)),
        0,
        "clipped above viewport top"
    );
    assert_eq!(app.tap_delta((170.0, 61.0)), 1, "inside below viewport top");
    assert_eq!(app.tap_delta((170.0, 89.0)), 1, "inside target bottom");
    assert_eq!(app.tap_delta((170.0, 91.0)), 0, "outside target bottom");

    // Offset 0: target at y in [120, 170], clipped at viewport bottom y = 160.
    app.set_float("at", 0.0);
    assert_eq!(app.tap_delta((170.0, 119.0)), 0, "outside target top");
    assert_eq!(app.tap_delta((170.0, 121.0)), 1, "inside target top");
    assert_eq!(
        app.tap_delta((170.0, 159.0)),
        1,
        "inside above viewport bottom"
    );
    assert_eq!(
        app.tap_delta((170.0, 161.0)),
        0,
        "clipped below viewport bottom"
    );
}

#[test]
fn scroll_view_inside_translate_horizontal_clips_left_and_right_edges() {
    let src = r"
View Main() {
    var hits = 0
    var at = 0.0
    Box #[width: 120, height: 100, translate: (80, 60)] {
        ScrollView #[width: 120, height: 100, axis: horizontal, offset: (at, 0)] {
            Row #[] {
                Box #[width: 60, height: 100] {}
                Column #[] {
                    Box #[width: 10, height: 20] {}
                    Box #[width: 100, height: 60] => hits++
                }
                Box #[width: 200, height: 100] {}
            }
        }
    }
}
";
    let mut app = App::new(src);
    // Viewport: x in [80, 200], y in [60, 160].
    // Target at offset 0: x in [140, 240], y in [80, 140], clipped at right x = 200.
    assert_eq!(app.tap_delta((139.0, 110.0)), 0, "outside target left");
    assert_eq!(app.tap_delta((141.0, 110.0)), 1, "inside target left");
    assert_eq!(app.tap_delta((199.0, 110.0)), 1, "inside viewport right");
    assert_eq!(
        app.tap_delta((201.0, 110.0)),
        0,
        "clipped past viewport right"
    );

    // Offset 100: target at x in [40, 140], clipped at left x = 80.
    app.set_float("at", 100.0);
    assert_eq!(
        app.tap_delta((79.0, 110.0)),
        0,
        "clipped past viewport left"
    );
    assert_eq!(app.tap_delta((81.0, 110.0)), 1, "inside viewport left");
    assert_eq!(app.tap_delta((139.0, 110.0)), 1, "inside target right");
    assert_eq!(app.tap_delta((141.0, 110.0)), 0, "outside target right");
}

#[test]
fn scroll_view_inside_scale_hits_and_clips_every_edge() {
    let src = r"
View Main() {
    var hits = 0
    var at = 20.0
    Box #[width: 200, height: 100, scale: 2.0, origin: (0.0, 0.0)] {
        ScrollView #[width: 200, height: 100, offset: (0, at)] {
            Column #[] {
                Box #[width: 200, height: 60] {}
                Row #[] {
                    Box #[width: 50, height: 10] {}
                    Box #[width: 80, height: 50] => hits++
                }
                Box #[width: 200, height: 200] {}
            }
        }
    }
}
";
    let mut app = App::new(src);
    // Viewport: x in [0, 400], y in [0, 200].
    // Target at offset 20: x in [100, 260], y in [80, 180].
    assert_eq!(app.tap_delta((99.0, 130.0)), 0, "outside target left");
    assert_eq!(app.tap_delta((101.0, 130.0)), 1, "inside target left");
    assert_eq!(app.tap_delta((259.0, 130.0)), 1, "inside target right");
    assert_eq!(app.tap_delta((261.0, 130.0)), 0, "outside target right");
    assert_eq!(app.tap_delta((180.0, 79.0)), 0, "outside target top");
    assert_eq!(app.tap_delta((180.0, 81.0)), 1, "inside target top");
    assert_eq!(app.tap_delta((180.0, 179.0)), 1, "inside target bottom");
    assert_eq!(app.tap_delta((180.0, 181.0)), 0, "outside target bottom");

    // Offset 80: target at y in [-40, 60], clipped at viewport top y = 0.
    app.set_float("at", 80.0);
    assert_eq!(
        app.tap_delta((180.0, -1.0)),
        0,
        "clipped above viewport top"
    );
    assert_eq!(app.tap_delta((180.0, 1.0)), 1, "inside below viewport top");
    assert_eq!(app.tap_delta((180.0, 59.0)), 1, "inside target bottom");
    assert_eq!(app.tap_delta((180.0, 61.0)), 0, "outside target bottom");

    // Offset 0: target at y in [120, 220], clipped at viewport bottom y = 200.
    app.set_float("at", 0.0);
    assert_eq!(app.tap_delta((180.0, 119.0)), 0, "outside target top");
    assert_eq!(app.tap_delta((180.0, 121.0)), 1, "inside target top");
    assert_eq!(
        app.tap_delta((180.0, 199.0)),
        1,
        "inside above viewport bottom"
    );
    assert_eq!(
        app.tap_delta((180.0, 201.0)),
        0,
        "clipped below viewport bottom"
    );
}

#[test]
fn scroll_view_inside_rotate_hits_and_clips_every_edge() {
    let src = r"
View Main() {
    var hits = 0
    var at = 20.0
    Box #[m: (left: 100, top: 100), width: 200, height: 100, rotate: 90deg, origin: center] {
        ScrollView #[width: 200, height: 100, offset: (0, at)] {
            Column #[] {
                Box #[width: 200, height: 60] {}
                Row #[] {
                    Box #[width: 50, height: 10] {}
                    Box #[width: 80, height: 50] => hits++
                }
                Box #[width: 200, height: 200] {}
            }
        }
    }
}
";
    let mut app = App::new(src);
    // Container rotated 90deg CW about (200, 150):
    //   x' = 350 - y, y' = x - 50.
    // Viewport layout (100..300, 100..200) -> screen (150..250, 50..250).
    // Target at offset 20: layout (150..230, 140..190) -> screen (160..210, 100..180).
    assert_eq!(
        app.tap_delta((159.0, 140.0)),
        0,
        "outside target screen left"
    );
    assert_eq!(
        app.tap_delta((161.0, 140.0)),
        1,
        "inside target screen left"
    );
    assert_eq!(
        app.tap_delta((209.0, 140.0)),
        1,
        "inside target screen right"
    );
    assert_eq!(
        app.tap_delta((211.0, 140.0)),
        0,
        "outside target screen right"
    );
    assert_eq!(app.tap_delta((185.0, 99.0)), 0, "outside target screen top");
    assert_eq!(app.tap_delta((185.0, 101.0)), 1, "inside target screen top");
    assert_eq!(
        app.tap_delta((185.0, 179.0)),
        1,
        "inside target screen bottom"
    );
    assert_eq!(
        app.tap_delta((185.0, 181.0)),
        0,
        "outside target screen bottom"
    );

    // Offset 80: layout (150..230, 80..130) -> screen (220..270, 100..180).
    // Clipped at viewport screen right x = 250.
    app.set_float("at", 80.0);
    assert_eq!(
        app.tap_delta((249.0, 140.0)),
        1,
        "inside viewport screen right"
    );
    assert_eq!(
        app.tap_delta((251.0, 140.0)),
        0,
        "clipped past viewport screen right"
    );
    assert_eq!(
        app.tap_delta((219.0, 140.0)),
        0,
        "outside target screen left"
    );
    assert_eq!(
        app.tap_delta((221.0, 140.0)),
        1,
        "inside target screen left"
    );

    // Offset 0: layout (150..230, 160..210) -> screen (140..190, 100..180).
    // Clipped at viewport screen left x = 150.
    app.set_float("at", 0.0);
    assert_eq!(
        app.tap_delta((149.0, 140.0)),
        0,
        "clipped past viewport screen left"
    );
    assert_eq!(
        app.tap_delta((151.0, 140.0)),
        1,
        "inside viewport screen left"
    );
    assert_eq!(
        app.tap_delta((189.0, 140.0)),
        1,
        "inside target screen right"
    );
    assert_eq!(
        app.tap_delta((191.0, 140.0)),
        0,
        "outside target screen right"
    );
}

static PRESSED: Mutex<Option<(f32, f32)>> = Mutex::new(None);

#[derive(Default)]
struct ScrollMark;

impl NativeProps for ScrollMark {
    fn set_prop(&mut self, _name: &str, _value: &HostValue) {}
}

impl NativeView for ScrollMark {
    fn render(&mut self, _layout: Layout, _cx: &mut RenderCtx<'_>) {}

    fn on_event(&mut self, event: &Event, _layout: Layout, _cx: &mut EventCtx) -> Handled {
        if event.kind == EventKind::PointerDown {
            *PRESSED.lock().unwrap() = Some(event.local);
        }
        Handled::No
    }
}

impl NativeViewMeta for ScrollMark {
    const INFO: NativeViewInfo = NativeViewInfo {
        name: "TestScrollMark",
        props: &[],
        events: &[],
        commands: &[],
    };

    fn create() -> Box<dyn NativeView> {
        Box::<Self>::default()
    }
}

fn take_pressed() -> Option<(f32, f32)> {
    PRESSED.lock().unwrap().take()
}

fn assert_local(actual: Option<(f32, f32)>, expected: (f32, f32)) {
    let (ax, ay) = actual.unwrap_or_else(|| panic!("expected hit at {expected:?}, got None"));
    assert!(
        (ax - expected.0).abs() < 0.01 && (ay - expected.1).abs() < 0.01,
        "expected local {expected:?}, got ({ax}, {ay})"
    );
}

#[test]
fn native_view_in_scrolled_transformed_container_is_clipped_and_local() {
    byard_core::render::registry::register::<ScrollMark>();
    let _ = take_pressed();

    // Translate: viewport screen (80..280, 60..160).
    // Native view layout (0, 60, 80, 50), offset 80 -> ScrollView y in [-20, 30],
    // screen (80..160, 40..90), clipped at top y = 60.
    let translated = r"
View Main() {
    var at = 80.0
    Box #[width: 200, height: 100, translate: (80, 60)] {
        ScrollView #[width: 200, height: 100, offset: (0, at)] {
            Column #[] {
                Box #[width: 80, height: 60] {}
                TestScrollMark #[width: 80, height: 50]
                Box #[width: 80, height: 200] {}
            }
        }
    }
}
";
    let mut app = App::new(translated);
    app.press((90.0, 59.0));
    assert_eq!(take_pressed(), None, "clipped above translated viewport");
    app.press((90.0, 65.0));
    assert_local(take_pressed(), (10.0, 25.0));

    // Scale 2x: viewport screen (0..400, 0..200).
    // Native view layout (0, 60, 80, 50), offset 80 -> screen (0..160, -40..60).
    let scaled = r"
View Main() {
    var at = 80.0
    Box #[width: 200, height: 100, scale: 2.0, origin: (0.0, 0.0)] {
        ScrollView #[width: 200, height: 100, offset: (0, at)] {
            Column #[] {
                Box #[width: 80, height: 60] {}
                TestScrollMark #[width: 80, height: 50]
                Box #[width: 80, height: 200] {}
            }
        }
    }
}
";
    let mut app = App::new(scaled);
    app.press((20.0, -1.0));
    assert_eq!(take_pressed(), None, "clipped above scaled viewport");
    app.press((20.0, 10.0));
    assert_local(take_pressed(), (10.0, 25.0));

    // Rotate 90deg CW about (200, 150):
    // Viewport layout (100..300, 100..200) -> screen (150..250, 50..250).
    // Native view layout (100..180, 160..210), offset 80 -> shifted layout (100..180, 80..130)
    // -> screen (220..270, 50..130), clipped at right x = 250.
    let rotated = r"
View Main() {
    var at = 80.0
    Box #[m: (left: 100, top: 100), width: 200, height: 100, rotate: 90deg, origin: center] {
        ScrollView #[width: 200, height: 100, offset: (0, at)] {
            Column #[] {
                Box #[width: 80, height: 60] {}
                TestScrollMark #[width: 80, height: 50]
                Box #[width: 80, height: 200] {}
            }
        }
    }
}
";
    let mut app = App::new(rotated);
    app.press((251.0, 60.0));
    assert_eq!(take_pressed(), None, "clipped past rotated viewport");
    app.press((245.0, 60.0));
    // Screen (245, 60) -> shifted layout (x = 110, y = 105) -> local (10, 25).
    assert_local(take_pressed(), (10.0, 25.0));
}

#[test]
fn untransformed_scroll_view_registers_no_framed_regions() {
    let src = r"
View Main() {
    var hits = 0
    var at = 20.0
    ScrollView #[width: 200, height: 100, offset: (0, at)] {
        Column #[] {
            Box #[width: 80, height: 50] => hits++
            Box #[width: 80, height: 200] {}
        }
    }
}
";
    let app = App::new(src);
    assert_eq!(app.interp.router.framed_region_count(), 0);
}
