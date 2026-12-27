//! The settings: chosen in their panel or written in their file, and what each
//! does to the window, the code and the files.

use std::path::{Path, PathBuf};
use std::time::Duration;

use iris::Start;
use iris::layout::{Layout, Shelf};
use iris::settings::{Prefs, Settings};

use crate::canvas::project;
use crate::code_editor::{click_on, type_keys};
use crate::common::{Glow, run_dir, scratch};

const WAIT: Duration = Duration::from_secs(20);

const MAIN: &str = "View Main() {\n    Text(\"hello\")\n}\n";
const OTHER: &str = "View Other() {\n    Text(\"other\")\n}\n";

/// A project of two views and a note.
fn two_views(name: &str) -> PathBuf {
    project(
        name,
        &[
            ("main.byd", MAIN),
            ("other.byd", OTHER),
            ("third.byd", "View Third() {}\n"),
        ],
    )
}

/// Iris on `root` in Code mode with `tabs` open, the first in front, the
/// settings `chosen` in the user's file.
fn open(name: &str, root: &Path, tabs: &[&str], chosen: &[(&str, &str)]) -> Glow {
    let data = scratch(&format!("{name}-data")).join("data");
    Settings::at(&data)
        .set(chosen.iter().map(|(key, value)| (*key, Some(*value))))
        .unwrap();
    let layout = Layout {
        mode: "code".to_string(),
        tabs: tabs.iter().map(|t| (*t).to_string()).collect(),
        active: tabs[0].to_string(),
        expanded: vec![String::new(), "src".to_string()],
        ..Layout::default()
    };
    Shelf::at(&data).save_layout(root, &layout).unwrap();
    again(name, &data, root)
}

/// Iris started on `root` with what `data` keeps.
fn again(name: &str, data: &Path, root: &Path) -> Glow {
    let start = Start {
        project: Some(root.to_path_buf()),
        attach: None,
    };
    let mut glow = Glow::start_in(data, &run_dir(name), start, 1440.0, 900.0);
    glow.answer_all();
    glow.wait_until("the project", WAIT, |g| g.shows("canvas-test"));
    glow
}

fn prefs(glow: &Glow) -> Prefs {
    Prefs::clone(&Settings::at(&glow.data).prefs())
}

fn panel(glow: &mut Glow) {
    glow.key("mod+,");
    glow.wait_until("the panel", WAIT, |g| g.shows("Density"));
}

/// The tabs of the open files, in order.
fn tabs(glow: &mut Glow) -> Vec<String> {
    let tab = byard_core::access::AccessRole::Tab;
    let found = glow.controls(|n| n.role == tab);
    found.into_iter().map(|(name, _)| name).collect()
}

fn disk(root: &Path, file: &str) -> String {
    std::fs::read_to_string(root.join(file)).unwrap()
}

#[test]
fn a_setting_is_chosen_in_the_panel_and_put_back() {
    let root = two_views("prefs-panel");
    let mut glow = open("prefs-panel", &root, &["src/main.byd"], &[]);
    panel(&mut glow);
    glow.tap("Compact");
    glow.wait_until("it is kept", WAIT, |g| prefs(g).ui_density == "compact");
    glow.wait_until("it can be put back", WAIT, |g| g.has("Put Density back"));
    glow.tap_control("Put Density back");
    glow.wait_until("it is as it was", WAIT, |g| {
        prefs(g).ui_density == "comfortable" && !g.has("Put Density back")
    });
    // Another section, and a setting that is on or off.
    glow.tap_control("Typing");
    glow.wait_until("the section", WAIT, |g| g.has("Close brackets and quotes"));
    glow.tap_control("Close brackets and quotes");
    glow.wait_until("it is off", WAIT, |g| !prefs(g).autoclose);
    glow.key("escape");
    glow.wait_until("it is away", WAIT, |g| {
        !g.shows("Close brackets and quotes")
    });
    // The document that is open is typed in as it says.
    click_on(&mut glow, "\"hello\"");
    glow.key("end");
    type_keys(&mut glow, "\nText(");
    let text = glow.document_text(&root.join("src/main.byd")).unwrap();
    assert!(text.contains("\n    Text(\n"), "{text}");
}

