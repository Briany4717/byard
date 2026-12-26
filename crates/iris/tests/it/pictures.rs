//! The window as the design draws it (docs/design/reference/iris): the bar over
//! the tree, the sheet the work is on and the side, over the status line, at the
//! sizes the design gives them, and nothing pushed out of the window.
//!
//! With `IRIS_SHOTS` set to a folder, each scene is also written there as
//! JSON (every box, text and icon), for a picture to be drawn from it where
//! there is no GPU to take a shot.

use std::path::PathBuf;
use std::time::Duration;

use byard_core::frame::Rect;
use iris::Start;
use iris::layout::{Layout, Shelf};
use iris::settings::Settings;

use crate::common::{Glow, Sleeper, announce, inventory, run_dir, scratch};

/// What a scene starts from: the window size, the density, and the layout
/// the project was left in.
struct Scene {
    name: &'static str,
    width: f32,
    height: f32,
    compact: bool,
    scheme: &'static str,
    mode: &'static str,
    live: bool,
    tabs: &'static [&'static str],
}

/// The files open in most scenes.
const TABS: &[&str] = &["src/main.byd", "src/products.byd", "src/controller.rs"];

/// Opens Iris on the inventory example with `products.byd` in front, as
/// the scene says, and writes the scene out when asked to.
fn show(scene: &Scene) -> (Glow, Option<Sleeper>) {
    let data = scratch(scene.name).join("data");
    let run = run_dir(scene.name);
    let root = inventory();
    let shelf = Shelf::at(&data);
    shelf
        .save_layout(
            &root,
            &Layout {
                mode: scene.mode.to_string(),
                side: if scene.live { "live" } else { "attributes" }.to_string(),
                tabs: scene.tabs.iter().map(|t| (*t).to_string()).collect(),
                active: "src/products.byd".to_string(),
                expanded: vec![
                    String::new(),
                    "src".to_string(),
                    "src/products.byd".to_string(),
                ],
                ..Layout::default()
            },
        )
        .unwrap();
    let density = if scene.compact {
        "compact"
    } else {
        "comfortable"
    };
    Settings::at(&data)
        .set([
            ("theme.mode", Some(scene.scheme)),
            ("ui_density", Some(density)),
        ])
        .unwrap();
    let app = scene.live.then(|| {
        let app = Sleeper::start();
        announce(&run, "stockroom", app.pid(), &root);
        app
    });
    let mut glow = Glow::start_in(
        &data,
        &run,
        Start {
            project: Some(root),
            attach: None,
        },
        scene.width,
        scene.height,
    );
    glow.wait_until("the file", Duration::from_secs(5), |g| {
        g.shows("ProductList") && g.shows("1 warning")
    });
    if scene.live {
        glow.wait_until("the app", Duration::from_secs(2), |g| g.shows("Attach"));
    }
    if scene.mode != "code" {
        glow.wait_until("a preview drew", Duration::from_secs(20), |g| {
            g.preview_drawn()
        });
    }
    glow.icons_ready();
    write(&glow, scene.name);
    (glow, app)
}

fn write(glow: &Glow, name: &str) {
    if let Some(dir) = std::env::var_os("IRIS_SHOTS") {
        glow.dump(&PathBuf::from(dir).join(format!("{name}.json")));
    }
}

/// Where the part of the window named `name` is.
fn part(glow: &mut Glow, name: &str) -> Rect {
    let found = glow.controls(|n| {
        n.role == byard_core::access::AccessRole::Group && n.name.as_deref() == Some(name)
    });
    let Some((_, at)) = found.first() else {
        panic!("no part {name:?}: {:?}", glow.texts());
    };
    *at
}

/// Holds `at` to `[x, y, width, height]`, within a pixel.
fn sits(what: &str, at: Rect, [x, y, width, height]: [f32; 4]) {
    let near = |a: f32, b: f32| (a - b).abs() <= 1.0;
    assert!(
        near(at.x, x) && near(at.y, y) && near(at.width, width) && near(at.height, height),
        "{what} is at {at:?}, not [{x}, {y}, {width}, {height}]"
    );
}

/// How far apart the rows of two files that follow each other are.
fn row_pitch(glow: &Glow) -> f32 {
    let (_, one) = glow.text_at("dashboard.byd", 48.0, 720.0);
    let (_, two) = glow.text_at("detail.byd", 48.0, 720.0);
    two - one
}

/// The design's sizes: a bar 48 tall and a status line 30, the tree 248 wide
/// and the side 288, each 8 from the sheet, rows 28 tall and lines of code 23.
#[test]
fn the_parts_of_the_window_are_where_the_design_puts_them() {
    let (mut glow, _) = show(&Scene {
        name: "code-1280x720",
        width: 1280.0,
        height: 720.0,
        compact: false,
        scheme: "dark",
        mode: "code",
        live: false,
        tabs: TABS,
    });
    sits(
        "the tree",
        part(&mut glow, "Project"),
        [0.0, 48.0, 248.0, 642.0],
    );
    sits(
        "the sheet",
        part(&mut glow, "Editor"),
        [256.0, 48.0, 728.0, 642.0],
    );
    sits(
        "the side",
        part(&mut glow, "Attributes and live"),
        [992.0, 48.0, 288.0, 642.0],
    );
    assert!((row_pitch(&glow) - 28.0).abs() < 0.5);
    let (_, first) = glow.text_at("1", 90.0, 112.0);
    let (_, second) = glow.text_at("2", 112.0, 136.0);
    assert!((second - first - 23.0).abs() < 0.5, "{first} {second}");
    // The status line says where the caret is and what is wrong.
    for item in ["products.byd", "1 warning", "Line 1, column 1"] {
        glow.text_at(item, 690.0, 720.0);
    }
}

