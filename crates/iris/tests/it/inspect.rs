//! Inspecting an element of an attached app (G13, RFC-0077 §3 and §4): its
//! layout and its style with the tier and line of each value, picking it in
//! the app's window, the outline the app draws while Iris points at it,
//! the tree across a reload, and an idle app left asleep.

use std::time::{Duration, Instant};

use iris::Start;

use crate::common::{Glow, InspectedApp, SHOP, W, ceiling, run_dir, scratch};

/// A program whose box takes values from every tier: a style spread, a state
/// block, and attributes written on it.
const STYLED: &str = "View Main() {
    let card = style {
        radius: 8
        bg: 0x202020
        on hover { bg: 0x00FF00 }
    }
    Column #[p: 10, gap: 6] {
        Box #[..card, width: 120, height: 40, p: (horizontal: 12)] {
            Text(\"Battery\")
        }
        Text(\"Below\") #[color: 0xFF0000]
    }
}
";

/// Iris attached to an app running `main`, its tree shown, in a window
/// tall enough for the tree and the attributes. `settings` is written as
/// Iris's settings first, when given.
fn attached(name: &str, main: &str, settings: Option<&str>) -> (Glow, InspectedApp) {
    let data = scratch(name).join("data");
    if let Some(settings) = settings {
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("settings.json"), settings).unwrap();
    }
    let mut glow = Glow::start_in(&data, &run_dir(name), Start::default(), W, 1400.0);
    let app = InspectedApp::start(&glow.run, "shop", main, 400.0, 300.0);
    glow.wait_until("the app on the start screen", Duration::from_secs(2), |g| {
        g.shows("Attach")
    });
    glow.attach();
    glow.wait_until("the tree", Duration::from_secs(10), |g| g.has("Attached"));
    (glow, app)
}

/// The line, from 1, that `needle` is written on in `source`.
fn line_of(source: &str, needle: &str) -> usize {
    source
        .lines()
        .position(|l| l.contains(needle))
        .map_or_else(|| panic!("{needle:?} is not in the program"), |n| n + 1)
}

/// Whether the element tree shows the line `line` (an element's kind and
/// text, `Text Fuse`); the source in the editor shows the same words.
fn listed(glow: &mut Glow, line: &str) -> bool {
    glow.named(line).iter().any(|l| l == line)
}

/// Taps the line of the element tree named `line`.
fn tap_line(glow: &mut Glow, line: &str) {
    let centre = glow.line_centre(line);
    glow.tap_at(centre);
}

/// The line selected in the element tree, if one is.
fn selected_line(glow: &mut Glow) -> Option<String> {
    let lines = glow.controls(|n| {
        n.role == byard_core::access::AccessRole::ListItem
            && n.flags.contains(byard_core::access::AccessFlags::SELECTED)
    });
    lines
        .into_iter()
        .max_by(|a, b| a.1.x.total_cmp(&b.1.x))
        .filter(|(_, at)| at.x > W * 0.6)
        .map(|(name, _)| name)
}

/// Whether the app draws the 2 px outline Iris asks for.
fn outlined(app: &InspectedApp) -> bool {
    app.drawn()
        .boxes
        .iter()
        .any(|(_, border)| border.to_bits() == 2.0_f32.to_bits())
}

