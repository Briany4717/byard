//! `byard shot` of a program with several windows or panels: `--surface` draws one
//! by its name, at its own size; without it they are on their screen together; and
//! the accessibility dump says which each part of it is of.

use std::process::Command;

use crate::example::{Scratch, byard, picture, tree};

/// Two windows of two sizes.
const WINDOWS: &str = r#"
View Main() {
    Window #[title: "Counter", width: 360, height: 240] as counter {
        Box #[grow: 1, bg: 0xE8543F]
    }
    Window #[title: "Inspector", width: 300, height: 200] as inspector {
        Text("What it counts")
    }
}
"#;

/// A bar as wide as the screen, clear between its two ends, and an island in a
/// corner as large as its words, which are longer after ten seconds.
const PANELS: &str = r#"
View Main() {
    var seconds = 0
    every 1s => seconds += 1

    Panel #[edge: top, namespace: "bar"] as bar {
        Row #[p: 8, align: center] {
            Box #[bg: 0x222222, height: 36, p: 8] { Text("Hello") }
            Spacer
            Box #[bg: 0x222222, height: 36, p: 8] { Text("up {seconds} s") }
        }
    }
    Panel #[anchor: (bottom, right), m: 16, namespace: "clock"] as clock {
        Box #[bg: 0x222222, p: 12] {
            Text("{seconds < 10 ? "just started" : "running for {seconds} seconds"}")
        }
    }
}
"#;

#[test]
fn each_window_is_drawn_at_its_own_size() {
    let project = Scratch::project(WINDOWS);
    for (name, size) in [("counter", (720, 480)), ("inspector", (600, 400))] {
        let Some(img) = picture(&project, &["--surface", name, "--at", "0"]) else {
            return;
        };
        assert_eq!(
            img.dimensions(),
            size,
            "{name}: its opening size, at scale 2"
        );
    }
}

#[test]
fn several_windows_with_no_name_are_drawn_on_their_screen() {
    let project = Scratch::project(WINDOWS);
    let Some(img) = picture(&project, &["--at", "0", "--scale", "1"]) else {
        return;
    };
    assert_eq!(img.dimensions(), (1280, 720));
}

#[test]
fn a_name_no_surface_has_lists_the_ones_there_are() {
    let project = Scratch::project(WINDOWS);
    let (ok, said) = byard(&[
        "shot".as_ref(),
        project.as_os_str(),
        "--surface".as_ref(),
        "nope".as_ref(),
    ]);
    assert!(!ok, "{said}");
    for part in ["no surface named `nope`", "`counter`", "`inspector`"] {
        assert!(said.contains(part), "{part}: {said}");
    }
}

#[test]
fn the_dump_starts_each_window_with_a_line_of_its_own() {
    let dump = tree(&Scratch::project(WINDOWS), &["--at", "0"]);
    assert!(dump.starts_with("Window \"Counter\"\n"), "{dump}");
    assert!(
        dump.contains("Window \"Inspector\"\n  Label \"What it counts\""),
        "what is in it is indented below: {dump}"
    );
}

#[test]
fn a_program_with_one_window_is_drawn_whole() {
    let project = Scratch::project(
        "View Main() {\n    Window #[title: \"Only\", width: 200, height: 100] {\n        \
         Box #[bg: 0xE8543F, width: 50, height: 50] {}\n    }\n}\n",
    );
    let Some(img) = picture(&project, &["--at", "0"]) else {
        return;
    };
    assert_eq!(img.dimensions(), (400, 200));
    let px = img.get_pixel(50, 50);
    assert!(px.0[0] > 200 && px.0[2] < 100, "the box is drawn: {px:?}");
}

#[test]
fn surface_is_for_a_program_that_has_windows() {
    let project = Scratch::project("View Main() { Text(\"x\") }\n");
    let (ok, said) = byard(&[
        "shot".as_ref(),
        project.as_os_str(),
        "--surface".as_ref(),
        "a".as_ref(),
    ]);
    assert!(!ok, "{said}");
    assert!(said.contains("writes no `Window`"), "{said}");
}

#[test]
fn a_bar_is_as_wide_as_the_screen_and_clear_where_nothing_is_drawn() {
    let project = Scratch::project(PANELS);
    let flags = ["--surface", "bar", "--at", "0", "--size", "440x880"];
    let Some(img) = picture(&project, &flags) else {
        return;
    };
    let (w, h) = img.dimensions();
    assert_eq!(w, 880, "the width of the screen, at scale 2");
    assert!(h > 20 && h < 120, "as tall as its content: {h}");
    assert_eq!(img.get_pixel(w / 2, h / 2).0[3], 0, "nothing is there");
    assert!(img.pixels().any(|p| p.0[3] > 0), "but its ends were drawn");
}

#[test]
fn an_island_is_as_large_as_its_content_and_grows_with_it() {
    let project = Scratch::project(PANELS);
    let at = |ms: &str| picture(&project, &["--surface", "clock", "--at", ms]);
    let Some(img) = at("0") else { return };
    let (w, h) = img.dimensions();
    assert!(w < 440 && h < 200, "{w}x{h}");
    let later = at("12000").unwrap().width();
    assert!(later > w, "{w} then {later}");
}

#[test]
fn the_dump_names_each_panel_with_its_screen() {
    let dump = tree(&Scratch::project(PANELS), &["--at", "0"]);
    for line in ["Panel \"bar\" @ screen-1", "Panel \"clock\" @ screen-1"] {
        assert!(dump.lines().any(|l| l == line), "{line}: {dump}");
    }
}

/// A session with no compositor: the socket named does not exist, and the runtime
/// directory is empty. Nothing is ever opened, wherever the test runs.
#[test]
fn a_program_with_panels_stops_where_there_is_no_wayland_session() {
    let project = Scratch::project(PANELS);
    let runtime = Scratch::new();
    let out = Command::new(env!("CARGO_BIN_EXE_byard-cli"))
        .arg("dev")
        .arg(project.as_os_str())
        .env("XDG_RUNTIME_DIR", runtime.as_os_str())
        .env("WAYLAND_DISPLAY", "byard-test-no-such-socket")
        .env_remove("WAYLAND_SOCKET")
        .output()
        .unwrap();
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!out.status.success(), "{said}");
    assert!(said.contains("PanelsUnsupported"), "{said}");
    assert!(said.contains("zwlr_layer_shell_v1"), "{said}");
    // On Linux the backend is there and finds no compositor; elsewhere there is no
    // backend at all, and the message names the platform instead.
    if cfg!(target_os = "linux") {
        assert!(said.contains("no Wayland session"), "{said}");
    } else {
        assert!(said.contains(std::env::consts::OS), "{said}");
    }
}
