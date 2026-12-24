//! `byard shot` renders the project it is pointed at, at the size and scale
//! asked for, with the colours the program wrote.
//!
//! Skips when the machine has no GPU adapter, which is the only way the
//! command itself can fail on a valid project.

use std::path::Path;
use std::path::PathBuf;
use std::process::Command;

use crate::example::{Scratch, picture};

fn scratch() -> PathBuf {
    scratch_named("")
}

/// A fresh directory of its own, so tests that run side by side do not share one.
fn scratch_named(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("byard-shot-test{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn theme_shadow_matches_the_same_literal_colour() {
    let dir = scratch_named("-shadow");
    std::fs::write(
        dir.join("byard.toml"),
        "[project]\nname = \"shadow\"\nentry = \"main.byd\"\n[theme.color.light]\nprimary = \"#FF0000\"\n",
    ).unwrap();
    std::fs::write(dir.join("main.byd"), "View Main() {
    inject Theme as t
    Row #[p: 40, gap: 40, bg: 0xFFFFFF] {
        Box #[bg: 0xFFFFFF, radius: 12, width: 120, height: 80, shadow: (y: 10, blur: 20, spread: 4, color: 0xFFFF0000)] {}
        Box #[bg: 0xFFFFFF, radius: 12, width: 120, height: 80, shadow: (y: 10, blur: 20, spread: 4, color: t.primary)] {}
    }
}
").unwrap();
    let png = dir.join("out.png");
    let out = Command::new(env!("CARGO_BIN_EXE_byard-cli"))
        .arg("shot")
        .arg(&dir)
        .arg("-o")
        .arg(&png)
        .args(["--size", "440x300", "--scale", "1"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    if stderr.contains("no GPU adapter") {
        return;
    }
    assert!(out.status.success(), "{stderr}");
    let img = image::open(png).unwrap().to_rgb8();
    let literal = img.get_pixel(100, 125);
    assert!(
        literal[0] > 250 && literal[1] < 150 && literal[2] < 150,
        "{literal:?}"
    );
    assert_eq!(img.get_pixel(260, 125), literal);
    let _ = std::fs::remove_dir_all(dir);
}

/// A border of the colour of its box cannot be told from it, and a box with a ramp
/// keeps it inside its border.
#[test]
fn a_border_has_no_seam_with_its_fill_and_leaves_a_ramp_alone() {
    let dir = scratch_named("-border");
    std::fs::write(
        dir.join("byard.toml"),
        "[project]\nname = \"border\"\nentry = \"main.byd\"\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("main.byd"),
        "View Main() {
    Row #[gap: 20] {
        Box #[width: 60, height: 40, radius: 12, bg: 0xA8C7FF, border: 0xA8C7FF, border_width: 1.5]
        Box #[width: 60, height: 40, bg: 0xFF0000, border: 0xFFFFFF, border_width: 4,
            gradient: (from: 0x0000FF, to: 0x0000FF)]
    }
}
",
    )
    .unwrap();
    let png = dir.join("out.png");
    let out = Command::new(env!("CARGO_BIN_EXE_byard-cli"))
        .arg("shot")
        .arg(&dir)
        .arg("-o")
        .arg(&png)
        .args(["--size", "160x60", "--scale", "2", "--at", "0"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    if stderr.contains("no GPU adapter") {
        return;
    }
    assert!(out.status.success(), "{stderr}");
    let img = image::open(png).unwrap().to_rgb8();
    let middle = *img.get_pixel(60, 40);
    for x in 2..118 {
        let here = img.get_pixel(x, 40);
        let off = here
            .0
            .iter()
            .zip(middle.0)
            .map(|(a, b)| a.abs_diff(b))
            .max();
        assert!(off <= Some(1), "{x}: {here:?} beside {middle:?}");
    }
    let ramp = img.get_pixel(220, 40);
    assert!(ramp[2] > 250 && ramp[0] < 5, "{ramp:?}");
    let _ = std::fs::remove_dir_all(dir);
}

/// What is written later is over what is written before it, whatever each is made of:
/// a circle over a filled path, a translucent box over a canvas and over an element it
/// overlaps by its margin or its `translate`.
#[test]
fn what_blends_is_painted_in_the_order_it_is_written() {
    let project = Scratch::project(
        "View Main() {
    Row {
        Canvas #[width: 40, height: 40] {
            path(fill: 0x0000FF) { move(0, 0) line(40, 0) line(40, 40) line(0, 40) close() }
            circle(cx: 20, cy: 20, r: 12, fill: 0x00FF00)
        }
        ZStack #[width: 40, height: 40] {
            Square()
            Box #[width: 40, height: 40, bg: (0xFF0000).alpha(0.99)]
        }
        Square()
        Box #[width: 40, height: 40, m: (left: -40), bg: (0xFF0000).alpha(0.99)]
        Square()
        Box #[width: 40, height: 40, translate: (-40, 0), bg: (0xFF0000).alpha(0.99)]
    }
}