#[test]
fn an_element_shows_its_layout_and_each_style_value_with_its_tier_and_line() {
    let (mut glow, _app) = attached("inspect-style", STYLED, None);
    tap_line(&mut glow, "Box");
    glow.wait_until("the attributes", Duration::from_secs(10), |g| {
        g.has("Attributes of the element") && g.shows("radius")
    });
    // The box the layout engine worked out, and what it was given.
    assert!(glow.shows("120 × 40 at 10, 10"), "{:?}", glow.texts());
    assert!(glow.shows("width"), "{:?}", glow.texts());
    let at = |needle: &str| format!("main.byd:{}", line_of(STYLED, needle));
    for (name, tier, line) in [
        ("radius", "Style", at("radius: 8")),
        ("bg", "Style", at("bg: 0x202020")),
        ("width", "Inline", at("width: 120")),
        ("height", "Inline", at("width: 120")),
        ("p", "Inline", at("width: 120")),
    ] {
        let lines = glow.named(&format!("{name} "));
        assert!(
            lines
                .iter()
                .any(|l| l.contains(&format!(", {tier}, {line}"))),
            "{name}: {tier} at {line}: {lines:?}"
        );
    }
    // Every value names its tier, and every value written in the program
    // its line.
    let values = glow.controls(|n| {
        n.role == byard_core::access::AccessRole::ListItem
            && n.name.as_deref().is_some_and(|l| l.contains(", "))
    });
    assert_ne!(values, []);
    for (label, _) in &values {
        let tier = label.split(", ").nth(1).unwrap_or("");
        assert!(
            ["Theme", "Style", "State", "Inline"].contains(&tier) || tier.starts_with("state"),
            "{label}"
        );
        if tier != "Theme" {
            assert!(label.contains("main.byd:"), "{label}");
        }
    }
}

#[test]
fn a_text_shows_the_theme_colour_it_takes_and_the_colour_written_on_another() {
    let (mut glow, _app) = attached("inspect-theme", STYLED, None);
    tap_line(&mut glow, "Text Battery");
    glow.wait_until("the text's attributes", Duration::from_secs(10), |g| {
        g.shows("color")
    });
    assert_eq!(selected_line(&mut glow).as_deref(), Some("Text Battery"));
    assert!(glow.shows("Theme"), "{:?}", glow.texts());
    tap_line(&mut glow, "Text Below");
    glow.wait_until(
        "the other text's attributes",
        Duration::from_secs(10),
        |g| g.shows("#FF0000"),
    );
    let lines = glow.named("color ");
    let line = format!("main.byd:{}", line_of(STYLED, "Below"));
    assert!(
        lines
            .iter()
            .any(|l| l.contains(&format!(", Inline, {line}"))),
        "{lines:?}"
    );
}