/// The panel is in the middle of the window, over the code: its list scrolls and
/// not the code behind it, and each section shows what it has from its top,
/// however far down the one before it was.
#[test]
fn every_section_shows_all_it_has_and_the_wheel_is_the_lists() {
    let code: String = (1..=400).fold(String::new(), |all, n| all + &format!("// line {n}\n"));
    let root = project("prefs-sections", &[("main.byd", &code)]);
    let mut glow = open("prefs-sections", &root, &["src/main.byd"], &[]);
    glow.wait_until("the code", WAIT, |g| g.shows_containing("// line 2"));
    panel(&mut glow);
    // Where the list is: right of the sections and under the search.
    let list = |(x, y): (f32, f32)| x > 480.0 && y > 190.0 && y < 770.0;
    let shows = |g: &Glow, title: &str| g.places_of(title).into_iter().any(list);

    let rows = Settings::at(&glow.data).rows();
    let mut sections: Vec<&str> = rows.iter().map(|r| r.section.as_str()).collect();
    sections.dedup();
    assert!(sections.len() > 4, "{sections:?}");
    // There and back, so a short one also comes after a long one.
    let back: Vec<&str> = sections.iter().rev().copied().collect();
    for section in sections.into_iter().chain(back) {
        glow.tap_control(section);
        let mut left: Vec<&str> = rows
            .iter()
            .filter(|r| r.section == section)
            .map(|r| r.title.as_str())
            .collect();
        assert!(shows(&glow, left[0]), "{section} starts at {:?}", left[0]);
        for _ in 0..80 {
            left.retain(|title| !shows(&glow, title));
            if left.is_empty() {
                // Reach the end and scroll past it to check that the editor
                // behind the panel never receives the remaining wheel input.
                glow.wheel_at((800.0, 500.0), -80.0);
                glow.wheel_at((800.0, 500.0), -5.0);
                break;
            }
            glow.wheel_at((800.0, 500.0), -5.0);
        }
        assert!(left.is_empty(), "{section} does not show {left:?}");
    }
    glow.key("escape");
    glow.wait_until("it is away", WAIT, |g| !g.shows("Settings"));
    assert!(glow.shows_containing("// line 2"), "the code has not moved");
}

#[test]
fn a_setting_is_found_by_a_word_of_it_and_picked_from_its_list() {
    let root = two_views("prefs-find");
    let chosen = [("whitespace_map.space", "\u{b7}")];
    let mut glow = open("prefs-find", &root, &["src/main.byd"], &chosen);
    panel(&mut glow);
    glow.tap("Find a setting");
    glow.type_text("show the spaces");
    glow.wait_until("it alone", WAIT, |g| {
        g.shows("Show the spaces") && !g.shows("Density")
    });
    glow.tap("In the selection");
    glow.wait_until("the list", WAIT, |g| g.shows("At the end of a line"));
    glow.tap("Always");
    glow.wait_until("it is kept", WAIT, |g| prefs(g).show_whitespaces == "all");
    glow.wait_until("the spaces show", WAIT, |g| g.shows_containing("\u{b7}"));
}

#[test]
fn a_number_is_moved_by_its_step_and_written() {
    let root = two_views("prefs-number");
    let mut glow = open("prefs-number", &root, &["src/main.byd"], &[]);
    let pitch = |g: &Glow| g.text_at("2", 100.0, 160.0).1 - g.text_at("1", 90.0, 116.0).1;
    assert!((pitch(&glow) - 23.0).abs() < 0.5);
    panel(&mut glow);
    glow.tap("Find a setting");
    glow.type_text("buffer_font_size");
    glow.wait_until("it alone", WAIT, |g| g.shows("Size") && !g.shows("Density"));
    glow.tap_control("More");
    glow.wait_until("one more", WAIT, |g| prefs(g).font_size == 15);
    // One that is too large is the largest there is.
    glow.tap("15");
    glow.key("mod+a");
    glow.type_text("90");
    glow.key("enter");
    glow.wait_until("the largest", WAIT, |g| prefs(g).font_size == 32);
    glow.key("escape");
    glow.wait_until("larger lines", WAIT, |g| {
        let lines = g.frame.texts();
        let of = |n: &str| {
            lines
                .iter()
                .find(|t| t.text == n && t.x > 250.0)
                .map(|t| t.y)
        };
        of("2").zip(of("1")).is_some_and(|(b, a)| b - a > 50.0)
    });
}

