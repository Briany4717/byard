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

fn interpreted(dir: &Path, turns: usize, pointer: bool, taps: &[usize]) -> String {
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
            if pointer {
                use byard_compiler::interp::events::EventKind as CompKind;
                use byard_core::platform::{EventKind, InputEvent};
                let mut targets: Vec<_> = interp
                    .router
                    .handler_rects()
                    .into_iter()
                    .filter(|(_, kind, _)| matches!(kind, CompKind::Tap))
                    .collect();
                let (_, _, rect) = if taps.is_empty() {
                    targets[0]
                } else {
                    targets.sort_by(|a, b| a.2.y.total_cmp(&b.2.y));
                    targets[taps[turn - 1]]
                };
                let pos = (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
                let event = |kind, offset| InputEvent {
                    kind,
                    pos,
                    time_ms: 100 * turn as u64 + offset,
                    ..InputEvent::default()
                };
                interp.dispatch_events(&[
                    event(EventKind::PointerDown, 0),
                    event(EventKind::PointerUp, 8),
                ]);
            } else {
                interp.eval_action(button.action.as_ref().unwrap()).unwrap();
            }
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
    assert_eq!(native::SCHEMA,6);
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
 Node::Open { .. } | Node::Close | Node::Spacer { .. } => {}
            Node::Text { label,row,.. } => {
                if let Some((site,Key::Str(key)))=row {keys.push((site,key.to_owned()));}
                println!("{label}");
            }
            Node::Button { label,action,.. } => {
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
    parity_frames(name, source, host, turns, false);
}

fn parity_frames(name: &str, source: &str, host: &str, turns: usize, pointer: bool) {
    parity_with_taps(name, source, host, turns, pointer, &[]);
}

fn parity_with_taps(
    name: &str,
    source: &str,
    host: &str,
    turns: usize,
    pointer: bool,
    taps: &[usize],
) {
    let project = Project::new(name);
    for edition in ["2026", "2027"] {
        let result = project.emit(edition, source);
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let expected = interpreted(&project.0, turns, pointer, taps);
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
        "View Main() { Grid { Text(\"unsupported\") } }",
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
 Node::Open { .. } | Node::Close | Node::Spacer { .. } => {}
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
 Node::Open { .. } | Node::Close | Node::Spacer { .. } => {}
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
 Node::Open { .. } | Node::Close | Node::Spacer { .. } => {}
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
    assert!(rust.contains(">::Borrowed(&LIST_"));
    drop(project);

    let host = r#"
pub mod native;
use native::{Key, Node, View};
fn main() {
    assert_eq!(native::SCHEMA, 6);
    let mut view = View::default();
    for turn in 0..4 {
        if turn != 0 {
            let update = view.tap(0).unwrap();
            assert_eq!(update.overflow.is_some(), turn == 2);
            assert!(update.changed);
        }
        let mut row_keys = Vec::new();
        view.visit(|node| match node {
 Node::Open { .. } | Node::Close | Node::Spacer { .. } => {}
            Node::Text { label, row, .. } => {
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
 Node::Open { .. } | Node::Close | Node::Spacer { .. } => {}
            Node::Text { label, row, .. } => {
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
 Node::Open { .. } | Node::Close | Node::Spacer { .. } => {}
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
 Node::Open { .. } | Node::Close | Node::Spacer { .. } => {}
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
 Node::Open { .. } | Node::Close | Node::Spacer { .. } => {}
        Node::Text { label, .. } | Node::Button { label, .. } => lines.push(format!("{label}")),
    });
    assert_eq!(lines[2], "a:1 hit:11");
    assert!(view.tap(0).unwrap().changed);
    lines.clear();
    view.visit(|node| match node {
 Node::Open { .. } | Node::Close | Node::Spacer { .. } => {}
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
        "type Bad = { x: Map<Str, Int> }\nView Main() { var b: Bad = { x: [\"a\": 1] }\nColumn { Text(\"x\") } }",
        "error[aot]",
    ),
    (
        "2027",
        "type Loop = { next: Loop }\nView Main() { var items: List<Loop> = []\nColumn { Text(\"x\") } }",
        "recursive record",
    ),
    (
        "2027",
        "type Wrap<T> = { value: T }\nView Main() { var b: Wrap<Map<Str, Int>> = { value: [\"a\": 1] }\nColumn { Text(\"x\") } }",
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
    assert!(rust.contains(">::Borrowed(&LIST_"));
    drop(project);

    let host = r#"
pub mod native;
use native::{Key, Node, View};
fn main() {
    assert_eq!(native::SCHEMA, 6);
    let mut view = View::default();
    for turn in 0..3 {
        if turn != 0 {
            assert!(view.tap(0).unwrap().changed);
        }
        let mut int_keys = Vec::new();
        view.visit(|node| match node {
 Node::Open { .. } | Node::Close | Node::Spacer { .. } => {}
            Node::Text { label, row, .. } => {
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
 Node::Open { .. } | Node::Close | Node::Spacer { .. } => {}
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
 Node::Open { .. } | Node::Close | Node::Spacer { .. } => {}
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
 Node::Open { .. } | Node::Close | Node::Spacer { .. } => {}
        Node::Text { label, .. } | Node::Button { label, .. } => lines.push(format!("{label}")),
    });
    assert_eq!(lines[2], "[1, 2] | [11, 9, 20] | [false] | [false]");
    assert!(view.tap(0).unwrap().changed);
    lines.clear();
    view.visit(|node| match node {
 Node::Open { .. } | Node::Close | Node::Spacer { .. } => {}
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
        "View Main() { var xs: List<Map<Str, Int>> = []\nColumn { Text(\"x\") } }",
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

#[test]
fn floats_arithmetic_mixed_and_special_values_match_both_editions() {
    let source = r#"
let PI: Float = 3.25
let WHOLE: Float = 4
fn scale(a: Float, b: Float) -> Float => a * b
fn add_one(x: Float) -> Float => x + 1
View Main() {
    var step = 0
    var x = 1.5
    var y: Float = 2
    var neg_zero = -0.0
    var pos_inf = 1.0e308 * 10.0
    var neg_inf = -1.0e308 * 10.0
    var nan_val = (-1.0).sqrt()
    var whole = 3
    let scaled = scale(whole, x)
    let bumped = add_one(2)
    Column {
        FloatBadge(v: y)
        Button("Step") => {
            step += 1
            if step == 1 {
                x += 2.25
                y -= 1
                neg_zero = -0.0
            } else {
                if step == 2 {
                    x = -x
                    y += 0.5
                    neg_zero = 0.0
                } else {
                    x = 0.0
                    y = 5
                    neg_zero = -neg_zero
                }
            }
        }
        Text("{x} | {y} | {PI} | {WHOLE} | {scaled} | {bumped} | {-x} | {-0.0} | {neg_zero}")
        Text("arith={x + y} {x - y} {x * y} {x / y} {x % y} | mix={whole + x} {x + whole} {whole - x} {x * whole} {whole / 2.0} {7 % 2.0}")
        Text("div0={x / 0.0} {1.0 / -0.0} {0.0 / 0.0} {5.5 % 0.0} {5.5 % -0.0}")
        Text("spec={pos_inf} {neg_inf} {nan_val} {pos_inf - pos_inf} {0.0 * pos_inf}")
        Text("cmp={x == y} {x != y} {x < y} {x <= y} {x > y} {x >= y} {2 == 2.0} {2 != 2.5} {-0.0 == 0.0} {-0.0 != 0.0}")
        Text("nan={nan_val == nan_val} {nan_val != nan_val} {nan_val == 1.0} {nan_val != 1.0} {1.0 != nan_val} {nan_val < 1.0} {nan_val <= 1.0} {nan_val > 1.0} {nan_val >= 1.0}")
        Text("inf={pos_inf == pos_inf} {pos_inf != neg_inf} {neg_inf < pos_inf} {pos_inf > 1.0}")
        Text("tern={step > 0 ? 1 : 2.5} {step > 0 ? 2.5 : 1} | cat=" + x + "/" + neg_zero + "/" + nan_val)
    }
}
View FloatBadge(v: Float, extra: Float = 2) {
    Text("b={v}:{extra}")
}
"#;
    let host = r#"
pub mod native;
use native::{Node, View};
fn main() {
    assert_eq!(native::SCHEMA, 6);
    let mut view = View::default();
    for turn in 0..4 {
        if turn != 0 {
            assert!(view.tap(0).unwrap().changed);
        }
        view.visit(|node| match node {
 Node::Open { .. } | Node::Close | Node::Spacer { .. } => {}
            Node::Text { label, .. } | Node::Button { label, .. } => println!("{label}"),
        });
    }
}
"#;
    parity_turns("floats-arith", source, host, 4);
}

#[test]
fn float_builtins_and_conversions_match_both_editions() {
    let source = r#"
View Main() {
    var step = 0
    var f = 1.6
    var n = -7
    var raw = "  3.25  "
    var raw_int = " -42 "
    var nan_val = (-1.0).sqrt()
    var pos_inf = 1.0e308 * 10.0
    var neg_inf = -1.0e308 * 10.0
    var big = 1.0e30
    var imin = -9223372036854775807 - 1
    Column {
        Text("step={step}")
        Button("Step") => {
            step += 1
            if step == 1 {
                f = -0.2
                n = 0
                raw = "inf"
                raw_int = "notnum"
            } else {
                f = -2.5
                n = 12
                raw = "1e400"
                raw_int = "99999999999999999999999"
            }
        }
        Text("rfc={f.round()}|{f.floor()}|{f.ceil()}|{f.round() ?? -99}")
        Text("spec={nan_val.round()}|{nan_val.round() ?? -1}|{pos_inf.floor()}|{neg_inf.ceil()}|{big.round()}|{big.round() ?? -2}")
        Text("abs={f.abs()}|{(-0.0).abs()}|{nan_val.abs()}|{neg_inf.abs()}|{n.abs()}|{imin.abs()}")
        Text("mm={f.min(1.0)}|{f.max(1.0)}|{n.min(0.5)}|{n.max(0.5)}|{f.min(n)}|{n.max(2)}")
        Text("mmnan={nan_val.min(1.0)}|{(1.0).min(nan_val)}|{nan_val.max(1.0)}|{nan_val.min(nan_val)}")
        Text("conv={n.toFloat()}|{raw.toFloat()}|{raw.toFloat() ?? -1.5}|{raw_int.toInt()}|{raw_int.toInt() ?? -7}")
        Text("bad={\"NaN\".toFloat() ?? -9.0}|{\"abc\".toFloat() ?? -8.0}|{\"1.5e2\".toFloat() ?? 0.0}")
        Text("math={(0.0).sin()}|{(0.0).cos()}|{(4.0).sqrt()}|{(9).sqrt()}|{(0.0).atan2(1.0)}|{(1).atan2(0)}")
    }
}
"#;
    let host = r#"
pub mod native;
use native::{Node, View};
fn main() {
    let mut view = View::default();
    for turn in 0..3 {
        if turn != 0 {
            assert!(view.tap(0).unwrap().changed);
        }
        view.visit(|node| match node {
 Node::Open { .. } | Node::Close | Node::Spacer { .. } => {}
            Node::Text { label, .. } | Node::Button { label, .. } => println!("{label}"),
        });
    }
}
"#;
    parity("floats-builtins", source, host);
}

#[test]
fn float_format_specs_match_both_editions() {
    let source = r#"
View Main() {
    var idx = 0
    var x = -1234.567
    var tiny = -0.2
    var nz = -0.0
    var frac = 0.1234
    var nan_val = (-1.0).sqrt()
    var pos_inf = 1.0e308 * 10.0
    var neg_inf = -1.0e308 * 10.0
    var xs = [12.345, -0.0]
    Column {
        Text("f={x:.2}|{x:.0}|{x:,}|{x:,.2}|{x:,.0}|{tiny:.0}|{tiny:.2}|{nz:.0}|{nz:.2}|{nz}")
        Button("Next") => {
            idx += 1
            if idx == 1 {
                x = 9876543.25
                tiny = 0.0
                nz = 0.0
                frac = -0.0
            } else {
                x = -0.0001
                tiny = -0.5
                nz = -0.0
                frac = 1.5
            }
        }
        Text("p={frac:%}|{frac:.1%}|{frac:,.2%}|{nz:%}|{nz:.1%}|{pos_inf:.1%}|{neg_inf:.1%}")
        Text("w={x:08}|{x:012}|{x:<12}|{x:>12}|{x:^12}|{x:*^13}|{tiny:06}|{nz:05}")
        Text("s={nan_val:.2}|{nan_val:,}|{nan_val:06}|{pos_inf:.2}|{pos_inf:,}|{pos_inf:06}|{neg_inf:.2}|{neg_inf:,}|{neg_inf:06}")
        Text("o={xs[idx]:.2}|{xs[idx]:06}|{xs[idx]:>8}|{xs[idx] ?? 9.5}")
    }
}
"#;
    let host = r#"
pub mod native;
use native::{Node, View};
fn main() {
    let mut view = View::default();
    for turn in 0..3 {
        if turn != 0 {
            assert!(view.tap(0).unwrap().changed);
        }
        view.visit(|node| match node {
 Node::Open { .. } | Node::Close | Node::Spacer { .. } => {}
            Node::Text { label, .. } | Node::Button { label, .. } => println!("{label}"),
        });
    }
}
"#;
    parity("floats-format", source, host);
}

#[test]
fn float_lists_and_records_match_both_editions() {
    let source = r#"
type Point = { x: Float, y: Float }
type Sample = { id: Int, score: Float, readings: List<Float> }
fn shift(p: Point, dx: Float) -> Point => { ..p, x: p.x + dx }
fn total(xs: List<Float>) -> Float => xs.sum()
View Main() {
    var step = 0
    var p: Point = { x: 1, y: 2.5 }
    var q: Point = { x: 1.0, y: 2.5 }
    var xs: List<Float> = [3.5, 1, 2.5, 1.0]
    var mixed: List<Float> = [1, 2.5, -0.0]
    var mixed2: List<Float> = [3.5, 2]
    var inferred = [1.0, 2.0]
    var empty: List<Float> = []
    var only_nz = [-0.0]
    var specials = [1.0, (-1.0).sqrt(), -1.0e308 * 10.0, -0.0, 0.0, 1.0e308 * 10.0]
    var samples: List<Sample> = [
        { id: 1, score: 4.5, readings: [1.0, 2] },
        { id: 2, score: 9, readings: [3.5] },
    ]
    let moved = shift(p, 2)
    Column {
        Text("p={p.x}:{p.y} eq={p == q} ne={p != q} moved={moved.x}:{moved.y}")
        Button("Step") => {
            step += 1
            if step == 1 {
                p.x = 5
                p.y -= 0.5
                xs[1] += 2.5
                xs = xs.push(4)
                samples[0].score += 1.5
            } else {
                p = shift(p, -1)
                xs = xs.insertAt(0, 9)
                xs = xs.updateAt(1, -0.0)
                xs = xs.removeAt(2)
                empty = empty.push(2.25)
            }
        }
        Text("show={p} | {xs} | {mixed} | {mixed2} | {inferred} | {samples}")
        Text("sum={total(xs)} | e={empty.sum()} | nz={only_nz.sum()} | len={xs.len}")
        Text("mm={xs.min() ?? -1.0}/{xs.max() ?? -1.0} | smm={specials.min() ?? 0.0}/{specials.max() ?? 0.0}")
        Text("su={xs.sort()} | {xs.unique()} | {specials.sort()}")
        Text("ci={xs.contains(1)}/{xs.contains(99.0)}/{xs.indexOf(2.5)}/{xs.indexOf(99.0)}")
        Text("eq={xs == [3.5, 1.0, 2.5, 1.0]}/{xs != [3.5, 1.0, 2.5, 1.0]}")
        Text("j={xs.join(\"|\")} | fl={xs.first() ?? -1.0}/{xs.last() ?? -1.0} | g={xs.get(0) ?? -1.0}/{xs.get(99) ?? -1.0}")
        Text("op={xs.reverse()} | {xs.take(2)} | {xs.skip(2)} | {xs.slice(1, 3)} | {xs + [7.5]}")
        Text("idx={xs[0]}|{xs[0].round()}|{xs[99].round()}|{xs[99].abs()}|{xs[0] == 3.5}|{xs[99] != 3.5}")
        for s in samples key s.id {
            Text("s{s.id}={s.score:.1} [{s.readings.sum():.2}]")
        }
    }
}
"#;
    let host = r#"
pub mod native;
use native::{Node, View};
fn main() {
    assert_eq!(native::SCHEMA, 6);
    let mut view = View::default();
    for turn in 0..3 {
        if turn != 0 {
            assert!(view.tap(0).unwrap().changed);
        }
        view.visit(|node| match node {
 Node::Open { .. } | Node::Close | Node::Spacer { .. } => {}
            Node::Text { label, .. } | Node::Button { label, .. } => println!("{label}"),
        });
    }
}
"#;
    parity("floats-lists-records", source, host);
}

#[test]
fn float_changed_flag_distinguishes_signed_zero_and_treats_nan_as_unchanged() {
    let source = r#"
type Point = { x: Float }
View Main() {
    var x = 0.0
    var xs = [0.0]
    var p: Point = { x: 0.0 }
    Column {
        Text("{x} | {xs[0]} | {p.x}")
        Button("NegZero") => x = -0.0
        Button("SameNegZero") => x = -0.0
        Button("ListNegZero") => xs[0] = -0.0
        Button("ListSameNegZero") => xs = xs.updateAt(0, -0.0)
        Button("RecNegZero") => p = { x: -0.0 }
        Button("RecSameNegZero") => p = { x: -0.0 }
        Button("SetNaN") => x = (-1.0).sqrt()
        Button("SameNaN") => x = (-1.0).sqrt()
    }
}
"#;
    let project = Project::new("float-changed");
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
    assert!(view.tap(0).unwrap().changed);
    assert!(!view.tap(1).unwrap().changed);
    assert!(view.tap(2).unwrap().changed);
    assert!(!view.tap(3).unwrap().changed);
    assert!(view.tap(4).unwrap().changed);
    assert!(!view.tap(5).unwrap().changed);
    assert!(view.tap(6).unwrap().changed);
    assert!(!view.tap(7).unwrap().changed);
    let mut first = String::new();
    view.visit(|node| {
        if let Node::Text { label, .. } = node {
            first = format!("{label}");
        }
    });
    assert_eq!(first, "NaN | -0 | -0");
}
"#,
        );
        let main = project.0.join("float_changed.rs");
        let exe = project
            .0
            .join(format!("float_changed{}", std::env::consts::EXE_SUFFIX));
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

const FLOAT_REJECTIONS: &[(&str, &str, &str)] = &[
    (
        "2027",
        "View Main() { Column { for x in [1.0, 2.0] key x { Text(\"{x}\") } } }",
        "loop key",
    ),
    (
        "2027",
        "type Row = { score: Float }\nView Main() { var rows: List<Row> = [{ score: 1.0 }]\nColumn { for r in rows key r.score { Text(\"{r.score}\") } } }",
        "Str or Int",
    ),
    (
        "2027",
        "View Main() { var x = 1.0\nColumn { Button(\"Inc\") => x++ } }",
        "error[aot]",
    ),
    (
        "2027",
        "View Main() { var x = 1.0\nColumn { Button(\"Dec\") => x-- } }",
        "error[aot]",
    ),
    (
        "2027",
        "View Main() { var n = 1\nColumn { Button(\"Bad\") => n += 1.5 } }",
        "error[",
    ),
    (
        "2027",
        "View Main() { var n = 1\nColumn { Button(\"Bad\") => n -= 1.5 } }",
        "error[",
    ),
    (
        "2027",
        "View Main() { var xs = [1, 2]\nColumn { Button(\"Bad\") => xs[0] += 1.5 } }",
        "error[",
    ),
    (
        "2027",
        "View Main() { var x = 1.5\nvar r: Int = x.round()\nColumn { Text(\"{r}\") } }",
        "error[aot]",
    ),
];

#[test]
fn rejects_unsupported_float_features() {
    let project = Project::new("invalid-floats");
    for &(edition, source, expected) in FLOAT_REJECTIONS {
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

#[test]
fn enum_matches_and_optional_values_match_both_editions() {
    let source = r#"
enum Status {
    idle
    ready(amount: Int)
}
enum Light { on off }
let DEFAULT_LIGHT = Light.on
type Entry = { id: Int, status: Status, note: Str? }
fn amount(state: Status) -> Int => match state {
    .idle => 0
    .ready(n) => match n { 2 => 20, else => n }
}
fn note_or_empty(note: Str?) -> Str => note ?? "-"
View Main() {
    var light = DEFAULT_LIGHT
    var selected: Entry? = none
    var status: Status = Status.idle
    var note: Str? = none
    var entries: List<Entry> = [{ id: 1, status: Status.ready(amount: 2), note: none }]
    var readings: List<Int?> = [false ? 1 : none, 3]
    let states: List<Status> = [Status.idle, Status.ready(amount: 2)]
    var turn = 0
    Column {
        Text("{turn} {light} {status} {amount(status)} {note_or_empty(note)} {(readings.first() ?? 9) ?? 9} {(readings[1] ?? 8) ?? 8} {selected?.note ?? "empty"}")
        Button("Advance") => {
            status = match status {
                .idle => Status.ready(amount: 2)
                .ready => Status.idle
            }
            if let old = note { note = none } else { note = "here" }
            entries[0].note = note ?? "missing"
            match light {
                .on => light = Light.off
                .off => light = Light.on
            }
            selected = entries[0]
            turn += 1
        }
        when let present = note { Text("present {present}") } else { Text("absent") }
        match readings[0] { none => Text("none"), 3 => Text("three"), else => Text("other") }
        match status {
            .idle => Text("idle")
            .ready(n) => Text("ready {n}")
        }
        Text("{status == Status.idle} {Status.ready(amount: 2) == status}")
        Badge(state: status, note: note)
        Text("{amount(states.last() ?? Status.idle)} {note_or_empty(none)}")
        Text(match "key" { "key" => "found", else => "missing" })
        for entry in entries key entry.id {
            Text("{entry.status} {amount(entry.status)} {entry.note ?? "-"}")
        }
    }
}
View Badge(state: Status, note: Str?) {
    Text("{state}: {note_or_empty(note)}")
}
"#;
    let host = r#"
mod native;
use native::{Node, View};

fn main() {
    assert_eq!(native::SCHEMA, 6);
    assert_eq!(native::EDITION, std::env::args().nth(1).unwrap());
    let mut view = View::default();
    for turn in 0..3 {
        if turn > 0 {
            assert!(view.tap(0).unwrap().changed);
        }
        assert_eq!(view.state(), &[turn]);
        view.visit(|node| match node {
 Node::Open { .. } | Node::Close | Node::Spacer { .. } => {}
            Node::Text { label, row, .. } => {
                if let Some((_, native::Key::Int(key))) = row {
                    assert_eq!(key, 1);
                }
                println!("{label}");
            }
            Node::Button { label, action, .. } => {
                assert_eq!(action, 0);
                println!("{label}");
            }
        });
    }
}
"#;
    parity_frames("enum-optional-match", source, host, 3, true);
}

#[test]
fn rejects_non_exhaustive_matches_and_unsupported_enum_shapes() {
    let project = Project::new("invalid-enums-optionals");
    let fixtures = [
        (
            "enum Mode { a b }
View Main() { let m = Mode.a
Column { Text(match m { .a => \"a\" }) } }",
            "NonExhaustive",
        ),
        (
            "View Main() { Column { Text(match 1 { 1 => \"one\" }) } }",
            "NonExhaustive",
        ),
        (
            "enum State { stopped, next(state: State) }
View Main() { var state: State = State.stopped
Column { Text(\"{state}\") } }",
            "error[aot]",
        ),
        (
            "View Main() { var xs: List<Int?> = [none]
Column { Text(\"{xs}\") } }",
            "error[aot]",
        ),
    ];
    for edition in ["2026", "2027"] {
        for (source, diagnostic) in fixtures {
            let output = project.emit(edition, source);
            assert!(!output.status.success(), "{source}");
            assert!(output.stdout.is_empty(), "{source}");
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(stderr.contains(diagnostic), "{source}\n{stderr}");
        }
    }
}

#[test]
fn keyed_components_keep_state_across_list_edits() {
    let source = r#"
type Item = { id: Str, count: Int }
View Main() {
    var items: List<Item> = [{ id: "a", count: 10 }, { id: "b", count: 20 }]
    var step = 0
    Column {
        Text("{items[0]?.count ?? 0}")
        Button("List") => {
            step++
            if step == 1 { items = items.push({ id: "c", count: 30 }) }
            if step == 2 { items = items.removeAt(0) }
            if step == 3 { items = items.insertAt(0, { id: "a", count: 40 }) }
            if step == 4 { items = items.reverse() }
            if step == 5 { items[1].id = "d" }
        }
        Counter("outer")
        Counter("other")
        for i, item in items key item.id {
            ItemRow(item.id, i, bind: items)
        }
    }
}
View ItemRow(id: Str, i: Int, bind xs: List<Item>) {
    var local = 0
    Button("row {id}/{local}") => {
        local++
        xs[i].count++
    }
    Text("parent {xs[i]?.count ?? 0}")
    Counter(id)
}
View Counter(id: Str) {
    var local = 0
    Button("counter {id}/{local}") => local++
}
 "#;
    let host = r#"
mod native;
use native::{Node, View};
fn main() {
    assert_eq!(native::SCHEMA, 6);
    assert_eq!(native::EDITION, std::env::args().nth(1).unwrap());
    let mut view = View::default();
    let taps = [1, 3, 4, 5, 6, 0, 7, 0, 3, 0, 0, 5, 0, 5];
    let mut actions = Vec::new();
    let mut original_a = 0;
    let mut original_b = 0;
    for turn in 0..=taps.len() {
        if turn > 0 {
            assert!(view.tap(actions[taps[turn - 1]]).unwrap().changed);
        }
        assert_eq!(view.state().len(), 3);
        actions.clear();
        view.visit(|node| match node {
 Node::Open { .. } | Node::Close | Node::Spacer { .. } => {}
            Node::Text { label, row, .. } => {
                if let Some((_, key)) = row {
                    assert!(matches!(key, native::Key::Str(_)));
                }
                println!("{label}");
            }
            Node::Button { label, action, .. } => {
                println!("{label}");
                actions.push(action);
            }
        });
        if turn == 0 {
            original_a = actions[3];
            original_b = actions[5];
        }
        if turn >= 8 {
            assert!(view.tap(original_a).is_none());
        }
        if turn == 11 {
            assert_eq!(actions[5], original_b);
            assert_ne!(actions[7], original_a);
        }
        if turn >= 13 {
            assert!(view.tap(original_b).is_none());
        }
    }
}
"#;
    let taps = [1, 3, 4, 5, 6, 0, 7, 0, 3, 0, 0, 5, 0, 5];
    parity_with_taps("keyed-state", source, host, taps.len() + 1, true, &taps);
}

#[test]
fn rejects_unsupported_nested_and_conditional_forms() {
    let cases = [
        (
            "View Main() { Column { for o in [1, 2] key o { for i in [\"a\"] { Text(\"{o}:{i}\") } } } }",
            "error[aot]",
            "for item",
        ),
        (
            "View Main() { Column { for o in [1, 2] key o { for i in [1.0, 2.0] key i { Text(\"{o}:{i}\") } } } }",
            "error[aot]",
            "loop key must be a Str or Int",
        ),
        (
            "View Main() { Column { for o in [1, 2] key o { for i in [\"x\", \"x\"] key i { Text(\"{o}:{i}\") } } } }",
            "error[aot]",
            "duplicate row key",
        ),
        (
            "View Main() { var s = true\nColumn { when s { Bad() } } }\nView Bad() { var x = none\nText(\"b\") }",
            "error[aot]",
            "none state requires an optional type",
        ),
        (
            "View Main() { Column { for o in [1, 2] key o { when o == 1 { Grid { Text(\"no\") } } } } }",
            "error[aot]",
            "expected a native element",
        ),
        (
            "View Main() { var c = 0\nColumn { for o in [1, 2] key o { Button(\"T\") => c = [[1]].len } } }",
            "error[aot]",
            "nested lists",
        ),
    ];
    let optional_inner = "type Group = { id: Str, items: List<Str>? }\nView Main() { var gs: List<Group> = [{ id: \"g\", items: none }]\nColumn { for g in gs key g.id { for it in g.items key it { Text(it) } } } }";
    let project = Project::new("unsupported-structure");
    for edition in ["2026", "2027"] {
        let opt = if edition == "2026" {
            ("error[aot]", "cannot iterate over an optional list")
        } else {
            ("error[NoneNotHandled]", "g.items")
        };
        for (fixture, prefix, diagnostic) in
            cases
                .iter()
                .copied()
                .chain(std::iter::once((optional_inner, opt.0, opt.1)))
        {
            let output = project.emit(edition, fixture);
            assert!(!output.status.success(), "{fixture}");
            assert_eq!(output.stdout, b"");
            let error = String::from_utf8_lossy(&output.stderr);
            assert!(
                error.contains(prefix) && error.contains(diagnostic),
                "{error}"
            );
        }
    }
}

#[test]
fn nested_loops_keep_inner_state_scoped_to_each_outer_row() {
    let source = r#"
type Item = { id: Str, label: Str }
type Group = { id: Str, items: List<Item> }
View Main() {
    var step = 0
    var groups: List<Group> = [
        { id: "g1", items: [{ id: "shared", label: "one" }, { id: "a", label: "alpha" }] },
        { id: "g2", items: [{ id: "shared", label: "two" }] }
    ]
    Column {
        Text("step={step}")
        Button("Mutate") => {
            step++
            if step == 1 { groups = groups.reverse() }
            if step == 2 {
                groups = groups.updateAt(1, { id: "g1", items: [
                    { id: "a", label: "alpha" }, { id: "new", label: "fresh" }, { id: "shared", label: "one-moved" }
                ] })
            }
            if step == 3 {
                groups = groups.updateAt(1, { id: "g1", items: [
                    { id: "a", label: "alpha" }, { id: "new", label: "fresh" }
                ] })
            }
            if step == 4 {
                groups = groups.updateAt(1, { id: "g1", items: [
                    { id: "shared", label: "reborn" }, { id: "a", label: "alpha" }
                ] })
            }
            if step == 5 { groups = groups.removeAt(0) }
            if step == 6 { groups = groups.push({ id: "g2", items: [{ id: "shared", label: "g2-reborn" }] }) }
        }
        for gi, g in groups key g.id {
            Text("G {gi}:{g.id}")
            for ii, item in g.items key item.id {
                ItemCounter(g.id, gi, item.id, ii, item.label)
            }
        }
    }
}
View ItemCounter(gid: Str, gi: Int, iid: Str, ii: Int, label: Str) {
    var count = 0
    Button("{gid}/{iid} {gi}.{ii} {label} = {count}") => count++
}
"#;
    let taps = [1, 3, 0, 2, 0, 3, 0, 0, 0, 0];
    let host = r#"
pub mod native;
use native::{Node, View};
fn main() {
    assert_eq!(native::SCHEMA, 6);
    assert_eq!(native::EDITION, std::env::args().nth(1).unwrap());
    let mut view = View::default();
    let _ = view.state();
    let taps = [1, 3, 0, 2, 0, 3, 0, 0, 0, 0];
    let mut actions = Vec::new();
    let (mut g1_orig, mut g2_orig) = (0, 0);
    for turn in 0..=taps.len() {
        if turn > 0 { assert!(view.tap(actions[taps[turn - 1]]).unwrap().changed); }
        actions.clear();
        view.visit(|node| match node {
            Node::Open { .. } | Node::Close | Node::Spacer { .. } => {}
            Node::Text { label, .. } => println!("{label}"),
            Node::Button { label, action, .. } => { println!("{label}"); actions.push(action); }
        });
        if turn == 0 { g1_orig = actions[1]; g2_orig = actions[3]; assert_ne!(g1_orig, g2_orig); }
        if turn == 3 { assert_eq!(actions[1], g2_orig); assert_eq!(actions[2], g1_orig); }
        if turn == 5 { assert_eq!(actions[1], g2_orig); assert_eq!(actions[4], g1_orig); }
        if turn >= 7 { assert!(view.tap(g1_orig).is_none()); }
        if turn == 8 { assert_ne!(actions[2], g1_orig); }
        if turn >= 9 { assert!(view.tap(g2_orig).is_none()); }
        if turn == 10 { assert_ne!(actions[3], g2_orig); }
    }
}
"#;
    parity_with_taps("nested-loops", source, host, taps.len() + 1, true, &taps);
}

#[test]
fn deeply_nested_scalar_and_record_loops_match_interpreter() {
    let source = r#"
type Bucket = { id: Int, tags: List<Str> }
View Main() {
    var xs: List<Int> = [1, 2]
    var buckets: List<Bucket> = [
        { id: 10, tags: ["p", "q"] }
    ]
    var step = 0
    Column {
        Text("s={step}")
        Button("Step") => {
            step++
            if step == 1 {
                buckets = [{ id: 10, tags: ["q", "r"] }, { id: 20, tags: ["p"] }]
            }
            if step == 2 {
                xs = [2]
            }
        }
        for x in xs key x {
            for b in buckets key b.id {
                for tag in b.tags key tag {
                    Cell(x, b.id, tag)
                }
            }
        }
    }
}
View Cell(x: Int, bid: Int, tag: Str) {
    var hits = x + bid
    Button("{x}/{bid}/{tag}:{hits}") => hits++
}
"#;
    let taps = [1, 4, 0, 1, 0];
    let host = r#"
pub mod native;
use native::{Node, View};
fn main() {
    let mut view = View::default();
    let _ = view.state();
    let taps = [1, 4, 0, 1, 0];
    let mut actions = Vec::new();
    for turn in 0..=taps.len() {
        if turn > 0 {
            assert!(view.tap(actions[taps[turn - 1]]).unwrap().changed);
        }
        actions.clear();
        view.visit(|node| match node {
            Node::Open { .. } | Node::Close | Node::Spacer { .. } => {}
            Node::Text { label, .. } => println!("{label}"),
            Node::Button { label, action, .. } => {
                println!("{label}");
                actions.push(action);
            }
        });
    }
}
"#;
    parity_with_taps("nested-3-levels", source, host, taps.len() + 1, true, &taps);
}

#[test]
fn stateful_components_in_when_and_else_match_interpreter() {
    let source = r#"
type RowItem = { id: Str, show: Bool, seed: Int }
View Main() {
    var show = false
    var seed = 10
    var step = 0
    var rows: List<RowItem> = [{ id: "r1", show: true, seed: 5 }]
    Column {
        Text("seed={seed}")
        Button("Toggle") => show = !show
        Button("Step") => {
            step++
            if step == 1 { seed = 20 }
            if step == 2 { seed = 30 }
            if step == 3 { rows = [] }
            if step == 4 { rows = [{ id: "r1", show: true, seed: 99 }] }
        }
        when show {
            Counter("then", seed)
        } else {
            Counter("else", seed)
        }
        for i, item in rows key item.id {
            when item.show {
                Counter("row-{item.id}", item.seed)
            }
        }
    }
}
View Counter(name: Str, start: Int) {
    var count = start
    Button("{name}:{count}/{start}") => count++
}
"#;
    // Buttons:
    // t0: [Toggle, Step, else:10/10, row-r1:5/5]
    //   tap 2 -> else becomes 11/10
    // t1: tap 3 -> row-r1 becomes 6/5
    // t2: tap 1 -> Step (seed = 20)
    // t3: tap 0 -> Toggle (show = true: else hidden, then mounts lazily at seed=20!)
    //   buttons: [Toggle, Step, then:20/20, row-r1:6/5]
    // t4: tap 2 -> then becomes 21/20
    // t5: tap 1 -> Step (seed = 30)
    // t6: tap 0 -> Toggle (show = false: then hidden, else shown again keeping 11/10!)
    //   buttons: [Toggle, Step, else:11/30, row-r1:6/5]
    // t7: tap 0 -> Toggle (show = true: then shown again keeping 21/20!)
    // t8: tap 1 -> Step (remove row r1 -> drops row's when branch state!)
    // t9: tap 1 -> Step (re-add row r1 with seed=99 -> fresh 99/99!)
    let taps = [2, 3, 1, 0, 2, 1, 0, 0, 1, 1];
    let host = r#"
pub mod native;
use native::{Node, View};
fn main() {
    let mut view = View::default();
    let _ = view.state();
    let taps = [2, 3, 1, 0, 2, 1, 0, 0, 1, 1];
    let mut actions = Vec::new();
    let mut else_btn = 0;
    let mut then_btn = 0;
    let mut row_btn = 0;
    for turn in 0..=taps.len() {
        if turn > 0 {
            assert!(view.tap(actions[taps[turn - 1]]).unwrap().changed);
        }
        actions.clear();
        view.visit(|node| match node {
            Node::Open { .. } | Node::Close | Node::Spacer { .. } => {}
            Node::Text { label, .. } => println!("{label}"),
            Node::Button { label, action, .. } => {
                println!("{label}");
                actions.push(action);
            }
        });
        if turn == 0 {
            else_btn = actions[2];
            row_btn = actions[3];
        }
        if turn == 4 {
            then_btn = actions[2];
            assert!(view.tap(else_btn).is_none());
        }
        if turn == 7 {
            assert!(view.tap(then_btn).is_none());
        }
        if turn >= 9 {
            assert!(view.tap(row_btn).is_none());
        }
        if turn == 10 {
            assert_ne!(actions[3], row_btn);
        }
    }
}
"#;
    parity_with_taps("when-stateful", source, host, taps.len() + 1, true, &taps);
}

#[test]
fn non_constant_var_initializers_run_once_at_mount() {
    let source = r#"
fn triple(n: Int) -> Int => n * 3
type Item = { id: Str, start: Int }
View Main() {
    var seed = 2
    let base = seed + 3
    var snap_root = base + 1
    var snap_fn = triple(snap_root)
    var tag: Str = "s{seed}"
    var items: List<Item> = [{ id: "a", start: 1 }, { id: "b", start: 4 }]
    var step = 0
    Column {
        Text("root={seed}/{base}/{snap_root}/{snap_fn}/{tag}")
        Button("Update") => {
            step++
            if step == 1 {
                seed = 50
                items = items.reverse()
            }
            if step == 2 {
                items = items.push({ id: "c", start: 7 })
            }
        }
        Badge(seed, base)
        when seed > 10 {
            let bonus = seed + 5
            Captured(bonus)
        }
        for i, item in items key item.id {
            RowInit(item.id, item.start, seed, i)
        }
    }
}
View Badge(s: Int, b: Int) {
    let local_base = s + b
    var captured = triple(local_base)
    var live_tag = "t{s}"
    Text("badge={captured}/{local_base}/{live_tag}")
}
View Captured(x: Int) {
    var saved = x * 2
    Text("late={saved}/{x}")
}
View RowInit(id: Str, start: Int, seed: Int, idx: Int) {
    var init_val = start + seed + idx
    Text("row {id}:{init_val}/{start + seed}/{idx}")
}
"#;
    let host = r#"
pub mod native;
use native::{Node, View};
fn main() {
    let mut view = View::default();
    let _ = view.state();
    for turn in 0..3 {
        if turn > 0 {
            assert!(view.tap(0).unwrap().changed);
        }
        view.visit(|node| match node {
            Node::Open { .. } | Node::Close | Node::Spacer { .. } => {}
            Node::Text { label, .. } | Node::Button { label, .. } => println!("{label}"),
        });
    }
}
"#;
    parity("init-once", source, host);
}

#[test]
fn conditional_buttons_in_rows_and_containers_match_interpreter() {
    let source = r#"
type Entry = { id: Str, active: Bool, value: Int, note: Str? }
View Main() {
    var total = 0
    var entries: List<Entry> = [
        { id: "a", active: true, value: 10, note: "hi" },
        { id: "b", active: false, value: 20, note: none }
    ]
    Column {
        Text("total={total}")
        Button("Flip") => {
            entries = entries.updateAt(0, { ..entries[0] ?? { id: "a", active: false, value: 0, note: none }, active: false })
            entries = entries.updateAt(1, { ..entries[1] ?? { id: "b", active: false, value: 0, note: none }, active: true, note: "now" })
        }
        for i, entry in entries key entry.id {
            RowEditor(i, entry, bind total: total, bind entries: entries)
        }
    }
}
View RowEditor(i: Int, entry: Entry, bind total: Int, bind entries: List<Entry>) {
    var clicks = 0
    Text("E {entry.id}:{entry.value}:{clicks}")
    Row {
        when entry.active {
            Button("Act {entry.id}") => {
                clicks++
                total += entry.value
                entries = entries.updateAt(i, { ..entry, value: entry.value + 1 })
            }
        }
    }
    Box {
        when let note = entry.note {
            Button("Note {entry.id}:{note}") => {
                total += 100
                entries = entries.updateAt(i, { ..entry, note: none })
            }
        }
    }
}
"#;
    // t0: [Flip, Act a, Note a:hi]
    //   tap 1 -> Act a (a.clicks=1, total=10, a.value=11)
    // t1: tap 2 -> Note a:hi (total=110, a.note=none)
    // t2: tap 0 -> Flip (a inactive, b active with note="now")
    //   buttons: [Flip, Act b, Note b:now]
    // t3: tap 1 -> Act b (b.clicks=1, total=130, b.value=21)
    // t4: tap 2 -> Note b:now (total=230, b.note=none)
    let taps = [1, 2, 0, 1, 2];
    let host = r#"
pub mod native;
use native::{Node, View};
fn main() {
    let mut view = View::default();
    let _ = view.state();
    let taps = [1, 2, 0, 1, 2];
    let mut actions = Vec::new();
    let mut act_a = 0;
    let mut note_a = 0;
    for turn in 0..=taps.len() {
        if turn > 0 {
            assert!(view.tap(actions[taps[turn - 1]]).unwrap().changed);
        }
        actions.clear();
        view.visit(|node| match node {
            Node::Open { .. } | Node::Close | Node::Spacer { .. } => {}
            Node::Text { label, .. } => println!("{label}"),
            Node::Button { label, action, .. } => {
                println!("{label}");
                actions.push(action);
            }
        });
        if turn == 0 {
            act_a = actions[1];
            note_a = actions[2];
        }
        if turn >= 2 {
            assert!(view.tap(note_a).is_none());
        }
        if turn >= 3 {
            assert!(view.tap(act_a).is_none());
        }
    }
}
"#;
    parity_with_taps(
        "conditional-row-buttons",
        source,
        host,
        taps.len() + 1,
        true,
        &taps,
    );
}

const TREE_HOST: &str = r#"
#![allow(dead_code)]
mod native;
use native::{Node, View};
fn main() {
    let mut view = View::default();
    for turn in 0..4 {
        if turn > 0 {
            view.tap(0).unwrap();
        }
        let mut stack = Vec::new();
        view.visit(|node| match node {
            Node::Open { props } => stack.push(*props),
            Node::Close => {
                let p = stack.pop().unwrap();
                println!(
                    "{:?} row={} w={:?} h={:?} gap={:?} pad={:?} mar={:?} align={:?} justify={:?} grow={:?} basis={:?} bg={:?} radii={:?}",
                    p.shape, p.row, p.width, p.height, p.gap.unwrap_or(0.0),
                    p.padding.unwrap_or([0.0; 4]), p.margin, p.align, p.justify,
                    p.grow, p.basis, p.bg, p.radius
                );
            }
            _ => {}
        });
        assert!(stack.is_empty());
    }
}
"#;

fn recorded(dir: &Path, turns: usize) -> String {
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
    interp.record_layout(true);
    let mut output = String::new();
    for turn in 0..turns {
        if turn > 0 {
            interp.eval_action(button.action.as_ref().unwrap()).unwrap();
        }
        interp.tick();
        let mut frame = RenderFrame::new();
        interp.render(&tree, &mut frame, 800.0, 600.0);
        for line in interp.take_layout_records() {
            output.push_str(&line);
            output.push('\n');
        }
    }
    assert!(interp.errors().is_empty(), "{:?}", interp.errors());
    output
}

fn tree_parity(name: &str, source: &str) {
    let project = Project::new(name);
    for edition in ["2026", "2027"] {
        let result = project.emit(edition, source);
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let expected = recorded(&project.0, 4);
        fs::write(project.0.join("native.rs"), result.stdout).unwrap();
        fs::write(project.0.join("main.rs"), TREE_HOST).unwrap();
        let exe = project.0.join("tree");
        let build = Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
            .args(["--edition=2024", "-Dwarnings"])
            .arg(project.0.join("main.rs"))
            .arg("-o")
            .arg(&exe)
            .output()
            .unwrap();
        assert!(
            build.status.success(),
            "{}",
            String::from_utf8_lossy(&build.stderr)
        );
        let native = Command::new(&exe).output().unwrap();
        assert!(
            native.status.success(),
            "{}",
            String::from_utf8_lossy(&native.stderr)
        );
        assert_eq!(String::from_utf8(native.stdout).unwrap(), expected);
    }
}

#[test]
fn layout_containers_and_reactive_props_match_the_interpreter() {
    tree_parity(
        "tree",
        r#"
View Main() {
    var n = 1
    var warm = false
    Column #[p: 4, gap: n * 2, align: center] {
        Text("n {n}")
        Button("+") => {
            n += 1
            warm = !warm
        }
        Row #[gap: 3, justify: between, pt: 2, pl: n, bg: 0x336699, radius: n + 1] {
            Text("a")
            Spacer #[grow: n]
            Box #[width: n * 10, height: 20, grow: 1, direction: row, mx: 5, bg: 0xCC112233] {
                Text("b")
            }
        }
        for item in ["x", "y"] key item {
            Row #[p: n, m: 1, mt: 7, basis: 12] {
                Text("{item}")
            }
        }
        when warm {
            Box #[p: 9, align: end] { Text("warm") }
        } else {
            Column #[height: 5.5, pl: 2] { Text("cold") }
        }
    }
}
"#,
    );
}

#[test]
fn unsupported_layout_properties_fail_strictly() {
    let project = Project::new("layout-reject");
    for (body, reason) in [
        (
            "Row #[wrap: true] { Text(\"a\") }",
            "unsupported native property",
        ),
        (
            "Box #[p: (1, 2)] { Text(\"a\") }",
            "unsupported native expression",
        ),
        ("Box #[align: sideways] { Text(\"a\") }", "start, center"),
        (
            "Box #[opacity: 0.5] { Text(\"a\") }",
            "unsupported native property",
        ),
        ("Box #[bg: 1.5] { Text(\"a\") }", "color"),
        ("Box #[gap: \"x\"] { Text(\"a\") }", "numeric"),
    ] {
        let source = format!("View Main() {{\n    Column {{ {body} }}\n}}");
        let output = project.emit("2026", &source);
        assert!(!output.status.success(), "{body}");
        assert_eq!(output.stdout, b"");
        let err = String::from_utf8_lossy(&output.stderr);
        assert!(
            err.contains("error[aot]") && err.contains(reason),
            "{body}: {err}"
        );
    }
}

/// RFC-0077 §7: a native build reads no preview, so a program with one emits
/// the same Rust as the program without it.
#[test]
fn a_preview_adds_nothing_to_the_native_build() {
    let with = Project::new("previews");
    let without = Project::new("no-previews");
    let preview = "\npreview \"high\" #[size: (200, 100)] { Main() }\n";
    let built = with.emit("2026", &format!("{SOURCE}{preview}"));
    let plain = without.emit("2026", SOURCE);
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    assert!(plain.status.success());
    assert_eq!(
        String::from_utf8_lossy(&built.stdout),
        String::from_utf8_lossy(&plain.stdout)
    );
}