#[test]
fn a_line_of_the_style_opens_in_the_editor() {
    // An editor that copies the file it is given to a name that says the
    // line and column it was asked for.
    let opened = scratch("inspect-editor-opened");
    let command = format!(
        "cp {{file}} {}/at-{{line}}-{{column}}.byd",
        opened.display()
    );
    let settings = serde_json::json!({ "editor_command": command }).to_string();
    let (mut glow, _app) = attached("inspect-editor", STYLED, Some(&settings));
    tap_line(&mut glow, "Box");
    let line = line_of(STYLED, "radius: 8");
    let at = format!("main.byd:{line}");
    let open = format!("Open {at} in the editor");
    glow.wait_until("the attributes", Duration::from_secs(10), |g| g.has(&open));
    glow.tap_control(&open);
    let column = STYLED
        .lines()
        .nth(line - 1)
        .unwrap()
        .find("radius")
        .unwrap()
        + 1;
    let copy = opened.join(format!("at-{line}-{column}.byd"));
    let deadline = Instant::now() + Duration::from_secs(5);
    while !copy.is_file() {
        assert!(
            Instant::now() < deadline,
            "the editor was not run for {}: {:?}",
            copy.display(),
            std::fs::read_dir(&opened).unwrap().collect::<Vec<_>>()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(std::fs::read_to_string(&copy).unwrap(), STYLED);
}

#[test]
fn picking_in_the_app_selects_the_element_inside_its_view_and_its_row() {
    let (mut glow, app) = attached("inspect-pick", SHOP, None);
    glow.wait_until("the rows", Duration::from_secs(5), |g| g.shows("item 3"));
    // Close the list, so the pick has to open what holds the row.
    glow.tap_control("Close ProductList");
    glow.settle();
    assert!(!listed(&mut glow, "Text Fuse"));

    glow.tap_control("Pick an element in the app");
    assert_eq!(glow.named("Stop picking"), ["Stop picking"]);
    assert_eq!(selected_line(&mut glow), None);
    // The app's next frame picks; a press then lands on the inspect server,
    // not on the app.
    std::thread::sleep(Duration::from_millis(100));
    app.press(app.place_of("Fuse"));
    glow.wait_until("the pick", Duration::from_secs(10), |g| {
        g.shows("item 3") && g.has("Attributes of the element")
    });
    assert_eq!(selected_line(&mut glow).as_deref(), Some("Text Fuse"));
    // What holds it is open again: the list's third row and the row's own
    // view, in that order above it.
    let (_, item) = glow.line_centre("item 3");
    let (_, text) = glow.line_centre("Text Fuse");
    let views = glow.controls(|n| {
        n.role == byard_core::access::AccessRole::ListItem
            && n.name.as_deref() == Some("ProductRow")
    });
    assert!(
        views.iter().any(|(_, at)| item < at.y && at.y < text),
        "{item} {text}: {views:?}"
    );
    // The app outlines what was picked.
    let deadline = Instant::now() + Duration::from_secs(5);
    while !outlined(&app) {
        assert!(
            Instant::now() < deadline,
            "no outline: {:?}",
            app.drawn().boxes
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn the_outline_leaves_the_app_when_iris_detaches() {
    let (mut glow, app) = attached("inspect-detach", SHOP, None);
    tap_line(&mut glow, "Text Cable");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !outlined(&app) {
        assert!(
            Instant::now() < deadline,
            "no outline: {:?}",
            app.drawn().boxes
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    glow.app_menu("shop", "Detach");
    let deadline = Instant::now() + Duration::from_secs(5);
    while outlined(&app) {
        assert!(Instant::now() < deadline, "the outline stayed");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn padding_and_gaps_are_tinted_in_the_app_when_asked() {
    let (mut glow, app) = attached("inspect-tints", SHOP, None);
    tap_line(&mut glow, "ProductList");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !outlined(&app) {
        assert!(Instant::now() < deadline, "no outline");
        std::thread::sleep(Duration::from_millis(10));
    }
    std::thread::sleep(Duration::from_millis(50));
    let plain = app.drawn().plain;
    glow.app_menu("shop", "Show padding and gaps");
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.drawn().plain <= plain {
        assert!(Instant::now() < deadline, "no tints: {plain} boxes");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_reload_keeps_the_rows_that_were_closed_closed() {
    let (mut glow, app) = attached("inspect-reload", SHOP, None);
    glow.wait_until("the rows", Duration::from_secs(5), |g| g.shows("item 1"));
    glow.tap_control("Close item 1");
    glow.settle();
    assert!(!listed(&mut glow, "Text 9V battery"));
    app.reload(&SHOP.replace("Products", "Stock"));
    let deadline = Instant::now() + Duration::from_secs(10);
    while !listed(&mut glow, "Text Stock") {
        assert!(
            Instant::now() < deadline,
            "the reloaded tree: {:?}",
            glow.texts()
        );
        glow.apply();
    }
    assert!(glow.shows("item 1"), "{:?}", glow.texts());
    assert!(!listed(&mut glow, "Text 9V battery"));
    assert!(listed(&mut glow, "Text Cable"));
}

#[test]
fn an_idle_app_with_iris_attached_and_inspecting_does_not_wake() {
    let (mut glow, app) = attached("inspect-idle", SHOP, None);
    tap_line(&mut glow, "Text Fuse");
    glow.wait_until("the attributes", Duration::from_secs(10), |g| {
        g.has("Attributes of the element") && g.shows("Layout")
    });
    // Let the frames the requests asked for be drawn.
    std::thread::sleep(Duration::from_millis(200));
    glow.rest();
    let allowed = ceiling("idle", "logic_wakes_per_second");
    let (wakes, frames) = (app.wakes(), app.frames());
    let started = Instant::now();
    let mut iris = 0;
    while started.elapsed() < Duration::from_secs(1) {
        iris += glow.wakes();
        std::thread::sleep(Duration::from_millis(5));
    }
    let woken = app.wakes() - wakes;
    let drawn = app.frames() - frames;
    println!(
        "idle with Iris inspecting: the app woke {woken} times and drew {drawn} frames, \
         Iris woke {iris} times, in a second; ceiling {allowed}"
    );
    assert!(woken as u64 <= allowed, "the app woke {woken} times");
    assert!(drawn as u64 <= allowed, "the app drew {drawn} frames");
    assert!(iris as u64 <= allowed, "Iris woke {iris} times");
}
