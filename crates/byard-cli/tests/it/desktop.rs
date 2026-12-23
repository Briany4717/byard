//! A project that declares the desktop's services, as the command sees it.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// A project on disk, gone with the test.
struct Project(PathBuf);

impl Project {
    fn new(name: &str, desktop: &str, view: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("byard-cli-desk-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let project = Self(dir);
        project.write(
            "byard.toml",
            &format!(
                "[project]\nname = \"desk-{name}\"\nentry = \"main.byd\"\nedition = \"2027\"\n\
                 {desktop}"
            ),
        );
        project.write("main.byd", view);
        project
    }

    fn write(&self, name: &str, text: &str) {
        std::fs::write(self.0.join(name), text).unwrap();
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn byard(args: &[&str], dir: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_byard-cli"))
        .args(args)
        .current_dir(dir)
        .env("NO_COLOR", "1")
        .output()
        .unwrap()
}

/// What the command wrote, wherever it did.
fn said(output: &Output) -> String {
    let mut said = String::from_utf8_lossy(&output.stdout).into_owned();
    said.push_str(&String::from_utf8_lossy(&output.stderr));
    said
}

const READS: &str = r#"View Main() {
    inject Files as files
    var said = ""
    on mount => files.text("desk.txt") each text => said = text ?? ""
    Text(said)
}
"#;

#[test]
fn a_service_the_project_declares_is_checked_like_a_controller_of_its_own() {
    let right = r#"View Main() {
    inject Clock as clock
    var time = ""
    on mount => clock.minute() each at => time = at
    Text(time)
}
"#;
    let project = Project::new("right", "[desktop]\nservices = [\"Clock\"]\n", right);
    let checked = byard(&["check"], &project.0);
    assert!(checked.status.success(), "{}", said(&checked));

    project.write("main.byd", &right.replace("minute()", "minuet()"));
    let checked = byard(&["check"], &project.0);
    let said = said(&checked);
    assert!(!checked.status.success(), "{said}");
    assert!(said.contains("minute"), "{said}");
}

#[test]
fn a_service_that_is_not_declared_is_an_error_with_the_line_to_add() {
    let project = Project::new("undeclared", "", READS);
    let checked = byard(&["check"], &project.0);
    let said = said(&checked);
    assert!(!checked.status.success(), "{said}");
    assert!(said.contains("ServiceNotDeclared"), "{said}");
    assert!(said.contains("main.byd:2"), "{said}");
    assert!(said.contains("services = [\"Files\"]"), "{said}");
}

#[test]
fn a_call_to_an_app_that_is_not_running_says_so() {
    let nowhere = std::env::temp_dir();
    let called = byard(&["call", "byard-not-running", "volume", "0.05"], &nowhere);
    let said = said(&called);
    if cfg!(unix) {
        assert_eq!(called.status.code(), Some(2), "{said}");
    }
    assert!(said.contains("byard-not-running"), "{said}");
}

/// What a bar has of the desktop, one of each kind of call.
const BAR: &str = r#"View Main() {
    inject Clock as clock
    inject Files as files
    inject Processes as processes
    inject Commands as commands
    var time = "-"
    var height = 0
    var updates = 0
    var asked = "nobody"
    on mount => {
        clock.minute() each t => time = t.formatDate("HH:mm")
        files.json("bar.json") each f => height = f.value.height as Int
        processes.run(["checkupdates"]) ok r => updates = r.stdout.split("\n").len - 1
        commands.on("volume") each c => {
            asked = c.args[0] ?? ""
            commands.reply(c.id, "done")
        }
    }
    Column {
        Text("{time}, {height} high, {updates} updates")
        Text("asked by {asked}")
        Button("Save") #[tap => files.write("state.json", "{height}")]
    }
}
"#;
const SERVICES: &str = "[desktop]\nservices = [\"Clock\", \"Commands\", \"Files\", \"Processes\"]\n\
                        [desktop.files]\nread = [\"bar.json\"]\nwrite = [\"state.json\"]\n\
                        [desktop.processes]\nallow = [\"checkupdates\"]\n";
const DAY: &str = r#"{
    "Clock": { "minute": "2026-12-22T09:41:00" },
    "Files": { "json": { "bar.json": { "value": { "height": 32 } } } },
    "Processes": { "run": { "checkupdates": { "stdout": "a\nb\n" } } }
}"#;
const TESTS: &str = r#"
desktop = "day.json"