/// Whatever the canvas holds, and however large it is drawn, the sheet keeps
/// its place and the side stays in the window.
#[test]
fn a_canvas_larger_than_its_room_pushes_nothing_out() {
    let (mut glow, _) = show(&Scene {
        name: "split-1600x720",
        width: 1600.0,
        height: 720.0,
        compact: false,
        scheme: "dark",
        mode: "split",
        live: false,
        tabs: TABS,
    });
    assert!(glow.shows("Fit"), "{:?}", glow.texts());
    for zoom in ["Actual size", "Zoom in"] {
        glow.tap_control(zoom);
        glow.settle();
        sits(
            "the sheet",
            part(&mut glow, "Editor"),
            [256.0, 48.0, 1048.0, 642.0],
        );
        sits(
            "the side",
            part(&mut glow, "Attributes and live"),
            [1312.0, 48.0, 288.0, 642.0],
        );
        // The canvas has the right half of the sheet, beside the code.
        let canvas = part(&mut glow, "Design canvas");
        assert!(
            canvas.x > 700.0 && canvas.x + canvas.width <= 1305.0,
            "{canvas:?}"
        );
    }
}

/// More tabs than there is room for are cut, and listed in a menu.
#[test]
fn many_tabs_push_nothing_out() {
    let (mut glow, _) = show(&Scene {
        name: "tabs-1280x720",
        width: 1280.0,
        height: 720.0,
        compact: false,
        scheme: "dark",
        mode: "design",
        live: false,
        tabs: &[
            "src/products.byd",
            "src/main.byd",
            "src/dashboard.byd",
            "src/movements.byd",
            "src/settings.byd",
            "src/controller.rs",
        ],
    });
    sits(
        "the sheet",
        part(&mut glow, "Editor"),
        [256.0, 48.0, 728.0, 642.0],
    );
    sits(
        "the side",
        part(&mut glow, "Attributes and live"),
        [992.0, 48.0, 288.0, 642.0],
    );
    glow.tap_control("Open tabs");
    glow.wait_until("every open file", Duration::from_secs(5), |g| {
        g.has("Close all tabs") && g.has("controller.rs")
    });
}

/// The compact rows, with the running app at the right.
#[test]
fn compact_rows_beside_the_running_app() {
    let (mut glow, _app) = show(&Scene {
        name: "live-1600x900",
        width: 1600.0,
        height: 900.0,
        compact: true,
        scheme: "dark",
        mode: "code",
        live: true,
        tabs: TABS,
    });
    assert!(
        (row_pitch(&glow) - 24.0).abs() < 0.5,
        "{}",
        row_pitch(&glow)
    );
    let side = part(&mut glow, "Attributes and live");
    sits("the side", side, [1312.0, 42.0, 288.0, 832.0]);
    // Its project's folder is a long word, and Attach is still in the side.
    let attach = glow.controls(|n| n.name.as_deref() == Some("Attach to stockroom"));
    let (_, at) = attach.first().unwrap();
    assert!(at.x + at.width <= side.x + side.width, "{at:?}");
}

/// Under the width both sides need, they are put away, and shown over the
/// sheet when asked for.
#[test]
fn a_narrow_window_puts_its_sides_away() {
    let (mut glow, _) = show(&Scene {
        name: "narrow-700x600",
        width: 700.0,
        height: 600.0,
        compact: false,
        scheme: "dark",
        mode: "code",
        live: false,
        tabs: TABS,
    });
    assert!(!glow.has("Collapse all"), "{:?}", glow.texts());
    let sheet = part(&mut glow, "Editor");
    assert!(sheet.width > 660.0, "{sheet:?}");
    glow.key("mod+1");
    glow.wait_until("the tree over the sheet", Duration::from_secs(5), |g| {
        g.has("Collapse all")
    });
    let after = part(&mut glow, "Editor");
    assert!((after.width - sheet.width).abs() < 1.0, "{after:?}");
}

#[test]
fn the_light_theme() {
    let (glow, _) = show(&Scene {
        name: "light-1280x720",
        width: 1280.0,
        height: 720.0,
        compact: false,
        scheme: "light",
        mode: "split",
        live: false,
        tabs: TABS,
    });
    // What is chosen in the tree is written in ink, dark on a light ground.
    let name = glow
        .frame
        .texts()
        .iter()
        .find(|t| t.text == "products.byd")
        .unwrap();
    assert!(name.color[..3].iter().all(|c| *c < 0.2), "{:?}", name.color);
}

#[test]
fn the_start_window_with_an_app_running() {
    let data = scratch("welcome").join("data");
    let run = run_dir("welcome");
    let app = Sleeper::start();
    announce(&run, "stockroom", app.pid(), &inventory());
    Shelf::at(&data)
        .remember("stockroom", &inventory())
        .unwrap();
    Shelf::at(&data)
        .remember(
            "aura_weather",
            &crate::common::repo()
                .join("examples/aura_weather")
                .canonicalize()
                .unwrap(),
        )
        .unwrap();
    let mut glow = Glow::start_in(&data, &run, Start::default(), 800.0, 450.0);
    glow.wait_until("the app", Duration::from_secs(2), |g| g.shows("Attach"));
    glow.icons_ready();
    write(&glow, "welcome-800x450");
    assert!(glow.shows("aura_weather"));
    // Everything it lists fits in its small window.
    for name in ["Open a folder", "Open aura_weather", "Attach to stockroom"] {
        let found = glow.controls(|n| n.name.as_deref() == Some(name));
        let (_, at) = found.first().unwrap_or_else(|| panic!("no {name:?}"));
        assert!(
            at.x >= 0.0 && at.x + at.width <= 800.0 && at.y + at.height <= 450.0,
            "{name}: {at:?}"
        );
    }
}