View Square() {
    Canvas #[width: 40, height: 40] {
        path(fill: 0x0000FF) { move(0, 0) line(40, 0) line(40, 40) line(0, 40) close() }
    }
}
",
    );
    let Some(img) = picture(&project, &["--size", "200x40", "--scale", "1", "--at", "0"]) else {
        return;
    };
    assert_eq!(
        img.get_pixel(20, 20).0,
        [0, 255, 0, 255],
        "a circle, a path"
    );
    for (x, what) in [
        (60, "in a ZStack"),
        (100, "by a margin"),
        (140, "by a translate"),
    ] {
        let [red, _, blue, _] = img.get_pixel(x, 20).0;
        assert!(red > 240 && blue < 60, "{what}: {:?}", img.get_pixel(x, 20));
    }
}

#[test]
fn a_shot_is_the_project_at_the_asked_size_in_its_own_colours() {
    let dir = scratch();
    std::fs::write(
        dir.join("byard.toml"),
        "[project]\nname = \"shot\"\nentry = \"main.byd\"\n[theme.color.light]\nprimary = \"#69737F\"\n",
    )
    .unwrap();
    // The left half is a theme token, the right half a literal, so the shot
    // proves it read the manifest as well as the view.
    std::fs::write(
        dir.join("main.byd"),
        "View Main() {\n    inject Theme as t\n    Row {\n        \
         Box #[bg: t.primary, width: 50, height: 40] {}\n        \
         Box #[bg: 0xE8543F, width: 50, height: 40] {}\n    }\n}\n",
    )
    .unwrap();
    let png = dir.join("out.png");
    let out = Command::new(env!("CARGO_BIN_EXE_byard-cli"))
        .args(["shot", dir.to_str().unwrap(), "-o", png.to_str().unwrap()])
        .args(["--size", "100x40", "--scale", "2", "--at", "0"])
        .output()
        .expect("run byard shot");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    if text.contains("no GPU adapter") {
        eprintln!("no GPU adapter, skipping byard shot");
        return;
    }
    assert!(out.status.success(), "{text}");

    let img = image::open(&png).expect("a PNG").to_rgb8();
    assert_eq!(
        img.dimensions(),
        (200, 80),
        "the logical size times the scale"
    );
    let close = |got: &image::Rgb<u8>, want: [u8; 3]| {
        got.0.iter().zip(want).all(|(a, b)| a.abs_diff(b) <= 2)
    };
    let token = img.get_pixel(50, 40);
    let literal = img.get_pixel(150, 40);
    assert!(close(token, [105, 115, 127]), "the theme token: {token:?}");
    assert!(close(literal, [232, 84, 63]), "the literal: {literal:?}");

    // Where the app drew nothing, the shot is what the window shows: the
    // theme's background, opaque.
    std::fs::write(
        dir.join("main.byd"),
        "View Main() { Box #[bg: 0xE8543F, width: 20, height: 20] {} }\n",
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_byard-cli"))
        .args(["shot", dir.to_str().unwrap(), "-o", png.to_str().unwrap()])
        .args(["--size", "100x40", "--scale", "1", "--at", "0"])
        .output()
        .expect("run byard shot");
    assert!(out.status.success());
    let empty = *image::open(&png).unwrap().to_rgba8().get_pixel(80, 30);
    assert_eq!(empty.0, [255; 4], "an empty area is the light background");
    let _ = std::fs::remove_dir_all(&dir);
}

/// RFC-0041 §7: `--tap`, `--type` and `--key` run in the order they are
/// written. Typing `ab` and then pressing Shift+Left selects the `b`; the same
/// keys with the press first select nothing, and the pictures say which.
#[test]
fn a_shot_taps_types_and_presses_keys_in_the_order_written() {
    let dir = scratch_named("-typed");
    std::fs::write(
        dir.join("byard.toml"),
        "[project]\nname = \"typed\"\nentry = \"main.byd\"\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("main.byd"),
        "View Main() {\n    var q: Str = \"\"\n    \
         TextField #[bind: q, bg: 0x20242C, color: 0xFFFFFF, size: 30, width: 200, height: 60]\n}\n",
    )
    .unwrap();
    let shot = |name: &str, steps: &[&str]| -> Option<Vec<u8>> {
        let png = dir.join(format!("{name}.png"));
        let out = Command::new(env!("CARGO_BIN_EXE_byard-cli"))
            .args(["shot", dir.to_str().unwrap(), "-o", png.to_str().unwrap()])
            .args(["--size", "220x80", "--scale", "1", "--at", "0"])
            .args(steps)
            .output()
            .expect("run byard shot");
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        if text.contains("no GPU adapter") {
            return None;
        }
        assert!(out.status.success(), "{text}");
        Some(image::open(&png).expect("a PNG").to_rgb8().into_raw())
    };
    let Some(plain) = shot("plain", &["--tap", "100,30", "--type", "ab"]) else {
        eprintln!("no GPU adapter, skipping byard shot");
        return;
    };
    let selected = shot(
        "selected",
        &["--tap", "100,30", "--type", "ab", "--key", "shift+Left"],
    )
    .unwrap();
    let too_early = shot(
        "early",
        &["--tap", "100,30", "--key", "shift+Left", "--type", "ab"],
    )
    .unwrap();
    assert_ne!(plain, selected, "the selection is in the picture");
    assert_eq!(
        plain, too_early,
        "a key pressed before the text exists selects nothing"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A picture of a program `byard check` rejects shows something the program
/// does not mean, so there is none: the errors print as `check` prints them,
/// the exit is non-zero, and no PNG is written. The error is in a view the
/// root never reaches, which a render of the root alone would never see.
#[test]
fn a_program_check_rejects_is_not_drawn() {
    let dir = scratch_named("-rejected");
    std::fs::write(
        dir.join("byard.toml"),
        "[project]\nname = \"shot\"\nentry = \"main.byd\"\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("main.byd"),
        "View Main() {\n    Box #[bg: 0xE8543F, width: 50, height: 40] {}\n}\n\
         View Elsewhere() {\n    Box #[p: false ? (1, 2, 3, 4) : \"wide\"] {}\n}\n",
    )
    .unwrap();
    let png = dir.join("out.png");
    let byard = |sub: &str| {
        Command::new(env!("CARGO_BIN_EXE_byard-cli"))
            .env("NO_COLOR", "1")
            .args([sub, dir.to_str().unwrap()])
            .args(if sub == "shot" {
                vec!["-o", png.to_str().unwrap(), "--at", "0"]
            } else {
                vec![]
            })
            .output()
            .expect("run byard")
    };
    let check = byard("check");
    assert!(!check.status.success(), "the fixture must fail `check`");
    let check_err = String::from_utf8_lossy(&check.stderr).to_string();

    let out = byard("shot");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{err}");
    assert!(!png.exists(), "no picture of a rejected program");
    let first = check_err
        .lines()
        .find(|l| l.contains("error[AttributeTypeMismatch]"))
        .expect("check printed the error");
    assert!(err.contains(first), "shot prints what check prints:\n{err}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        format!("{stdout}{err}").contains("no picture drawn"),
        "{stdout}{err}"
    );
}

/// The picture of one button with an `on hover` and a ripple after the `flags` of
/// `byard shot`, or `None` when the machine has no GPU adapter.
fn ripple_shot(flags: &[&str]) -> Option<image::RgbaImage> {
    let project = Scratch::project(
        r#"
View Main() {
    let ink = style {
        width: 380, height: 80, radius: 16, bg: 0x0E1217, color: 0xFFFFFF, ripple: 0x66FFFFFF
        on hover { bg: 0x454E5A }
        on pressed { ripple_active: true }
    }
    Box #[p: 20] { Button("Ink") #[..ink] => {} }
}
"#,
    );
    let size = ["--size", "420x120", "--scale", "1"];
    picture(&project, &[&size[..], flags].concat())
}

/// RFC-0056: `--hover` shows `on hover` and `--hold` keeps the press down, so
/// the ripple has spread and `on pressed` is live; each differs from the plain
/// picture, and a shot is deterministic.
#[test]
fn a_hovered_and_a_held_button_look_unlike_the_plain_one() {
    let Some(plain) = ripple_shot(&["--at", "300"]) else {
        return;
    };
    let hovered = ripple_shot(&["--at", "300", "--hover", "210,60"]).unwrap();
    let held = ripple_shot(&["--at", "120", "--hold", "210,60"]).unwrap();
    let held_again = ripple_shot(&["--at", "120", "--hold", "210,60"]).unwrap();

    // The button's colour away from its label and the ink's origin.
    let corner = |img: &image::RgbaImage| img.get_pixel(30, 60).0;
    assert_eq!(corner(&plain), [0x0E, 0x12, 0x17, 255], "the plain button");
    assert_eq!(corner(&hovered), [0x45, 0x4E, 0x5A, 255], "`on hover`");
    assert_ne!(plain.as_raw(), held.as_raw(), "a press shows");
    assert_ne!(hovered.as_raw(), held.as_raw());
    assert_eq!(held.as_raw(), held_again.as_raw(), "and is repeatable");
}

/// RFC-0056: a held press that is never released is still down at the
/// picture, so a later frame of ink is further along than an early one.
#[test]
fn a_longer_hold_has_spread_the_ripple_further() {
    let Some(early) = ripple_shot(&["--at", "48", "--hold", "210,60"]) else {
        return;
    };
    let late = ripple_shot(&["--at", "240", "--hold", "210,60"]).unwrap();
    assert_ne!(early.as_raw(), late.as_raw());
}

#[test]
fn selected_tab_changes_its_label_colour() {
    check_tab_colours(
        "-tabs",
        r#"
View Main() {
    var tab = "home"
    let tabButton = style {
        radius: 20, p: (10, 20), bg: 0xE0E0E0, color: 0x555555
        on selected { bg: 0x1A237E, color: 0xFFFFFF }
    }
    Row #[p: 24, gap: 10] {
        Button("Home") #[..tabButton, selected: tab == "home"] => tab = "home"
        Button("Settings") #[..tabButton, selected: tab == "settings"] => tab = "settings"
    }
}
"#,
        [80, 260],
        70,
        [255; 3],
        [85; 3],
    );
}

#[test]
fn navigation_guide_tab_colours() {
    // A Windows checkout may turn the chapter's line endings into CRLF.
    let chapter = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/guide/src/navigation.md"
    ))
    .unwrap()
    .replace("\r\n", "\n");
    let sample = chapter
        .split("```byld\n")
        .skip(1)
        .filter_map(|block| block.split_once("```"))
        .find(|(src, _)| src.contains("let tabButton"))
        .unwrap()
        .0;
    check_tab_colours(
        "-nav-tabs",
        sample,
        [290, 470],
        522,
        [208, 188, 255],
        [147, 143, 153],
    );
}