[[test]]
name = "it shows what the desktop says"
expect = ["09:41, 32 high, 2 updates"]

[[test]]
name = "it follows what changes, and what it does is written down"
steps = [
  { desktop = { Files = { json = { "bar.json" = { value = { height = 40 } } } } } },
  { expect = "40 high" },
  { tap = "Save" },
  { desktop = { Commands = { on = { volume = [{ id = "7", args = ["0.05"] }] } } } },
  { expect = "asked by 0.05" },
  { expect_calls = ['Files.write("state.json", "40")', 'Commands.reply("7", _)'] },
]
"#;

fn bar(name: &str) -> Project {
    let project = Project::new(name, SERVICES, BAR);
    project.write("day.json", DAY);
    std::fs::create_dir_all(project.0.join("tests")).unwrap();
    project.write("tests/bar.toml", TESTS);
    project
}

#[test]
fn a_project_is_tested_in_the_desktop_a_file_describes() {
    let project = bar("tested");
    let checked = byard(&["check"], &project.0);
    assert!(checked.status.success(), "{}", said(&checked));
    let tested = byard(&["test"], &project.0);
    assert!(tested.status.success(), "{}", said(&tested));
    assert!(said(&tested).contains("2 passed"), "{}", said(&tested));
}

#[test]
fn a_test_that_expects_a_call_nobody_made_says_which_were() {
    let project = bar("expects");
    project.write(
        "tests/bar.toml",
        &TESTS.replace(
            "Files.write(\"state.json\", \"40\")",
            "Files.write(_, \"41\")",
        ),
    );
    let tested = byard(&["test"], &project.0);
    let said = said(&tested);
    assert!(!tested.status.success(), "{said}");
    assert!(said.contains("Files.write(_, \"41\")"), "{said}");
    assert!(
        said.contains("Files.write(\"state.json\", \"40\")"),
        "{said}"
    );
}

#[test]
fn a_scene_that_says_what_no_service_can_is_an_error_of_the_check() {
    let project = bar("wrong");
    project.write("day.json", &DAY.replace("\"minute\"", "\"minuet\""));
    let checked = byard(&["check"], &project.0);
    let told = said(&checked);
    assert!(!checked.status.success(), "{told}");
    assert!(told.contains("did you mean `minute`?"), "{told}");
    let tested = byard(&["test"], &project.0);
    assert!(!tested.status.success(), "{}", said(&tested));
}

#[test]
fn a_shot_is_drawn_in_the_desktop_it_is_given_and_without_one_nothing_is_said() {
    let project = bar("shot");
    let tree = |args: &[&str]| {
        let shot = byard(
            &[&["shot", "--a11y", "tree.txt"], args].concat(),
            &project.0,
        );
        assert!(shot.status.success(), "{}", said(&shot));
        std::fs::read_to_string(project.0.join("tree.txt")).unwrap()
    };
    let played = tree(&["--desktop", "day.json"]);
    assert!(played.contains("09:41, 32 high, 2 updates"), "{played}");
    let sample = tree(&["--desktop", "sample"]);
    assert!(sample.contains("09:41, 0 high, 0 updates"), "{sample}");
    let alone = tree(&[]);
    assert!(alone.contains("-, 0 high, 0 updates"), "{alone}");
}

/// RFC-0083 §15: a preview's own word is taken before the scene's.
#[test]
fn a_preview_answers_first_and_the_scene_the_rest() {
    let project = bar("preview");
    let preview = "\npreview \"late\" {\n    answer Clock.minute() => items([\"2026-12-22T23:10:00\"])\n    \
                   Main()\n}\n";
    project.write("main.byd", &format!("{BAR}{preview}"));
    let args = [
        "shot",
        "--preview",
        "Main/late",
        "--desktop",
        "day.json",
        "--a11y",
        "tree.txt",
    ];
    let shot = byard(&args, &project.0);
    assert!(shot.status.success(), "{}", said(&shot));
    let tree = std::fs::read_to_string(project.0.join("tree.txt")).unwrap();
    assert!(tree.contains("23:10, 32 high, 2 updates"), "{tree}");
}
