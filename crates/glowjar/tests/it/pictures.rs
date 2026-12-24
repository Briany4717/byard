//! The window, laid out as the `JetBrains` New UI lays out an IDE, checked
//! against what the reference screenshots measure (`RustRover` at 2560 by
//! 1440 device pixels, so 1280 by 720 logical; Android Studio at 1600 by
//! 1091 with its compact density).
//!
//! With `GLOWJAR_SHOTS` set to a folder, each scene is also written there as
//! JSON (every box, text and icon), for a picture to be drawn from it where
//! there is no GPU to take a shot.

use std::path::PathBuf;
use std::time::Duration;

use glowjar::Start;
use glowjar::layout::{Layout, Settings, Shelf};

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
}

/// Opens Glowjar on the inventory example with `products.byd` in front, as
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
                live_open: scene.live,
                tabs: vec![
                    "src/main.byd".to_string(),
                    "src/products.byd".to_string(),
                    "src/controller.rs".to_string(),
                ],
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
    shelf
        .save_settings(&Settings {
            scheme: scene.scheme.to_string(),
            density: if scene.compact { "compact" } else { "default" }.to_string(),
            ..Settings::default()
        })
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
        g.shows("ProductList") && g.shows_containing("errors")
    });
    if scene.live {
        glow.wait_until("the app", Duration::from_secs(2), |g| g.shows("Running"));
    }
    if scene.mode == "split" {
        glow.wait_until(
            "a preview drew",
            Duration::from_secs(20),
            Glow::preview_drawn,
        );
    }
    glow.icons_ready();
    write(&glow, scene.name);
    (glow, app)
}

fn write(glow: &Glow, name: &str) {
    if let Some(dir) = std::env::var_os("GLOWJAR_SHOTS") {
        glow.dump(&PathBuf::from(dir).join(format!("{name}.json")));
    }
}

/// Whether a box is drawn within 1.5 pixels of `rect`.
fn has_box(glow: &Glow, rect: [f32; 4]) -> bool {
    glow.frame.instances().iter().any(|b| {
        let r = [
            b.rect[0] + b.transform.translate[0],
            b.rect[1] + b.transform.translate[1],
            b.rect[2],
            b.rect[3],
        ];
        r.iter().zip(rect).all(|(a, e)| (a - e).abs() <= 1.5)
    })
}

/// The `RustRover` reference measured in logical pixels: the toolbar is 48
/// tall and the status bar 30, the stripes 40 wide, the Project island 278
/// wide, islands 5 apart with 8 pixel corners, and the stacked window under
/// Project 272 tall.
#[test]
fn code_mode_at_the_rustrover_size() {
    let (glow, _) = show(&Scene {
        name: "code-1280x720",
        width: 1280.0,
        height: 720.0,
        compact: false,
        scheme: "dark",
        mode: "code",
        live: false,
    });
    // Project, Structure under it, and the editor.
    for island in [
        [40.0, 48.0, 278.0, 365.0],
        [40.0, 418.0, 278.0, 272.0],
        [323.0, 48.0, 917.0, 642.0],
    ] {
        assert!(has_box(&glow, island), "no island at {island:?}");
    }
    // The tool window headers are 40 tall, so their titles sit at 68.
    let (_, project) = glow.text_at("Project", 48.0, 88.0);
    let (_, structure) = glow.text_at("Structure", 418.0, 458.0);
    assert!((structure - project - 370.0).abs() < 1.0);
    // Code lines are 22 apart, the first under a 38 pixel tab row.
    let (_, first) = glow.text_at("1", 86.0, 110.0);
    let (_, second) = glow.text_at("2", 108.0, 132.0);
    assert!((second - first - 22.0).abs() < 0.5, "{first} {second}");
    // The breadcrumbs end at the file and its view.
    for crumb in ["stockroom", "src", "products.byd"] {
        glow.text_at(crumb, 690.0, 720.0);
    }
    for item in ["1:1", "LF", "UTF-8", "4 spaces"] {
        glow.text_at(item, 690.0, 720.0);
    }
}

#[test]
fn split_mode_shows_the_code_beside_the_canvas() {
    let (glow, _) = show(&Scene {
        name: "split-1280x720",
        width: 1280.0,
        height: 720.0,
        compact: false,
        scheme: "dark",
        mode: "split",
        live: false,
    });
    assert!(glow.shows("ProductList"));
    // The canvas fits what it opens, and says how small a screen is for that.
    // Whatever it holds, the editor keeps its island: nothing beside it is
    // pushed out.
    assert!(
        glow.shows("Fit") && glow.texts().iter().any(|t| t.ends_with('%')),
        "the canvas zoom: {:?}",
        glow.texts()
    );
    assert!(
        has_box(&glow, [323.0, 48.0, 917.0, 642.0]),
        "the editor island moved"
    );
    // Half the editor goes to code and five pixels to the splitter.
    // The preview must stay inside the remaining half even after it draws.
    assert!(
        has_box(&glow, [787.0, 86.0, 453.0, 604.0]),
        "the canvas escaped the editor"
    );
}

/// Android Studio's arrangement at its size, in the compact density, with
/// the Live window docked on the right as Running Devices is, in Code and in
/// Split mode. The reference is a browser screenshot, so the IDE in it is
/// 1600 by 1001: that size is drawn too, to set beside it region by region.
#[test]
fn compact_with_the_live_window_at_the_android_studio_size() {
    for (name, mode, height) in [
        ("live-code-1600x1091", "code", 1091.0),
        ("live-split-1600x1091", "split", 1091.0),
        ("live-code-1600x1001", "code", 1001.0),
    ] {
        let (glow, _app) = show(&Scene {
            name,
            width: 1600.0,
            height,
            compact: true,
            scheme: "dark",
            mode,
            live: true,
        });
        // The compact toolbar is 40 tall and the status bar 26.
        let (_, title) = glow.text_at("Live", 40.0, 80.0);
        assert!(title < 80.0);
        for item in ["LF", "UTF-8"] {
            glow.text_at(item, height - 26.0, height);
        }
        // The Live island docks at the right, beside the 35 pixel stripe,
        // and runs from the toolbar to the status bar.
        let live = glow
            .frame
            .instances()
            .iter()
            .chain(glow.frame.decorated().iter().map(|d| &d.base))
            .any(|b| {
                let right = b.rect[0] + b.rect[2];
                (right - 1565.0).abs() < 1.5
                    && (b.rect[1] - 40.0).abs() < 1.5
                    && (b.rect[1] + b.rect[3] - (height - 26.0)).abs() < 1.5
                    && b.rect[2] > 300.0
            });
        assert!(live, "{name}: no Live island");
    }
}

#[test]
fn the_light_theme() {
    show(&Scene {
        name: "light-1280x720",
        width: 1280.0,
        height: 720.0,
        compact: false,
        scheme: "light",
        mode: "split",
        live: false,
    });
}

#[test]
fn the_start_screen_with_an_app_running() {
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
    let mut glow = Glow::start_in(&data, &run, Start::default(), 1280.0, 720.0);
    glow.wait_until("the app", Duration::from_secs(2), |g| g.shows("Attach"));
    glow.icons_ready();
    write(&glow, "welcome-1280x720");
    assert!(glow.shows("aura_weather"));
}