#[test]
fn the_keys_of_an_action_are_the_ones_pressed() {
    let root = two_views("prefs-keys");
    let mut glow = open("prefs-keys", &root, &["src/main.byd"], &[]);
    panel(&mut glow);
    glow.tap("Find a setting");
    glow.type_text("find a file");
    glow.wait_until("it", WAIT, |g| g.shows("Find a file"));
    let button = glow.named("Find a file: ").remove(0);
    glow.tap_control(&button);
    glow.wait_until("it waits", WAIT, |g| {
        g.shows("Press the keys, or Delete for none")
    });
    // Escape leaves the keys as they are, and the panel open.
    glow.key("escape");
    glow.wait_until("it does not", WAIT, |g| g.has(&button));
    glow.tap_control(&button);
    // What those keys do now is told, and not done.
    glow.key("mod+s");
    glow.wait_until("the clash", WAIT, |g| {
        g.shows("The same keys are for: Save.")
    });
    let button = glow.named("Find a file: ").remove(0);
    glow.tap_control(&button);
    glow.key("mod+shift+j");
    glow.wait_until("it is kept", WAIT, |g| prefs(g).key_files == "mod+shift+j");
    glow.wait_until("no clash", WAIT, |g| {
        !g.shows("The same keys are for: Save.")
    });
    glow.key("escape");
    glow.wait_until("it is away", WAIT, |g| !g.shows("Find a setting"));
    glow.key("mod+shift+n");
    assert!(!glow.shows("Files") || !glow.has("Search everywhere, files"));
    glow.key("mod+shift+j");
    glow.type_text("third");
    glow.wait_until("the search", WAIT, |g| g.shows_containing("third"));
}

#[test]
fn a_file_written_elsewhere_is_followed_and_what_is_wrong_in_it_said() {
    let root = two_views("prefs-file");
    let mut glow = open("prefs-file", &root, &["src/main.byd"], &[]);
    let file = glow.data.join("settings.json");
    std::fs::write(
        &file,
        "{ // mine\n  \"status_bar\": { \"show\": false },\n}",
    )
    .unwrap();
    glow.wait_until("no status line", WAIT, |g| !g.shows("No problems"));
    // The project's own is over it, in a folder that was not there.
    std::fs::create_dir_all(root.join(".iris")).unwrap();
    let own = root.join(".iris/settings.json");
    std::fs::write(&own, "{ \"status_bar\": { \"show\": true } }").unwrap();
    glow.wait_until("the project's", WAIT, |g| g.shows("No problems"));
    // What it says of one language is of its files alone.
    let numbered = |g: &Glow| g.shows("3");
    assert!(numbered(&glow));
    let byld = "{ \"languages\": { \"byld\": { \"gutter\": { \"line_numbers\": false } } } }";
    std::fs::write(&own, byld).unwrap();
    glow.wait_until("no numbers", WAIT, |g| !numbered(g));
    glow.tap("byard.toml");
    glow.wait_until("numbers in another", WAIT, |g| {
        g.shows("[project]") && numbered(g)
    });
    std::fs::write(&own, "{ \"tab_size\": \"wide\" }").unwrap();
    glow.wait_until("what is wrong", WAIT, |g| {
        g.shows_containing("In the settings, ") && !g.shows("No problems")
    });
}

