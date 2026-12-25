//! Looking inside a program of the project while it is stopped, in Iris's
//! window. `cargo` builds it, and what stands for the debugger is a program
//! that says the same each time (`common/stopper.rs`).

use std::path::PathBuf;
use std::time::Duration;

use iris::lsp::trust::Trust;

use crate::code_editor::{open_in, type_keys};
use crate::common::{Glow, built, scratch};

const WAIT: Duration = Duration::from_secs(20);
const BUILD: Duration = Duration::from_secs(120);

/// `common/stopper.rs` goes over the lines of this one.
const MAIN: &str = "\
fn draw(times: i32) -> i32 {
    let card = times * 2;
    card + 1
}

fn main() {
    let sum = draw(1);
    println!(\"{sum}\");
    let sum = draw(2);
    println!(\"{sum}\");
}
";

/// Iris on the program, called `name`, with its file in front.
fn open(name: &str) -> (Glow, PathBuf) {
    let root = scratch(name).join("app");
    std::fs::create_dir_all(root.join("src")).unwrap();
    let manifest = format!("[package]\nname = \"{name}\"\nedition = \"2024\"\n\n[workspace]\n");
    std::fs::write(root.join("Cargo.toml"), manifest).unwrap();
    std::fs::write(root.join("src/main.rs"), MAIN).unwrap();
    let root = root.canonicalize().unwrap();
    let data = scratch(name).join("data");
    std::fs::create_dir_all(&data).unwrap();
    let settings = serde_json::json!({
        "debugger": { "path": built("stopper") },
        "enable_language_server": false,
    });
    std::fs::write(data.join("settings.json"), settings.to_string()).unwrap();
    Trust::at(&data).add(&root).unwrap();
    let glow = open_in(&data, name, &root, "src/main.rs", "code", None);
    (glow, root)
}

/// Presses beside line `n` of the code, on its number.
fn press_beside(glow: &mut Glow, n: &str) {
    let numbers = glow.places_of(n);
    let left = numbers.into_iter().min_by(|a, b| a.0.total_cmp(&b.0));
    glow.press_at(left.unwrap());
}

#[test]
fn a_program_is_stopped_and_looked_into() {
    let (mut glow, _) = open("debug-stop");
    glow.wait_until("its mark", WAIT, |g| g.has("Run the program"));
    press_beside(&mut glow, "2");
    glow.wait_until("where it stops", WAIT, |g| g.has("Stops at line 2"));
    // The caret is on the first line, which has nothing to stop at.
    glow.press_key("f9");
    glow.wait_until("the other one", WAIT, |g| g.has("Stops at line 1"));

    glow.press_key("alt+f5");
    glow.wait_until("the first stop", BUILD, |g| {
        g.has("Stopped at line 2") && g.has("times: 1") && g.has("deck: Deck")
    });
    assert!(glow.shows("debug-stop: at a stop"));
    assert!(glow.has("draw, main.rs line 2") && glow.has("main, main.rs line 7"));
    assert!(glow.shows("lang_start"));
    assert!(glow.output().contains("drew a card"));

    // What a value is made of, and it stays open from one step to the next.
    glow.tap_control("deck: Deck");
    glow.wait_until("what is in it", WAIT, |g| g.has("cards: 39"));
    glow.tap_control("Watch an expression");
    glow.type_text("times * 10");
    glow.press_key("enter");
    glow.wait_until("what is watched", WAIT, |g| g.has("times * 10: 10"));
    glow.press_key("f10");
    glow.wait_until("the next line", WAIT, |g| {
        g.has("Stopped at line 3") && g.has("cards: 39") && g.has("times * 10: 10")
    });

    // The one that called it knows other things.
    glow.tap_control("main, main.rs line 7");
    glow.wait_until("the call before", WAIT, |g| {
        g.has("Stopped at line 7") && g.has("sum: 3") && g.has("times * 10: no times * 10 here")
    });
    glow.press_key("shift+f11");
    glow.wait_until("out of it", WAIT, |g| {
        g.has("Stopped at line 8") && !g.has("draw, main.rs line 3")
    });

    // On to the same line, the second time.
    glow.press_key("f5");
    glow.wait_until("the second stop", WAIT, |g| {
        g.has("Stopped at line 2") && g.has("times: 2") && g.has("cards: 38")
    });
    glow.press_key("f5");
    glow.wait_until("its end", WAIT, |g| {
        g.shows("debug-stop: ended") && !g.has("Stopped at line 2") && g.shows("Run")
    });
}

#[test]
fn it_stops_only_when_it_is_told_to() {
    let (mut glow, root) = open("debug-when");
    glow.wait_until("its mark", WAIT, |g| g.has("Run the program"));
    press_beside(&mut glow, "2");
    glow.wait_until("where it stops", WAIT, |g| g.has("Stops at line 2"));
    glow.press_key("mod+5");
    glow.wait_until("the panel", WAIT, |g| g.shows("Debug"));
    glow.tap("Debug");
    glow.wait_until("the list", WAIT, |g| g.has("Only when, at main.rs line 2"));
    glow.tap_control("Only when, at main.rs line 2");
    glow.type_text("times == 2");
    glow.press_key("enter");
    glow.press_key("alt+f5");
    glow.wait_until("the second time", BUILD, |g| {
        g.has("Stopped at line 2") && g.has("times: 2")
    });
    glow.press_key("shift+f5");
    glow.wait_until("its end", WAIT, |g| g.shows("debug-when: stopped"));

    // It goes with its line, and one that is off is gone past.
    let main = root.join("src/main.rs");
    let first = glow.places_of("draw")[0];
    glow.tap_at(first);
    glow.key("home");
    type_keys(&mut glow, "\n");
    let text = format!("\n{MAIN}");
    glow.wait_until("the line", WAIT, |g| {
        g.document_text(&main).as_deref() == Some(&*text) && g.has("Stops at line 3")
    });
    glow.key("mod+z");
    glow.wait_until("the line before", WAIT, |g| g.has("Stops at line 2"));
    glow.tap_control("Stop at main.rs line 2");
    glow.press_key("alt+f5");
    glow.wait_until("it goes on to its end", BUILD, |g| {
        g.shows("debug-when: ended")
    });
    glow.tap_control("Do not stop at line 2");
    glow.wait_until("none", WAIT, |g| {
        g.shows_containing("Press beside a line") && !g.has("Stops at line 2")
    });
}
