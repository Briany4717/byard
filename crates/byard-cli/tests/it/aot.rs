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
use native::{Key, Node, View};
fn main() {
    assert_eq!(native::SCHEMA,4);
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
                if let Some((site,Key::Str(key)))=row {keys.push((site,key.to_owned()));}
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
        (
            SOURCE.replace("count += 1", "count = [[1]].len"),
            "nested lists",
        ),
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

const RECORD_SOURCE: &str = r#"
type Meta = { tag: Str, active: Bool }
type Item = { id: Str, name: Str, count: Int, meta: Meta }
let DEFAULT_ITEM: Item = { id: "d", name: "Default", count: 0, meta: { tag: "new", active: true } }
fn bump(item: Item) -> Item => { ..item, count: item.count + 1 }
fn describe(item: Item) -> Str => "{item.name}:{item.count}:{item.meta.tag}:{item.meta.active}"
View Main() {
    var step = 0
    var current: Item = DEFAULT_ITEM
    var other: Item = { id: "d", name: "Default", count: 0, meta: { tag: "new", active: true } }
    var items = [
        { id: "a", name: "Alpha", count: 1, meta: { tag: "t1", active: false } },
        { id: "b", name: "Beta", count: 9223372036854775806, meta: { tag: "t2", active: true } },
    ]
    var emptyList: List<Item> = []
    var plain = ["x", "y"]
    let summary = describe(current)
    Column {
        ItemBadge(item: current)
        Button("Step") => {
            step += 1
            if step == 1 {
                current.name = "Updated"
                current.count += 1
                current.meta.tag = "edited"
                current.meta.active = false
                items = items.push({ id: "c", name: "Gamma", count: 3, meta: { tag: "t3", active: true } })
                items[1].count += 1
                items[0].name = "Alpha2"
                items[99].name = "Missing"
            } else {
                if step == 2 {
                    current = bump(current)
                    items[1].count += 1
                    items[0] = { id: "a", name: "Replaced", count: 5, meta: { tag: "r", active: true } }
                    emptyList = emptyList.push({ id: "e", name: "First", count: 7, meta: { tag: "k", active: false } })
                } else {
                    current = other
                    items = items.removeAt(2)
                    items = items.removeAt(99)
                }
            }
        }
        Text("{summary} | {current == other} | {current != other}")
        Text("{current} | {plain} | {items}")
        Text("{current:>6} | {items:.2}")
        for item in items key item.id {
            Text("{item.id}: {item.name} ({item.count}) [{item.meta.tag}]")
        }
        for item in emptyList key item.id {
            Text("{item.id}={item.name}")
        }
    }
}
View ItemBadge(item: Item) {
    Text("{item.id}/{item.meta.tag}/{item.count}")
}
"#;

#[test]
fn records_and_record_lists_match_interpreted_frames() {
    let project = Project::new("records-inspect");
    let emitted = project.emit("2027", RECORD_SOURCE);
    assert!(
        emitted.status.success(),
        "{}",
        String::from_utf8_lossy(&emitted.stderr)
    );
    let rust = String::from_utf8(emitted.stdout).unwrap();
    assert!(!rust.contains("struct Item"));
    assert!(!rust.contains("struct Meta"));
    assert!(!rust.contains("fn bump"));
    assert!(!rust.contains("fn describe"));
    assert!(rust.contains("static LIST_"));
    assert!(rust.contains("std::borrow::Cow::Borrowed(&LIST_"));
    drop(project);

    let host = r#"
pub mod native;
use native::{Key, Node, View};
fn main() {
    assert_eq!(native::SCHEMA, 4);
    let mut view = View::default();
    for turn in 0..4 {
        if turn != 0 {
            let update = view.tap(0).unwrap();
            assert_eq!(update.overflow.is_some(), turn == 2);
            assert!(update.changed);
        }
        let mut row_keys = Vec::new();
        view.visit(|node| match node {
            Node::Text { label, row } => {
                if let Some((_, key)) = row {
                    row_keys.push(match key {
                        Key::Str(s) => format!("s:{s}"),
                        Key::Int(n) => format!("i:{n}"),
                    });
                }
                println!("{label}");
            }
            Node::Button { label, .. } => println!("{label}"),
        });
        let expected_keys: Vec<&str> = match turn {
            0 => vec!["s:a", "s:b"],
            1 => vec!["s:a", "s:b", "s:c"],
            2 => vec!["s:a", "s:b", "s:c", "s:e"],
            _ => vec!["s:a", "s:b", "s:e"],
        };
        assert_eq!(row_keys, expected_keys);
    }
}
"#;
    parity_turns("records", RECORD_SOURCE, host, 4);
}

#[test]
fn integer_keyed_record_lists_match_interpreted_frames() {
    let source = r#"
type Entry = { id: Int, label: Str }
View Main() {
    var step = 0
    var rows = [
        { id: 10, label: "ten" },
        { id: 20, label: "twenty" },
    ]
    Column {
        Text("len={rows.len}")
        Button("Step") => {
            step += 1
            if step == 1 {
                rows = rows.push({ id: 30, label: "thirty" })
                rows[1].label = "TWENTY"
            } else {
                rows = rows.removeAt(0)
            }
        }
        for i, row in rows key row.id {
            Text("{i}: {row.id} {row.label}")
        }
    }
}
"#;
    let host = r#"
pub mod native;
use native::{Key, Node, View};
fn main() {
    let mut view = View::default();
    for turn in 0..3 {
        if turn != 0 {
            assert!(view.tap(0).unwrap().changed);
        }
        let mut keys = Vec::new();
        view.visit(|node| match node {
            Node::Text { label, row } => {
                if let Some((_, key)) = row {
                    keys.push(match key {
                        Key::Int(n) => n,
                        Key::Str(_) => panic!("expected integer key"),
                    });
                }
                println!("{label}");
            }
            Node::Button { label, .. } => println!("{label}"),
        });
        let expected: Vec<i64> = match turn {
            0 => vec![10, 20],
            1 => vec![10, 20, 30],
            _ => vec![20, 30],
        };
        assert_eq!(keys, expected);
    }
}
"#;
    parity("int-keys", source, host);
}

#[test]
fn record_field_overflow_matches_both_editions() {
    let source = r#"
type Counter = { count: Int, name: Str }
View Main() {
    var c: Counter = { count: 9223372036854775806, name: "max" }
    Column {
        Text("{c.name}: {c.count}")
        Button("+") => c.count += 1
    }
}
"#;
    let host = r#"
pub mod native;
use native::{Node, View};
fn main() {
    let mut view = View::default();
    for turn in 0..3 {
        if turn > 0 {
            let update = view.tap(0).unwrap();
            assert_eq!(update.overflow.is_some(), turn == 2);
            assert_eq!(update.changed, turn != 2 || native::EDITION == "2026");
        }
        view.visit(|node| match node {
            Node::Text { label, .. } | Node::Button { label, .. } => println!("{label}"),
        });
    }
}
"#;
    parity("record-overflow", source, host);
}

#[test]
fn out_of_order_record_literal_matches_reads_and_equality() {
    let source = r#"
type Pair = { first: Int, second: Str }
View Main() {
    var p: Pair = { second: "two", first: 2 }
    var q: Pair = { first: 2, second: "two" }
    var items: List<Pair> = [{ second: "one", first: 1 }]
    Column {
        Text("{p.first}:{p.second} eq={p == q} ne={p != q}")
        Button("Add") => {
            p.first += 1
            items = items.push({ second: "three", first: 3 })
        }
        for item in items key item.first {
            Text("{item.first}={item.second}")
        }
    }
}
"#;
    let host = r#"
pub mod native;
use native::{Node, View};
fn main() {
    let mut view = View::default();
    for turn in 0..2 {
        if turn > 0 {
            assert!(view.tap(0).unwrap().changed);
        }
        view.visit(|node| match node {
            Node::Text { label, .. } | Node::Button { label, .. } => println!("{label}"),
        });
    }
}
"#;
    parity_turns("records-unordered", source, host, 2);
}

#[test]
fn record_bindings_keep_independent_field_targets() {
    let project = Project::new("record-bindings");
    let source = r#"
type Counter = { count: Int, name: Str }
View Main() {
    var a: Counter = { count: 1, name: "a" }
    var b: Counter = { count: 10, name: "b" }
    Column {
        Editor(bind item: a)
        Editor(bind item: b)
        Text("{a.name}:{a.count} {b.name}:{b.count}")
    }
}
View Editor(bind item: Counter) {
    Button("Inc {item.name}") => {
        item.count++
        item.name = "hit"
    }
}
"#;
    let output = project.emit("2027", source);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut emitted = String::from_utf8(output.stdout).unwrap();
    emitted.push_str(
        r#"
fn main() {
    let mut view = View::default();
    assert!(view.tap(1).unwrap().changed);
    let mut lines = Vec::new();
    view.visit(|node| match node {
        Node::Text { label, .. } | Node::Button { label, .. } => lines.push(format!("{label}")),
    });
    assert_eq!(lines[2], "a:1 hit:11");
    assert!(view.tap(0).unwrap().changed);
    lines.clear();
    view.visit(|node| match node {
        Node::Text { label, .. } | Node::Button { label, .. } => lines.push(format!("{label}")),
    });
    assert_eq!(lines[2], "hit:2 hit:11");
}
"#,
    );
    let main = project.0.join("record_bindings.rs");
    let exe = project
        .0
        .join(format!("record_bindings{}", std::env::consts::EXE_SUFFIX));
    fs::write(&main, emitted).unwrap();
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

const RECORD_REJECTIONS: &[(&str, &str, &str)] = &[
    (
        "2027",
        "type Bad = { x: Float }\nView Main() { var b: Bad = { x: 1.0 }\nColumn { Text(\"x\") } }",
        "error[aot]",
    ),
    (
        "2027",
        "type Bad = { x: Int? }\nView Main() { var b: Bad = { x: 1 }\nColumn { Text(\"x\") } }",
        "error[aot]",
    ),
    (
        "2027",
        "type Loop = { next: Loop }\nView Main() { var items: List<Loop> = []\nColumn { Text(\"x\") } }",
        "recursive record",
    ),
    (
        "2027",
        "type Wrap<T> = { value: T }\nView Main() { var b: Wrap<Float> = { value: 1.0 }\nColumn { Text(\"x\") } }",
        "error[aot]",
    ),
    (
        "2027",
        "context Settings { dark: Bool = false }\nView Main() { var t: Settings = { dark: true }\nColumn { Text(\"x\") } }",
        "context and store",
    ),
    (
        "2027",
        "View Main() { var p = { x: 1, y: 2 }\nColumn { Text(\"{p.x}\") } }",
        "no matching type declaration",
    ),
    (
        "2027",
        "type Item = { id: Str, name: Str }\nView Main() { var items: List<Item> = [{ id: \"a\", name: \"A\" }, { id: \"a\", name: \"B\" }]\nColumn { for item in items key item.id { Text(item.name) } } }",
        "duplicate row key",
    ),
    (
        "2027",
        "type Item = { id: Int, name: Str }\nView Main() { var items: List<Item> = [{ id: 1, name: \"A\" }, { id: 1, name: \"B\" }]\nColumn { for item in items key item.id { Text(item.name) } } }",
        "duplicate row key",
    ),
    (
        "2027",
        "type Pair = { a: Int, b: Int }\nView Main() { var p: Pair = { a: 1, b: 2 }\nvar q: Pair = { a: 2, b: 1 }\nColumn { Text(\"{p < q}\") } }",
        "TypeMismatch",
    ),
    (
        "2027",
        "type Pair = { a: Int, b: Int }\nView Main() { var p: Pair = { a: 1, b: 2 }\nColumn { Text(\"x\" + p) } }",
        "error[",
    ),
    (
        "2027",
        "type Item = { id: Str, name: Str }\nView Main() { var i: Item = { id: \"a\", name: \"A\" }\nColumn { Child(item: i) } }\nView Child(item: Item) { Button(\"Mut\") => item.name = \"B\" }",
        "NotAssignable",
    ),
    (
        "2027",
        "type Pair = { first: Int, second: Str }\nView Main() { var p: Pair = { second: \"two\", first: 2 }\nColumn { Text(\"{p}\") } }",
        "declaration order",
    ),
    (
        "2027",
        "type Item = { id: Bool, name: Str }\nView Main() { var items: List<Item> = [{ id: true, name: \"A\" }]\nColumn { for item in items key item.id { Text(item.name) } } }",
        "Str or Int",
    ),
    (
        "2027",
        "type Pair = { a: Int }\nView Main() { var p: Pair = { a: 1 }\nColumn { Button(\"Bad\") => p = { ..p, b: 2 } } }",
        "UnknownField",
    ),
    (
        "2027",
        "type Pair = { first: Int, second: Str }\ntype Outer = { pair: Pair }\nView Main() { var o: Outer = { pair: { second: \"two\", first: 2 } }\nColumn { Text(\"{o}\") } }",
        "declaration order",
    ),
];

#[test]
fn rejects_unsupported_record_features() {
    let project = Project::new("invalid-records");
    for &(edition, source, expected) in RECORD_REJECTIONS {
        let output = project.emit(edition, source);
        assert!(
            !output.status.success(),
            "expected failure for:\n{source}\nstdout:\n{}",
            String::from_utf8_lossy(&output.stdout)
        );
        assert_eq!(output.stdout, b"");
        let err = String::from_utf8_lossy(&output.stderr);
        assert!(
            err.contains(expected),
            "expected {expected:?} in error:\n{err}\nfor:\n{source}"
        );
    }

    // In edition 2026 interpolating an out-of-order record yields empty text,
    // so it matches the interpreter and compiles cleanly.
    let ok_2026 = project.emit(
        "2026",
        "type Pair = { first: Int, second: Str }\nView Main() { var p: Pair = { second: \"two\", first: 2 }\nColumn { Text(\"{p}\") } }",
    );
    assert!(
        ok_2026.status.success(),
        "{}",
        String::from_utf8_lossy(&ok_2026.stderr)
    );
}

#[test]
fn scalar_lists_state_loops_and_methods_match_both_editions() {
    let source = r#"
let BASE_NUMS: List<Int> = [10, 20, 30]
let BASE_FLAGS: List<Bool> = [true, false]
fn total_of(xs: List<Int>) -> Int => xs.sum()
fn flipped(xs: List<Int>) -> List<Int> => xs.reverse()
fn toggle_tail(xs: List<Bool>) -> List<Bool> => xs.push(!(xs.last() ?? false))
View Main() {
    var step = 0
    var nums = [3, 1, 2, 1]
    var flags = [true, false, true]
    var big = [9223372036854775806, 5]
    var emptyInts: List<Int> = []
    var words = ["b", "a", "b"]
    let kept = BASE_NUMS
    let rev = flipped(nums)
    let sumAll = total_of(nums)
    let nextFlags = toggle_tail(flags)
    Column {
        ListSummary(nums: nums, flags: flags, extra: kept)
        Button("Step") => {
            step += 1
            if step == 1 {
                nums = nums.push(4)
                flags = flags.push(false)
                words = words.push("c")
            } else {
                nums = nums.removeAt(0)
                flags = flags.removeAt(1)
                emptyInts = emptyInts.push(9)
            }
        }
        Text("{nums} | {flags} | {rev} | {nextFlags} | {BASE_FLAGS}")
        Text("{nums:.2} | {flags:>8}")
        Text("len={nums.len} sum={sumAll} big={big.sum()} esum={emptyInts.sum()}")
        Text("c={nums.contains(2)}/{nums.contains(99)} i={nums.indexOf(1)}/{nums.indexOf(99)}")
        Text("bc={flags.contains(false)} bi={flags.indexOf(false)}/{flags.indexOf(true)}")
        Text("fl={nums.first() ?? -1}/{nums.last() ?? -1} efl={emptyInts.first() ?? -1}/{emptyInts.last() ?? -1}")
        Text("g={nums.get(1) ?? -1}/{nums.get(99) ?? -1}/{nums.get(-1) ?? -1}")
        Text("mm={nums.min() ?? -1}/{nums.max() ?? -1} bmm={flags.min() ?? false}/{flags.max() ?? false}")
        Text("j={nums.join(\"-\")} | {flags.join(\"/\")} | {words.join(\":\")}")
        Text("s={nums.sort()} | u={nums.unique()} | t={nums.take(2)} | k={nums.skip(2)}")
        Text("sl={nums.slice(1)} | {nums.slice(1, 3)} | {nums.slice(-5, 99)}")
        Text("cat={nums + [7, 8]} | eq={nums == [3, 1, 2, 1]} | ne={nums != BASE_NUMS}")
        Text("m={nums.insertAt(1, 9)} | {nums.updateAt(0, 8)} | {nums.removeAt(99)} | {nums.push(5)}")
        for n in BASE_NUMS key n {
            Text("bn={n}")
        }
        for i, n in nums.unique() key n {
            Text("un[{i}]={n}")
        }
    }
}
View ListSummary(nums: List<Int>, flags: List<Bool>, extra: List<Int>) {
    Text("p={nums.len}:{flags.len}:{extra.sum()}")
}
"#;
    let project = Project::new("scalar-lists-inspect");
    let emitted = project.emit("2027", source);
    assert!(
        emitted.status.success(),
        "{}",
        String::from_utf8_lossy(&emitted.stderr)
    );
    let rust = String::from_utf8(emitted.stdout).unwrap();
    assert!(rust.contains("static LIST_"));
    assert!(rust.contains("std::borrow::Cow::Borrowed(&LIST_"));
    drop(project);

    let host = r#"
pub mod native;
use native::{Key, Node, View};
fn main() {
    assert_eq!(native::SCHEMA, 4);
    let mut view = View::default();
    for turn in 0..3 {
        if turn != 0 {
            assert!(view.tap(0).unwrap().changed);
        }
        let mut int_keys = Vec::new();
        view.visit(|node| match node {
            Node::Text { label, row } => {
                if let Some((site, Key::Int(k))) = row {
                    int_keys.push((site, k));
                }
                println!("{label}");
            }
            Node::Button { label, .. } => println!("{label}"),
        });
        assert!(int_keys.iter().any(|&(_, k)| k == 10));
        assert!(int_keys.iter().any(|&(_, k)| k == 20));
        assert!(int_keys.iter().any(|&(_, k)| k == 30));
    }
}
"#;
    parity("scalar-lists", source, host);
}

#[test]
fn scalar_list_indexing_out_of_range_matches_both_editions() {
    let source = r#"
type Item = { id: Int, name: Str, count: Int }
View Main() {
    var idx = 0
    var nums = [10, 20]
    var flags = [true, false]
    var items: List<Item> = [{ id: 1, name: "one", count: 7 }]
    Column {
        Text("idx={idx}")
        Button("Next") => {
            if idx == 0 {
                idx = 1
            } else {
                if idx == 1 {
                    idx = 99
                } else {
                    idx = -1
                }
            }
        }
        Text("n={nums[idx]}|{nums[idx]:>4}|{nums[idx]:.2}|{nums[idx] ?? -1}")
        Text("op={nums[idx] + 1}|{nums[idx] == 10}|{nums[idx] != 10}|{nums[idx] < 15}|{nums[idx] > 15}")
        Text("cat=" + nums[idx])
        Text("b={flags[idx]}|{!flags[idx]}|{flags[idx] == true}|{flags[idx] ?? false}")
        Text("r={items[idx].name}|{items[idx].name ?? \"none\"}|{items[idx].count}|{items[idx].count ?? -1}")
        Text(items[idx].name)
        when flags[idx] {
            Text("flag-on")
        } else {
            Text("flag-off")
        }
    }
}
"#;
    let host = r#"
pub mod native;
use native::{Node, View};
fn main() {
    let mut view = View::default();
    for turn in 0..4 {
        if turn != 0 {
            assert!(view.tap(0).unwrap().changed);
        }
        view.visit(|node| match node {
            Node::Text { label, .. } | Node::Button { label, .. } => println!("{label}"),
        });
    }
}
"#;
    parity_turns("scalar-list-index", source, host, 4);
}

#[test]
fn scalar_list_mutations_overflow_and_noop_rules_match_both_editions() {
    let source = r#"
type Row = { id: Int, tag: Str }
View Main() {
    var step = 0
    var nums = [10, 9223372036854775806]
    var flags = [false, true]
    var words = ["a", "b"]
    var rows: List<Row> = [{ id: 1, tag: "x" }]
    Column {
        Text("nums={nums} flags={flags} words={words} rows={rows}")
        Button("Act") => {
            step += 1
            if step == 1 {
                nums[1] += 1
                flags[0] = true
                nums = nums.insertAt(0, 5)
                words = words.insertAt(2, "c")
                rows = rows.insertAt(0, { id: 0, tag: "z" })
            } else {
                if step == 2 {
                    nums[2] += 1
                    nums = nums.insertAt(99, 7)
                    nums = nums.insertAt(-1, 7)
                    nums = nums.removeAt(99)
                    nums = nums.updateAt(99, 7)
                    nums[99] = 7
                } else {
                    if step == 3 {
                        nums[0] = 5
                        nums = nums.updateAt(0, 5)
                        flags[0] = true
                        nums = nums.removeAt(0)
                    } else {
                        if step == 4 {
                            nums = []
                            flags = []
                            words = []
                            rows = []
                        } else {
                            nums = []
                            flags = []
                            words = []
                            rows = []
                        }
                    }
                }
            }
        }
        Text("sum={nums.sum()} len={nums.len}")
    }
}
"#;
    let host = r#"
pub mod native;
use native::{Node, View};
fn main() {
    let mut view = View::default();
    for turn in 0..6 {
        if turn != 0 {
            let update = view.tap(0).unwrap();
            assert_eq!(update.overflow.is_some(), turn == 2);
            assert!(update.changed, "step always increments on turn {turn}");
        }
        view.visit(|node| match node {
            Node::Text { label, .. } | Node::Button { label, .. } => println!("{label}"),
        });
    }
}
"#;
    parity_turns("scalar-list-mutations", source, host, 6);
}

#[test]
fn scalar_list_changed_flag_is_false_for_noops_and_overflow_in_2027() {
    let source = r#"
View Main() {
    var nums = [1, 9223372036854775806]
    var flags = [true]
    Column {
        Text("{nums} {flags}")
        Button("IncMax") => nums[1] += 1
        Button("NoopIdx") => nums[99] = 5
        Button("NoopSame") => nums[0] = 1
        Button("NoopInsert") => nums = nums.insertAt(99, 2)
        Button("NoopRemove") => nums = nums.removeAt(-1)
        Button("NoopUpdate") => nums = nums.updateAt(0, 1)
        Button("NoopBool") => flags[0] = true
        Button("Clear") => flags = []
    }
}
"#;
    let project = Project::new("scalar-list-changed");
    for edition in ["2026", "2027"] {
        let emitted = project.emit(edition, source);
        assert!(
            emitted.status.success(),
            "{}",
            String::from_utf8_lossy(&emitted.stderr)
        );
        let mut rust = String::from_utf8(emitted.stdout).unwrap();
        rust.push_str(
            r#"
fn main() {
    let mut view = View::default();
    let u1 = view.tap(0).unwrap();
    assert!(u1.changed && u1.overflow.is_none());
    let u2 = view.tap(0).unwrap();
    assert!(u2.overflow.is_some());
    assert_eq!(u2.changed, EDITION == "2026");
    for noop in 1..=6 {
        let u = view.tap(noop).unwrap();
        assert!(!u.changed && u.overflow.is_none(), "action {noop} should be a no-op");
    }
    let c1 = view.tap(7).unwrap();
    assert!(c1.changed && c1.overflow.is_none());
    let c2 = view.tap(7).unwrap();
    assert!(!c2.changed && c2.overflow.is_none());
}
"#,
        );
        let main = project.0.join("changed.rs");
        let exe = project
            .0
            .join(format!("changed{}", std::env::consts::EXE_SUFFIX));
        fs::write(&main, rust).unwrap();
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
}

#[test]
fn scalar_list_bindings_keep_independent_targets() {
    let project = Project::new("scalar-list-bindings");
    let source = r#"
View Main() {
    var a = [1, 2]
    var b = [10, 20]
    var fa = [false]
    var fb = [true]
    Column {
        ListEditor(bind xs: a, bind fs: fa)
        ListEditor(bind xs: b, bind fs: fb)
        Text("{a} | {b} | {fa} | {fb}")
    }
}
View ListEditor(bind xs: List<Int>, bind fs: List<Bool>) {
    Button("Edit") => {
        xs[0] += 1
        xs = xs.insertAt(1, 9)
        fs[0] = !(fs[0] ?? false)
    }
}
"#;
    let output = project.emit("2027", source);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut emitted = String::from_utf8(output.stdout).unwrap();
    emitted.push_str(
        r#"
fn main() {
    let mut view = View::default();
    assert!(view.tap(1).unwrap().changed);
    let mut lines = Vec::new();
    view.visit(|node| match node {
        Node::Text { label, .. } | Node::Button { label, .. } => lines.push(format!("{label}")),
    });
    assert_eq!(lines[2], "[1, 2] | [11, 9, 20] | [false] | [false]");
    assert!(view.tap(0).unwrap().changed);
    lines.clear();
    view.visit(|node| match node {
        Node::Text { label, .. } | Node::Button { label, .. } => lines.push(format!("{label}")),
    });
    assert_eq!(lines[2], "[2, 9, 2] | [11, 9, 20] | [true] | [false]");
}
"#,
    );
    let main = project.0.join("scalar_list_bindings.rs");
    let exe = project.0.join(format!(
        "scalar_list_bindings{}",
        std::env::consts::EXE_SUFFIX
    ));
    fs::write(&main, emitted).unwrap();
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

const SCALAR_LIST_REJECTIONS: &[(&str, &str, &str)] = &[
    (
        "2027",
        "View Main() { var xs: List<List<Int>> = []\nColumn { Text(\"x\") } }",
        "error[aot]",
    ),
    (
        "2027",
        "View Main() { var xs = [[1], [2]]\nColumn { Text(\"x\") } }",
        "error[aot]",
    ),
    (
        "2027",
        "View Main() { var xs: List<Int?> = [1]\nColumn { Text(\"x\") } }",
        "error[aot]",
    ),
    (
        "2027",
        "View Main() { var xs: List<Float> = [1.0]\nColumn { Text(\"x\") } }",
        "error[aot]",
    ),
    (
        "2027",
        "View Main() { var xs = [1.0, 2.0]\nColumn { Text(\"x\") } }",
        "error[aot]",
    ),
    (
        "2027",
        "View Main() { var xs = []\nColumn { Text(\"x\") } }",
        "error[",
    ),
    (
        "2027",
        "View Main() { var m: Map<Str, Int> = [\"a\": 1]\nColumn { Text(\"x\") } }",
        "error[aot]",
    ),
    (
        "2027",
        "View Main() { var s: Set<Int> = Set([1, 2])\nColumn { Text(\"x\") } }",
        "error[aot]",
    ),
    (
        "2027",
        "View Main() { var i = 0\nColumn { for i, b in [true, false] key i { Text(\"{i}:{b}\") } } }",
        "error[aot]",
    ),
    (
        "2027",
        "View Main() { Column { for b in [true, false] key b { Text(\"{b}\") } } }",
        "loop key",
    ),
    (
        "2027",
        "View Main() { Column { for n in [1, 1] key n { Text(\"{n}\") } } }",
        "duplicate row key",
    ),
    (
        "2027",
        "View Main() { Column { for n in [-2, -2] key n { Text(\"{n}\") } } }",
        "duplicate row key",
    ),
    (
        "2027",
        "View Main() { var xs = [\"a\", \"b\"]\nColumn { Text(\"{xs.sum()}\") } }",
        "error[",
    ),
    (
        "2027",
        "View Main() { var xs = [1, 2, 3]\nColumn { Text(\"{xs.chunk(2)}\") } }",
        "error[aot]",
    ),
    (
        "2027",
        "View Main() { var xs = [1, 2, 3]\nColumn { Text(\"{xs.map(x => x + 1)}\") } }",
        "error[aot]",
    ),
    (
        "2027",
        "View Main() { var xs = [1, 2]\nColumn { Text(\"{xs.enumerate()}\") } }",
        "error[aot]",
    ),
    (
        "2027",
        "View Main() { var xs = [1, 2]\nvar out = 0\nvar i = 0\nColumn { Button(\"Set\") => out = xs[i] } }",
        "error[aot]",
    ),
    (
        "2027",
        "View Main() { var xs = [1, 2]\nColumn { Button(\"Bad\") => xs = xs.insert(0, 9) } }",
        "error[",
    ),
    (
        "2027",
        "View Main() { var xs = [1, 2]\nColumn { Button(\"Bad\") => xs = xs.clear() } }",
        "error[",
    ),
    (
        "2027",
        "View Main() { var xs = [1, 2]\nColumn { Child(xs: xs) } }\nView Child(xs: List<Int>) { Button(\"Mut\") => xs = xs.push(3) }",
        "NotAssignable",
    ),
];

#[test]
fn rejects_unsupported_scalar_list_features() {
    let project = Project::new("invalid-scalar-lists");
    for &(edition, source, expected) in SCALAR_LIST_REJECTIONS {
        let output = project.emit(edition, source);
        assert!(
            !output.status.success(),
            "expected failure for:\n{source}\nstdout:\n{}",
            String::from_utf8_lossy(&output.stdout)
        );
        assert_eq!(output.stdout, b"");
        let err = String::from_utf8_lossy(&output.stderr);
        assert!(
            err.contains(expected),
            "expected {expected:?} in error:\n{err}\nfor:\n{source}"
        );
    }
}
