//! A scheme flip cross-fades the colour tokens (RFC-0016 animated token
//! transitions), read off the frame at points through the flip.
//!
//! What is asserted is continuity and arrival, never a particular shade: the
//! first frame after a flip is still the old colour (no flash), the middle is
//! strictly between the two, the end is exactly the new one, and a reversal
//! half way picks up from where the picture was.

use byard_compiler::interp::eval::{Interpreter, RenderNode};
use byard_compiler::interp::theme::Theme;
use byard_compiler::parser::parse;
use byard_core::frame::RenderFrame;

const SRC: &str = "View Main() {
    inject Theme as t
    Column { Box #[bg: t.primary, width: 60, height: 60] {} }
}";

struct App {
    interp: Interpreter,
    tree: Vec<RenderNode>,
}

impl App {
    fn new(transition_ms: u32) -> Self {
        Self::of(SRC, transition_ms)
    }

    fn of(source: &str, transition_ms: u32) -> Self {
        let mut theme = Theme::byard_base();
        theme.transition_ms = transition_ms;
        let parsed = parse(source);
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        let mut interp = Interpreter::new();
        interp.use_virtual_timers();
        interp.set_theme(theme);
        let known: Vec<&str> = parsed.views.iter().map(|v| v.name.as_str()).collect();
        interp.load_views(&parsed.views);
        let tree = interp.lower_view(&parsed.views[0], &known);
        assert!(interp.errors().is_empty(), "{:?}", interp.errors());
        let mut app = Self { interp, tree };
        let _ = app.colour_at(0);
        app
    }

    /// The box's colour on the frame rendered at `ms`.
    fn colour_at(&mut self, ms: u32) -> [f32; 3] {
        self.interp.set_now_ms(ms);
        self.interp.tick();
        let mut f = RenderFrame::new();
        self.interp.render(&self.tree, &mut f, 400.0, 300.0);
        let c = f
            .instances()
            .iter()
            .map(|b| (b.rect, b.color))
            .chain(f.decorated().iter().map(|d| (d.base.rect, d.base.color)))
            .find(|(r, _)| (r[2] - 60.0).abs() < 0.5)
            .map(|(_, c)| c)
            .expect("the box is emitted");
        [c[0], c[1], c[2]]
    }
}

fn dist(a: [f32; 3], b: [f32; 3]) -> f32 {
    a.iter().zip(b).map(|(x, y)| (x - y).abs()).sum()
}

/// The two scheme colours, measured through the same frame path.
fn endpoints() -> ([f32; 3], [f32; 3]) {
    let mut light = App::new(0);
    let l = light.colour_at(10);
    light.interp.set_theme_dark(true);
    let d = light.colour_at(20);
    assert!(dist(l, d) > 0.05, "the test needs two different schemes");
    (l, d)
}

#[test]
fn a_flip_crossfades_from_the_old_colour_to_the_new_one() {
    let (light, dark) = endpoints();
    let mut app = App::new(300);
    assert!(dist(app.colour_at(1000), light) < 1e-3);

    app.interp.set_theme_dark(true);
    let first = app.colour_at(1000);
    assert!(
        dist(first, light) < 0.02,
        "the frame the flip lands on is still the old colour, no flash: {first:?}"
    );
    let a = app.colour_at(1075);
    let b = app.colour_at(1150);
    let c = app.colour_at(1225);
    for (name, m) in [("a", a), ("b", b), ("c", c)] {
        assert!(
            dist(m, light) > 1e-3 && dist(m, dark) > 1e-3,
            "{name} must be strictly between the schemes: {m:?}"
        );
    }
    assert!(
        dist(a, dark) > dist(b, dark) && dist(b, dark) > dist(c, dark),
        "and heading towards the new one the whole way"
    );
    assert!(
        app.interp.has_active_animations(),
        "a flip in flight keeps frames coming"
    );
    let done = app.colour_at(1400);
    assert!(
        dist(done, dark) < 1e-6,
        "at the end it is exactly the new scheme's colour: {done:?} vs {dark:?}"
    );
    assert!(
        !app.interp.has_active_animations(),
        "and the runner may idle again"
    );
}