#[test]
fn what_is_typed_is_saved_when_the_settings_say() {
    let root = two_views("prefs-autosave");
    let chosen = [("autosave", "after_delay"), ("autosave_delay", "100")];
    let mut glow = open("prefs-autosave", &root, &["src/main.byd"], &chosen);
    click_on(&mut glow, "\"hello\"");
    glow.key("end");
    type_keys(&mut glow, "  // a  ");
    glow.wait_until("it is written", WAIT, |_| {
        disk(&root, "src/main.byd").contains("// a")
    });
    // It is the caret's line, so nothing is taken off it.
    assert!(disk(&root, "src/main.byd").contains("  // a  \n"));
    glow.wait_until("the tab says so", WAIT, |g| tabs(g) == ["main.byd"]);

    // Saved by hand it is tidied, as one step.
    glow.key("mod+s");
    glow.wait_until("it is tidy", WAIT, |_| {
        disk(&root, "src/main.byd").contains("  // a\n")
    });
}

#[test]
fn a_file_is_saved_on_going_to_another() {
    let root = two_views("prefs-focus");
    let tabs = ["src/main.byd", "src/other.byd"];
    let chosen = [("autosave", "on_focus_change")];
    let mut glow = open("prefs-focus", &root, &tabs, &chosen);
    click_on(&mut glow, "\"hello\"");
    glow.key("end");
    type_keys(&mut glow, " // b");
    glow.wait_until("the change", WAIT, |g| g.has("main.byd, modified"));
    glow.tap_control("other.byd");
    glow.wait_until("it is written", WAIT, |_| {
        disk(&root, "src/main.byd").contains(" // b\n")
    });
}

#[test]
fn a_text_that_was_not_saved_is_there_the_next_time() {
    let root = two_views("prefs-unsaved");
    let mut glow = open("prefs-unsaved", &root, &["src/main.byd"], &[]);
    click_on(&mut glow, "\"hello\"");
    glow.key("end");
    type_keys(&mut glow, " // kept");
    glow.wait_until("the change", WAIT, |g| g.has("main.byd, modified"));
    let data = PathBuf::from(&glow.data);
    drop(glow);
    assert_eq!(disk(&root, "src/main.byd"), MAIN);

    let mut glow = again("prefs-unsaved", &data, &root);
    glow.wait_until("it is back", WAIT, |g| {
        g.document_text(&root.join("src/main.byd"))
            .is_some_and(|text| text.contains("// kept"))
            && g.has("main.byd, modified")
    });
    // Undo gives what the file says.
    click_on(&mut glow, "\"hello\"");
    glow.key("mod+z");
    let text = glow.document_text(&root.join("src/main.byd")).unwrap();
    assert_eq!(text, MAIN);
    glow.wait_until("it is as saved", WAIT, |g| tabs(g) == ["main.byd"]);
    drop(glow);
    let kept = std::fs::read_dir(data.join("unsaved")).unwrap().count();
    assert_eq!(kept, 0, "what is saved is not kept");
}

#[test]
fn a_file_that_is_not_to_be_written_is_not() {
    let root = two_views("prefs-readonly");
    let chosen = [("read_only_files", "src/main.*")];
    let mut glow = open("prefs-readonly", &root, &["src/main.byd"], &chosen);
    glow.wait_until("it says so", WAIT, |g| {
        !g.named("This file is not to be written").is_empty()
    });
    click_on(&mut glow, "\"hello\"");
    type_keys(&mut glow, "x");
    let text = glow.document_text(&root.join("src/main.byd")).unwrap();
    assert_eq!(text, MAIN);
}