fn check_tab_colours(tag: &str, src: &str, xs: [u32; 2], top: u32, active: [u8; 3], base: [u8; 3]) {
    let dir = scratch_named(tag);
    std::fs::write(
        dir.join("byard.toml"),
        "[project]\nname = \"tabs\"\nentry = \"main.byd\"\n",
    )
    .unwrap();
    std::fs::write(dir.join("main.byd"), src).unwrap();
    let png = dir.join("tabs.png");
    for settings in [false, true] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_byard-cli"));
        cmd.arg("shot")
            .arg(&dir)
            .arg("-o")
            .arg(&png)
            .args(["--size", "440x300", "--scale", "2"]);
        if settings {
            cmd.arg("--tap")
                .arg(format!("{},{}", xs[1] / 2 + 25, top / 2 + 10));
        }
        let out = cmd.output().unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        if stderr.contains("no GPU adapter") {
            return;
        }
        assert!(out.status.success(), "{stderr}");
        let img = image::open(&png).unwrap().to_rgb8();
        // Sample inside each pill, away from its rounded edges.
        for (x, selected) in [(xs[0], !settings), (xs[1], settings)] {
            let ink = if selected { active } else { base };
            assert!(
                (top..top + 40).any(|y| (x..x + 100).any(|i| img.get_pixel(i, y).0 == ink)),
                "expected ink {ink:?} at x={x}"
            );
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn checkbox_marks_follow_the_fill_theme_and_style() {
    let dir = scratch_named("-checkbox");
    std::fs::write(
        dir.join("byard.toml"),
        r##"[project]
name = "ticks"
entry = "main.byd"
[theme.color.light]
on_primary = "#11FF22"
[theme.color.dark]
on_primary = "#330044"
"##,
    )
    .unwrap();
    let png = dir.join("ticks.png");
    let render = |scheme: &str| {
        let out = Command::new(env!("CARGO_BIN_EXE_byard-cli"))
            .arg("shot")
            .arg(&dir)
            .arg("-o")
            .arg(&png)
            .args(["--size", "440x300", "--scale", "2", scheme])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        if stderr.contains("no GPU adapter") {
            return None;
        }
        assert!(out.status.success(), "{stderr}");
        Some(image::open(&png).unwrap().to_rgb8())
    };
    std::fs::write(
        dir.join("main.byd"),
        r"View Main() {
    var on = true
    Row #[p: 24, gap: 16] {
        Checkbox #[bind: on, width: 32, height: 32]
        Checkbox #[bind: on, width: 32, height: 32, bg: 0xFFEB3B]
    }
}",
    )
    .unwrap();
    // Sample the long stroke near its midpoint, away from antialiased edges.
    for (scheme, ink) in [("--light", [17, 255, 34]), ("--dark", [51, 0, 68])] {
        let Some(img) = render(scheme) else { return };
        assert_eq!(img.get_pixel(181, 80).0, [0, 0, 0], "black on yellow");
        assert_eq!(img.get_pixel(85, 80).0, ink, "{scheme} on_primary");
    }
    std::fs::write(
        dir.join("main.byd"),
        r"View Main() {
    var on = true
    let mark = style { color: 0xFF0000 on checked { color: 0x00FF00 } }
    Row #[p: 24, gap: 16] {
        Checkbox #[bind: on, width: 32, height: 32, color: 0xFF0000]
        Checkbox #[indeterminate: true, width: 32, height: 32, color: 0x0000FF]
        Checkbox #[..mark, bind: on, width: 32, height: 32]
        Checkbox #[bind: on, width: 32, height: 32, bg: 0x111111]
    }
}",
    )
    .unwrap();
    let check = Command::new(env!("CARGO_BIN_EXE_byard-cli"))
        .arg("check")
        .arg(&dir)
        .output()
        .unwrap();
    assert!(check.status.success(), "{check:?}");
    let img = render("--dark").unwrap();
    assert_eq!(img.get_pixel(85, 80).0, [255, 0, 0]);
    assert_eq!(img.get_pixel(176, 80).0, [0, 0, 255]);
    assert_eq!(img.get_pixel(277, 80).0, [0, 255, 0]);
    assert_eq!(img.get_pixel(373, 80).0, [255, 255, 255]);
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(target_os = "linux")]
fn write_shot_package(kit: &Path) {
    std::fs::create_dir_all(kit.join("src")).unwrap();
    std::fs::create_dir_all(kit.join("fonts")).unwrap();
    let fonts = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/assets/fonts");
    let display = "SpaceGrotesk-Variable.ttf";
    std::fs::copy(fonts.join(display), kit.join("fonts").join(display)).unwrap();
    std::fs::write(
        kit.join("byard.toml"),
        include_str!("../conformance/package_fonts/kit.toml"),
    )
    .unwrap();
    std::fs::write(
        kit.join("src/lib.byd"),
        r#"View Title(text: Str) {
    Text(text) #[font: "kit/Display", size: 34, color: 0x000000]
}
"#,
    )
    .unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn a_scaled_shot_keeps_the_default_face_with_a_package_font() {
    let dir = scratch_named("-scaled-package-font");
    write_shot_package(&dir.join("kit"));
    let manifest = include_str!("../conformance/package_fonts/byard.toml");
    let control_manifest = "[project]\nname = \"c\"\nentry = \"src/main.byd\"\n";
    let render = |name: &str, manifest: &str, source: &str| {
        let project = dir.join(name);
        std::fs::create_dir_all(project.join("src")).unwrap();
        std::fs::write(project.join("byard.toml"), manifest).unwrap();
        std::fs::write(project.join("src/main.byd"), source).unwrap();
        let png = dir.join(format!("{name}.png"));
        let out = Command::new(env!("CARGO_BIN_EXE_byard-cli"))
            .arg("shot")
            .arg(project)
            .arg("-o")
            .arg(&png)
            .args(["--size", "440x300", "--scale", "2"])
            .output()
            .unwrap();
        let error = String::from_utf8_lossy(&out.stderr);
        if error.contains("no GPU adapter") {
            return None;
        }
        assert!(out.status.success(), "{error}");
        let image = image::open(png).unwrap().to_rgb8();
        assert_eq!(image.dimensions(), (880, 600));
        // This ends in the gap immediately after the first line at scale 2.
        Some(image::imageops::crop_imm(&image, 0, 0, 880, 148).to_image())
    };
    let Some(app) = render(
        "app",
        manifest,
        include_str!("../fixtures/package_font_shot/app.byd"),
    ) else {
        eprintln!("no GPU adapter, skipping byard shot");
        return;
    };
    let control = render(
        "control",
        control_manifest,
        include_str!("../fixtures/package_font_shot/control.byd"),
    )
    .unwrap();
    assert!(control.pixels().any(|px| px.0 == [0, 0, 0]));
    let changed = app
        .pixels()
        .zip(control.pixels())
        .filter(|(app, control)| app != control)
        .count();
    assert_eq!(changed, 0, "first line differs in {}", dir.display());
    std::fs::remove_dir_all(dir).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn package_font_leaves_unstyled_text_alone() {
    let dir = scratch_named("-package-font");
    let app = dir.join("app");
    let system = dir.join("system");
    std::fs::create_dir_all(app.join("src")).unwrap();
    std::fs::create_dir_all(&system).unwrap();
    write_shot_package(&dir.join("kit"));
    // Space Mono lacks Ω. Its system fallback, Manrope, must also survive
    // registration of a package face with an exact match for weight 400.
    let fonts = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/assets/fonts");
    for name in ["SpaceMono-Regular.ttf", "Manrope-Variable.ttf"] {
        std::fs::copy(fonts.join(name), system.join(name)).unwrap();
    }
    let config = dir.join("fonts.conf");
    std::fs::write(
        &config,
        format!(
            "<fontconfig><dir>{}</dir><alias><family>sans-serif</family>\
         <prefer><family>Space Mono</family></prefer></alias></fontconfig>",
            system.display()
        ),
    )
    .unwrap();
    let manifest = include_str!("../conformance/package_fonts/byard.toml");
    let source = include_str!("../fixtures/package_font_shot/app.byd");
    let render = |manifest: &str, source: &str| {
        std::fs::write(app.join("byard.toml"), manifest).unwrap();
        std::fs::write(app.join("src/main.byd"), source).unwrap();
        let png = dir.join("out.png");
        let out = Command::new(env!("CARGO_BIN_EXE_byard-cli"))
            .env("FONTCONFIG_FILE", &config)
            .arg("shot")
            .arg(&app)
            .arg("-o")
            .arg(&png)
            .args(["--size", "440x260", "--scale", "1"])
            .output()
            .unwrap();
        let error = String::from_utf8_lossy(&out.stderr);
        if error.contains("no GPU adapter") {
            return None;
        }
        assert!(out.status.success(), "{error}");
        Some(image::open(png).unwrap().to_rgb8())
    };
    let Some(mixed) = render(manifest, source) else {
        return;
    };
    let plain = source
        .lines()
        .filter(|s| !s.contains("use kit") && !s.contains("k.Title") && !s.contains("Quoted"))
        .collect::<Vec<_>>()
        .join("\n");
    let base = manifest.split_once("[dependencies]").unwrap().0;
    let first = |img: &image::RgbImage| image::imageops::crop_imm(img, 0, 0, 440, 74).to_image();
    let default = first(&render(base, &plain).unwrap());
    assert_eq!(first(&mixed), default);
    let named = source.replacen("#[size:", "#[font: \"kit/Display\", size:", 1);
    assert_ne!(first(&render(manifest, &named).unwrap()), default);
    // Centering makes the measured width observable in the glyph positions.
    let omega = |s: &str| {
        s.replace("Default 0123 Rag", "Default 0123 Rag Ω")
            .replace("align: start", "align: center")
    };
    assert_eq!(
        first(&render(manifest, &omega(source)).unwrap()),
        first(&render(base, &omega(&plain)).unwrap())
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// A project with two previews of one view, the second of which makes a call
/// it does not answer.
fn previews_project(tag: &str) -> PathBuf {
    let dir = scratch_named(tag);
    std::fs::write(
        dir.join("byard.toml"),
        "[project]\nname = \"badges\"\nentry = \"main.byd\"\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("main.byd"),
        "View Main() { Badge(label: \"x\") }\n\
         View Badge(label: Str) {\n    inject Http as http\n    var state = \"idle\"\n    \
         on mount => { http.get(\"https://example.com\") ok r => { state = \"done\" } }\n    \
         Box #[bg: 0xE8543F, width: 40, height: 20] { Text(\"{label} {state}\") }\n}\n\
         preview \"sale\" #[size: (200, 100), scheme: dark] { Badge(label: \"Sale\") }\n\
         preview \"new\" { Badge(label: \"New\") }\n",
    )
    .unwrap();
    dir
}

fn shot(args: &[&std::ffi::OsStr]) -> Option<(bool, String)> {
    let out = Command::new(env!("CARGO_BIN_EXE_byard-cli"))
        .arg("shot")
        .args(args)
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (!text.contains("no GPU adapter")).then_some((out.status.success(), text))
}

#[test]
fn previews_writes_one_picture_per_preview_at_its_own_size() {
    let dir = previews_project("-previews");
    let out = dir.join("pictures");
    let Some((ok, text)) = shot(&[
        dir.as_os_str(),
        "--previews".as_ref(),
        out.as_os_str(),
        "--scale".as_ref(),
        "1".as_ref(),
    ]) else {
        return;
    };
    assert!(ok, "{text}");
    let sale = image::open(out.join("Badge/sale.png")).unwrap();
    assert_eq!((sale.width(), sale.height()), (200, 100));
    let new = image::open(out.join("Badge/new.png")).unwrap();
    assert_eq!((new.width(), new.height()), (1280, 720), "the default size");
    // The call nothing answered is told, at the call.
    assert!(
        text.contains("main.byd:5:19: not run in preview `Badge/sale`: Http.get"),
        "{text}"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn preview_draws_one_and_size_wins_over_its_own() {
    let dir = previews_project("-preview");
    let png = dir.join("one.png");
    let Some((ok, text)) = shot(&[
        dir.as_os_str(),
        "--preview".as_ref(),
        "Badge/sale".as_ref(),
        "--size".as_ref(),
        "120x60".as_ref(),
        "--scale".as_ref(),
        "1".as_ref(),
        "-o".as_ref(),
        png.as_os_str(),
    ]) else {
        return;
    };
    assert!(ok, "{text}");
    let img = image::open(&png).unwrap();
    assert_eq!((img.width(), img.height()), (120, 60));
    // A preview that is not there names the ones that are.
    let (ok, text) = shot(&[
        dir.as_os_str(),
        "--preview".as_ref(),
        "Badge/sal".as_ref(),
        "-o".as_ref(),
        png.as_os_str(),
    ])
    .expect("the address is looked up before a GPU is opened");
    assert!(!ok);
    assert!(text.contains("Badge/sale"), "{text}");
    let _ = std::fs::remove_dir_all(dir);
}

/// RFC-0077 §7 on a real project: `byard shot --previews` on Stockroom
/// writes one picture for each `preview` its sources declare, with none of
/// its Rust, since a preview runs none of the app's controllers.
#[test]
fn the_inventory_example_draws_one_picture_per_preview() {
    let project = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/inventory");
    let declared: usize = std::fs::read_dir(project.join("src"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "byd"))
        .map(|path| {
            std::fs::read_to_string(path)
                .unwrap()
                .lines()
                .filter(|line| line.starts_with("preview \""))
                .count()
        })
        .sum();
    assert!(declared >= 4, "Stockroom has {declared} previews");
    let out = scratch_named("-inventory-previews");
    let Some((ok, text)) = shot(&[
        project.as_os_str(),
        "--previews".as_ref(),
        out.as_os_str(),
        "--scale".as_ref(),
        "1".as_ref(),
    ]) else {
        return;
    };
    assert!(ok, "{text}");
    let mut pictures = Vec::new();
    for view in std::fs::read_dir(&out).unwrap() {
        for picture in std::fs::read_dir(view.unwrap().path()).unwrap() {
            pictures.push(picture.unwrap().path());
        }
    }
    assert_eq!(pictures.len(), declared, "{pictures:?}");
    for view in ["Tile", "Pill", "ProductList"] {
        assert!(
            pictures.iter().any(|p| p.parent().unwrap().ends_with(view)),
            "no picture of {view}: {pictures:?}"
        );
    }
    let _ = std::fs::remove_dir_all(out);
}