/// A second flip half way through continues from the picture, rather than
/// jumping to either end.
#[test]
fn a_reversal_half_way_picks_up_where_the_picture_was() {
    let mut app = App::new(300);
    let _ = app.colour_at(1000);
    app.interp.set_theme_dark(true);
    let _ = app.colour_at(1000);
    let before = app.colour_at(1150);
    app.interp.set_theme_dark(false);
    let after = app.colour_at(1150);
    assert!(
        dist(before, after) < 0.02,
        "reversing must not jump: {before:?} → {after:?}"
    );
}

/// With no transition configured, a flip is the cut it always was.
#[test]
fn a_theme_without_a_transition_cuts() {
    let (_, dark) = endpoints();
    let mut app = App::new(0);
    let _ = app.colour_at(1000);
    app.interp.set_theme_dark(true);
    let now = app.colour_at(1000);
    assert!(
        dist(now, dark) < 1e-6,
        "no transition: straight to the new colour"
    );
    assert!(!app.interp.has_active_animations());
}

/// An interpreter with no theme at all must still be able to idle. The mix's
/// fields default to zero, which reads as "part way through a flip" unless the
/// transition is asked whether it exists first.
#[test]
fn an_app_with_no_theme_is_not_kept_awake() {
    let parsed = parse("View Main() { Column { Box #[bg: 0x123456, width: 10, height: 10] {} } }");
    let mut interp = Interpreter::new();
    let tree = interp.lower_view(&parsed.views[0], &[]);
    interp.set_now_ms(10);
    interp.tick();
    let mut f = RenderFrame::new();
    interp.render(&tree, &mut f, 100.0, 100.0);
    assert!(!interp.has_active_animations());
}

/// The frames between a flip's first and last take the retained layout path:
/// a colour token is paint, so a cross-fade must never rebuild layout.
#[test]
fn the_frames_of_a_crossfade_do_not_rebuild_layout() {
    use byard_core::atlas::layout::path_counters;
    let mut app = App::new(300);
    let _ = app.colour_at(1000);
    app.interp.set_theme_dark(true);
    let _ = app.colour_at(1000); // the flip frame rebuilds, by design
    path_counters::reset();
    let _ = app.colour_at(1100);
    let _ = app.colour_at(1200);
    let counts = path_counters::snapshot();
    assert_eq!(
        counts.full_computes, 0,
        "mid-crossfade frames must not rebuild layout: {counts:?}"
    );
}

// ── colours put over the theme's (RFC-0086) ─────────────────────────────