#[test]
fn the_tabs_open_and_close_as_the_settings_say() {
    let root = two_views("prefs-tabs");
    let chosen = [("preview_tabs.enabled", "true"), ("max_tabs", "2")];
    let mut glow = open("prefs-tabs", &root, &["src/main.byd"], &chosen);
    let pick = |glow: &mut Glow, file: &str| {
        // The row in the project, and not the tab.
        let row = *glow.places_of(file).iter().find(|p| p.0 < 240.0).unwrap();
        glow.tap_at(row);
    };
    pick(&mut glow, "other.byd");
    glow.wait_until("a tab for it", WAIT, |g| {
        tabs(g) == ["main.byd", "other.byd"]
    });
    // What was only looked at gives its tab to the next.
    pick(&mut glow, "third.byd");
    glow.wait_until("its tab is the next one's", WAIT, |g| {
        tabs(g) == ["main.byd", "third.byd"]
    });
    // Pressed again it is one to keep, and there may be two.
    pick(&mut glow, "third.byd");
    pick(&mut glow, "other.byd");
    glow.wait_until("the oldest is closed", WAIT, |g| {
        tabs(g) == ["third.byd", "other.byd"]
    });
    glow.key("mod+w");
    glow.wait_until("it is closed", WAIT, |g| tabs(g) == ["third.byd"]);
    glow.key("mod+alt+t");
    glow.wait_until("it is back", WAIT, |g| {
        tabs(g) == ["third.byd", "other.byd"] && g.shows("\"other\"")
    });
    glow.key("mod+shift+]");
    glow.wait_until("round to the first", WAIT, |g| !g.shows("\"other\""));
}

#[test]
fn an_expression_is_found_and_its_groups_put_back() {
    let root = two_views("prefs-regex");
    let mut glow = open(
        "prefs-regex",
        &root,
        &["src/main.byd"],
        &[("search.regex", "true")],
    );
    click_on(&mut glow, "\"hello\"");
    glow.key("mod+r");
    glow.wait_until("the find bar", WAIT, |g| g.has("Replace with"));
    glow.type_text("\"(h)(el+)o\"");
    glow.wait_until("one match", WAIT, |g| g.shows("1/1"));
    glow.tap_control("Replace with");
    glow.type_text("\"$2$1\"");
    glow.tap("Replace All");
    glow.wait_until("the groups", WAIT, |g| {
        let text = g.document_text(&root.join("src/main.byd"));
        text.is_some_and(|t| t.contains("Text(\"ellh\")"))
    });
}

#[test]
fn the_panels_stand_where_the_settings_say() {
    let root = two_views("prefs-panels");
    let chosen = [
        ("project_panel.dock", "right"),
        ("project_panel.hide_root", "true"),
        ("tab_bar.show", "false"),
        (
            "window_title_format",
            "${fileName}${separator}${projectName}",
        ),
    ];
    let mut glow = open("prefs-panels", &root, &["src/main.byd"], &chosen);
    let group = byard_core::access::AccessRole::Group;
    let at = |glow: &mut Glow, name: &str| {
        let found = glow.controls(|n| n.role == group && n.name.as_deref() == Some(name));
        found[0].1
    };
    let (tree, side) = (
        at(&mut glow, "Project"),
        at(&mut glow, "Attributes and live"),
    );
    assert!(tree.x > 1100.0 && side.x < 1.0, "{tree:?} {side:?}");
    assert!((tree.x + tree.width - 1440.0).abs() < 1.0, "{tree:?}");
    assert_eq!(tabs(&mut glow), [""; 0]);
    let id = glow.window();
    let title = &glow.interp.surface_spec(id).unwrap().title;
    assert_eq!(title, "main.byd - canvas-test");
}

#[test]
fn quitting_asks_when_something_would_be_lost() {
    let root = two_views("prefs-quit");
    let chosen = [("session.restore_unsaved_buffers", "false")];
    let mut glow = open("prefs-quit", &root, &["src/main.byd"], &chosen);
    click_on(&mut glow, "\"hello\"");
    glow.key("end");
    type_keys(&mut glow, " // c");
    glow.wait_until("the change", WAIT, |g| g.has("main.byd, modified"));
    glow.close_window();
    glow.wait_until("it asks", WAIT, |g| g.shows("Quit Iris?"));
    glow.tap("Stay");
    glow.wait_until("it stays", WAIT, |g| !g.shows("Quit Iris?"));
    glow.close_window();
    glow.tap("Save and quit");
    glow.wait_until("it ends, saved", WAIT, |g| {
        g.interp.surface_ids().is_empty() && disk(&root, "src/main.byd").contains(" // c\n")
    });
}
