//! Compile the CLI output in isolation and compare the labels before and
//! after each action with a real interpreter frame.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use byard_compiler::interp::eval::Interpreter;
use byard_compiler::parser::ast::Member;
use byard_core::frame::RenderFrame;

const SOURCE: &str = r#"
View Main() {
    var count = 9223372036854775806
    Column {
        Text("Count {count}")
        Button("+") => count += 1
        for item in ["A", "東京"] key item {
            Text("{item}: {count}")
        }
    }
}
"#;

struct Project(PathBuf);

impl Project {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("byard-aot-{name}-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
    fn emit(&self, edition: &str, source: &str) -> std::process::Output {
        fs::write(
            self.0.join("byard.toml"),
            format!(
                "[project]\nname = \"counter\"\nentry = \"main.byd\"\nedition = \"{edition}\"\n"
            ),
        )
        .unwrap();
        fs::write(self.0.join("main.byd"), source).unwrap();
        Command::new(env!("CARGO_BIN_EXE_byard-cli"))
            .args(["build", "--emit-rust"])
            .arg(&self.0)
            .output()
            .unwrap()
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn interpreted(dir: &Path, turns: usize) -> String {
    let manifest = byard_project::manifest::Manifest::discover(Some(dir)).unwrap();
    let (program, _) = byard_project::deps::resolve_project(&manifest).unwrap();
    let mut interp = Interpreter::new();
    interp.load_views(&program.views);
    let root = &program.views[0];
    let tree = interp.lower_view(root, &["Main"]);
    let Member::Element(column) = root.body.last().unwrap() else {
        panic!("missing column")
    };
    let Member::Element(button) = &column.children[1] else {
        panic!("missing button")
    };
    let mut output = String::new();
    for turn in 0..turns {
        if turn > 0 {
            interp.eval_action(button.action.as_ref().unwrap()).unwrap();
        }
        interp.tick();
        let mut frame = RenderFrame::new();
        interp.render(&tree, &mut frame, 800.0, 600.0);
        for text in frame.texts() {
            output.push_str(&text.text);
            output.push('\n');
        }
    }
    assert!(interp.errors().is_empty(), "{:?}", interp.errors());
    output
}

const HOST: &str = r#"
mod native;
use native::{Node, View};
fn main() {
    assert_eq!(native::SCHEMA,3);
    assert_eq!(native::EDITION,std::env::args().nth(1).unwrap());
    let mut view=View::default();
    assert_eq!(view.state(), &[i64::MAX - 1]);
    assert!(view.tap(99).is_none());
    for turn in 0..3 {
        if turn>0 {
            let update=view.tap(0).unwrap();
            assert_eq!(update.overflow.is_some(), turn==2);
            assert_eq!(update.changed,turn!=2 || native::EDITION=="2026");
        }
        let mut keys=Vec::new();
        view.visit(|node| match node {
            Node::Text { label,row } => {
                if let Some((site,key))=row {keys.push((site,key.to_owned()));}
                println!("{label}");
            }
            Node::Button { label,action } => {
                assert_eq!(action,0);
                println!("{label}");
            }
        });
        assert_eq!(keys,[(2,String::from("A")),(2,String::from("東京"))]);
    }
}
"#;

#[test]
fn compiled_labels_match_the_interpreter_in_both_editions() {
    parity("parity", SOURCE, HOST);
}

fn parity(name: &str, source: &str, host: &str) {
    parity_turns(name, source, host, 3);
}

fn parity_turns(name: &str, source: &str, host: &str, turns: usize) {
    let project = Project::new(name);
    for edition in ["2026", "2027"] {
        let result = project.emit(edition, source);
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let expected = interpreted(&project.0, turns);
        fs::write(project.0.join("native.rs"), result.stdout).unwrap();
        fs::write(project.0.join("main.rs"), host).unwrap();
        fs::remove_file(project.0.join("main.byd")).unwrap();
        fs::remove_file(project.0.join("byard.toml")).unwrap();
        let exe = project
            .0
            .join(format!("counter{}", std::env::consts::EXE_SUFFIX));
        let result = Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
            .args(["--edition=2024", "-Dwarnings"])
            .arg(project.0.join("main.rs"))
            .arg("-o")
            .arg(&exe)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let native = Command::new(exe).arg(edition).output().unwrap();
        assert!(
            native.status.success(),
            "{}",
            String::from_utf8_lossy(&native.stderr)
        );
        assert_eq!(String::from_utf8(native.stdout).unwrap(), expected);
    }
}

#[test]
fn unsupported_views_fail_with_a_location_and_no_partial_module() {
    let project = Project::new("unsupported");
    let output = project.emit(
        "2026",
        "View Main() {\n    Column { Text(\"Hello\") #[weight: bold] }\n}",
    );
    assert!(!output.status.success());
    assert_eq!(output.stdout, b"");
    let err = String::from_utf8_lossy(&output.stderr);
    assert!(
        err.contains("main.byd:2:") && err.contains("error[aot]"),
        "{err}"
    );
}

#[test]
fn rejects_duplicate_keys_and_unsupported_actions() {
    let project = Project::new("invalid");
    for (source, reason) in [
        (SOURCE.replace("東京", "A"), "duplicate row key"),
        (SOURCE.replace("count += 1", "count = [1, 2].len"), "scalar"),
        (SOURCE.replace(" key item", ""), "for item"),
    ] {
        let output = project.emit("2026", &source);
        assert!(!output.status.success());
        assert_eq!(output.stdout, b"");
        let err = String::from_utf8_lossy(&output.stderr);
        assert!(err.contains(reason), "{err}");
    }
}

#[test]
fn static_labels_compile_without_state_or_actions() {
    let project = Project::new("static");
    let source = r#"View Main() { Column { Text("He said \"hello\"") } }"#;
    let output = project.emit("2026", source);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!String::from_utf8_lossy(&output.stdout).contains("byld_format"));
    let module = project.0.join("native.rs");
    fs::write(&module, output.stdout).unwrap();
    let result = Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
        .args([
            "--edition=2024",
            "--crate-type=lib",
            "--emit=metadata",
            "-Dwarnings",
        ])
        .arg(module)
        .arg("--out-dir")
        .arg(&project.0)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[test]
fn window_mode_emits_an_entry_point_and_rejects_conflicting_modes() {
    let project = Project::new("window");
    let file = project.0.join("counter.byd");
    fs::write(&file, SOURCE).unwrap();
    let build = |extra: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_byard-cli"))
            .args(["build", "--emit-window"])
            .args(extra)
            .arg(&file)
            .output()
            .unwrap()
    };
    let output = build(&[]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let source = String::from_utf8(output.stdout).unwrap();
    assert!(source.contains("fn main()"));
    assert!(source.contains("byard_platform::aot::run("));
    assert!(!source.contains("byard_compiler"));
    let conflict = build(&["--emit-rust"]);
    assert!(!conflict.status.success());
    assert_eq!(conflict.stdout, b"");
    fs::write(
        file.as_path(),
        "View Main() { Box { Text(\"unsupported\") } }",
    )
    .unwrap();
    let unsupported = build(&[]);
    assert!(!unsupported.status.success());
    assert_eq!(unsupported.stdout, b"");
    assert!(String::from_utf8_lossy(&unsupported.stderr).contains("error[aot]"));
}

#[test]
fn compiled_components_and_mutable_lists_match_interpreted_frames() {
    let source = r#"
fn twice(n: Int) -> Int => n * 2
View Main() {
    var count = 1
    var active = false
    var title = "Start"
    var cities = ["Oslo", "Lima"]
    let total = twice(count)
    Column #[p: 16, gap: 8] {
        Heading(title, total)
        Button("Change") => {
            count = count + 2
            active = !active
            if active {
                title = "Done"
                cities = cities.push("Kyoto")
            } else {
                title = "Start"
                cities = cities.removeAt(2)
            }
        }
        when active {
            Text("Active {cities.len}")
        } else {
            Text("Idle")
        }
        for city in cities key city {
            Text("{city}: {count}")
        }
    }
}
View Heading(title: Str, total: Int) {
    Text("{title} {total}") #[size: 20, color: 0x113355]
}
"#;
    let host = r#"
pub mod native;
use native::{Node,View};
fn main() {
    let mut view=View::default();
    for turn in 0..3 {
        if turn!=0 { assert!(view.tap(0).unwrap().changed); }
        view.visit(|node| match node {
            Node::Text {label,..} | Node::Button {label,..} => println!("{label}"),
        });
    }
}
"#;
    parity("components", source, host);
}

#[test]
fn computed_text_matches_interpreted_frames() {
    let source = r#"
let SUFFIX = "!"
fn badge(name: Str, n: Int) -> Str => "{name}#{n}"
fn shout(text: Str) -> Str => text + SUFFIX
View Main() {
    var count = 0
    var title = "Start"
    var log = ["a"]
    let label = badge(title, count)
    Column {
        Text("{label} {count > 1}")
        Button("Step") => {
            count += 1
            let bumped = shout(title)
            title = count > 2 ? "Done {count}" : bumped
            log = log.push("item " + count)
        }
        Card(title: "\{literal\} " + title, size: count)
        when title == "Start!!" {
            Text("twice")
        }
        for i, entry in log key entry {
            Text("{i}. {entry} / {title < "S"}")
        }
    }
}
View Card(title: Str, size: Int) {
    Text(size + " " + title)
}
"#;
    let host = r#"
pub mod native;
use native::{Node,View};
fn main() {
    let mut view=View::default();
    for turn in 0..4 {
        if turn!=0 { assert!(view.tap(0).unwrap().changed); }
        view.visit(|node| match node {
            Node::Text {label,..} | Node::Button {label,..} => println!("{label}"),
        });
    }
}
"#;
    parity_turns("strings", source, host, 4);
}

#[test]
fn interpolation_formats_match_interpreted_frames() {
    let source = r#"
let BIG = 9007199254740993
View Main() {
    var step = 0
    var n = -1234567
    var small = -1
    var flag = false
    var label = "hi"
    var items = ["a", "東京"]
    let badge = "[{n:,.0}|{label:*^7}|{small:.2}]"
    Column {
        Text("{n:.2} | {n:,} | {n:,.1} | {BIG:,} | {BIG:.0}")
        Button("Step {small:03}") => {
            step += 1
            if step == 1 {
                n = -42
                small = 0
                flag = true
                label = "東京"
            } else {
                if step == 2 {
                    n = 0
                    small = 1
                    flag = false
                    label = "hello world"
                } else {
                    n = 9876543
                    small = 12
                    flag = true
                    label = ""
                }
            }
        }
        Text("{n:08} | {small:08} | {n:0>8} | {n:<10} | {n:>10} | {n:^10} | {n:*^9}")
        Text("{flag:<8} | {flag:>8} | {flag:·^9} | {flag:08} | {flag:.2} | {flag:,}")
        Text("{label:<8} | {label:>8} | {label:*^9} | {label:08} | {label:.2} | {label:,}")
        Text("{small:%} | {small:.1%} | {small:,.2%} | {n:%} | {n:,.1%}")
        Text("{badge} | \{{small:.2}\}")
        for i, item in items key item {
            Text("{i:02}: {item:>5}")
        }
    }
}
"#;
    let host = r#"
pub mod native;
use native::{Node,View};
fn main() {
    let mut view=View::default();
    for turn in 0..4 {
        if turn!=0 { assert!(view.tap(0).unwrap().changed); }
        view.visit(|node| match node {
            Node::Text {label,..} | Node::Button {label,..} => println!("{label}"),
        });
    }
}
"#;
    parity_turns("formats", source, host, 4);
}

#[test]
fn component_bindings_keep_independent_action_targets() {
    let project = Project::new("bindings");
    let source = r#"
View Main() {
    var a = 1
    var b = 10
    Column {
        Count(bind n: a)
        Count(bind n: b)
        Text("{a} {b}")
    }
}
View Count(bind n: Int) {
    let up = () => { n++ }
    Button("Inc {n}") => up()
}
"#;
    let output = project.emit("2027", source);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut source = String::from_utf8(output.stdout).unwrap();
    source.push_str(
        r"
fn main(){
    let mut view=View::default();
    assert_eq!(view.state(), &[1,10]);
    assert!(view.tap(1).unwrap().changed);
    assert_eq!(view.state(), &[1,11]);
    assert!(view.tap(0).unwrap().changed);
    assert_eq!(view.state(), &[2,11]);
}
",
    );
    let main = project.0.join("bindings.rs");
    let exe = project
        .0
        .join(format!("bindings{}", std::env::consts::EXE_SUFFIX));
    fs::write(&main, source).unwrap();
    let build = Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
        .args(["--edition=2024", "-Dwarnings"])
        .arg(main)
        .arg("-o")
        .arg(&exe)
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );
    assert!(Command::new(exe).status().unwrap().success());
}