/// The primary the program gives its theme at each second: red over the light
/// scheme with a name the theme does not have, blue over it, none, and then the
/// dark scheme, which had a colour put over it from the start.
const PAINTED: &str = "View Main() {
    inject Theme as t
    var step = 0
    on mount => { t.darkColors = [\"primary\": 0x112233] }
    every 1000ms => {
        step = step + 1
        if step == 1 { t.lightColors = [\"primary\": \"#FF0000\", \"no_such\": \"#000\"] }
        if step == 2 { t.lightColors = [\"primary\": \"#0000FF\"] }
        if step == 3 { t.lightColors = [:] }
        if step == 4 { t.dark = true }
    }
    Column { Box #[bg: t.primary, width: 60, height: 60] {} }
}";

fn encoded(rgb: [u8; 3]) -> [f32; 3] {
    rgb.map(|c| {
        let c = f32::from(c) / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    })
}

#[test]
fn colours_put_over_a_scheme_fade_in_and_go() {
    let (light, _) = endpoints();
    let (red, blue) = (encoded([255, 0, 0]), encoded([0, 0, 255]));
    let mut app = App::of(PAINTED, 300);
    assert!(dist(app.colour_at(900), light) < 1e-3, "the theme's own");

    let first = app.colour_at(1000);
    assert!(dist(first, light) < 0.02, "no flash: {first:?}");
    let half = app.colour_at(1150);
    assert!(
        dist(half, light) > 1e-2 && dist(half, red) > 1e-2,
        "{half:?}"
    );
    assert!(app.interp.has_active_animations());
    assert!(dist(app.colour_at(1400), red) < 1e-4);

    // One over another goes from the one to the other, and not by the theme's.
    let first = app.colour_at(2000);
    assert!(dist(first, red) < 0.02, "{first:?}");
    assert!(dist(app.colour_at(2400), blue) < 1e-4);

    assert!(dist(app.colour_at(3000), blue) < 0.02);
    assert!(
        dist(app.colour_at(3400), light) < 1e-4,
        "none is the theme's"
    );

    let _ = app.colour_at(4000);
    let dark = app.colour_at(4400);
    assert!(dist(dark, encoded([0x11, 0x22, 0x33])) < 1e-4, "{dark:?}");
    assert!(!app.interp.has_active_animations());
}

/// What a program sets as it appears is what it begins with.
#[test]
fn a_look_set_on_mount_does_not_fade_in() {
    let src = "View Main() {
        inject Theme as t
        on mount => {
            t.dark = true
            t.darkColors = [\"primary\": \"#FF0000\"]
        }
        Column { Box #[bg: t.primary, width: 60, height: 60] {} }
    }";
    let mut app = App::of(src, 300);
    assert!(dist(app.colour_at(0), encoded([255, 0, 0])) < 1e-4);
    assert!(!app.interp.has_active_animations());
}

/// Another colour while one fades in starts from the picture.
#[test]
fn colours_put_over_half_way_pick_up_where_the_picture_was() {
    let src = PAINTED.replace("every 1000ms", "every 150ms");
    let mut app = App::of(&src, 300);
    let _ = app.colour_at(0);
    let _ = app.colour_at(150);
    let before = app.colour_at(299);
    let after = app.colour_at(300);
    assert!(dist(before, after) < 0.05, "{before:?} → {after:?}");
}

#[test]
fn colours_put_over_a_theme_with_no_transition_cut() {
    let mut app = App::of(PAINTED, 0);
    assert!(dist(app.colour_at(1000), encoded([255, 0, 0])) < 1e-4);
    assert!(!app.interp.has_active_animations());
}

/// What is drawn in the theme's colour with no token written follows as well.
#[test]
fn text_with_no_colour_follows_the_scheme_and_what_is_over_it() {
    let src = "View Main() {
        inject Theme as t
        var step = 0
        every 1000ms => {
            step = step + 1
            if step == 1 { t.dark = true }
            if step == 2 { t.darkColors = [\"on_surface\": \"#00FF00\"] }
        }
        Column { Text(\"plain\") Box #[bg: t.primary, width: 60, height: 60] {} }
    }";
    let mut app = App::of(src, 0);
    let ink = |app: &mut App, ms| {
        app.interp.set_now_ms(ms);
        app.interp.tick();
        let mut f = RenderFrame::new();
        app.interp.render(&app.tree, &mut f, 400.0, 300.0);
        f.texts()[0].color
    };
    let theme = Theme::byard_base();
    let of = |rgb: i64| {
        let [_, r, g, b] = u32::try_from(rgb).unwrap().to_be_bytes();
        encoded([r, g, b])
    };
    let light = ink(&mut app, 500);
    assert!(dist([light[0], light[1], light[2]], of(theme.on_surface())) < 1e-3);
    let dark = ink(&mut app, 1000);
    let wanted = of(theme.color("onSurface", true).unwrap());
    assert!(dist([dark[0], dark[1], dark[2]], wanted) < 1e-3, "{dark:?}");
    let green = ink(&mut app, 2000);
    assert!(
        dist([green[0], green[1], green[2]], [0.0, 1.0, 0.0]) < 1e-3,
        "{green:?}"
    );
}

#[test]
fn a_program_reads_the_appearance_of_the_system() {
    let src = "View Main() {
        Column { Box #[bg: window.system_dark ? 0x0000FF : 0xFF0000, width: 60, height: 60] {} }
    }";
    let mut app = App::of(src, 0);
    assert!(dist(app.colour_at(10), [1.0, 0.0, 0.0]) < 1e-4);
    app.interp.set_system_dark(true);
    assert!(dist(app.colour_at(20), [0.0, 0.0, 1.0]) < 1e-4);
    assert!(
        !app.interp.theme_is_dark(),
        "the theme has a scheme of its own"
    );
}
