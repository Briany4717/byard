//! Compile the CLI output in isolation and compare the labels before and
//! after each action with a real interpreter frame.

mod compare;
mod equivalence;
mod harness;
mod picture;

use std::fs;
use std::process::Command;

use byard_compiler::interp::events::EventKind as Handled;
use byard_compiler::parser::ast::Member;
use harness::{Project, Session};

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

/// The labels of a program over `turns` frames. Before each one after the
/// first, the button in the second place of the root column runs its action,
/// or `taps` presses the buttons it names, counted from the top of the window.
fn interpreted(project: &Project, turns: usize, pointer: bool, taps: &[usize]) -> String {
    let program = project.program();
    let Some(Member::Element(column)) = program.views[0].body.last() else {
        panic!("missing column")
    };
    let Member::Element(button) = &column.children[1] else {
        panic!("missing button")
    };
    let mut session = Session::open(&program);
    let mut output = session.labels();
    for turn in 1..turns {
        if pointer {
            let target = taps.get(turn - 1).copied().unwrap_or(0);
            session.press(session.places(Handled::Tap)[target]);
        } else {
            let action = button.action.as_ref().unwrap();
            session.interp.eval_action(action).unwrap();
        }
        output.push_str(&session.labels());
    }
    session.assert_no_errors();
    output
}

const HOST: &str = r#"
mod native;
use native::{Key, Node, View};
fn main() {
    assert_eq!(native::SCHEMA, 22);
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
            Node::Text { label,row,.. } => {
                if let Some((site,Key::Str(key)))=row {keys.push((site,key.to_owned()));}
                println!("{label}");
            }
            Node::Button { label,action,.. } => {
                assert_eq!(action,0);
                println!("{label}");
            }
 _ => {}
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
        let expected = interpreted(&project, turns, pointer, taps);
        assert_eq!(project.printed(&result.stdout, host, edition), expected);
    }
}

#[test]
fn unsupported_views_fail_with_a_location_and_no_partial_module() {
    let project = Project::new("unsupported");
    let output = project.emit(
        "2026",
        "View Main() {\n    Column { Text(\"Hello\") #[light: 0.5] }\n}",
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
            SOURCE.replace("count += 1", "count = nowUtc().len"),
            "error[aot]",
        ),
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
fn compiled_editor_preserves_document_and_conditional_lists() {
    let project = Project::new("editor");
    let source = r#"
View Main() {
    var locked = false
    CodeEditor #[
        document: "main",
        width: 360, height: 160,
        size: 14, line_height: 20, read_only: locked,
        line_numbers: true, caret_shape: block,
        syntax: (keyword: 0xFF2200, string: 0x00AA33),
        rulers: [80, 100], place_lines: [1, 2],
        scrollbar_marks: (locked ? [] : ["found"]) + (locked ? ["error"] : []),
        wrap_lines: "edge",
        change(c) => locked = c.modified,
    ]
}
"#;
    for edition in ["2026", "2027"] {
        let output = project.emit(edition, source);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        project.run(&output.stdout, r#"
mod native;
use native::{Node, PlatformProp, View};
fn main() {
    assert_eq!(native::SCHEMA, 22);
    assert!(matches!(native::EDITION, "2026" | "2027"));
    let mut view = View::default();
    for mark in ["found","error"] {
    let mut change = None;
    view.visit(|node| if let Node::CodeEditor { document, line_height, values, events, .. } = node {
        change = events.iter().find(|(name,_)| *name == "change").map(|(_,id)|*id);
        assert_eq!(document, "main");
        assert_eq!(line_height, Some(20.));
        assert!(values.contains(&("scrollbar_marks", PlatformProp::List(vec![PlatformProp::Str(mark.into())]))));
        assert!(values.contains(&("place_lines", PlatformProp::List(vec![PlatformProp::Int(1),PlatformProp::Int(2)]))));
    });
    if mark == "found" {
        let payload = PlatformProp::Record(vec![("version".into(), PlatformProp::Int(1)),("modified".into(),PlatformProp::Bool(true))]);
        let update = view.act(change.unwrap(), &native::Details{reply:Some(&payload),..native::Details::default()}).unwrap();
        assert!(update.changed && update.overflow.is_none());
    }
    }
}
"#);
    }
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
    assert!(source.contains("APP.run("));
    assert!(!source.contains("byard_compiler"));
    let conflict = build(&["--emit-rust"]);
    assert!(!conflict.status.success());
    assert_eq!(conflict.stdout, b"");
    fs::write(
        file.as_path(),
        "View Main() { Text(\"unsupported.png\") #[light: 0.5] }",
    )
    .unwrap();
    let unsupported = build(&[]);
    assert!(!unsupported.status.success());
    assert_eq!(unsupported.stdout, b"");
    assert!(String::from_utf8_lossy(&unsupported.stderr).contains("error[aot]"));
    fs::write(
        file.as_path(),
        r#"View Main() { Grid #[columns: "repeat(0, 1fr)"] { Text("A") } }"#,
    )
    .unwrap();
    let invalid = build(&[]);
    assert!(!invalid.status.success());
    assert_eq!(invalid.stdout, b"");
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("invalid grid template"));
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
 _ => {}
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
 _ => {}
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
 _ => {}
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
    // String lists stay runtime-evaluated so Words catalogs can translate them.
    assert!(!rust.contains("static LIST_"));
    assert!(rust.contains("byld_tr("));
    drop(project);

    let host = r#"
pub mod native;
use native::{Key, Node, View};
fn main() {
    assert_eq!(native::SCHEMA, 22);
    let mut view = View::default();
    for turn in 0..4 {
        if turn != 0 {
            let update = view.tap(0).unwrap();
            assert_eq!(update.overflow.is_some(), turn == 2);
            assert!(update.changed);
        }
        let mut row_keys = Vec::new();
        view.visit(|node| match node {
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
 _ => {}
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
 _ => {}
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
 _ => {}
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
 _ => {}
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
 _ => {}
    });
    assert_eq!(lines[2], "a:1 hit:11");
    assert!(view.tap(0).unwrap().changed);
    lines.clear();
    view.visit(|node| match node {
        Node::Text { label, .. } | Node::Button { label, .. } => lines.push(format!("{label}")),
 _ => {}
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
        "type Loop = { next: Loop }\nView Main() { var items: List<Loop> = []\nColumn { Text(\"x\") } }",
        "recursive record",
    ),
    (
        "2027",
        "context Settings { dark: Bool = false }\nView Main() { var t: Settings = { dark: true }\nColumn { Text(\"x\") } }",
        "context and store",
    ),
    (
        "2027",
        "View Main() { var p = { x: 1, y: none }\nColumn { Text(\"{p.x}\") } }",
        "needs a `type`",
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
    assert_eq!(native::SCHEMA, 22);
    let mut view = View::default();
    for turn in 0..3 {
        if turn != 0 {
            assert!(view.tap(0).unwrap().changed);
        }
        let mut int_keys = Vec::new();
        view.visit(|node| match node {
            Node::Text { label, row, .. } => {
                if let Some((site, Key::Int(k))) = row {
                    int_keys.push((site, k));
                }
                println!("{label}");
            }
            Node::Button { label, .. } => println!("{label}"),
 _ => {}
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
 _ => {}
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
 _ => {}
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
 _ => {}
    });
    assert_eq!(lines[2], "[1, 2] | [11, 9, 20] | [false] | [false]");
    assert!(view.tap(0).unwrap().changed);
    lines.clear();
    view.visit(|node| match node {
        Node::Text { label, .. } | Node::Button { label, .. } => lines.push(format!("{label}")),
 _ => {}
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
    assert_eq!(native::SCHEMA, 22);
    let mut view = View::default();
    for turn in 0..4 {
        if turn != 0 {
            assert!(view.tap(0).unwrap().changed);
        }
        view.visit(|node| match node {
            Node::Text { label, .. } | Node::Button { label, .. } => println!("{label}"),
 _ => {}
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
            Node::Text { label, .. } | Node::Button { label, .. } => println!("{label}"),
 _ => {}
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
            Node::Text { label, .. } | Node::Button { label, .. } => println!("{label}"),
 _ => {}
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
    assert_eq!(native::SCHEMA, 22);
    let mut view = View::default();
    for turn in 0..3 {
        if turn != 0 {
            assert!(view.tap(0).unwrap().changed);
        }
        view.visit(|node| match node {
            Node::Text { label, .. } | Node::Button { label, .. } => println!("{label}"),
 _ => {}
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
    assert_eq!(native::SCHEMA, 22);
    assert_eq!(native::EDITION, std::env::args().nth(1).unwrap());
    let mut view = View::default();
    for turn in 0..3 {
        if turn > 0 {
            assert!(view.tap(0).unwrap().changed);
        }
        assert_eq!(view.state(), &[turn]);
        view.visit(|node| match node {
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
 _ => {}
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
    assert_eq!(native::SCHEMA, 22);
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
 _ => {}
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
            "View Main() { Column { for o in [1, 2] key o { for i in [1.0, 2.0] key i { Text(\"{o}:{i}\") } } } }",
            "error[aot]",
            "loop key must be a Str or Int",
        ),
        (
            "View Main() { Column { for o in [1, 2] key o { for i in [\"x\", \"x\"] key i { Text(\"{o}:{i}\") } } } }",
            "error[aot]",
            "duplicate row key",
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
    assert_eq!(native::SCHEMA, 22);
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
            Node::Text { label, .. } => println!("{label}"),
            Node::Button { label, action, .. } => { println!("{label}"); actions.push(action); }
            _ => {}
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
            Node::Text { label, .. } => println!("{label}"),
            Node::Button { label, action, .. } => {
                println!("{label}");
                actions.push(action);
            }
            _ => {}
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
            Node::Text { label, .. } => println!("{label}"),
            Node::Button { label, action, .. } => {
                println!("{label}");
                actions.push(action);
            }
            _ => {}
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
            Node::Text { label, .. } | Node::Button { label, .. } => println!("{label}"),
            _ => {}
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
            Node::Text { label, .. } => println!("{label}"),
            Node::Button { label, action, .. } => {
                println!("{label}");
                actions.push(action);
            }
            _ => {}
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

#[test]
fn layout_containers_and_reactive_props_match_the_interpreter() {
    compare::assert_equivalent(
        "tree",
        r#"
//# tap: +
//# tap: +
//# tap: +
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
fn button_paint_follows_state_and_keeps_an_explicit_zero_radius() {
    let source = include_str!("../equivalence/button_bg.byd");
    let host = r"
pub mod native;
use native::{Node, View};
fn main() {
    let mut view = View::default();
    let paint = |view: &View| {
        let mut result = None;
        view.visit(|node| if let Node::Button { props, .. } = node {
            result = Some((props.bg.unwrap(), props.radius));
        });
        result.unwrap()
    };
    let (green, rounded) = paint(&view);
    assert!(green[1] > green[2]);
    assert_eq!(rounded, [6.0; 4]);
    view.tap(0).unwrap();
    let (blue, square) = paint(&view);
    assert!(blue[2] > blue[1]);
    assert_eq!(square, [0.0; 4]);
}
";
    let project = Project::new("button-paint");
    for edition in ["2026", "2027"] {
        let module = project.emit(edition, source);
        assert!(
            module.status.success(),
            "{}",
            String::from_utf8_lossy(&module.stderr)
        );
        project.run(&module.stdout, host);
    }
}

#[test]
fn collapsed_headers_keep_their_fraction_for_actions_in_each_row() {
    let project = Project::new("header-actions");
    let source = r#"
View Main() {
    var saved = 0.0
    Column {
        for n in [1, 2] key n {
            ScrollView #[collapse_header: true, height: 160] {
                Box #[height: 120, tap => saved = scroll_fraction] {
                    Text("{scroll_fraction}")
                }
                Box #[height: 400] {}
            }
        }
        Text("{saved}")
    }
}
"#;
    let host = r#"
pub mod native;
use native::{Node, View};
fn main() {
    let mut view = View::default();
    let mut actions = Vec::new();
    let mut fractions = [0.25, 0.75].into_iter();
    view.visit(|node| match node {
        Node::Scroll { scroll_fraction: Some(value), .. } => *value = fractions.next().unwrap(),
        Node::Area(area) => actions.push(area.on[0].1),
        _ => {}
    });
    assert_eq!(actions.len(), 2);
    for (action, expected) in actions.into_iter().zip(["0.25", "0.75"]) {
        assert!(view.tap(action).is_some());
        let mut labels = Vec::new();
        let mut fractions = [0.25, 0.75].into_iter();
        view.visit(|node| match node {
            Node::Scroll { scroll_fraction: Some(value), .. } => *value = fractions.next().unwrap(),
            Node::Text { label, .. } => labels.push(label.to_string()),
            _ => {}
        });
        assert_eq!(labels, ["0.25", "0.75", expected]);
    }
}
"#;
    for edition in ["2026", "2027"] {
        let output = project.emit(edition, source);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        project.run(&output.stdout, host);
    }
}

#[test]
fn joined_backgrounds_fuse_emits_group_mode_3_and_runs() {
    let project = Project::new("joined-backgrounds-fuse");
    let source = r#"
View Main() {
    Column #[fuse: 24, gap: 6] {
        Box #[bg: 0xF3F1EC, border: 0xCFCABD, border_width: 1, p: (10, 16)] {
            Text("Now playing")
        }
        Box #[bg: 0xF3F1EC, width: 220, height: 80] {}
        Box #[bg: 0xE8A300, width: 44, height: 44, radius: 22] {}
    }
}
"#;
    let output = project.emit("2026", source);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let host = r"
pub mod native;
use native::{Node, View};
fn main() {
    let view = View::default();
    let mut fused = Vec::new();
    view.visit(|node| {
        if let Node::Open { props } = node
            && props.group_mode == 3
        {
            fused.push(props.group_param);
        }
    });
    assert_eq!(fused, vec![24.0]);
}
";
    project.run(&output.stdout, host);
}

#[test]
fn unsupported_layout_properties_fail_strictly() {
    let project = Project::new("layout-reject");
    for (body, reason) in [
        (
            "Box #[align: sideways] { Text(\"a\") }",
            "the words of this property",
        ),
        ("Box #[light: 0.5] { Text(\"a\") }", "expected a color"),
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

#[derive(Clone, Copy)]
enum TestInput<'a> {
    TapButton(usize),
    Type { field: usize, text: &'a str },
    Submit { field: usize },
    Toggle { idx: usize },
    Slide { slider: usize, ratio: f32 },
}

/// The labels of a program before the first step and after each.
fn interpreted_inputs(project: &Project, steps: &[TestInput<'_>]) -> String {
    let mut session = project.interpreted();
    let mut output = session.labels();
    for step in steps {
        match *step {
            TestInput::TapButton(index) | TestInput::Toggle { idx: index } => {
                session.press(session.places(Handled::Tap)[index]);
            }
            TestInput::Type { field, text } => {
                session.retype(session.places(Handled::TextInput)[field], text);
            }
            TestInput::Submit { field } => {
                session.submit(session.places(Handled::TextInput)[field]);
            }
            TestInput::Slide { slider, ratio } => {
                session.slide(session.places(Handled::PointerDrag)[slider], ratio);
            }
        }
        output.push_str(&session.labels());
    }
    session.assert_no_errors();
    output
}

fn parity_inputs(name: &str, source: &str, host: &str, steps: &[TestInput<'_>]) {
    let project = Project::new(name);
    for edition in ["2026", "2027"] {
        let result = project.emit(edition, source);
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let expected = interpreted_inputs(&project, steps);
        assert_eq!(project.printed(&result.stdout, host, edition), expected);
    }
}

#[test]
fn text_field_drives_text_filter_and_payload_handlers() {
    let source = r#"
View Main() {
    var query = ""
    var last = "none"
    var sent = "idle"
    let items = ["apple", "apricot", "banana"]
    Column {
        TextField #[bind: query, placeholder: "Filter", change(next) => last = next, submit(val) => sent = val]
        Text("q={query} last={last} sent={sent}")
        for item in items key item {
            when query == "" || item.contains(query) {
                Text("{item}")
            }
        }
    }
}
"#;
    let host = r#"
pub mod native;
use native::{Input, Node, View};
fn show(view: &View) -> Vec<usize> {
    let mut fields = Vec::new();
    view.visit(|node| match node {
        Node::Text { label, .. } => println!("{label}"),
        Node::TextField { value, placeholder, control, .. } => {
            fields.push(control);
            if value.is_empty() {
                println!("{placeholder}");
            } else {
                println!("{value}");
            }
        }
        _ => {}
    });
    fields
}
fn main() {
    assert_eq!(native::SCHEMA, 22);
    let mut view = View::default();
    let f = show(&view);
    assert_eq!(f.len(), 1);
    let u = view.input(Input::Text { control: f[0], value: "ap" }).unwrap();
    assert!(u.changed);
    let _ = show(&view);
    let u = view.input(Input::Text { control: f[0], value: "ap" }).unwrap();
    assert!(!u.changed);
    let _ = show(&view);
    let u = view.input(Input::Submit { control: f[0] }).unwrap();
    assert!(u.changed);
    let _ = show(&view);
    let u = view.input(Input::Text { control: f[0], value: "nan" }).unwrap();
    assert!(u.changed);
    let _ = show(&view);
}
"#;
    parity_inputs(
        "text-filter-payload",
        source,
        host,
        &[
            TestInput::Type {
                field: 0,
                text: "ap",
            },
            TestInput::Type {
                field: 0,
                text: "ap",
            },
            TestInput::Submit { field: 0 },
            TestInput::Type {
                field: 0,
                text: "nan",
            },
        ],
    );
}

#[test]
fn toggles_and_sliders_in_keyed_rows_follow_reordering() {
    let source = r#"
type RowItem = { id: Str, name: Str }
View Main() {
    var rows: List<RowItem> = [{ id: "a", name: "Alpha" }, { id: "b", name: "Beta" }]
    Column {
        Button("Swap") => rows = rows.reverse()
        for item in rows key item.id {
            RowControl(item.name)
        }
    }
}
View RowControl(label: Str) {
    var on = false
    var level = 0.0
    Row {
        Toggle #[bind: on]
        Slider #[bind: level, min: 0.0, max: 1.0, step: 0.25, width: 100]
        Text("{label}:{on}:{level}")
    }
}
"#;
    let host = r#"
pub mod native;
use native::{Input, Node, View};
fn show(view: &View) -> (Vec<usize>, Vec<usize>, Vec<usize>) {
    let mut buttons = Vec::new();
    let mut toggles = Vec::new();
    let mut sliders = Vec::new();
    view.visit(|node| match node {
        Node::Text { label, .. } => println!("{label}"),
        Node::Button { label, action, .. } => {
            println!("{label}");
            buttons.push(action);
        }
        Node::Toggle { control, .. } => toggles.push(control),
        Node::Slider { control, .. } => sliders.push(control),
        _ => {}
    });
    (buttons, toggles, sliders)
}
fn main() {
    let mut view = View::default();
    let (btns, togs, slds) = show(&view);
    assert!(view.input(Input::Toggle { control: togs[0] }).unwrap().changed);
    let _ = show(&view);
    assert!(view.input(Input::Slide { control: slds[0], value: 0.75 }).unwrap().changed);
    let _ = show(&view);
    assert!(view.tap(btns[0]).unwrap().changed);
    let (_, togs2, slds2) = show(&view);
    // Swapped order preserves each row's control ID and state.
    assert_eq!(togs2[1], togs[0]);
    assert_eq!(slds2[1], slds[0]);
    assert!(view.input(Input::Toggle { control: togs2[0] }).unwrap().changed);
    let _ = show(&view);
}
"#;
    parity_inputs(
        "keyed-row-controls",
        source,
        host,
        &[
            TestInput::Toggle { idx: 1 },
            TestInput::Slide {
                slider: 0,
                ratio: 0.75,
            },
            TestInput::TapButton(0),
            TestInput::Toggle { idx: 1 },
        ],
    );
}

#[test]
fn a_change_handler_writes_only_what_it_names_from_2027() {
    let source = r#"View Main() {
    var heard = 0.0
    var level = 0.2
    var flag = false
    Column {
        Slider #[value: level, change(v) => heard = v, width: 100]
        Toggle #[value: flag, change(v) => flag = v]
        Text("{level} {heard} {flag}")
    }
}
"#;
    let host = r#"
pub mod native;
use native::{Input, Node, View};
fn show(view: &View) {
    view.visit(|node| if let Node::Text { label, .. } = node { println!("{label}"); });
}
fn main() {
    let mut view = View::default();
    show(&view);
    view.input(Input::Slide { control: 0, value: 0.6 }).unwrap();
    show(&view);
    view.input(Input::Toggle { control: 1 }).unwrap();
    show(&view);
}
"#;
    let steps = [
        TestInput::Slide {
            slider: 0,
            ratio: 0.6,
        },
        TestInput::Toggle { idx: 0 },
    ];
    parity_inputs("external-control", source, host, &steps);

    let expression = source.replace("value: level,", "value: level + 0.0,");
    let project = Project::new("external-expression");
    let old = project.emit("2026", &expression);
    assert!(!old.status.success());
    let refused = String::from_utf8_lossy(&old.stderr);
    assert!(
        refused.contains("bind target must be writable"),
        "{refused}"
    );
    let new = project.emit("2027", &expression);
    assert!(
        new.status.success(),
        "{}",
        String::from_utf8_lossy(&new.stderr)
    );
    let expected = interpreted_inputs(&project, &steps);
    assert_eq!(project.printed(&new.stdout, host, "2027"), expected);
}

#[test]
fn slider_clamps_and_steps_matching_the_interpreter() {
    let source = r#"
View Main() {
    var stepped = 0.0
    var smooth = 0.0
    var heard = 0.0
    Column {
        Slider #[bind: stepped, change(v) => heard = v, min: 0.0, max: 1.0, step: 0.1, width: 100]
        Slider #[bind: smooth, min: 0.0, max: 1.0, width: 100]
        Text("{stepped} {smooth} {heard}")
    }
}
"#;
    let host = r#"
pub mod native;
use native::{Input, Node, View};
fn show(view: &View) -> Vec<usize> {
    let mut sliders = Vec::new();
    view.visit(|node| match node {
        Node::Text { label, .. } => println!("{label}"),
        Node::Slider { control, .. } => sliders.push(control),
        _ => {}
    });
    sliders
}
fn main() {
    let mut view = View::default();
    let s = show(&view);
    assert!(view.input(Input::Slide { control: s[0], value: 0.6 }).unwrap().changed);
    let _ = show(&view);
    assert!(view.input(Input::Slide { control: s[1], value: 0.37 }).unwrap().changed);
    let _ = show(&view);
    assert!(view.input(Input::Slide { control: s[0], value: 5.0 }).unwrap().changed);
    let _ = show(&view);
    assert!(view.input(Input::Slide { control: s[1], value: -2.0 }).unwrap().changed);
    let _ = show(&view);
}
"#;
    parity_inputs(
        "slider-clamp-step",
        source,
        host,
        &[
            TestInput::Slide {
                slider: 0,
                ratio: 0.6,
            },
            TestInput::Slide {
                slider: 1,
                ratio: 0.37,
            },
            TestInput::Slide {
                slider: 0,
                ratio: 1.0,
            },
            TestInput::Slide {
                slider: 1,
                ratio: 0.0,
            },
        ],
    );
}

#[test]
fn hidden_when_ignores_stale_control_inputs_and_preserves_state() {
    let source = r#"
View Main() {
    var open = true
    Column {
        Button("Toggle") => open = !open
        when open {
            NotePanel()
        }
    }
}
View NotePanel() {
    var note = ""
    var checked = false
    Column {
        TextField #[bind: note, placeholder: "Note"]
        Checkbox #[bind: checked]
        Text("note={note} checked={checked}")
    }
}
"#;
    let host = r#"
pub mod native;
use native::{Input, Node, View};
fn collect(view: &View) -> (usize, Option<(usize, usize)>) {
    let mut btn = 0;
    let mut field = None;
    let mut check = None;
    view.visit(|node| match node {
        Node::Text { label, .. } => println!("{label}"),
        Node::Button { label, action, .. } => {
            println!("{label}");
            btn = action;
        }
        Node::TextField { value, placeholder, control, .. } => {
            if value.is_empty() {
                println!("{placeholder}");
            } else {
                println!("{value}");
            }
            field = Some(control);
        }
        Node::Checkbox { control, .. } => check = Some(control),
        _ => {}
    });
    (btn, field.zip(check))
}
fn main() {
    let mut view = View::default();
    let (btn, pair) = collect(&view);
    let (field, check) = pair.unwrap();
    assert!(view.input(Input::Text { control: field, value: "saved" }).unwrap().changed);
    let _ = collect(&view);
    assert!(view.input(Input::Toggle { control: check }).unwrap().changed);
    let _ = collect(&view);
    assert!(view.tap(btn).unwrap().changed);
    // Inputs to hidden controls must be ignored.
    assert!(view.input(Input::Text { control: field, value: "stale" }).is_none());
    assert!(view.input(Input::Toggle { control: check }).is_none());
    let _ = collect(&view);
    assert!(view.tap(btn).unwrap().changed);
    let _ = collect(&view);
}
"#;
    parity_inputs(
        "hidden-when-controls",
        source,
        host,
        &[
            TestInput::Type {
                field: 0,
                text: "saved",
            },
            TestInput::Toggle { idx: 1 },
            TestInput::TapButton(0),
            TestInput::TapButton(0),
        ],
    );
}

#[test]
fn record_field_and_component_bind_params_and_int_sliders_compile() {
    let project = Project::new("record-bind-controls");
    let source = r#"
type Form = { name: Str, on: Bool, count: Int }
View Main() {
    var form: Form = { name: "hi", on: false, count: 2 }
    var shared = ""
    Column {
        TextField #[bind: form.name]
        Toggle #[bind: form.on]
        Slider #[bind: form.count, min: 0, max: 10, step: 1]
        Child(bind value: shared)
        Text("{form.name}|{form.on}|{form.count}|{shared}")
    }
}
View Child(bind value: Str) {
    TextField #[bind: value]
}
"#;
    let output = project.emit("2026", source);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let host = r#"
pub mod native;
use native::{Input, Node, View};
fn main() {
    let mut view = View::default();
    let mut fields = Vec::new();
    let mut toggle = None;
    let mut slider = None;
    let mut summary = String::new();
    view.visit(|node| match node {
        Node::TextField { control, .. } => fields.push(control),
        Node::Toggle { control, .. } => toggle = Some(control),
        Node::Slider { control, .. } => slider = Some(control),
        Node::Text { label, .. } => summary = format!("{label}"),
        _ => {}
    });
    assert_eq!(summary, "hi|false|2|");
    assert!(view.input(Input::Text { control: fields[0], value: "ok" }).unwrap().changed);
    assert!(view.input(Input::Toggle { control: toggle.unwrap() }).unwrap().changed);
    assert!(view.input(Input::Slide { control: slider.unwrap(), value: 99.0 }).unwrap().changed);
    assert!(view.input(Input::Text { control: fields[1], value: "sub" }).unwrap().changed);
    view.visit(|node| {
        if let Node::Text { label, .. } = node {
            summary = format!("{label}");
        }
    });
    assert_eq!(summary, "ok|true|10|sub");
}
"#;
    fs::write(project.0.join("native.rs"), output.stdout).unwrap();
    fs::write(project.0.join("main.rs"), host).unwrap();
    let exe = project.0.join("record-bind-controls");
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
    let run = Command::new(&exe).output().unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn unsupported_controls_and_invalid_binds_fail_strictly() {
    let project = Project::new("controls-reject");
    for (source, reason) in [
        ("View Main() { Column { CodeEditor #[] } }", "error[aot]"),
        (
            "View Main() { var s = \"a\"\n Column { RadioButton #[bind: s] } }",
            "error[aot]",
        ),
        (
            "View Main() { let s = \"\"\n Column { TextField #[bind: s] } }",
            "bind",
        ),
        (
            "View Main() { var xs = [\"\"]\n Column { TextField #[bind: xs[0]] } }",
            "bind target",
        ),
        (
            "View Main() { var a = \"\"\n var b = \"\"\n Column { TextField #[bind: a, value: b] } }",
            "duplicate bind",
        ),
        (
            "View Main() { var n = 0\n Column { Toggle #[bind: n] } }",
            "Bool",
        ),
        (
            "View Main() { var s = \"\"\n Column { Slider #[bind: s] } }",
            "Int or Float",
        ),
        (
            "View Main() { var on = false\n Column { Toggle #[bind: on, drag_out: { kind: .text, value: \"tab\" }] } }",
            "unsupported native property",
        ),
        (
            "View Main() { Text(\"a\") #[weight: bold, variations: (wght: 300)] }",
            "both set the weight",
        ),
    ] {
        let output = project.emit("2026", source);
        assert!(!output.status.success(), "{source}");
        assert_eq!(output.stdout, b"");
        let err = String::from_utf8_lossy(&output.stderr);
        assert!(err.contains(reason), "{source}: {err}");
    }
}

#[derive(Clone, Copy)]
enum EffectStep {
    Tap(usize),
    Advance(u64),
}

/// The labels of a program before the first step and after each, its timers
/// following the steps' own clock.
fn interpreted_effects(
    project: &Project,
    wall_clock: Option<&str>,
    steps: &[EffectStep],
) -> String {
    let mut session = project.interpreted();
    if let Some(iso) = wall_clock {
        session.interp.set_wall_clock(iso).unwrap();
    }
    let mut output = session.labels();
    for step in steps {
        match *step {
            EffectStep::Tap(index) => session.press(session.places(Handled::Tap)[index]),
            EffectStep::Advance(ms) => session.advance(ms),
        }
        output.push_str(&session.labels());
    }
    session.assert_no_errors();
    output
}

fn parity_effects(
    name: &str,
    source: &str,
    wall_clock: Option<&str>,
    steps: &[EffectStep],
    extra_checks: &str,
) {
    let project = Project::new(name);
    let mut script = String::new();
    for step in steps {
        match *step {
            EffectStep::Tap(idx) => {
                use std::fmt::Write as _;
                let _ = writeln!(
                    script,
                    "let btns = buttons(&view); let _ = view.tap(btns[{idx}]);"
                );
            }
            EffectStep::Advance(ms) => {
                use std::fmt::Write as _;
                let _ = writeln!(script, "let _ = view.advance({ms});");
            }
        }
        script.push_str("let _ = collect(&view);\n");
    }
    let init = if let Some(iso) = wall_clock {
        format!("View::with_wall_clock({iso:?}).unwrap()")
    } else {
        "View::default()".to_owned()
    };
    let host = format!(
        r#"
pub mod native;
use native::{{Node, View}};
fn collect(view: &View) -> Vec<usize> {{
    let mut buttons = Vec::new();
    view.visit(|node| match node {{
        Node::Text {{ label, .. }} => println!("{{label}}"),
        Node::Button {{ label, action, .. }} => {{
            buttons.push(action);
            println!("{{label}}");
        }}
        _ => {{}}
    }});
    buttons
}}
#[allow(dead_code)]
fn buttons(view: &View) -> Vec<usize> {{
    let mut out = Vec::new();
    view.visit(|node| {{
        if let Node::Button {{ action, .. }} = node {{
            out.push(action);
        }}
    }});
    out
}}
fn main() {{
    assert_eq!(native::SCHEMA, 22);
    let mut view = {init};
    let _ = collect(&view);
    {script}
    {extra_checks}
}}
"#
    );
    for edition in ["2026", "2027"] {
        let result = project.emit(edition, source);
        assert!(
            result.status.success(),
            "{name} ({edition}): {}",
            String::from_utf8_lossy(&result.stderr)
        );
        let expected = interpreted_effects(&project, wall_clock, steps);
        assert_eq!(
            project.printed(&result.stdout, &host, edition),
            expected,
            "{name} ({edition}) parity mismatch"
        );
    }
}

#[test]
fn lifecycle_order_in_nested_components_when_and_keyed_rows() {
    let source = r#"
type Item = { id: Str, val: Int }
View Main() {
    var show = false
    var items: List<Item> = [{ id: "a", val: 1 }, { id: "b", val: 2 }]
    var log = ""
    on mount => {
        log = log + "M0,"
        show = true
    }
    when show {
        on mount => log = log + "Mw,"
        on unmount => log = log + "Uw,"
        Child(bind log: log)
    }
    Column {
        Text("{log}")
        Button("Toggle") => show = !show
        Button("Reorder") => items = [{ id: "b", val: 2 }, { id: "a", val: 1 }]
        Button("DropB") => items = [{ id: "a", val: 1 }]
        Button("ReAddB") => items = [{ id: "a", val: 1 }, { id: "b", val: 3 }]
        for i, item in items key item.id {
            RowItem(item: item, idx: i, bind log: log)
        }
    }
}
View RowItem(item: Item, idx: Int, bind log: Str) {
    var local = item.val * 10
    on mount => log = log + "MR{item.id}:{idx}:{local},"
    on unmount => log = log + "UR{item.id}:{idx}:{local},"
    Text("{item.id}={local}")
}
View Child(bind log: Str) {
    on mount => log = log + "Mc,"
    on unmount => log = log + "Uc,"
    Text("child")
}
"#;
    parity_effects(
        "lifecycle-order",
        source,
        None,
        &[
            EffectStep::Tap(1), // Reorder: no mount/unmount
            EffectStep::Tap(2), // DropB: unmount b with its index/state
            EffectStep::Tap(0), // Toggle off: unmount when & child
            EffectStep::Tap(0), // Toggle on: mount when & child again
            EffectStep::Tap(3), // ReAddB: fresh mount b with val=3
        ],
        "",
    );
}

#[test]
fn timer_in_when_cancels_on_close_and_restarts_on_reopen() {
    let source = r#"
View Main() {
    var open = true
    var delay = 200
    var ticks = 0
    when open {
        every delay * 1ms => ticks += 1
        Text("open")
    } else {
        Text("closed")
    }
    Column {
        Text("ticks={ticks} delay={delay}")
        Button("Close") => open = false
        Button("Reopen") => {
            delay = 500
            open = true
        }
    }
}
"#;
    parity_effects(
        "timer-when-cancel",
        source,
        None,
        &[
            EffectStep::Advance(100),
            EffectStep::Tap(0), // Close before 200ms tick
            EffectStep::Advance(250),
            EffectStep::Advance(400),
            EffectStep::Tap(1), // Reopen at 400ms with delay=500 -> due at 900ms
            EffectStep::Advance(899),
            EffectStep::Advance(900),
        ],
        "assert_eq!(view.next_wake(), Some(1400));",
    );
}

#[test]
fn timers_in_keyed_rows_survive_move_and_stop_on_remove() {
    let source = r#"
type RowItem = { id: Str, period: Int }
View Main() {
    var rows: List<RowItem> = [{ id: "a", period: 300 }, { id: "b", period: 200 }]
    var log = ""
    Column {
        Text("{log}")
        Button("Move") => rows = [{ id: "b", period: 200 }, { id: "a", period: 300 }]
        Button("DropB") => rows = [{ id: "a", period: 300 }]
        for item in rows key item.id {
            every item.period * 1ms => log = log + "{item.id},"
            Text("{item.id}")
        }
    }
}
"#;
    parity_effects(
        "timer-keyed-rows",
        source,
        None,
        &[
            EffectStep::Advance(100),
            EffectStep::Tap(0),       // Move: keep both deadlines (b=200, a=300)
            EffectStep::Advance(200), // b fires, next b=400
            EffectStep::Tap(1),       // DropB: cancel b
            EffectStep::Advance(300), // a fires, next a=600
            EffectStep::Advance(500), // b must not fire
            EffectStep::Advance(600), // a fires again
        ],
        "assert_eq!(view.next_wake(), Some(900));",
    );
}

#[test]
fn simultaneous_timers_and_large_advance_drift() {
    let source = r#"
View Main() {
    var log = ""
    var n = 0
    every 100ms => {
        n += 1
        log = log + "e{n},"
    }
    after 100ms => log = log + "a,"
    Column {
        Text("{log}")
    }
}
"#;
    parity_effects(
        "timer-simul-drift",
        source,
        None,
        &[
            EffectStep::Advance(100), // both fire in arm order
            EffectStep::Advance(550), // large advance: fires ONCE, drifts to 650
            EffectStep::Advance(649), // not due yet
            EffectStep::Advance(650), // fires again, next 750
        ],
        "assert_eq!(view.next_wake(), Some(750));",
    );
}

#[test]
fn after_removing_own_scope_and_timer_starting_another() {
    let source = r#"
View Main() {
    var stage = 0
    var log = ""
    when stage == 0 {
        after 150ms => {
            log = log + "s0,"
            stage = 1
        }
        on unmount => log = log + "u0,"
    }
    when stage == 1 {
        after 250ms => {
            log = log + "s1,"
            stage = 2
        }
        on unmount => log = log + "u1,"
    }
    Column {
        Text("stage={stage} log={log}")
    }
}
"#;
    parity_effects(
        "timer-chain-self-remove",
        source,
        None,
        &[
            EffectStep::Advance(149),
            EffectStep::Advance(150), // s0 fires, unmounts stage 0, mounts stage 1 (due 400)
            EffectStep::Advance(399),
            EffectStep::Advance(400), // s1 fires, unmounts stage 1, no timers left
            EffectStep::Advance(1000),
        ],
        "assert_eq!(view.next_wake(), None);",
    );
}

#[test]
fn dynamic_zero_duration_timer_is_never_armed() {
    let source = r#"
View Main() {
    var delay = 0
    var n = 0
    every delay * 1ms => n += 1
    Column {
        Text("n={n}")
    }
}
"#;
    parity_effects(
        "timer-dyn-zero",
        source,
        None,
        &[EffectStep::Advance(1000)],
        "assert_eq!(view.next_wake(), None);",
    );
}

#[test]
fn now_in_mount_every_and_button_matches_fixed_clock() {
    let source = r#"
View Main() {
    var mounted = ""
    var ticked = ""
    var clicked = ""
    on mount => mounted = now()
    every 1s => ticked = now()
    Column {
        Text("m={mounted} t={ticked} c={clicked}")
        Button("Stamp") => clicked = now()
    }
}
"#;
    parity_effects(
        "clock-now",
        source,
        Some("2026-11-05T09:00:00"),
        &[
            EffectStep::Advance(1000),
            EffectStep::Advance(3500),
            EffectStep::Tap(0),
            EffectStep::Advance(4500),
        ],
        "assert_eq!(view.next_wake(), Some(5500));",
    );
}

#[test]
fn unsupported_members_and_clock_uses_fail_strictly() {
    let project = Project::new("effects-reject");
    let aot_cases = [
        // Controller inject / call (Http, Store)
        "View Main() {\n inject Store as s\n var x = \"\"\n Button(\"Go\") => s.get(\"k\") ok r => x = \"ok\"\n Column { Text(\"{x}\") }\n}",
        // Recursive data needs a recursive decoder, not inline expansion.
        r#"type Tree = { value: Int, kids: List<Tree> }
View Main() {
    inject Json as json
    var n = 0
    on mount => { json.parse("null") ok v => { n = (v as Tree).value } }
    Text("{n}")
}"#,
        // Controller stream
        "View Main() {\n inject Page as page\n var title = \"\"\n on mount => {\n page.events() each e => title = e\n }\n Column { Text(\"{title}\") }\n}",
        // Unsupported navigation properties
        "View Main() {\n NavStack #[path: \"/a\"] {\n route \"/a\" { Text(\"a\") }\n }\n}",
        // What leaves and has to be kept row by row, value by value or screen by screen
        "View Main() {\n var x: Int? = 1\n Column {\n when let y = x {\n Box {\n on leave { opacity: 0.0 }\n Text(\"{y}\")\n }\n }\n }\n}",
        // nowUtc()
        "View Main() {\n var t = \"\"\n on mount => t = nowUtc()\n Column { Text(\"{t}\") }\n}",
    ];
    for source in aot_cases {
        let output = project.emit("2026", source);
        assert!(!output.status.success(), "expected failure for:\n{source}");
        assert_eq!(output.stdout, b"", "unexpected stdout for:\n{source}");
        let err = String::from_utf8_lossy(&output.stderr);
        assert!(
            err.contains("error[aot]"),
            "expected error[aot] for:\n{source}\ngot:\n{err}"
        );
    }
    let checker_cases = [
        // Zero literal timers
        (
            "View Main() {\n var n = 0\n every 0ms => n += 1\n Column { Text(\"{n}\") }\n}",
            "0ms",
        ),
        (
            "View Main() {\n var n = 0\n after 0ms => n += 1\n Column { Text(\"{n}\") }\n}",
            "0ms",
        ),
        // now() outside actions
        (
            "View Main() {\n let t = now()\n Column { Text(\"{t}\") }\n}",
            "error[aot]",
        ),
        (
            "View Main() {\n var t = now()\n Column { Text(\"{t}\") }\n}",
            "error[aot]",
        ),
        (
            "View Main() {\n Column { Text(\"{now()}\") }\n}",
            "error[aot]",
        ),
        (
            "fn stamp() -> Str => now()\nView Main() {\n Column { Text(\"{stamp()}\") }\n}",
            "ImpureFunction",
        ),
    ];
    for (source, expected) in checker_cases {
        let output = project.emit("2026", source);
        assert!(!output.status.success(), "expected failure for:\n{source}");
        assert_eq!(output.stdout, b"", "unexpected stdout for:\n{source}");
        let err = String::from_utf8_lossy(&output.stderr);
        assert!(
            err.contains(expected),
            "expected {expected} for:\n{source}\ngot:\n{err}"
        );
    }
}

#[test]
fn a_bound_name_hides_the_package_of_its_name() {
    let project = Project::new("bound-package");
    fs::create_dir(project.0.join("kit")).unwrap();
    fs::write(
        project.0.join("kit/byard.toml"),
        "[package]\nname = \"kit\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    fs::write(project.0.join("kit/lib.byd"), "let gap = 424242\n").unwrap();
    fs::write(
        project.0.join("byard.toml"),
        "[project]\nname = \"counter\"\nentry = \"main.byd\"\n\n[dependencies]\nkit = { path = \"kit\" }\n",
    )
    .unwrap();
    fs::write(
        project.0.join("main.byd"),
        r#"use kit
type Item = { gap: Int }
View Main() {
    var items = [{ gap: 5 }]
    Column {
        for kit in items key kit.gap { Text("{kit.gap}") }
        Text("{items.map(kit => kit.gap).sum()}")
        Button("Go") => items = []
    }
}
"#,
    )
    .unwrap();
    assert_eq!(interpreted(&project, 1, false, &[]), "5\n5\nGo\n");
    let output = Command::new(env!("CARGO_BIN_EXE_byard-cli"))
        .args(["build", "--emit-rust"])
        .arg(&project.0)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    let module = String::from_utf8_lossy(&output.stdout);
    assert!(!module.contains("424242"), "{module}");
}

/// Prints every label of three turns, and presses the first button between
/// them.
const LABELS_HOST: &str = r#"
pub mod native;
use native::{Node, View};
fn main() {
    let mut view = View::default();
    for turn in 0..3 {
        if turn != 0 { assert!(view.tap(0).unwrap().changed); }
        view.visit(|node| if let Node::Text { label, .. } | Node::Button { label, .. } = node {
            println!("{label}");
        });
    }
}
"#;

const LAMBDA_KINDS: &str = r#"
enum Mood { calm, happy, angry }
enum Load { idle, failed(message: Str, code: Int) }
type Item = { id: Int, name: Str, price: Float, mood: Mood }
let LIMIT = 2
let NAMES = ["x", "yy", "zzz"]
fn double(x: Int) -> Int => x * 2
fn longer(s: Str, part: Str) -> Bool => s.contains(part)
View Main() {
    var n = 1
    var xs = [3, 1, 2, 3]
    var fs: List<Float> = [2.5, 1.0, 4.25]
    var bs = [true, false, true]
    var ss = ["pear", "fig", "apple"]
    var ms: List<Mood> = [Mood.happy, Mood.calm, Mood.angry]
    var ls: List<Load> = [Load.idle, Load.failed(message: "off", code: 3)]
    var os: List<Int?> = [1, false ? 2 : none, 3]
    var items: List<Item> = [{ id: 1, name: "b", price: 2.5, mood: Mood.happy }, { id: 2, name: "a", price: 1.5, mood: Mood.calm }]
    Column {
        Text("{n}")
        Button("Go") => { n += 1
            xs = xs.map(x => x + n)
            items = items.map(i => i.id == 1 ? { ..i, price: i.price + 1.0 } : i)
            ss = ss.filter(s => s != "fig").push("kiwi")
            ms = ms.sortBy(m => m)
            os = os.map(o => (o ?? n) + 1)
        }
        Text("int {xs.map(x => x * 2)} {xs.map(x => x + n).sum()} {xs.filter(x => x > LIMIT).len} {xs.map(x => double(x)).join(\"-\")}")
        Text("float {fs.map(x => x * 2.0).join(\"-\")} {fs.filter(x => x > 2.0).sum()} {fs.sortBy(x => 0.0 - x).join(\"-\")} {xs.map(x => x * 0.5).sum()} {xs.map(x => x.toFloat() / 2).join(\"/\")}")
        Text("bool {bs.map(b => !b).join(\"-\")} {bs.filter(b => b).len} {bs.any(b => b)} {bs.all(b => b)} {bs.count(b => b)} {bs.sortBy(b => b).join(\"-\")}")
        Text("str {ss.map(s => s + \"!\").join(\"-\")} {ss.filter(s => longer(s, \"e\")).join(\"-\")} {ss.sortBy(s => s).join(\"-\")} {ss.sortBy(s => s.contains(\"p\") ? 1 : 0).join(\"-\")} {ss.map(s => s.contains(\"a\") ? 1 : 0).sum()}")
        Text("enum {ms.map(m => m == Mood.happy ? 1 : 0).sum()} {ms.filter(m => m != Mood.calm).len} {ms.map(m => m).len} {ms.sortBy(m => m).map(m => match m { .calm => \"c\", .happy => \"h\", .angry => \"a\" }).join(\"-\")} {xs.map(x => x > 2 ? Mood.happy : Mood.calm).count(m => m == Mood.calm)}")
        Text("load {ls.map(l => match l { .idle => \"idle\", .failed(m, c) => \"{m} {c + n}\" }).join(\"-\")} {ls.count(l => l == Load.idle)}")
        Text("opt {os.map(o => o ?? 9).sum()} {os.filter((o: Int?) => o != none).len} {os.map(o => o)} {xs.map(x => x > 2 ? x : none).filter((o: Int?) => o == none).len}")
        Text("rec {items.map(i => i.name).join(\"-\")} {items.map(i => i.price).sum()} {items.filter(i => i.mood == Mood.calm).map(i => i.name).join(\"-\")} {items.sortBy(i => i.name).map(i => i.id).join(\"-\")} {items.sortBy(i => i.price).map(i => i.id).join(\"-\")}")
        Text("made {xs.map(x => { id: x, name: \"n{x}\", price: 1.5, mood: Mood.calm }).map(i => i.name).join(\"-\")}")
        Text("find {xs.find(x => x > 2) ?? 0} {xs.find(x => x > 100) ?? 0} {ss.find(s => s.contains(\"l\")) ?? \"none\"} {ss.find(s => s == \"zz\") ?? \"-\"} {items.find(i => i.id == 2)?.name ?? \"?\"}")
        Text("find {fs.find(x => x > 2.6) ?? 0.0} {bs.find(b => !b) ?? true} {ms.find(m => m != Mood.calm) == Mood.happy} {os.find((o: Int?) => o != none) ?? 0} {ls.filter(l => l != Load.idle).find(l => true) == Load.idle}")
        Text("fold {xs.reduce(0, (acc, x) => acc + x)} {ss.reduce(\"\", (acc, s) => acc + s)} {xs.reduce(1.0, (acc, x) => acc * x)} {bs.reduce(true, (acc, b) => acc && b)} {xs.reduce(n, (a, x) => a > x ? a : x)}")
        Text("flat {xs.flatMap(x => [x, x * 10]).join(\"-\")} {ss.flatMap(s => [s, s + \"!\"]).join(\"-\")} {xs.flatMap(x => x + 1).join(\"-\")} {xs.flatMap(x => NAMES).len}")
        Text("nest {xs.map(x => xs.filter(y => y < x).len).join(\"-\")} {NAMES.map(a => ss.map(b => a + b).join(\"+\")).join(\"|\")} {xs.map(x => [10, 20].map(x => x + 1).sum()).join(\"-\")}")
        Text("const {NAMES.map(s => s + s).join(\"-\")} {NAMES.filter(s => s > \"x\").join(\"-\")} {[1, 2, 3].map(x => x + LIMIT).join(\"-\")}")
    }
}
"#;

#[test]
fn lambda_list_methods_match_over_every_element_kind() {
    parity("lambda-kinds", LAMBDA_KINDS, LABELS_HOST);
}

const LAMBDA_PLACES: &str = r#"
type Todo = { id: Int, title: Str, done: Bool, tags: List<Str> }
let BIG = 9223372036854775807
fn doubled(xs: List<Int>) -> List<Int> => xs.map(x => x * 2)
fn total(xs: List<Int>, from: Int) -> Int => xs.filter(x => x >= from).reduce(0, (acc, x) => acc + x)
fn titles(todos: List<Todo>) -> Str => todos.map(t => t.title).join("+")
fn pick(todos: List<Todo>, id: Int) -> Todo? => todos.find(t => t.id == id)
View Main() {
    var n = 0
    var x = 100
    var xs = [3, 1, 2]
    var todos: List<Todo> = [
        { id: 1, title: "a", done: false, tags: ["x", "y"] },
        { id: 2, title: "b", done: true, tags: [] },
        { id: 3, title: "c", done: false, tags: ["z"] }
    ]
    let open = todos.filter(t => !t.done)
    Column {
        Text("{n}")
        Button("Go") => {
            let step = n + 1
            n = step
            xs = xs.map(v => v + step).filter(v => v % 2 == 0 || v > 3).push(step)
            todos = todos.map(t => t.id == step ? { ..t, done: !t.done, tags: t.tags.push("{step}") } : t)
            if xs.any(v => v == 4) { x = xs.count(v => v > 2) }
        }
        Text("shadow {xs.map(x => x + 1).join(\"-\")} {x} {xs.map(n => n).sum()} {n}")
        Text("{doubled(xs).join(\"-\")} {total(xs.map(v => v * 3), 6)} {titles(open)} {pick(todos, 2)?.title ?? \"none\"} {titles(todos.filter(t => t.done))}")
        Text("chain {xs.filter(v => v > 1).map(v => v * 10).len} {xs.filter(v => v > 1).map(v => v * 10).filter(v => v < 40).first() ?? 0} {xs.map(v => v * 2)[1]} {xs.map(v => v * 2)[50]}")
        when open.len > 1 && open.all(t => t.id > 0) { Text("many {open.len}") } else { Text("few {open.len}") }
        when xs.any(v => v > 3) { Text("some big") }
        for t in todos.filter(t => !t.done).sortBy(t => 0 - t.id) key t.id {
            TodoRow(t, factor: t.tags.count(g => g != "x"), all: xs.map(v => v + t.id))
        }
        for i, v in xs.map(v => v * 100 + v) key v { Text("{i}={v}") }
        for t in todos key t.id {
            for g in t.tags.map(g => g + t.title) key g { Text("tag {g} {t.tags.filter(o => o + t.title == g).len}") }
        }
        Count("done", n: todos.filter(t => t.done).len)
        Text("fault {xs.map(v => v + BIG).join(\"/\")} {xs.map(v => v * BIG).sum()} {xs.map(v => v / 0).join(\"/\")} {xs.map(v => v % 0).sum()} {xs.map(v => xs[v] ?? -1).join(\"/\")} {xs.reduce(BIG, (a, v) => a + v)} {xs.map(v => BIG).sum()} {xs.map(v => 0 - BIG - 2).sum()}")
        Text("nest {xs.map(a => xs.map(b => a * b + n).filter(b => b > a).len).join(\"-\")} {xs.map(x => xs.reduce(x, (x, y) => x * 2 + y)).join(\"-\")} {todos.map(t => t.tags.map(g => \"{t.id}{g}{n}\").join(\"\")).join(\",\")}")
        Text("empty {xs.filter(v => v > 1000).map(v => v * 2).sum()} {xs.filter(v => v > 1000).all(v => v > 1)} {xs.filter(v => v > 1000).any(v => v > 1)} {xs.filter(v => v > 1000).max() ?? 7} {xs.filter(v => v > 1000).reduce(5, (a, v) => a + v)}")
        Text("text {todos.map(t => t.done ? \"[x]\" : \"[ ]\").join(\"\")} {xs.map(v => \"{v:05}\").join(\"|\")}")
        Text(xs.map(v => "{v}").join(", "))
    }
}
View TodoRow(todo: Todo, factor: Int, all: List<Int>) {
    var seen = 1
    Text("row {todo.title} {todo.tags.filter(t => t != \"x\").len} {all.map(a => a * factor + seen).sum()}")
}
View Count(label: Str, n: Int) { Text("{label}:{n}") }
"#;

#[test]
fn lambda_list_methods_match_in_text_conditions_loops_and_arguments() {
    parity("lambda-places", LAMBDA_PLACES, LABELS_HOST);
}

const LAMBDA_ACTIONS: &str = r#"
type Item = { id: Int, count: Int, tags: List<Str> }
enum Mood { calm, happy }
let MAX = 9223372036854775807
View Main() {
    var n = 0
    var total = 0
    var xs = [3, 1, 2]
    var fs: List<Float> = [3, 1.5]
    var ys: List<Float> = []
    var picked: Int? = none
    var best: Item? = none
    var moods: List<Mood> = [Mood.calm]
    var log = ""
    var items: List<Item> = [{ id: 1, count: 0, tags: ["a"] }, { id: 2, count: 5, tags: [] }]
    var seeded = [1, 2, 3].map(x => x * x).sum()
    let avg: Float = fs.reduce(0, (a, f) => a + f)
    let t: Float = fs.find(f => f > 2.0) ?? 0
    let kept = fs.reduce(0.0, (a, f) => a + f)
    Column {
        Text("{n}")
        Button("Go") => {
            n += xs.filter(x => x > 1).len
            total += xs.map(x => x + MAX).sum()
            let big = xs.filter(x => x >= 2)
            xs[xs.count(x => x > 1)] = 5
            xs[0] = xs.reduce(0, (a, b) => a + b)
            items[0].count = items.map(i => i.count).sum() + 1
            items = items.map(i => { ..i, tags: i.tags.map(t => t + "!").push("n") })
            items = items.push({ id: (items.map(i => i.id).max() ?? 0) + 1, count: big.len, tags: big.map(b => "{b}") })
            picked = xs.find(x => x == 5)
            best = items.sortBy(i => 0 - i.count).first()
            moods = xs.map(x => x > 2 ? Mood.happy : Mood.calm)
            ys = xs.map(x => x)
            fs = fs.map(f => f * 2).push(n)
            if xs.any(x => x == 5) && !items.all(i => i.count > 100) {
                log = xs.map(x => "{x}").join(",") + "/" + log
            } else { log = "no" }
        }
        Text("{n} {total} {xs.map(x => \"{x}\").join(\" \")} {picked ?? -1} {best?.id ?? -1} {seeded} {log}")
        Text("{items.map(i => \"{i.id}:{i.count}:{i.tags.join(\"|\")}\").join(\" \")} {moods.count(m => m == Mood.happy)}")
        Text("{avg / 2} {t / 2} {kept / 2} {ys.map(y => y / 2).join(\" \")} {fs.map(f => f / 2).join(\" \")}")
        when let b = items.find(i => i.count > 2) { Text("found {b.id} {b.tags.map(t => t + \"{b.id}\").join(\"\")}") }
        for i, it in items.filter(i => i.count > 0) key it.id {
            Text("{i} {it.id} {it.tags.any(t => t == \"5\")}")
            Editor(i, bind rows: items)
        }
        Panel2(values: xs.filter(x => x > 1), f: xs.map(x => x * 0.5).sum())
    }
}
View Editor(i: Int, bind rows: List<Item>) {
    var opened = rows.filter(r => r.count > 1).len
    on mount => opened += rows.map(r => r.id).sum()
    Text("ed {i} {opened} {rows.filter(r => r.id != i).len}")
}
View Panel2(values: List<Int>, f: Float) {
    let doubled = values.map(v => v * 2)
    Text("{doubled.join(\"-\")} {f / 2} {values.map(v => v * f).join(\"_\")}")
}
"#;

#[test]
fn lambda_list_methods_match_inside_actions_and_bindings() {
    parity("lambda-actions", LAMBDA_ACTIONS, LABELS_HOST);
}

const LAMBDA_NAMES: &str = r#"
enum Load { idle, failed(message: Str) }
type Pair = { left: Int, right: Int }
let limit = 2
fn over(x: Int, limit: Int) -> Bool => x > limit
View Main() {
    var n = 0
    var x = 10
    var loads: List<Load> = [Load.idle, Load.failed(message: "off")]
    var pairs = [{ left: 1, right: 2 }, { left: 3, right: 4 }]
    var marks = ["a", "b"]
    Column {
        Text("{n}")
        Button("Go") => {
            let x = n + 1
            n = [1, 2].map(x => x * 2).sum() + x
            marks = marks.map(n => n + "{x}")
        }
        Text("{pairs.map(x => x.left).join(\"-\")} {x} {pairs.map(n => n.right).join(\"-\")} {n}")
        Text("{loads.map(it => match it { .failed(it) => it, .idle => \"idle\" }).join(\",\")}")
        Text("{loads.map(it => match it { .failed(it) => marks.map(m => it + m).join(\"/\"), .idle => \"-\" }).join(\",\")}")
        Text("{marks.map(m => loads.map(it => match it { .failed(m) => m, .idle => m }).join(\"/\")).join(\",\")}")
        Text("{[1, 2].map(x => [10, 20].map(x => x + 1).join(\"-\")).join(\",\")}")
        Text("{[1, 2, 3].map(limit => over(limit, 1) ? limit : 0).join(\"-\")} {[1, 2, 3].filter(x => over(x, limit)).len}")
        Text("{[1, 2].map(m => [1, 2, 3].reduce(m, (m, x) => m * 10 + x)).join(\"-\")}")
        Text("{[1, 2].filter(a => a > 1).filter(b => b < 3).map(c => c + x).join(\"-\")}")
        for x in marks.map(x => x + "{n}") key x { Text("{x} {marks.filter(m => x.contains(m)).len}") }
    }
}
"#;

#[test]
fn a_lambda_parameter_hides_outer_names_and_is_hidden_by_inner_ones() {
    parity("lambda-names", LAMBDA_NAMES, LABELS_HOST);
}

#[test]
fn an_overflow_is_reported_for_a_list_method_as_for_any_other_value() {
    let source = r#"
let BIG = 9223372036854775807
View Main() {
    var plain = 1
    var mapped = 1
    var total = 1
    var xs = [1, 2]
    Column {
        Text("{plain} {mapped} {total}")
        Button("Plain") => plain = (xs[0] ?? 0) + BIG
        Button("Mapped") => mapped = xs.map(x => x + BIG).first() ?? 0
        Button("Total") => total += xs.map(x => x * BIG).max() ?? 0
    }
}
"#;
    let host = r#"
pub mod native;
use native::{Node, View};
fn main() {
    let mut view = View::default();
    let plain = view.tap(0).unwrap();
    let mapped = view.tap(1).unwrap();
    let total = view.tap(2).unwrap();
    assert_eq!(plain.overflow.is_some(), mapped.overflow.is_some());
    assert!(total.overflow.is_some());
    view.visit(|node| if let Node::Text { label, .. } = node {
        let label = label.to_string();
        let shown: Vec<_> = label.split(' ').collect();
        assert_eq!(shown[0], shown[1], "{label}");
    });
}
"#;
    let project = Project::new("lambda-overflow");
    for edition in ["2026", "2027"] {
        let module = project.emit(edition, source);
        let stderr = String::from_utf8_lossy(&module.stderr);
        assert!(module.status.success(), "{stderr}");
        project.run(&module.stdout, host);
    }
}

#[test]
fn list_methods_with_lambdas_copy_nothing_they_only_read() {
    let source = r#"
type Todo = { id: Int, title: Str, done: Bool }
View Main() {
    var todos: List<Todo> = [{ id: 1, title: "a", done: false }]
    Column {
        Text("{todos.filter(t => !t.done).len} {todos.any(t => t.done)} {todos.all(t => t.done)}")
        Text("{todos.count(t => t.title == \"a\")} {todos.filter(t => t.done).map(t => t.id).sum()}")
        Text("{todos.filter(t => t.id > 0).reduce(0, (sum, t) => sum + t.id)}")
        Button("Go") => todos = []
    }
}
"#;
    let project = Project::new("lambda-in-place");
    for edition in ["2026", "2027"] {
        let output = project.emit(edition, source);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{stderr}");
        let module = String::from_utf8_lossy(&output.stdout);
        let labels: Vec<&str> = module
            .lines()
            .filter(|line| line.contains("Node::Text") && line.contains("_xs.iter()"))
            .collect();
        assert_eq!(labels.len(), 3, "{module}");
        for label in labels {
            assert!(!label.contains("byld_copy"), "{label}");
            assert!(!label.contains("byld_filter"), "{label}");
            assert!(!label.contains("clone"), "{label}");
        }
    }
}

/// The part of `View Main` a refused program is about, and what refuses it.
const LAMBDA_REJECTIONS: &[(&str, &str)] = &[
    (r#"Text("{apply(xs, x => x + 1)}")"#, "error[aot]"),
    (
        "Button(\"b\") => {\n let f = (x: Int) => x + 1\n n = 1\n }",
        "error[aot]: a lambda is only supported in a list method",
    ),
    (
        r#"Text("{xs.map(x => { n = x }).len}")"#,
        "error[EffectInPureLambda]",
    ),
    (
        r#"Button("b") => xs = xs.map(x => n++)"#,
        "error[EffectInPureLambda]",
    ),
    (r#"Text("{xs.map(twice).len}")"#, "error[aot]"),
    (r#"Text("{xs.map(x => none).len}")"#, "error[aot]"),
    (
        r#"Text("{xs.sortBy(x => x > 1 ? x : none).len}")"#,
        "error[aot]: sortBy needs a key",
    ),
    (
        r#"Text("{loads.sortBy(l => l).len}")"#,
        "error[aot]: sortBy cannot order",
    ),
    (
        r#"Text("{xs.reduce(\"\", (acc, x) => x)}")"#,
        "error[aot]: the lambda of reduce",
    ),
    (
        r#"Text("{xs.reduce(none, (acc, x) => x)}")"#,
        "error[aot]: the lambda of reduce",
    ),
];

#[test]
fn untyped_reply_displays_missing_and_changing_values() {
    let project = Project::new("untyped-reply");
    let output = project.emit(
        "2026",
        r#"
View Main() {
    inject Json as json
    var n = 5
    Text("value={n}")
    Button("read") => {
        json.parse("\{\}") ok v => { n = v.count }
    }
}
"#,
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let host = r#"
#[allow(dead_code)]
mod native;
use native::*;
fn main() {
    let mut view=View::default();
    for value in [None, Some(Data::Str("three".into())), Some(Data::Bool(true)), Some(Data::Int(7))] {
        view.tap(0).unwrap();
        let Order::Start{id,..}=view.take_orders().pop().unwrap() else {panic!()};
        let record=Data::Record(value.into_iter().map(|v| ("count".into(),v)).collect());
        assert!(view.answer(vec![(id,Answer::M0(Ok(record)))]).unwrap().changed);
        view.visit(|node| if let Node::Text { label, .. } = node {println!("{label}")});
    }
    assert_eq!(view.state(), &[7]);
}
"#;
    assert_eq!(
        project.printed(&output.stdout, host, "2026"),
        "value=\nvalue=three\nvalue=true\nvalue=7\n"
    );
}

#[test]
fn untyped_reply_forwards_scalars_and_reads_http_json() {
    let project = Project::new("untyped-http");
    let output = project.emit(
        "2026",
        r#"
View Main() {
    inject Json as json
    inject Http as http
    var first = 1
    var second = 2
    fn identity(x: Int) -> Int => x
    on mount => {
        json.parse("3") ok v => { first = identity(v) }
        http.get("https://example.com/items") ok result => { second = result.json.count }
    }
    Text("{first} / {second}")
}
"#,
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let host = r#"
#[allow(dead_code)]
mod native;
use native::*;
fn main() {
    let mut view=View::default();
    assert_eq!(view.take_orders().len(),2);
    let reply=Payload1 { f0: 200, f1: true, f2: String::new(),
        f3: Data::Record(vec![("count".into(),Data::Float(1.5))]) };
    assert!(view.answer(vec![(1,Answer::M0(Ok(Data::Int(3)))), (2,Answer::M1(Ok(reply)))]).unwrap().changed);
    view.visit(|node| if let Node::Text { label, .. } = node {println!("{label}")});
}
"#;
    assert_eq!(project.printed(&output.stdout, host, "2026"), "3 / 1.5\n");
}

#[test]
fn untyped_reply_does_not_replace_typed_operations() {
    let project = Project::new("untyped-ops");
    let source = r#"
View Main() {
    inject Json as json
    var n = 5
    fn increment(x: Int) -> Int => x + 1
    on mount => { json.parse("3") ok v => { n = EXPR } }
    Text("{n}")
    EXTRA
}
"#;
    for (expr, extra) in [
        ("increment(v)", ""),
        ("v.count", "Text(\"{n + 1}\")"),
        ("v.count", "Button(\"reset\") => n = 0"),
    ] {
        let output = project.emit(
            "2026",
            &source.replace("EXPR", expr).replace("EXTRA", extra),
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success());
        assert!(
            stderr.contains("unsupported native controller type"),
            "{stderr}"
        );
    }
}

#[test]
fn legacy_display_does_not_change_a_comparison() {
    let project = Project::new("legacy-display");
    let output = project.emit(
        "2026",
        r#"
View Pick(on_pick: Fn(Int)) {
    on mount => on_pick(1)
}
View Main() {
    var label = "none"
    Pick(on_pick: n => label = n)
    Text("{label}")
    Text("{label == "1"}")
}
"#,
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success());
    assert!(stderr.contains("writable state slot"), "{stderr}");
}

#[test]
fn rejects_lambdas_the_native_backend_cannot_match() {
    let project = Project::new("lambda-rejections");
    for edition in ["2026", "2027"] {
        for (member, expected) in LAMBDA_REJECTIONS {
            let source = format!(
                r"enum Load {{ idle, failed(message: Str) }}
fn apply(xs: List<Int>, f: Fn(Int) -> Int) -> Int => f(xs[0])
fn twice(x: Int) -> Int => x * 2
View Main() {{
    var n = 0
    var xs = [3, 1, 2]
    var loads: List<Load> = [Load.idle]
    Column {{
        {member}
    }}
}}
"
            );
            let output = project.emit(edition, &source);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(!output.status.success(), "{member}");
            assert!(output.stdout.is_empty(), "{member}");
            assert!(stderr.contains(expected), "{member}\n{stderr}");
        }
    }
}

const DECIMALS: &str = r#"
type Item = { id: Int, price: Float }
let FIXED: List<Float> = [3, 5]
View Main() {
    var n = 1
    var xs: List<Float> = [3]
    var items: List<Item> = [{ id: 1, price: 3 }]
    let top: Float = xs.max() ?? 0
    let whole: Float = xs.reduce(0, (a, x) => a + x)
    let found: Float = xs.find(x => x > 0.0) ?? 0
    let kept = xs.reduce(0.0, (a, x) => a + x)
    let shares = xs.map(x => x / 2)
    Column {
        Text("{n}")
        Button("Go") => {
            n += 2
            xs = [n]
            items = items.push({ id: n, price: n })
        }
        Text("{top / 2} {FIXED[0] / 2} {FIXED.max() / 2.0}")
        for item in items key item.id { Text("{item.price / 2}") }
        Text("{(xs.max() ?? 0) / 2.0} {(xs.max() ?? 0) + 1} {xs.max() - 1.5} {(xs.last() ?? 0) / 2}")
        Text("{whole / 2} {found / 2} {kept / 2} {shares.join(\"-\")}")
        Text("{xs.min() % 2} {xs.max() * n}")
        Text("{FIXED.map(x => x / 2).join(\"-\")} {FIXED.reduce(1.0, (a, x) => a / x)} {FIXED.reduce(1, (a, x) => a / x)}")
        Text("{items.map(i => i.price / 2).join(\"-\")} {items.reduce(0.0, (a, i) => a + i.price) / 2}")
        Text("{(xs.find(x => x > 0.0) ?? 0) * 0.5} {xs.map(x => x * 2 + 1).sum()} {xs.reduce(0, (a, x) => a + x)}")
        Text("{xs.map(x => \"{x:.2}\").join(\" \")} {xs.map(x => x % 2).join(\" \")} {xs.map(x => x.round() ?? 0).sum()}")
    }
}
"#;

#[test]
fn whole_numbers_kept_as_decimals_divide_as_the_interpreter_divides_them() {
    parity("decimals", DECIMALS, LABELS_HOST);
    // `[n]` holds an `Int` the interpreter divides as one here, and a list
    // that began with `1.5` holds decimals: which is known when it runs.
    let project = Project::new("unsure-decimals");
    for edition in ["2026", "2027"] {
        for value in [
            "xs.max() / 2",
            "(xs.find(x => x > 0.0) ?? 0) / 2",
            "xs.reduce(0, (a, x) => a + x) / 2",
        ] {
            let source = format!(
                "View Main() {{\n var n = 3\n var xs: List<Float> = [1.5]\n Column {{\n Text(\"{{{value}}}\")\n Button(\"Go\") => xs = [n]\n }}\n}}\n"
            );
            let output = project.emit(edition, &source);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(!output.status.success(), "{value}");
            assert!(output.stdout.is_empty(), "{value}");
            assert!(
                stderr.contains("only known at run time"),
                "{value}\n{stderr}"
            );
        }
    }
}

#[derive(Clone, Copy)]
enum NavStep<'a> {
    Tap(usize),
    Type { field: usize, text: &'a str },
    Toggle { tap: usize, ctrl: usize },
    Advance(u64),
    DeepLink { url: &'a str, accepted: bool },
}

/// The labels of a program before the first step and after each.
/// `allow_unmatched` is for a script that takes a stack to a path none of its
/// routes match, which the interpreter also reports.
fn interpreted_nav(project: &Project, steps: &[NavStep<'_>], allow_unmatched: bool) -> String {
    let mut session = project.interpreted();
    let mut output = session.labels();
    for step in steps {
        match *step {
            NavStep::Tap(index) | NavStep::Toggle { tap: index, .. } => {
                session.press(session.places(Handled::Tap)[index]);
            }
            NavStep::Type { field, text } => {
                session.retype(session.places(Handled::TextInput)[field], text);
            }
            NavStep::Advance(ms) => session.advance(ms),
            NavStep::DeepLink { url, accepted } => {
                assert_eq!(session.interp.apply_deep_link(url), accepted, "{url}");
                session.interp.tick();
            }
        }
        output.push_str(&session.labels());
    }
    if allow_unmatched {
        session.assert_only_unmatched_routes();
    } else {
        session.assert_no_errors();
    }
    output
}

fn nav_host_source(steps: &[NavStep<'_>], extra_checks: &str) -> String {
    use std::fmt::Write as _;
    let mut script = String::new();
    for step in steps {
        match *step {
            NavStep::Tap(idx) => {
                let _ = writeln!(
                    script,
                    "let _btns = buttons(&view); let _ = view.tap(_btns[{idx}]);"
                );
            }
            NavStep::Type { field, text } => {
                let _ = writeln!(
                    script,
                    "let _ctrls = text_fields(&view); let _ = view.input(Input::Text {{ control: _ctrls[{field}], value: {text:?} }});"
                );
            }
            NavStep::Toggle { ctrl, .. } => {
                let _ = writeln!(
                    script,
                    "let _ctrls = toggles(&view); let _ = view.input(Input::Toggle {{ control: _ctrls[{ctrl}] }});"
                );
            }
            NavStep::Advance(ms) => {
                let _ = writeln!(script, "let _ = view.advance({ms});");
            }
            NavStep::DeepLink { url, accepted } => {
                let _ = writeln!(
                    script,
                    "assert_eq!(view.deep_link({url:?}).is_some(), {accepted}, {url:?});"
                );
            }
        }
        script.push_str("collect(&view);\n");
    }
    format!(
        r#"
pub mod native;
#[allow(unused_imports)]
use native::{{Input, Node, View}};
fn collect(view: &View) {{
    view.visit(|node| match node {{
        Node::Text {{ label, .. }} => println!("{{label}}"),
        Node::Button {{ label, .. }} => println!("{{label}}"),
        Node::TextField {{ value, placeholder, .. }} => {{
            if !value.is_empty() {{
                println!("{{value}}");
            }} else {{
                let ph = format!("{{placeholder}}");
                if !ph.is_empty() {{
                    println!("{{ph}}");
                }}
            }}
        }}
        _ => {{}}
    }});
}}
#[allow(dead_code)]
fn buttons(view: &View) -> Vec<usize> {{
    let mut out = Vec::new();
    view.visit(|node| {{
        if let Node::Button {{ action, .. }} = node {{
            out.push(action);
        }}
    }});
    out
}}
#[allow(dead_code)]
fn text_fields(view: &View) -> Vec<usize> {{
    let mut out = Vec::new();
    view.visit(|node| {{
        if let Node::TextField {{ control, .. }} = node {{
            out.push(control);
        }}
    }});
    out
}}
#[allow(dead_code)]
fn toggles(view: &View) -> Vec<usize> {{
    let mut out = Vec::new();
    view.visit(|node| {{
        if let Node::Toggle {{ control, .. }} | Node::Checkbox {{ control, .. }} = node {{
            out.push(control);
        }}
    }});
    out
}}
fn main() {{
    assert_eq!(native::SCHEMA, 22);
    let mut view = View::default();
    collect(&view);
    {script}
    {extra_checks}
}}
"#
    )
}

fn parity_nav(
    name: &str,
    source: &str,
    steps: &[NavStep<'_>],
    allow_unmatched: bool,
    extra_checks: &str,
) {
    let project = Project::new(name);
    let host = nav_host_source(steps, extra_checks);
    for edition in ["2026", "2027"] {
        let result = project.emit(edition, source);
        assert!(
            result.status.success(),
            "{name} ({edition}): {}",
            String::from_utf8_lossy(&result.stderr)
        );
        let expected = interpreted_nav(&project, steps, allow_unmatched);
        assert_eq!(
            project.printed(&result.stdout, &host, edition),
            expected,
            "{name} ({edition}) label mismatch"
        );
    }
}

#[test]
fn nav_stack_push_pop_preserves_state_and_inputs() {
    let source = r#"
View Main() {
    var path = "/"
    NavStack(path: path) #[transition: none] {
        route "/" {
            Home(bind path: path)
        }
        route "/book/:id" {|params|
            Book(id: params.id, full: route.path, bind path: path)
        }
    }
}
View Home(bind path: Str) {
    var count = 0
    var draft = ""
    Column {
        Text("Home count={count} draft={draft}")
        Button("+1") => count += 1
        TextField #[bind: draft, placeholder: "note"]
        Button("Book 1") => path = "/book/1"
    }
}
View Book(id: Str, full: Str, bind path: Str) {
    var likes = 0
    Column {
        Text("Book {id} ({full}) likes={likes}")
        Button("Like") => likes += 1
        Button("Book 2") => navigate(path, "/book/2")
        Button("Back") => back(path)
    }
}
"#;
    let steps = [
        NavStep::Tap(0), // Home count -> 1
        NavStep::Type {
            field: 0,
            text: "hi",
        }, // Home draft -> "hi"
        NavStep::Tap(1), // Push /book/1
        NavStep::Tap(0), // Book 1 likes -> 1
        NavStep::Tap(1), // Push /book/2 (same route, different params)
        NavStep::Tap(0), // Book 2 likes -> 1
        NavStep::Tap(0), // Book 2 likes -> 2
        NavStep::Tap(2), // Back to /book/1 (preserves likes=1)
        NavStep::Tap(2), // Back to / (preserves count=1, draft="hi")
        NavStep::Tap(1), // Push /book/1 again (fresh likes=0!)
    ];
    parity_nav("nav_push_pop", source, &steps, false, "");
}

#[test]
fn nav_stack_replace_root_pop_and_prefix_paths() {
    let source = r#"
View Main() {
    var path = "/"
    var info = "start"
    Column {
        Text("path={path} info={info}")
        Button("Back") => {
            if back(path) {
                info = "popped"
            } else {
                info = "root"
            }
        }
        NavStack(path: path) #[transition: none] {
            route "/" {
                Column {
                    Text("At root")
                    Button("Go /book") => path = "/book"
                }
            }
            route "/book" {
                Column {
                    Text("List")
                    Button("Go /books") => path = "/books"
                    Button("Go /book/1") => path = "/book/1"
                }
            }
            route "/books" {
                Column {
                    Text("Books plural")
                    Button("Replace /book/9") => replace(path, "/book/9")
                }
            }
            route "/book/special" {
                Text("Special")
            }
            route "/book/:id" {|p|
                Column {
                    Text("Param {p.id}")
                    Button("Special") => path = "/book/special"
                    Button("Replace /done") => replace(path, "/done")
                }
            }
            route "/done" {
                Text("Done")
            }
            route "*" {
                Text("Wildcard {route.path}")
            }
        }
    }
}
"#;
    let steps = [
        NavStep::Tap(0), // back at root -> info="root"
        NavStep::Tap(1), // -> /book
        NavStep::Tap(1), // -> /books (shares prefix with /book)
        NavStep::Tap(1), // replace -> /book/9 (replaces /books)
        NavStep::Tap(1), // -> /book/special (precedence over /book/:id)
        NavStep::Tap(0), // back -> /book/9
        NavStep::Tap(2), // replace -> /done (replaces /book/9)
        NavStep::Tap(0), // back -> /book (skipped /books and /book/9!)
    ];
    parity_nav("nav_replace_prefix", source, &steps, false, "");
}

#[test]
fn nav_host_tabs_preserve_nested_stack_and_when() {
    let source = r#"
View Main() {
    var tab = "home"
    var homePath = "/"
    var showNav = true
    Column {
        Button("Home") => tab = "home"
        Button("Settings") => tab = "settings"
        Button("ToggleNav") => showNav = !showNav
        when showNav {
            NavHost(active: tab) #[transition: none] {
                tab "home" {
                    HomeStack(bind homePath: homePath)
                }
                tab "settings" {
                    SettingsTab()
                }
            }
        }
    }
}
View Counter(name: Str) {
    var n = 0
    Column {
        Text("{name}={n}")
        Button("+") => n += 1
    }
}
View SettingsTab() {
    var on = false
    Column {
        Counter("settings")
        Text("on={on}")
        Toggle #[bind: on]
    }
}
View HomeStack(bind homePath: Str) {
    NavStack(path: homePath) #[transition: none] {
        route "/" {
            Column {
                Counter("root")
                Button("Detail") => homePath = "/detail"
            }
        }
        route "/detail" {
            Column {
                Counter("detail")
                Button("Back") => back(homePath)
            }
        }
    }
}
"#;
    let steps = [
        NavStep::Tap(3),                     // home root + -> 1
        NavStep::Tap(4),                     // push /detail
        NavStep::Tap(3),                     // detail + -> 1
        NavStep::Tap(1),                     // tab -> settings
        NavStep::Tap(3),                     // settings + -> 1
        NavStep::Toggle { tap: 4, ctrl: 0 }, // settings toggle -> true
        NavStep::Tap(0),                     // tab -> home (still on /detail with 1!)
        NavStep::Tap(2),                     // hide when
        NavStep::Tap(2),                     // show when: on /detail, and it starts again
        NavStep::Tap(4),                     // nothing is under it, so back stays
        NavStep::Tap(1),                     // tab -> settings, which starts again too
    ];
    parity_nav("nav_tabs_nested", source, &steps, false, "");
}

#[test]
fn nav_unmatched_path_keeps_last_route() {
    let source = r#"
View Main() {
    var path = "/"
    Column {
        Text("path={path}")
        NavStack(path: path) #[transition: none] {
            route "/" {
                Column {
                    Text("Home")
                    Button("Bad") => path = "/missing"
                    Button("Ok") => path = "/ok"
                }
            }
            route "/ok" {
                Column {
                    Text("Ok screen")
                    Button("Bad") => path = "/still-missing"
                    Button("Back") => back(path)
                }
            }
        }
    }
}
"#;
    let steps = [
        NavStep::Tap(0), // -> /missing (stays on Home)
        NavStep::Tap(1), // -> /ok
        NavStep::Tap(0), // -> /still-missing (stays on Ok)
        NavStep::Tap(1), // back -> /
    ];
    parity_nav("nav_unmatched", source, &steps, true, "");
}

#[test]
fn nav_lifecycle_order_and_timer_in_popped_screen() {
    let source = r#"
View Main() {
    var path = "/"
    var log = ""
    Column {
        Text("log={log}")
        Button("Push A") => path = "/a"
        Button("Push B") => path = "/b"
        Button("Pop") => back(path)
        NavStack(path: path) #[transition: none] {
            route "/" {
                Tracked("root", bind log: log)
            }
            route "/a" {
                Tracked("a", bind log: log)
            }
            route "/b" {
                Tracked("b", bind log: log)
            }
        }
    }
}
View Tracked(name: Str, bind log: Str) {
    var ticks = 0
    on mount => log = "{log}+M({name}:{ticks})"
    on unmount => log = "{log}-U({name}:{ticks})"
    every 100ms => ticks += 1
    Column {
        Text("{name} ticks={ticks}")
    }
}
"#;
    let steps = [
        NavStep::Advance(100), // root ticks -> 1
        NavStep::Tap(0),       // push /a (root unmounts with ticks=1, a mounts with ticks=0)
        NavStep::Advance(200), // only a ticks -> 1 (root stays stopped while covered!)
        NavStep::Tap(1),       // push /b (a unmounts with ticks=1, b mounts with ticks=0)
        NavStep::Advance(300), // only b ticks -> 1
        NavStep::Tap(2),       // pop /b -> /a (b unmounts with ticks=1, a re-mounts with ticks=1)
        NavStep::Advance(400), // only a ticks -> 2 (b's timer stopped!)
        NavStep::Tap(2),       // pop /a -> / (a unmounts with ticks=2, root re-mounts with ticks=1)
        NavStep::Advance(500), // only root ticks -> 2
        NavStep::Tap(0),       // push /a again (fresh ticks=0!)
    ];
    parity_nav("nav_lifecycle_timers", source, &steps, false, "");
}

#[test]
fn nav_max_depth_refuses_push_and_reflects_path() {
    let source = r#"
View Main() {
    var path = "/1"
    Column {
        Text("path={path}")
        Button("Push 2") => path = "/2"
        Button("Push 3") => path = "/3"
        NavStack(path: path) #[transition: none, max_depth: 2] {
            route "/:n" {|p|
                Text("Screen {p.n}")
            }
        }
    }
}
"#;
    let steps = [
        NavStep::Tap(0), // -> /2 (depth 2, allowed)
        NavStep::Tap(1), // -> /3 (refused, reflected back to /2)
    ];
    parity_nav("nav_max_depth", source, &steps, false, "");
}

#[test]
fn nav_deep_link_routes_and_reflects_path() {
    let source = r#"
View Main() {
    var path = "/"
    var plain = "/"
    Column {
        Text("path={path}")
        Text("plain={plain}")
        Button("Back") => back(path)
        NavStack(path: path) #[transition: none, deep_link: true] {
            route "/" {
                Text("home")
            }
            route "/detail/:id" {|params|
                Text("detail {params.id} at {route.path}")
            }
        }
        NavStack(path: plain) #[transition: none, deep_link: false] {
            route "/" {
                Text("plain-home")
            }
            route "/detail/:id" {|params|
                Text("plain-detail {params.id}")
            }
        }
    }
}
"#;
    let steps = [
        NavStep::DeepLink {
            url: "byard://detail/7",
            accepted: true,
        },
        NavStep::DeepLink {
            url: "https://app.example/detail/42?utm=x",
            accepted: true,
        },
        NavStep::DeepLink {
            url: "/detail/9/",
            accepted: true,
        },
        NavStep::DeepLink {
            url: "byard://nowhere",
            accepted: false,
        },
        NavStep::Tap(0), // back(path) -> /detail/42
    ];
    parity_nav(
        "nav_deep_link_routes",
        source,
        &steps,
        false,
        "assert!(view.accepts_deep_links());",
    );
}

#[test]
fn nav_deep_link_nested_in_nav_host_tab() {
    let source = r#"
View Main() {
    var tab = 0
    var library = "/"
    var other = "/"
    let tabs = ["Library", "Other"]
    Column {
        Text("lib={library} other={other}")
        NavHost(active: tabs[tab]) #[transition: none] {
            tab "Library" {
                NavStack(path: library) #[transition: none, deep_link: true] {
                    route "/" { Text("Library Home") }
                    route "/detail/:id" {|params| Text("Book {params.id} {route.path}") }
                }
            }
            tab "Other" {
                NavStack(path: other) #[transition: none, deep_link: true] {
                    route "/" { Text("Other Home") }
                    route "/other/:id" {|params| Text("Other {params.id}") }
                }
            }
        }
        Button("Tab Other") => tab = 1
    }
}
"#;
    let steps = [
        NavStep::DeepLink {
            url: "byard://detail/7",
            accepted: true,
        },
        NavStep::DeepLink {
            url: "byard://other/3",
            accepted: false, // Other tab has not been mounted yet
        },
        NavStep::Tap(0), // switch to Other tab; now Other stack is mounted
        NavStep::DeepLink {
            url: "byard://other/3",
            accepted: true,
        },
    ];
    parity_nav(
        "nav_deep_link_nested",
        source,
        &steps,
        false,
        "assert!(view.accepts_deep_links());",
    );
}

#[test]
fn nav_rejects_unsupported_properties_and_words_that_are_not_written() {
    let project = Project::new("nav_reject");
    let cases = [
        (
            r#"View Main() { var p = "/" var soft = true NavStack(path: p) #[transition: soft ? fade : none] { route "/" { Text("a") } } }"#,
            "a native view needs the name of the `transition`",
        ),
        (
            r#"View Main() { var p = "/" var can = true NavStack(path: p) #[swipe_back: can] { route "/" { Text("a") } } }"#,
            "write `true` or `false` here",
        ),
        (
            r#"View Main() { var p = "/" var can = true NavStack(path: p) #[gestures: !can] { route "/" { Text("a") } } }"#,
            "write `true` or `false` here",
        ),
        (
            r#"View Main() { var p = "/" var dl = true NavStack(path: p) #[transition: none, deep_link: dl] { route "/" { Text("a") } } }"#,
            "write `true` or `false` here",
        ),
        (
            r#"View Main() { var t = "a" NavHost(active: t) #[transition: none, deep_link: true] { tab "a" { Text("a") } } }"#,
            "deep_link",
        ),
        (
            r#"View Main() { var p = "/" var last = "" NavStack(path: p) #[transition: none, route_change => last = "changed"] { route "/" { Text("{last}") } } }"#,
            "route_change",
        ),
        (
            r#"View Main() { var t = "a" NavHost(active: t) #[transition: none, max_depth: 5] { tab "a" { Text("a") } } }"#,
            "max_depth",
        ),
        (
            r#"View Main() { var p = "/" var limit = 3 NavStack(path: p) #[transition: none, max_depth: limit] { route "/" { Text("a") } } }"#,
            "max_depth",
        ),
        (
            r#"View Main() { var p = "/" NavStack(path: p) #[transition: none, fuse: 4] { route "/" { Text("a") } } }"#,
            "unsupported native property",
        ),
    ];
    for (source, expected) in cases {
        let output = project.emit("2026", source);
        assert!(!output.status.success(), "expected failure for:\n{source}");
        assert_eq!(output.stdout, b"", "unexpected stdout for:\n{source}");
        let err = String::from_utf8_lossy(&output.stderr);
        assert!(
            err.contains("error[aot]") && err.contains(expected),
            "expected error[aot] mentioning {expected} for:\n{source}\ngot:\n{err}"
        );
    }
}

/// Several moves in one action, a move to where the stack already is, and a
/// `replace` that has nothing to replace until the next move.
#[test]
fn nav_moves_within_one_action_match() {
    let source = r#"
View Main() {
    var path = "/"
    var log = ""
    Column {
        Text("{path} {log}")
        Button("Two") => {
            navigate(path, "/item/1")
            navigate(path, "/item/2")
        }
        Button("Same") => replace(path, path)
        Button("There and back") => {
            path = "/item/7"
            if back(path) {
                log = "{log}+"
            }
        }
        Button("Next") => navigate(path, "/item/{path}/x")
        Button("Back twice") => {
            back(path)
            back(path)
        }
        NavStack(path: path) #[transition: none] {
            route "/" { Text("root") }
            route "/item/:id" {|p|
                Item(id: p.id)
            }
            route "/item/*" { Text("rest {route.path}") }
        }
    }
}

View Item(id: Str) {
    var n = 0
    Column {
        Text("item {id} {n}")
        Button("Count") => n += 1
    }
}
"#;
    let steps = [
        NavStep::Tap(0),
        NavStep::Tap(5),
        NavStep::Tap(1),
        NavStep::Tap(0),
        NavStep::Tap(2),
        NavStep::Tap(3),
        NavStep::Tap(1),
        NavStep::Tap(4),
        NavStep::Tap(4),
        NavStep::Tap(0),
        NavStep::Tap(5),
        NavStep::Tap(4),
    ];
    parity_nav("nav_one_action", source, &steps, false, "");
}

/// A component that moves its caller's stack, two containers on one `var`,
/// and a stack of its own in every keyed row.
#[test]
fn nav_in_components_and_keyed_rows_matches() {
    let source = r#"
View Main() {
    var path = "/a"
    var left = 0
    var names = ["x", "y"]
    Column {
        Text("{path} {left}")
        Bar(bind at: path, bind left: left)
        NavStack(path: path) #[transition: none] {
            route "/a" { Text("a") }
            route "/b" { Text("b") }
        }
        NavStack(path: path) #[transition: none] {
            route "/a" { Text("second a") }
            route "/*" { Text("second {route.path}") }
        }
        Button("Drop") => names = names.removeAt(0)
        Button("Add") => names = names.push("z")
        for name in names key name {
            Card(name: name)
        }
    }
}

View Bar(bind at: Str, bind left: Int) {
    Column {
        Button("Open") => navigate(at, "/b")
        Button("Leave") => {
            if back(at) {
                left += 1
            }
        }
    }
}

View Inside(name: Str) {
    var taps = 0
    Column {
        Text("{name} in {taps}")
        Button("tap") => taps += 1
    }
}

View Card(name: Str) {
    var here = "/"
    var seen = 0
    Column {
        Text("{name} {here} {seen}")
        Button("in") => {
            navigate(here, "/in")
            seen += 1
        }
        Button("out") => back(here)
        NavStack(path: here) #[transition: none] {
            route "/" { Text("{name} home") }
            route "/in" { Inside(name: name) }
        }
    }
}
"#;
    let steps = [
        NavStep::Tap(1),
        NavStep::Tap(0),
        NavStep::Tap(4),
        NavStep::Tap(6),
        NavStep::Tap(7),
        NavStep::Tap(1),
        NavStep::Tap(9),
        NavStep::Tap(2),
        NavStep::Tap(3),
        NavStep::Tap(4),
        NavStep::Tap(5),
        NavStep::Tap(2),
    ];
    parity_nav("nav_rows", source, &steps, false, "");
}

#[test]
fn braces_inside_an_action_run_as_in_the_interpreter() {
    let source = r#"
enum Mode { idle, busy(by: Int) }
View Main() {
    var n = 0
    var idle = Mode.idle
    var busy = Mode.busy(by: 5)
    let ten = () => { n += 10 }
    let hundred = () => n += 100
    let name = "out"
    let odd = [1, 2].map(x => { let twice = x * 2  twice + 1 })
    var log = ""
    Column {
        Button("nested") => { { n += 1 } if n > 0 { { n += 1 } } }
        Button("named") => { ten() hundred() }
        Button("scoped") => { { let name = "in"  log = log + name } log = log + name }
        Button("idle") => match idle { .idle => { { n += 1000 } } .busy(by) => { n = by } }
        Button("busy") => { match busy { .idle => { n = 0 } .busy(by) => { n = by  n += by } } {} }
        Text("{n} {log} {odd[1] ?? 0}")
    }
}
"#;
    let steps = [0, 1, 2, 3, 4].map(EffectStep::Tap);
    let project = Project::new("action-braces-shown");
    assert!(project.emit("2027", source).status.success());
    let shown = interpreted_effects(&project, None, &steps);
    let numbers = [
        "0  5",
        "2  5",
        "112  5",
        "112 inout 5",
        "1112 inout 5",
        "10 inout 5",
    ];
    let lines: Vec<&str> = shown.lines().filter(|line| line.ends_with(" 5")).collect();
    assert_eq!(lines, numbers);
    parity_effects("action-braces", source, None, &steps, "");
}

#[test]
fn a_let_read_after_a_write_of_the_same_action_is_up_to_date() {
    let source = r#"
View Main() {
    var n = 1
    var q = ""
    var log = ""
    let d = n * 2
    let e = d + 1
    let fixed = "_l0 _l1 _rstate[0]"
    let up = "<{q}>"
    Column {
        Button("go") => { log = "{e}"  n += 1  log = log + " {e} {d}"  n += 1  log = log + " {e} {fixed}" }
        TextField #[bind: q, change(v) => { log = up + v }]
        Button("if") => { if n > 5 { n = 1  log = "{d}" } else { log = "low {d}"  n = 20 }  log = log + "/{d}" }
        Button("steps") => {
            n = 7
            let x = d
            let y = d + x
            n = 8
            log = "{x} {y} {d}"
            if d > 15 { n = 0 }
            log = log + " {d}"
        }
        Text("{n} {d} {e} {log}")
        for i in [1, 2] key i {
            Cell(i, bind n: n, bind log: log)
        }
    }
}
View Cell(i: Int, bind n: Int, bind log: Str) {
    let w = n * i
    Button("r{i}") => { n += 1  log = "{w} {i}"  n += 1  log = log + " {w}" }
}
"#;
    let steps = [
        NavStep::Tap(0),
        NavStep::Type {
            field: 0,
            text: "ab",
        },
        NavStep::Tap(1),
        NavStep::Tap(1),
        NavStep::Tap(2),
        NavStep::Tap(3),
        NavStep::Tap(4),
        NavStep::Tap(0),
    ];
    parity_nav("fresh_lets", source, &steps, false, "");
}

#[test]
fn change_watches_maps_and_sets_without_repeating_equal_updates() {
    compare::assert_equivalent(
        "collection-change",
        r#"
//# tap: Map
//# tap: Map
//# tap: Set
//# tap: Set
View Main() {
    var widths: Map<Str, Float> = [:]
    var tags: Set<Int> = Set([1])
    var changes = 0
    on change(widths, tags) => changes++
    Column {
        Button("Map") => widths["a"] = 3.5
        Button("Set") => tags = Set([1, 2])
        Text("{changes}/{widths.len}/{tags.len}")
    }
}
"#,
    );
}

#[test]
fn writing_a_sibling_preserves_the_when_let_binding() {
    compare::assert_equivalent(
        "sibling-field",
        r#"
//# tap: go
//# tap: go
type Board = { chosen: Int?, count: Int }
View Main() {
    var board: Board = { chosen: 3, count: 0 }
    var log = ""
    Column {
        when let v = board.chosen {
            Button("go") => { board.count++  log = "{v}/{board.count}" }
        }
        Text(log)
    }
}
"#,
    );
}

#[test]
fn writing_the_bound_record_field_still_invalidates_the_guard() {
    let project = Project::new("stale-record-field");
    let source = r#"
type Board = { chosen: Int?, count: Int }
View Main() {
    var board: Board = { chosen: 3, count: 0 }
    var log = ""
    Column {
        when let v = board.chosen {
            Button("go") => { board.chosen = 7  log = "{v}" }
        }
        Text(log)
    }
}
"#;
    for edition in ["2026", "2027"] {
        let output = project.emit(edition, source);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{edition}");
        assert!(
            stderr.contains("after the action wrote what it came from"),
            "{stderr}"
        );
    }
}

#[test]
fn a_when_let_value_read_after_its_source_is_written_is_refused() {
    let project = Project::new("stale-when-let");
    let source = r#"
View Main() {
    var p: Int? = 3
    var log = ""
    Column {
        when let v = p {
            Button("go") => { p = 7  log = "{v}" }
        }
        Text(log)
    }
}
"#;
    for edition in ["2026", "2027"] {
        let output = project.emit(edition, source);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{edition}");
        assert!(output.stdout.is_empty(), "{edition}");
        assert!(
            stderr.contains(
                "error[aot]: a value bound by `when let` is read after the action wrote what it came from"
            ),
            "{stderr}"
        );
    }
}

#[test]
fn a_component_with_state_after_a_branch_or_a_row_compiles() {
    let source = r#"
View Main() {
    var n = 1
    var on = true
    Column {
        Button("toggle") => on = !on
        when on { Counter(start: n) } else { Text("off") }
        for x in [1, 2] key x { Counter(start: x) }
        Counter(start: n + 5)
        Counter(start: n + 6)
    }
}
View Counter(start: Int) {
    var k = start
    Button("{k}") => k += 1
}
"#;
    let steps = [1, 2, 0, 1, 4, 0, 1, 5].map(NavStep::Tap);
    parity_nav("state_after_branch", source, &steps, false, "");
}

#[test]
fn a_callback_parameter_runs_what_the_caller_gave_it() {
    let source = r#"
View Main() {
    var n = 1
    var log = ""
    let up = () => { n += 10 }
    let twice = (by: Int) => { n += by  log = "{log}({by})"  n += by }
    let shown = "{n}{log}"
    Column {
        Bar("block", done: { n += 1  log = "{log}[{n}]" })
        Bar("lambda", done: () => { n += 1 }, add: {|by, why| n += by  log = "{log}{why}{shown}" })
        Bar("named", done: up, one: twice)
        Bar("nothing", done: none)
        Text("{n} {log} {shown}")
    }
}
View Bar(at: Str, done: Fn() = none, add: Fn(Int, Str) = none, one: Fn(Int) = none, more: Fn() = {}) {
    var mine = 0
    Column {
        Button("{at}{mine}") => { mine += 1  done()  mine += 10  done() }
        Button("some") => { if mine > 5 { done() } else { done()  one(mine)  done() } }
        Button("add") => { add(mine, at)  add(why: "w", by: 2)  one(3)  more() }
        when done != none { Text("given") } else { Text("missing") }
    }
}
"#;
    let steps = [1, 0, 1, 2, 3, 4, 5, 5, 7, 6, 7, 8, 9, 10, 11, 0].map(NavStep::Tap);
    parity_nav("callback_forms", source, &steps, false, "");
}

#[test]
fn a_callback_is_handed_on_through_components() {
    let source = r#"
View Main() {
    var text = "ab"
    var n = 1
    let bump = (by: Int) => { n += by  text = "{text}{by}" }
    Column {
        Outer(bind text: text, bump: bump, say: {|s| text = text + s  text = "{text}.{s}" })
        Text("{text} {n}")
    }
}
View Outer(bind text: Str, bump: Fn(Int), say: Fn(Str), other: Fn() = {}) {
    var open = false
    Column {
        Inner(label: "x", go: bump, tell: say, other: other)
        Button("open") => { open = !open  if open { say(text) } }
        when open { Inner(label: text, go: bump, tell: say, other: { say("o{open}")  bump(3) }) }
    }
}
View Inner(label: Str, go: Fn(Int), tell: Fn(Str), other: Fn()) {
    Button("go {label}") => { go(2)  tell(label)  other()  tell("lit")  go(1) }
}
"#;
    let steps = [0, 1, 2, 1, 1, 0, 2].map(NavStep::Tap);
    parity_nav("callback_chain", source, &steps, false, "");
}

#[test]
fn a_callback_reads_the_row_around_the_call_and_may_remove_it() {
    let source = r#"
type Item = { id: Int, name: Str }
View Main() {
    var xs: List<Item> = [{ id: 1, name: "a" }, { id: 2, name: "b" }, { id: 3, name: "c" }]
    var log = ""
    var total = 0
    let count = xs.len
    let tag = "{count}/{total}"
    Column {
        for i, x in xs key x.id {
            Cell(x.name, at: i, gone: { log = "{log}-{x.name}{i}{tag}"  xs = xs.removeAt(i)  log = log + tag }, add: {|by, why| total += by  log = "{log}+{why}{x.name}{by}{tag}" })
        }
        Text("{log} {tag}")
    }
}
View Cell(name: Str, at: Int, gone: Fn(), add: Fn(Int, Str)) {
    var mine = 0
    Column {
        Button("del {name}{at} {mine}") => { mine += 1  gone()  mine += 1 }
        Button("add {name}") => { mine += 5  let was = name  add(mine, was + "!")  add(by: mine * 2, why: name)  mine = 0 }
    }
}
"#;
    let steps = [1, 3, 5, 0, 3, 1, 2, 0].map(NavStep::Tap);
    parity_nav("callback_rows", source, &steps, false, "");
}

#[test]
fn a_callback_reaches_the_state_of_a_covered_screen_and_its_route() {
    let source = r#"
type Row = { id: Int, name: Str }
View Main() {
    var path = "/"
    var log = ""
    var rows: List<Row> = [{ id: 1, name: "a" }, { id: 2, name: "b" }, { id: 3, name: "c" }]
    Column {
        NavStack(path: path) #[transition: none] {
            route "/" {
                Shelf(bind rows: rows, open: {|r| navigate(path, "/r/{r.id}")  log = "{log}o{r.name}" }, tick: { log = "{log}." })
            }
            route "/r/:id" {|p|
                Detail(id: p.id, drop: { rows = rows.filter(r => "{r.id}" != p.id)  back(path) }, say: {|s| log = "{log}[{s}{p.id}{route.path}]" })
            }
        }
        Text("{log} {rows.len}")
    }
}
View Shelf(bind rows: List<Row>, open: Fn(Row), tick: Fn()) {
    var seen = 0
    every 1000ms => { seen += 1  tick() }
    Column {
        Text("seen {seen}")
        for i, r in rows key r.id {
            Line(row: r, at: i, bind rows: rows, open: { seen += 100  open(r) })
        }
    }
}
View Line(row: Row, at: Int, bind rows: List<Row>, open: Fn()) {
    var opened = 0
    Button("{at}:{row.name}{opened}") => { opened += 1  open()  opened += 1 }
}
View Detail(id: Str, drop: Fn(), say: Fn(Str)) {
    var n = 0
    on unmount => say("bye{n}")
    after 1000ms => say("late")
    Column {
        Text("d{id}")
        Button("say") => { n += 1  say("{n}")  if n > 1 { drop()  say("dropped") } }
        Button("drop") => { drop()  n += 5  say("after{n}") }
    }
}
"#;
    let steps = [
        NavStep::Tap(0),
        NavStep::Tap(0),
        NavStep::Advance(1000),
        NavStep::Tap(0),
        NavStep::Tap(1),
        NavStep::Tap(0),
        NavStep::Tap(1),
        NavStep::Advance(2000),
    ];
    parity_nav("callback_screens", source, &steps, false, "");
}

#[test]
fn lifecycle_effects_and_timers_run_callbacks() {
    let source = r#"
View Main() {
    var on = false
    var log = ""
    var xs = [1, 2]
    Column {
        Button("toggle") => on = !on
        Button("drop") => { xs = xs.removeAt(0) }
        when on {
            Life(who: "w", up: {|s| log = "{log}+{s}" }, down: {|s| log = "{log}-{s}{on}" })
        }
        for i, x in xs key x {
            on unmount => { log = "{log}~{x}{i}" }
            Life(who: "r{x}", up: {|s| log = "{log}+{s}{i}" }, down: {|s| log = "{log}-{s}{x}{i}{xs.len}" })
        }
        Asks(done: { log = "{log}!" })
        Asks()
        Text(log)
    }
}
View Life(who: Str, up: Fn(Str), down: Fn(Str), tick: Fn() = none) {
    var n = 0
    on mount => up(who)
    on unmount => { n += 1  down("{who}{n}") }
    every 1000ms => { n += 1  if n > 1 { up("t{n}") }  tick() }
    Text("{who} {n}")
}
View Asks(done: Fn() = none) {
    on mount => done()
    when done != none { Life(who: "in", up: {|s| done()  done() }, down: {|s| done() }, tick: done) } else { Text("nobody") }
    on mount => done()
}
"#;
    parity_effects(
        "callback-effects",
        source,
        None,
        &[
            EffectStep::Tap(0),
            EffectStep::Advance(500),
            EffectStep::Advance(1000),
            EffectStep::Advance(2000),
            EffectStep::Tap(0),
            EffectStep::Advance(3000),
            EffectStep::Tap(0),
            EffectStep::Tap(1),
            EffectStep::Advance(4000),
            EffectStep::Advance(5000),
        ],
        "",
    );
}

#[test]
fn a_branch_settled_by_a_callback_keeps_the_turn_of_its_effects() {
    let source = r#"
View Main() {
    var log = ""
    var n = 0
    Column {
        Card(name: "a", pick: {|x| n += x  n * 2 })
        Card(name: "b")
        Card(name: "c", save: { log = "{log}s" }, note: {|s| log = "{log}{s}" })
        Text("{log} {n}")
    }
}
View Card(name: Str, pick: Fn(Int) -> Int = none, save: Fn() = none, note: Fn(Str) = none) {
    var k = 0
    Column {
        Text("{name}{k}")
        when pick != none { Button("p") => { let v = pick(3)  k = v } } else { Text("no pick") }
        when save != none {
            on mount => save()
            every 1000ms => { save()  note("t") }
            Button("s") => { save()  k += 1 }
        } else {
            on mount => { k = 7 }
            Text("no save")
        }
        when note == none { on mount => { k += 1 } Text("no note") }
    }
}
"#;
    parity_effects(
        "callback-branches",
        source,
        None,
        &[
            EffectStep::Tap(0),
            EffectStep::Tap(1),
            EffectStep::Tap(0),
            EffectStep::Advance(1500),
        ],
        "",
    );
}

#[test]
fn fields_toggles_and_shared_parameters_run_callbacks() {
    let source = r#"
View Main() {
    var log = ""
    var q = "q"
    let up = "<{q}>"
    Column {
        Search(bind q: q, found: {|v| log = "{log}{v}{up}|"  q = v + "!" })
        Flip(set: {|b| log = "{log}{b}" })
        Text("{log} {q}")
    }
}
View Search(bind q: Str, found: Fn(Str)) {
    var mine = ""
    Column {
        TextField #[bind: mine, input(v) => found(v)]
        Button("again") => { q = "r"  found(mine + q) }
        Text("{mine} {q}")
    }
}
View Flip(set: Fn(Bool)) {
    var on = false
    Column {
        Button("flip") => { on = !on  set(on)  set(!on) }
        Toggle #[bind: on]
    }
}
"#;
    let steps = [
        NavStep::Type {
            field: 0,
            text: "ab",
        },
        NavStep::Tap(0),
        NavStep::Tap(1),
        NavStep::Toggle { tap: 2, ctrl: 0 },
        NavStep::Tap(1),
    ];
    parity_nav("callback_fields", source, &steps, false, "");
}

#[test]
fn a_callback_gives_a_value_to_a_view_or_to_an_action() {
    let source = r#"
type Item = { id: Int, name: Str }
enum Mode { idle, busy(by: Int) }
View Main() {
    var n = 1
    var title = "T"
    var items: List<Item> = [{ id: 1, name: "a" }]
    var on = false
    let base = n * 3
    Column {
        Pick(
            title: title,
            next: {|by| n += by  let was = n  title = "{title}{by}"  was * 10 },
            put: {|x| items = items.push(x)  items = items.push({ ..x, id: x.id + 1 })  title = x.name },
            mode: {|m| match m { .idle => { n = 0 } .busy(by) => { n = by } } },
            label: {|x| let y = "{x}{base}"  "{y}/{y}" },
            half: {|v| v / 2 },
            name: {|v| v ?? "nobody" }
        )
        Button("on") => { on = !on  n += 1 }
        when on { Wrap(fmt: {|x| "w{x}{base}" }) }
        Text("{n} {title} {items.len}")
    }
}
View Pick(title: Str, next: Fn(Int) -> Int, put: Fn(Item), mode: Fn(Mode), label: Fn(Int) -> Str, half: Fn(Float) -> Float, name: Fn(Str?) -> Str) {
    var got = 0
    var opt: Int? = none
    var f = 0.5
    let twice = got * 2
    let file = (s: Str) => { put({ id: 7, name: s }) }
    Column {
        Button("next") => { let a = next(1)  got = next(a)  got += next(2)  opt = next(3)  f = next(4)  file(label(got)) }
        Button("put") => { put({ id: 5, name: title })  put({ id: got, name: "z" }) }
        Button("mode") => { mode(Mode.busy(by: 4))  got = twice + 1  mode(got > 100 ? Mode.idle : Mode.busy(by: twice)) }
        Text("{got} {opt ?? 0} {f} {label(got)} {label(twice)} {half(got)} {half(3)} {name(none)} {name(title)}")
    }
}
View Named(pre: Str = "p", fmt: Fn(Int) -> Str, own: Fn(Int) -> Str = {|x| pre + fmt(x) }) {
    var first = fmt(1)
    var second = own(2) + first
    let live = fmt(3)
    Column { Text("{first} {second} {live} {own(4)}")  Button("again") => { first = fmt(5)  second = live } }
}
View Wrap(fmt: Fn(Int) -> Str) { Column { Named(fmt: fmt)  Named(fmt: {|x| "[{fmt(x)}]" }, own: fmt) } }
"#;
    let steps = [0, 3, 4, 1, 2, 5, 0].map(NavStep::Tap);
    parity_nav("callback_values", source, &steps, false, "");
}

#[test]
fn a_callback_keeps_the_value_it_was_called_with_while_it_writes() {
    let source = r#"
type U = { name: Str, tags: List<Str> }
View Main() {
    var u: U = { name: "ann", tags: ["x"] }
    var all: List<Str> = []
    var last: Str? = none
    var at = 0
    let title = "{u.name}/{u.tags.len}"
    Column {
        Form(
            u: u,
            at: at,
            name: {|s| u = { ..u, name: s }  u.tags = u.tags.push(s) },
            tags: {|ts| all = all.push(ts.join("-"))  u.tags = ts  all = all.push(ts.join("+")) },
            whole: {|v| let before = title  u = v  last = "{before}>{title}"  all = all.push(v.name) },
            maybe: {|m| last = m  all = all.push(last ?? "none") },
            step: {|a, b| at = b  at += a  all[0] = "{a}{b}{at}" }
        )
        Text("{u.name} {u.tags.join(",")} {all.join(",")} {last ?? "-"} {title} {at}")
    }
}
View Form(u: U, at: Int, name: Fn(Str), tags: Fn(List<Str>), whole: Fn(U), maybe: Fn(Str?), step: Fn(Int, Int)) {
    Column {
        Button("name") => { name(u.name + "!")  name(u.name)  name("lit") }
        Button("tags") => { tags(u.tags)  tags(["p", u.name])  tags(u.tags) }
        Button("whole") => { whole(u)  whole({ ..u, name: "w" })  whole({ name: "z", tags: [] }) }
        Button("maybe") => { maybe(none)  maybe("s")  maybe(u.name) }
        Button("step") => { step(at, at + 1)  step(at + 1, at)  step(at, at) }
    }
}
"#;
    let steps = [0, 1, 2, 3, 0, 4, 1].map(NavStep::Tap);
    parity_nav("callback_arguments", source, &steps, false, "");
}

#[test]
fn a_callback_works_on_lists_and_in_rows_that_own_state() {
    let source = r#"
type It = { id: Int, name: Str }
View Main() {
    var xs = [3, 1, 2]
    var k = 2
    var it: It = { id: 1, name: "a" }
    Column {
        Board(xs: xs, fmt: {|x| "<{x * k}>" }, keep: {|x| x >= k }, more: {|n| xs.map(x => x + n) }, pick: {|a| a.id > k ? none : { ..a, id: a.id + k } }, set: {|a| it = a ?? it  k += 1 }, it: it)
        Text("{it.id}{it.name} {k}")
    }
}
View Board(xs: List<Int>, fmt: Fn(Int) -> Str, keep: Fn(Int) -> Bool, more: Fn(Int) -> List<Int>, pick: Fn(It) -> It?, set: Fn(It?), it: It) {
    var seen: List<Str> = []
    Column {
        Text(xs.filter(x => keep(x)).map(x => fmt(x)).join(","))
        for x in more(10) key x { Text(fmt(x)) }
        for x in xs key x { Owner(x: x, fmt: fmt) }
        Button("set") => { set(pick(it))  seen = seen.push(fmt(xs[0] ?? 0)) }
        Text("{pick(it)?.id ?? -1} {seen.join("")} {more(1).len} {keep(1) && keep(2)}")
    }
}
View Owner(x: Int, fmt: Fn(Int) -> Str) {
    var own = x
    let label = fmt(own)
    Column {
        when own < 5 { Press(label: label, go: {|by| own += by * x }) } else { Press(label: "big", go: {|by| own = by }) }
    }
}
View Press(label: Str, go: Fn(Int)) {
    var times = 0
    Button("{label}{times}") => { times += 1  go(times)  go(1) }
}
"#;
    let steps = [0, 1, 2, 3, 0, 3].map(NavStep::Tap);
    parity_nav("callback_lists", source, &steps, false, "");
}

#[test]
fn a_component_may_ask_whether_a_callback_was_given_among_other_things() {
    let source = r#"
View Main() {
    var n = 1
    Column {
        Bar(ready: true)
        Bar(ready: n > 1, fmt: {|x| "<{x}>" }, pick: {|x| n += x  n })
        Text("{n}")
    }
}
View Bar(ready: Bool, fmt: Fn(Int) -> Str = none, pick: Fn(Int) -> Int = none) {
    var k = 0
    let shown = fmt == none ? "{k}!" : fmt(k)
    Column {
        Text(fmt != none ? fmt(k) : "{k}")
        Text(shown)
        Button("go") => { if pick != none && ready { k = pick(1) } else { k -= 1 } }
        Button("or") => { if pick == none || !ready { k += 2 } else { let v = pick(5)  k = v } }
        when fmt != none && ready { Text(fmt(9)) } else { Text("plain") }
        when ready && !(fmt == none) { Text(fmt(8)) }
    }
}
"#;
    let steps = [0, 1, 2, 3, 3, 2, 3].map(NavStep::Tap);
    parity_nav("callback_given", source, &steps, false, "");
}

#[test]
fn a_write_through_a_callback_is_reported_as_the_same_write_of_the_caller() {
    let source = r#"
View Main() {
    var n = 9223372036854775800
    var m = 9223372036854775800
    var same = 1
    Column {
        Button("own") => { n += 5 }
        Button("own again") => { same = 1 }
        Add(add: {|by| m += by }, keep: { same = 1 }, never: { m = 0 })
        Text("{n} {m} {same}")
    }
}
View Add(add: Fn(Int), keep: Fn(), never: Fn(), absent: Fn() = none) {
    Column {
        Button("add") => add(5)
        Button("keep") => keep()
        Button("absent") => absent()
        Button("if") => { if absent != none { never() } }
    }
}
"#;
    let host = r#"
pub mod native;
use native::View;
fn main() {
    let source = include_str!("main.byd");
    let mut view = View::default();
    for turn in 0..3 {
        let own = view.tap(0).unwrap();
        let through = view.tap(2).unwrap();
        assert_eq!(own.changed, through.changed, "turn {turn}");
        assert_eq!(own.overflow.is_some(), through.overflow.is_some(), "turn {turn}");
        let text = |span: std::ops::Range<u32>| &source[span.start as usize..span.end as usize];
        assert_eq!(own.overflow.map(text), (turn == 1 || turn == 2 && native::EDITION == "2027").then_some("n += 5"));
        assert_eq!(through.overflow.map(text), (turn == 1 || turn == 2 && native::EDITION == "2027").then_some("m += by"));
    }
    for quiet in [1, 3, 4, 5] {
        let update = view.tap(quiet).unwrap();
        assert!(!update.changed && update.overflow.is_none(), "action {quiet}");
    }
}
"#;
    let project = Project::new("callback-reports");
    for edition in ["2026", "2027"] {
        let module = project.emit(edition, source);
        let stderr = String::from_utf8_lossy(&module.stderr);
        assert!(module.status.success(), "{stderr}");
        project.run(&module.stdout, host);
    }
}

#[test]
fn a_callback_leaves_only_the_code_of_its_calls() {
    let source = r#"
type U = { name: Str, tags: List<Str> }
View Main() {
    var u: U = { name: "ann", tags: ["x"] }
    var log = "log"
    Column {
        Bar(u: u, used: {|v| log = "{v.name}{v.tags.len} given" }, unused: { log = "uncalled one" }, dead: { log = "uncalled two" })
        Text(log)
    }
}
View Bar(u: U, used: Fn(U), unused: Fn(), dead: Fn(), absent: Fn(Str) = none) {
    Column {
        Button("go") => { used(u)  absent("uncalled three") }
        when absent != none { Button("dead") => dead() }
    }
}
"#;
    let project = Project::new("callback-code");
    for edition in ["2026", "2027"] {
        let output = project.emit(edition, source);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{stderr}");
        let module = String::from_utf8_lossy(&output.stdout);
        assert_eq!(module.matches("}{} given").count(), 1, "{module}");
        assert!(!module.contains("uncalled"), "{module}");
        for word in ["dyn ", "Box<", "Rc<", "RefCell"] {
            assert!(!module.contains(word), "{word}: {module}");
        }
        // What it is given is lent, not copied.
        let tap = module.split("fn tap(").nth(1).unwrap();
        let tap = tap.split("Some(update)").next().unwrap();
        assert!(!tap.contains("clone"), "{tap}");
    }
}

#[test]
fn a_list_only_the_next_let_reads_is_moved_and_the_last_is_kept() {
    let source = |more: &str| {
        format!(
            r#"
type Part = {{ name: Str, size: Int }}
View Main() {{
    var parts: List<Part> = [{{ name: "rod", size: 6 }}]
    var turned = false
    let found = parts.filter(p => p.size > 2)
    let sorted = turned ? found.sortBy(p => p.name) : found.sortBy(p => p.size)
    let rows = turned ? sorted.reverse() : sorted
    {more}
    Column {{
        for p in rows {{ Text(p.name) }}
        Button("turn") => turned = !turned
        Button("one more") => parts = parts.push({{ name: "gear", size: 4 }})
    }}
}}
"#
        )
    };
    let project = Project::new("moved-lists");
    for edition in ["2026", "2027"] {
        let kept = |more: &str| {
            let output = project.emit(edition, &source(more));
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "{stderr}");
            let module = String::from_utf8_lossy(&output.stdout);
            let visit = module.split("pub fn visit(").nth(1).unwrap();
            let visit = visit.split("pub fn ").next().unwrap();
            let lists: Vec<_> = visit.lines().filter(|l| l.contains(".get([")).collect();
            assert!(lists.iter().all(|l| l.contains(".mark()")), "{lists:?}");
            // A copy of one `let` for another, and not of a name to sort by.
            (lists.len(), lists.concat().matches("(&((*_l").count())
        };
        assert_eq!(kept(""), (1, 0));
        // One that something else reads too is kept as well, and copied from.
        let (lists, copies) = kept("Text(\"{sorted.len}\")");
        assert!(lists == 2 && copies > 0, "{lists} {copies}");
    }
}

/// The declarations beside `View Main` of a refused program, the members of
/// `Main`, and what refuses it.
const CALLBACK_REJECTIONS: &[(&str, &str, &str)] = &[
    (
        "View Bar(done: Fn()) { var keep: Fn()? = none  Button(\"a\") => { keep = done } }",
        "Bar(done: up)",
        "a callback is only supported as a parameter of a component",
    ),
    (
        "View Bar(done: Fn()) { var kept = done  Button(\"a\") => done() }",
        "Bar(done: up)",
        "a callback is not a value: it can be called, handed to a component by its name, or compared with `none`",
    ),
    (
        "View Bar(done: Fn()) { let all = [done]  Button(\"a\") => done() }",
        "Bar(done: up)",
        "a callback is not a value",
    ),
    (
        "type Job = { run: Fn() }\nView Bar(job: Job) { Button(\"a\") => job.run() }",
        "Bar(job: { run: up })",
        "a callback is only supported as a parameter of a component",
    ),
    (
        "View Bar(done: Fn()) { Button(\"a\") => done() }",
        "Bar(done: n > 0 ? up : down)",
        "which callback a component gets cannot depend on a running program",
    ),
    (
        "View Bar(done: Fn()) { Button(\"a\") => done() }",
        "Bar(done: n)",
        "a parameter of type `Fn(…)` takes a block, a lambda, an action or a callback by its name, or `none`",
    ),
    (
        "View Tree(depth: Int) { when depth > 0 { Tree(depth - 1) } }",
        "Tree(n)",
        "recursive or excessively nested view",
    ),
    (
        "View Tree(depth: Int) { when depth > 0 { Tree(depth - 1) } }",
        "Tree(1000000)",
        "recursive or excessively nested view",
    ),
    (
        "View Tree(depth: Int) { when depth > 0 { Tree(depth) } }",
        "Tree(1)",
        "recursive or excessively nested view",
    ),
    (
        "View Tree(depth: Int, done: Fn()) { Column { Button(\"a\") => done()  when depth > 0 { Tree(depth: depth - 1, done: done) } } }",
        "Tree(depth: 2, done: up)",
        "recursive or excessively nested view",
    ),
    (
        "View Bar(run: Fn(Fn())) { Button(\"a\") => run({}) }",
        "Bar(run: {|f| f() })",
        "a callback is only supported as a parameter of a component",
    ),
    (
        "View Bar(done: Fn()) { Button(\"a\") => done }",
        "Bar(done: up)",
        "an action or a callback runs when it is called: write `()` after its name",
    ),
    (
        "View Bar(pick: Fn(Int) -> Int) { Text(\"{pick(1)}\") }",
        "Bar(pick: {|x| n += x  n })",
        "a callback that runs an action can only be called in an action",
    ),
    (
        "View Bar(pick: Fn(Int) -> Int) { var k = 0  Button(\"{k}\") => { k = pick(1) + pick(2) } }",
        "Bar(pick: {|x| n += x  n })",
        "a callback that runs an action gives its value to a `let` or a `var` by itself",
    ),
];

#[test]
fn a_callback_that_is_not_known_when_the_module_is_made_is_refused() {
    let project = Project::new("callback-rejections");
    for &(beside, member, reason) in CALLBACK_REJECTIONS {
        let source = format!(
            "View Main() {{\n    var n = 0\n    let up = () => {{ n += 1 }}\n    let down = () => {{ n -= 1 }}\n    Column {{\n        {member}\n        Text(\"{{n}}\")\n    }}\n}}\n{beside}\n"
        );
        for edition in ["2026", "2027"] {
            let output = project.emit(edition, &source);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(!output.status.success(), "{source}");
            assert!(output.stdout.is_empty(), "{source}");
            assert!(
                stderr.contains(&format!("error[aot]: {reason}")),
                "{source}\n{stderr}"
            );
        }
    }
}

#[test]
fn a_view_named_like_a_built_in_one_is_refused() {
    let project = Project::new("shadowed-view");
    let source = "View Main() { Column { Grid(n: 1) } }\nView Grid(n: Int) { Text(\"{n}\") }\n";
    for edition in ["2026", "2027"] {
        let output = project.emit(edition, source);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{edition}");
        assert!(output.stdout.is_empty(), "{edition}");
        assert!(
            stderr.contains("main.byd:2:1: error[IntrinsicShadowed]"),
            "{stderr}"
        );
    }
}

#[test]
fn root_view_is_main_even_when_helper_precedes_it() {
    let source = r#"
View Label(text: Str) {
    Text("label: {text}")
}
View Main() {
    var count = 0
    Column {
        Label("start {count}")
        Button("+") => count += 1
        Text("count {count}")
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
            Node::Text { label, .. } | Node::Button { label, .. } => println!("{label}"),
            _ => {}
        });
    }
}
"#;
    let project = Project::new("helper-before-main");
    for edition in ["2026", "2027"] {
        let result = project.emit(edition, source);
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let mut session = project.interpreted();
        let mut expected = session.labels();
        for _ in 1..3 {
            session.press(session.places(Handled::Tap)[0]);
            expected.push_str(&session.labels());
        }
        session.assert_no_errors();
        assert_eq!(project.printed(&result.stdout, host, edition), expected);
    }
}

#[test]
fn passive_keyed_loop_skips_repeated_keys_in_both_branches() {
    let source = r#"
View Main() {
    var step = 0
    var words = ["a", "b", "c"]
    Column {
        Text("step {step}")
        Button("Next") => {
            if step == 0 {
                words = words.push("a")
            } else {
                words = [
                    "a", "b", "c", "d", "e", "f", "g", "h",
                    "i", "j", "k", "l", "m", "n", "o", "p",
                    "a", "m"
                ]
            }
            step += 1
        }
        for i, word in words key word {
            Text("{i} {word}")
        }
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
            Node::Text { label, .. } | Node::Button { label, .. } => println!("{label}"),
            _ => {}
        });
    }
}
"#;
    let project = Project::new("passive-keyed-repeats");
    for edition in ["2026", "2027"] {
        let result = project.emit(edition, source);
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let mut session = project.interpreted();
        let mut expected = session.labels();
        for _ in 1..3 {
            session.press(session.places(Handled::Tap)[0]);
            expected.push_str(&session.labels());
        }
        let errors = session.interp.errors();
        assert!(
            !errors.is_empty()
                && errors.iter().all(|e| matches!(
                    e,
                    byard_compiler::diagnostics::CompileError::DuplicateForKey { .. }
                )),
            "{errors:?}"
        );
        assert_eq!(project.printed(&result.stdout, host, edition), expected);
    }
}

#[test]
fn vector_handles_from_the_manifest_switch_without_runtime_svg_access() {
    let project = Project::new("vector-switch");
    let source = r#"
fn icon(name: Str) -> Str => "icons/{name}.svg"
View Main(){
    var name="up"
    VectorIcon(icon(name)) #[a11y_hidden:true]
    Button("Switch") => name="down"
}
"#;
    fs::create_dir(project.0.join("icons")).unwrap();
    for file in ["up.svg", "down.svg"] {
        fs::write(
            project.0.join("icons").join(file),
            include_bytes!("../../examples/dev_loop/src/icon.svg"),
        )
        .unwrap();
    }
    let missing = project.emit("2027", source);
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("[assets.vectors] include"));
    let manifest = project.0.join("byard.toml");
    let mut config = fs::read_to_string(&manifest).unwrap();
    config.push_str(
        r#"
[assets.vectors]
include=["icons/down.svg","icons/up.svg","icons/down.svg"]
"#,
    );
    fs::write(manifest, config).unwrap();
    let module = Command::new(env!("CARGO_BIN_EXE_byard-cli"))
        .args(["build", "--emit-rust"])
        .arg(&project.0)
        .output()
        .unwrap();
    assert!(
        module.status.success(),
        "{}",
        String::from_utf8_lossy(&module.stderr)
    );
    fs::remove_dir_all(project.0.join("icons")).unwrap();
    let host = r#"
pub mod native;
use native::{Node,View};
fn main(){
let mut view=View::default();
for (expected,key) in [("icons/up.svg",1),("icons/down.svg",0)]{
let mut button=None;
let mut icon=None;
view.visit(|n|match n{
Node::Vector{slot,path,field,..}=>icon=Some((path,slot,field.len())),
Node::Button{action,..}=>button=Some(action),
_=>{}
});
assert_eq!(icon,Some((expected,key,4096)));
view.tap(button.unwrap()).unwrap();
}
}
"#;
    project.run(&module.stdout, host);
}

#[test]
fn vector_fields_survive_removal_of_the_source_asset() {
    let project = Project::new("vector-fields");
    let source =
        r#"View Main() { Row { VectorIcon("check.svg") VectorIcon("check.svg") #[size: 40] } }"#;
    let svg = project.0.join("check.svg");
    fs::write(&svg, include_bytes!("../../examples/dev_loop/src/icon.svg")).unwrap();
    let module = project.emit("2027", source);
    assert!(
        module.status.success(),
        "{}",
        String::from_utf8_lossy(&module.stderr)
    );
    fs::remove_file(svg).unwrap();
    let host = r#"
mod native;
fn main() {
    assert_eq!((native::SCHEMA,native::EDITION),(22,"2027"));
    let mut view=native::View::default();
    assert!(view.tap(0).map(|u|(u.changed,u.overflow)).is_none());
    let mut seen=Vec::new();
    view.visit(|node| {
        if let native::Node::Vector{slot,path,field,props}=node {
            assert_eq!(path,"check.svg");
            assert_eq!(slot,0);
            assert_eq!(field.len(),32*32*4);
            assert!(field.windows(2).any(|pair|pair[0]!=pair[1]));
            seen.push((field.as_ptr(),props.size));
        }
    });
    assert_eq!(seen.len(),2);
    assert_eq!(seen[0].0,seen[1].0);
    assert_eq!((seen[0].1,seen[1].1),(24.0,40.0));
    println!("ok");
}
"#;
    assert_eq!(project.printed(&module.stdout, host, "2027").trim(), "ok");
    let missing = project.emit("2027", source);
    assert!(!missing.status.success());
    assert_eq!(missing.stdout, b"");
    assert!(
        String::from_utf8_lossy(&missing.stderr).contains("cannot read vector asset check.svg")
    );
}

#[test]
fn let_bound_shadow_lists_animate_on_toggle() {
    let project = Project::new("shadow-lets");
    let source = r"
View Main() {
    var lifted = false
    let rest = [(y: 1, blur: 3, color: 0x33000000)]
    let raised = [(y: 8, blur: 20, color: 0x40000000), (y: 2, blur: 4, color: 0x30000000)]
    Column #[p: 40] {
        Box #[bg: 0xFFFFFF, radius: 12, width: 160, height: 56,
              shadow: lifted ? raised : rest with anim.spring(),
              tap => lifted = !lifted]
    }
}
";
    let module = project.emit("2026", source);
    assert!(
        module.status.success(),
        "{}",
        String::from_utf8_lossy(&module.stderr)
    );
    let host = r#"
pub mod native;
fn collect(view: &native::View) -> Vec<(bool, Vec<(f32, f32, f32, f32, [f32; 4])>)> {
    let mut seen = Vec::new();
    view.visit(|node| {
        if let native::Node::Shadows { cast, moves } = node {
            let spring = matches!(moves, Some((_, native::Curve::Spring { .. })));
            let items = cast.iter().map(|s| (s.x, s.y, s.blur, s.spread, s.color)).collect();
            seen.push((spring, items));
        }
    });
    seen
}
fn main() {
    let mut view = native::View::default();
    let before = collect(&view);
    assert_eq!(before.len(), 1);
    assert!(before[0].0);
    assert_eq!(before[0].1.len(), 1);
    assert_eq!((before[0].1[0].0, before[0].1[0].1, before[0].1[0].2, before[0].1[0].3), (0.0, 1.0, 3.0, 0.0));
    assert!(view.tap(0).is_some_and(|u| u.changed && u.overflow.is_none()));
    let after = collect(&view);
    assert_eq!(after.len(), 1);
    assert!(after[0].0);
    assert_eq!(after[0].1.len(), 2);
    assert_eq!((after[0].1[0].0, after[0].1[0].1, after[0].1[0].2, after[0].1[0].3), (0.0, 8.0, 20.0, 0.0));
    assert_eq!((after[0].1[1].0, after[0].1[1].1, after[0].1[1].2, after[0].1[1].3), (0.0, 2.0, 4.0, 0.0));
    println!("ok");
}
"#;
    assert_eq!(project.printed(&module.stdout, host, "2026").trim(), "ok");
}

#[test]
fn context_fn_callbacks_match_guide_tabs_example() {
    let source = r#"
context TabsStyle {
    current: Int = 0
    select: Fn(Int) = none
}

View Tabs(bind current: Int = 0, content) {
    provide TabsStyle(current: current, select: {|i| current = i })
    Row { content }
}

View Tab(label: Str, index: Int) {
    inject TabsStyle as s
    Button(label) #[color: index == s.current ? 0xFFFFFF : 0x8A8AA0] => s.select(index)
}

View Main() {
    Tabs {
        Tab("Flights", 0)
        Tab("Hotels", 1)
    }
}
"#;
    let host = r#"
pub mod native;
use native::{Node, View};
fn show(view: &View) {
    view.visit(|node| {
        if let Node::Button { label, props, .. } = node {
            let active = props.color.is_some_and(|c| c[0] > 0.9);
            println!("{label}:{active}");
        }
    });
}
fn main() {
    let mut view = View::default();
    show(&view);
    assert!(view.tap(1).unwrap().changed);
    show(&view);
    assert!(view.tap(0).unwrap().changed);
    show(&view);
}
"#;
    let project = Project::new("context-fn-tabs");
    for edition in ["2026", "2027"] {
        let result = project.emit(edition, source);
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let expected =
            "Flights:true\nHotels:false\nFlights:false\nHotels:true\nFlights:true\nHotels:false\n";
        assert_eq!(project.printed(&result.stdout, host, edition), expected);
    }
}

#[test]
fn context_fn_callbacks_preserve_captures_scoping_and_defaults() {
    let source = r#"
context CounterCtx {
    count: Int = 0
    bump: Fn(Int) = none
    format: Fn(Int) -> Str = {|n| "default:{n}" }
}

context ActionsOnly {
    fire: Fn() = none
}

View Provider(step: Int, content) {
    var count = 0
    let bonus = step * 2
    provide CounterCtx(
        count: count,
        bump: {|n| count = count + n + bonus },
        format: {|n| "p{step}:{n}" }
    )
    Column {
        Text("{count}")
        content
    }
}

View Item(label: Str, delta: Int) {
    inject CounterCtx as c
    Column {
        Text("{c.format(c.count)}")
        when c.bump != none {
            Button(label) => c.bump(delta)
        }
    }
}

View Forward(content) {
    inject CounterCtx as outer
    provide CounterCtx(count: outer.count, bump: outer.bump, format: {|n| "fwd:{n}" })
    content
}

View ActionBox(content) {
    var hits = 0
    provide ActionsOnly(fire: { hits = hits + 1 })
    Column {
        Text("hits:{hits}")
        content
    }
}

View Trigger(label: Str) {
    inject ActionsOnly as a
    Button(label) => a.fire()
}

View Main() {
    Column {
        Item("alone", 1)
        Provider(1) {
            Item("outer", 1)
            Provider(3) {
                Item("inner", 2)
            }
            Forward {
                Item("fwd", 1)
            }
        }
        ActionBox {
            Trigger("ping")
        }
    }
}
"#;
    compare::assert_equivalent(
        "context-fn-scoping",
        &format!("//# tap: outer\n//# tap: inner\n//# tap: fwd\n//# tap: ping\n{source}"),
    );
}

#[test]
fn aot_emits_memory_pressure_and_notification_click_dispatch() {
    let source = r#"
View Main() {
    var mounted = true
    var note = "ready"
    var clicked = ""
    on memory_pressure(level) => {
        match level {
            MemoryPressure.moderate => note = "moderate"
            MemoryPressure.critical => note = "critical"
        }
    }
    on notification_click(id) => {
        clicked = id
    }
    when mounted {
        on memory_pressure(lvl) => {
            note = "{note}:inner"
        }
        on notification_click => {
            clicked = "{clicked}!"
        }
    }
    Column {
        Button("Toggle") => mounted = !mounted
        Text("{note}")
        Text("{clicked}")
    }
}
"#;
    let project = Project::new("lifecycle-events");
    let output = project.emit("2026", source);
    assert!(
        output.status.success(),
        "expected success, stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let code = String::from_utf8_lossy(&output.stdout);
    assert!(code.contains("memory_pressure: Vec<(usize, usize)>"));
    assert!(code.contains("notification_clicks: Vec<(usize, usize)>"));
    assert!(code.contains("fn run_memory_pressure("));
    assert!(code.contains("fn run_notification_click("));
    assert!(code.contains("pub fn memory_pressure(&mut self, level: &str) -> Option<Update>"));
    assert!(code.contains("pub fn notification_click(&mut self, id: &str) -> Option<Update>"));
    assert!(code.contains("self.memory_pressure.retain("));
    assert!(code.contains("self.memory_pressure.push("));
    assert!(code.contains("self.notification_clicks.retain("));
    assert!(code.contains("self.notification_clicks.push("));
}

#[test]
fn images_compile_static_and_dynamic_sources() {
    let project = Project::new("images");
    let source = r#"
View Main() {
    var icon: Str = "a.png"
    Column {
        Image("brand.png") #[width: 132, height: 82, radius: 18, fit: cover, opacity: 0.8]
        Image(icon) #[width: 36, height: 36, a11y_hidden: true]
        Button("Swap") => { icon = "b.png" }
    }
}
"#;
    let module = project.emit("2027", source);
    assert!(
        module.status.success(),
        "{}",
        String::from_utf8_lossy(&module.stderr)
    );
    let host = r#"
#[allow(dead_code)]
mod native;
fn main() {
    let mut view = native::View::default();
    let collect = |view: &native::View| {
        let mut seen = Vec::new();
        let mut hidden = Vec::new();
        view.visit(|node| match node {
            native::Node::Area(area) => hidden.push(area.hidden),
            native::Node::Image { src, props } => {
                seen.push((src.to_string(), props.width, props.height, props.fit, props.radius[0], props.opacity));
            }
            _ => {}
        });
        (seen, hidden)
    };
    let (first, hidden) = collect(&view);
    assert_eq!(first.len(), 2);
    assert_eq!(first[0].0, "brand.png");
    assert_eq!((first[0].1, first[0].2), (Some(132.0), Some(82.0)));
    assert_eq!(first[0].3, native::ImageFit::Cover);
    assert_eq!(first[0].4, 18.0);
    assert_eq!(first[0].5, 0.8);
    assert_eq!(first[1].0, "a.png");
    assert_eq!((first[1].1, first[1].2), (Some(36.0), Some(36.0)));
    assert_eq!(first[1].3, native::ImageFit::Fill);
    assert_eq!(hidden, vec![true]);

    assert!(view.tap(0).unwrap().changed);
    let (second, _) = collect(&view);
    assert_eq!(second[1].0, "b.png");
    println!("ok");
}
"#;
    assert_eq!(project.printed(&module.stdout, host, "2027").trim(), "ok");
}

#[test]
fn nested_collections_match_the_interpreter() {
    compare::assert_equivalent(
        "nested_collections",
        r#"
type Wrap<T> = { value: T }
type Inventory = { x: Map<Str, Int> }
View Main() {
    var b: Inventory = { x: ["a": 1] }
    var w: Wrap<Map<Str, Int>> = { value: ["a": 2] }
    var xs: List<List<Int>> = [[1], [2]]
    var tags: Set<Int> = Set([1, 2])
    var m: Map<Str, Int> = ["a": 1]
    on mount => { m["b"] = 4 }
    Column {
        Text("{xs.len} {[[1]].len} {tags.len} {m.len}")
        Text("{b.x.len} {w.value.len}")
        for k, v in m { Text("{k}: {v}") }
    }
}
"#,
    );
}

#[test]
fn remapped_shortcuts_follow_state_and_release() {
    let project = Project::new("shortcut-release");
    let source = r#"
View Main() {
    var keys = "ctrl+j"
    var count = 0
    shortcut "ctrl+f" #[keys: keys] => count++
    Column {
        Text("{count}")
        Button("Change") => keys = "ctrl+k"
    }
}
"#;
    let host = r#"
pub mod native;
fn main() {
    let mut view = native::View::default();
    assert!(view.shortcut(2, "f").is_none());
    assert!(view.shortcut(0, "j").is_none());
    assert!(view.shortcut(2, "j").is_some_and(|u| u.changed));
    assert!(view.shortcut(2, "j").is_none_or(|u| !u.changed));
    view.shortcut_key_up("j");
    assert!(view.shortcut(2, "j").is_some_and(|u| u.changed));
    assert!(view.tap(0).is_some_and(|u| u.changed));
    assert!(view.shortcut(2, "j").is_none());
    assert!(view.shortcut(2, "k").is_some_and(|u| u.changed));
    view.clear_shortcut_held();
    assert!(view.shortcut(2, "k").is_some_and(|u| u.changed));
    assert_eq!(view.state(), &[4]);
    println!("ok");
}
"#;
    for edition in ["2026", "2027"] {
        let module = project.emit(edition, source);
        assert!(
            module.status.success(),
            "{}",
            String::from_utf8_lossy(&module.stderr)
        );
        assert_eq!(project.printed(&module.stdout, host, edition).trim(), "ok");
    }
}

#[test]
fn persisted_store_roundtrips_defaults_diagnostics_and_mutations() {
    let project = Project::new("persisted-store");
    let source = r#"
type User = { name: Str }
store Settings persist "settings" { dark: Bool = false, size: Int = 14, user: User? = none }

View Main() {
    inject Settings as settings
    Column {
        Text("{settings.dark} {settings.size} {settings.user?.name ?? "nobody"}")
        Button("Update") => {
            settings.dark = !settings.dark
            settings.size += 2
            settings.user = { name: "Ada" }
        }
    }
}
"#;
    let host = STORE_HOST;
    for edition in ["2026", "2027"] {
        let module = project.emit(edition, source);
        assert!(
            module.status.success(),
            "{}",
            String::from_utf8_lossy(&module.stderr)
        );
        assert_eq!(project.printed(&module.stdout, host, edition).trim(), "ok");
    }
}

#[test]
fn persisted_nested_store_like_web_shell_roundtrips() {
    let project = Project::new("persisted-nested-store");
    let source = r#"
type Tab = {
    id: Int,
    title: Str,
    history: List<Str>,
    progress: Float,
    sleeping: Bool,
}

store Shell persist "web_shell" {
    nextId: Int = 3,
    active: Int = 1,
    tabs: List<Tab> = [
        {
            id: 1,
            title: "example.com",
            history: ["https://example.com/"],
            progress: 1.0,
            sleeping: false,
        },
    ],
}

View Main() {
    inject Shell as shell
    Column {
        Text("{shell.nextId} {shell.active} {shell.tabs.len}")
        Button("Add") => {
            shell.tabs = shell.tabs.push({
                id: shell.nextId,
                title: "byard.dev",
                history: ["https://byard.dev/"],
                progress: 0.5,
                sleeping: true,
            })
            shell.active = shell.nextId
            shell.nextId += 1
        }
    }
}
"#;
    let host = NESTED_STORE_HOST;
    let module = project.emit("2027", source);
    assert!(
        module.status.success(),
        "{}",
        String::from_utf8_lossy(&module.stderr)
    );
    assert_eq!(project.printed(&module.stdout, host, "2027").trim(), "ok");
}

#[test]
fn leaving_branch_keeps_the_rows_it_last_drew() {
    compare::assert_equivalent(
        "leaving-list",
        r#"
//# tap: More
//# tap: Clear
//# wait: 500
View Main() {
    var xs = [1]
    Column {
        Button("More") => xs = xs.push(2)
        Button("Clear") => xs = []
        when xs.len > 0 {
            Box {
                on leave { opacity: 0.0 }
                for x in xs key x { Text("{x}") }
            }
        }
    }
}
"#,
    );
}

const STORE_HOST: &str = r#"
pub mod native;
use native::{Answer, Call, CONTRACTS, Data, Failure, Node, Order, View};

fn text_of(view: &View) -> String {
    let mut found = String::new();
    view.visit(|node| {
        if let Node::Text { label, .. } = node {
            found = format!("{label}");
        }
    });
    found
}

fn main() {
    let mut view = View::default();
    assert_eq!(CONTRACTS.len(), 1);
    assert_eq!(CONTRACTS[0].name, "Store");
    let orders = view.take_orders();
    assert_eq!(orders.len(), 3);
    let mut ids = Vec::new();
    for order in orders {
        match order {
            Order::Start {
                id,
                call: Call::M0 { p0, p1: Data::Record(fields) },
            } => {
                assert_eq!(p0, "settings");
                assert!(fields.is_empty());
                ids.push(id);
            }
            _ => panic!("expected Store.get(\"settings\", {{}})"),
        }
    }
    assert_eq!(text_of(&view), "false 14 nobody");

    // Missing saved record keeps all defaults.
    let empty: Vec<_> = ids
        .iter()
        .map(|&id| (id, Answer::M0(Ok(Data::Record(Vec::new())))))
        .collect();
    assert!(view.answer(empty).is_some());
    assert_eq!(text_of(&view), "false 14 nobody");

    // Mutate and capture the persisted Store.set payload.
    assert!(view.tap(0).is_some_and(|u| u.changed));
    assert_eq!(text_of(&view), "true 16 Ada");
    let orders = view.take_orders();
    let saved = match orders.as_slice() {
        [Order::Start { call: Call::M1 { p0, p1: Data::Record(fields) }, .. }] => {
            assert_eq!(p0, "settings");
            fields
        }
        _ => panic!("expected Store.set after mutation"),
    };

    // A fresh view restores the saved fields.
    let mut restarted = View::default();
    let restart_ids: Vec<_> = restarted
        .take_orders()
        .into_iter()
        .map(|order| match order {
            Order::Start { id, call: Call::M0 { .. } } => id,
            _ => panic!("expected Store.get on restart"),
        })
        .collect();
    let answers: Vec<_> = restart_ids
        .iter()
        .map(|&id| (id, Answer::M0(Ok(Data::Record(saved.clone())))))
        .collect();
    assert!(restarted.answer(answers).is_some());
    assert_eq!(text_of(&restarted), "true 16 Ada");

    // Storage failure keeps defaults.
    let mut failed = View::default();
    let fail_ids: Vec<_> = failed
        .take_orders()
        .into_iter()
        .map(|order| match order {
            Order::Start { id, call: Call::M0 { .. } } => id,
            _ => panic!("expected Store.get"),
        })
        .collect();
    let fail_answers: Vec<_> = fail_ids
        .iter()
        .map(|&id| {
            (
                id,
                Answer::Failed(Failure {
                    kind: "storage".into(),
                    message: "corrupt".into(),
                }),
            )
        })
        .collect();
    assert!(failed.answer(fail_answers).is_some());
    assert_eq!(text_of(&failed), "false 14 nobody");

    // Partial/invalid field type restores valid fields and keeps default for the bad one.
    let mut partial = View::default();
    let partial_ids: Vec<_> = partial
        .take_orders()
        .into_iter()
        .map(|order| match order {
            Order::Start { id, call: Call::M0 { .. } } => id,
            _ => panic!("expected Store.get"),
        })
        .collect();
    let partial_record = Data::Record(vec![
        ("dark".into(), Data::Bool(true)),
        ("size".into(), Data::Str("big".into())),
    ]);
    let partial_answers: Vec<_> = partial_ids
        .iter()
        .map(|&id| (id, Answer::M0(Ok(partial_record.clone()))))
        .collect();
    assert!(partial.answer(partial_answers).is_some());
    assert_eq!(text_of(&partial), "true 14 nobody");
    println!("ok");
}
"#;

const NESTED_STORE_HOST: &str = r#"
pub mod native;
use native::{Answer, Call, Data, Node, Order, View};

fn text_of(view: &View) -> String {
    let mut found = String::new();
    view.visit(|node| {
        if let Node::Text { label, .. } = node {
            found = format!("{label}");
        }
    });
    found
}

fn main() {
    let mut view = View::default();
    let get_ids: Vec<_> = view
        .take_orders()
        .into_iter()
        .map(|order| match order {
            Order::Start { id, call: Call::M0 { p0, p1: Data::Record(fields) } } => {
                assert_eq!(p0, "web_shell");
                assert!(fields.is_empty());
                id
            }
            _ => panic!("expected Store.get(\"web_shell\", {{}})"),
        })
        .collect();
    assert_eq!(get_ids.len(), 3);
    assert_eq!(text_of(&view), "3 1 1");

    assert!(view.tap(0).is_some_and(|u| u.changed));
    assert_eq!(text_of(&view), "4 3 2");
    let orders = view.take_orders();
    let saved = match orders.as_slice() {
        [Order::Start { call: Call::M1 { p0, p1: Data::Record(fields) }, .. }] => {
            assert_eq!(p0, "web_shell");
            fields
        }
        _ => panic!("expected Store.set after mutation"),
    };

    let mut restarted = View::default();
    let restart_ids: Vec<_> = restarted
        .take_orders()
        .into_iter()
        .map(|order| match order {
            Order::Start { id, call: Call::M0 { .. } } => id,
            _ => panic!("expected Store.get on restart"),
        })
        .collect();
    let answers: Vec<_> = restart_ids
        .iter()
        .map(|&id| (id, Answer::M0(Ok(Data::Record(saved.clone())))))
        .collect();
    assert!(restarted.answer(answers).is_some());
    assert_eq!(text_of(&restarted), "4 3 2");
    println!("ok");
}
"#;
#[test]
fn controller_returns_a_map_as_the_whole_reply() {
    let project = Project::new("map-reply");
    let descriptors = project.0.join("controllers");
    fs::create_dir(&descriptors).unwrap();
    fs::write(
        descriptors.join("Tests.json"),
        r#"{
        "format":[1,0], "name":"Tests", "types":{},
        "methods":{"outcomes":{"params":[],"ok":"Map<Str, Str>"}}
    }"#,
    )
    .unwrap();
    let source = r#"
View Main() {
    inject Tests as tests
    var outcomes: Map<Str, Str> = [:]
    on mount => { tests.outcomes() ok reply => { outcomes = reply } }
    Column { for name, result in outcomes { Text("{name}/{result}") } }
}
"#;
    for edition in ["2026", "2027"] {
        let output = project.emit(edition, source);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        project.run(
            &output.stdout,
            r#"
pub mod native;
use native::*;
fn main() {
    let mut view=View::default();
    assert_eq!(view.take_orders().len(),1);
    let reply=vec![("z".into(),"pass".into()),("a".into(),"fail".into())];
    assert!(view.answer(vec![(1, Answer::M0(Ok(reply)))]).unwrap().changed);
    let mut labels=Vec::new();
    view.visit(|node| if let Node::Text{label,..}=node {labels.push(label.to_string())});
    assert_eq!(labels,["z/pass","a/fail"]);
}
"#,
        );
    }
}

#[test]
fn controller_projects_nested_lists_of_inspector_records() {
    let project = Project::new("nested-inspector");
    let descriptors = project.0.join("controllers");
    fs::create_dir(&descriptors).unwrap();
    fs::write(
        descriptors.join("Designer.json"),
        r#"{
        "format":[1,0], "name":"Designer",
        "types":{
            "A":{"record":{"groups":"List<B>"}},
            "B":{"record":{"rows":"List<C>"}},
            "C":{"record":{"parts":"List<D>"}},
            "D":{"record":{"name":"Str"}}
        },
        "methods":{"inspector":{"params":[],"each":"A"}}
    }"#,
    )
    .unwrap();
    let source = r"
type D = { name: Str }
type C = { parts: List<D> }
type B = { rows: List<C> }
type A = { groups: List<B> }
View Main() {
    inject Designer as designer
    var groups: List<B> = []
    on mount => {
        designer.inspector() each reply => {
            let state = reply as A
            groups = state.groups
        }
    }
    Column {
        for group in groups {
            for row in group.rows {
                for part in row.parts { Text(part.name) }
            }
        }
    }
}
";
    for edition in ["2026", "2027"] {
        let output = project.emit(edition, source);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        project.run(
            &output.stdout,
            r#"
pub mod native;
use native::*;
fn main() {
    let mut view=View::default();
    assert_eq!(view.take_orders().len(),1);
    let part=Payload0T3{f0:"width".into()};
    let row=Payload0T2{f0:vec![part]};
    let group=Payload0T1{f0:vec![row]};
    let reply=Payload0{f0:vec![group]};
    assert!(view.answer(vec![(1, Answer::M0(Step::Item(reply)))]).unwrap().changed);
    let mut labels=Vec::new();
    view.visit(|node| if let Node::Text{label,..}=node {labels.push(label.to_string())});
    assert_eq!(labels,["width"]);
}
"#,
        );
    }
}

#[test]
fn controller_maps_in_records_keep_keys_and_project_nested_values() {
    let project = Project::new("controller-map");
    let descriptors = project.0.join("controllers");
    fs::create_dir(&descriptors).unwrap();
    fs::write(
        descriptors.join("Settings.json"),
        r#"{
        "format":[1,0], "name":"Settings",
        "types":{
            "Options":{"record":{"languages":"Map<Str, Prefs>", "keys":"Map<Str, Str>"}},
            "Prefs":{"record":{"size":"Int"}}
        },
        "methods":{"load":{"params":[], "ok":"Options"}}
    }"#,
    )
    .unwrap();
    let source = r#"
type Prefs = { size: Int }
type Options = { languages: Map<Str, Prefs>, keys: Map<Str, Str> }
View Main() {
    inject Settings as settings
    var size = 0
    var key = ""
    on mount => {
        settings.load() ok reply => {
            let options = reply as Options
            size = options.languages["es"]?.size ?? 0
            key = options.keys["save"] ?? ""
        }
    }
    Text("{size}/{key}")
}
"#;
    for edition in ["2026", "2027"] {
        let output = project.emit(edition, source);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        project.run(
            &output.stdout,
            r#"
pub mod native;
use native::*;
fn main() {
    let mut view=View::default();
    assert_eq!(view.take_orders().len(),1);
    let reply=Payload0 {
        f0:vec![("en".into(),Payload0T1{f0:17}),("es".into(),Payload0T1{f0:21})],
        f1:vec![("save".into(),"ctrl+s".into())]
    };
    assert!(view.answer(vec![(1,Answer::M0(Ok(reply)))]).unwrap().changed);
    let mut labels=Vec::new();
    view.visit(|node| if let Node::Text{label,..}=node {labels.push(label.to_string())});
    assert_eq!(labels,["21/ctrl+s"]);
}
"#,
        );
    }
}

#[test]
fn controller_dynamic_field_decodes_after_prior_writes_in_if_let() {
    let project = Project::new("controller-checked-if-let");
    let descriptors = project.0.join("controllers");
    fs::create_dir(&descriptors).unwrap();
    fs::write(
        descriptors.join("Files.json"),
        r#"{
        "format":[1,0], "name":"Files",
        "types":{"File":{"record":{"value":"Any","problem":"Str?"}}},
        "methods":{"watch":{"params":[], "each":"File"}}
    }"#,
    )
    .unwrap();
    let source = r#"
type Config = { height: Int? }
View Main() {
    inject Files as files
    var problem = ""
    var height = 0
    on mount => {
        files.watch() each file => {
            problem = file.problem ?? ""
            if let config = file.value as Config? {
                height = config.height ?? 44
            }
        }
    }
    Text("{problem}/{height}")
}
"#;
    let output = project.emit("2027", source);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    project.run(&output.stdout,r#"
pub mod native;
use native::*;
fn main(){
    let mut view=View::default();
    assert_eq!(view.take_orders().len(),1);
    let value=Data::Record(vec![("height".into(),Data::Int(72))]);
    for (value,msg,expected) in [(value,"first","first/72"),(Data::Unit,"missing","missing/72"),(Data::Bool(false),"invalid","invalid/72")] {
        let reply=Payload0{f0:value,f1:Some(msg.into())};
        view.answer(vec![(1,Answer::M0(Step::Item(reply)))]);
        let mut labels=Vec::new();
        view.visit(|node| if let Node::Text{label,..}=node {labels.push(label.to_string())});
        assert_eq!(labels,[expected]);
    }
}
"#);
}

#[test]
fn native_theme_replaces_and_clears_each_palette() {
    compare::assert_equivalent(
        "palette-writes",
        r##"
//# tap: Sand
//# tap: Sand
//# tap: Night
//# tap: Flip
//# tap: Clear
//# tap: Flip
View Main() {
    inject Theme as t
    Column #[bg: t.surface] {
        Text("{t.surface} {t.onSurface}") #[color: t.onSurface]
        Button("Sand") => t.lightColors = ["surface": "#abc", "on_surface": "broken"]
        Button("Night") => t.darkColors = ["surface": 123456, "onSurface": -1]
        Button("Flip") => t.dark = !t.dark
        Button("Clear") => t.darkColors = [:]
    }
}
"##,
    );
}

#[test]
fn compiled_menu_tracks_actions_and_state_in_both_editions() {
    let project = Project::new("native-menu");
    let source = r#"
View Main() {
    var pinned=false
    MenuBar {
        Menu("File") {
            MenuItem("Pin") #[checked: pinned, shortcut: "mod+p"] => pinned = !pinned
            Separator
            Menu("More") {
                MenuItem("Copy") #[enabled: pinned, role: copy] => { }
            }
        }
    }
    Text("content")
}
"#;
    let host = r#"
pub mod native;
use native::{MenuEntry,Node,View};
fn ids(v:&View,checked:bool)->(usize,usize) {
    let bar=v.menu_entries();
    let [MenuEntry::Menu(file)]=bar.as_slice() else {panic!()};
    let [MenuEntry::Item(pin),MenuEntry::Separator,MenuEntry::Menu(more)]=file.children.as_slice() else {panic!()};
    let [MenuEntry::Item(copy)]=more.children.as_slice() else {panic!()};
    assert_eq!(pin.checked,Some(checked));
    assert_eq!(copy.enabled,checked);
    assert_eq!(copy.role,Some("copy"));
    assert_eq!(pin.shortcut,Some("mod+p"));
    (file.id,pin.id)
}
fn main(){
    let mut v=View::default();
    let (file,pin)=ids(&v,false);
    let labels=|v:&View|{
        let mut labels=vec![];
        v.visit(|n|if let Node::Text{label,..}=n {labels.push(label.to_string())});
        labels
    };
    assert_eq!(labels(&v),["File","content"]);
    assert!(!v.tap(file).unwrap().changed);
    assert!(labels(&v).contains(&"Pin".to_owned()));
    assert!(v.tap(pin).unwrap().changed);
    assert_eq!(ids(&v,true),(file,pin));
    assert_eq!(labels(&v),["File","content"]);
}
"#;
    for edition in ["2026", "2027"] {
        let output = project.emit(edition, source);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        project.run(&output.stdout, host);
    }
}

#[test]
fn compiled_platform_commands_preserve_the_target_and_argument_order() {
    let project = Project::new("platform-commands");
    fs::write(
        project.0.join("main.byd"),
        r#"
View Main() {
    var hits=0
    Browser #[url: "start", width: 200, height: 80, found(n) => hits=n, result(r) => { if r.ready { hits=r.count } }] as page
    Document as reader
    Button("Run") => {
        page.back()
        page.find("needle", true)
        reader.find("other") ok n => { hits=n } err e => { hits=0 }
    }
    Text("{hits}")
}
"#,
    )
    .unwrap();
    for edition in ["2026", "2027"] {
        fs::write(
            project.0.join("byard.toml"),
            format!(
                r#"
[project]
name = "commands"
entry = "main.byd"
edition = "{edition}"
[platform_views.Browser]
url = "str"
events = ["found", "result"]
[platform_views.Browser.commands]
back = {{}}
find = {{ args = ["str", "bool"] }}
[native_views.Document.commands]
find = {{ args = ["str"], returns = "int" }}
"#
            ),
        )
        .unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_byard-cli"))
            .args(["build", "--emit-rust"])
            .arg(&project.0)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        project.run(&output.stdout,r#"
pub mod native;
use native::{Node,PlatformProp,View};
fn main(){
    let mut v=View::default();
    let mut button=None;
    v.visit(|node|if let Node::Button{action,..}=node{button=Some(action)});
    v.tap(button.unwrap()).unwrap();
    let calls=v.take_platform_commands();
    assert_eq!(calls.len(),3);
    assert_eq!(calls[0].native,None);
    let [Some(ok),Some(err)]=calls[2].native.unwrap() else{panic!("missing reply arms")};
    assert_eq!(calls[2].anchor,"reader");
    assert!(v.act(ok,&native::Details{reply:Some(&PlatformProp::Int(17)),..Default::default()}).unwrap().changed);
    assert_eq!(v.state(),&[17]);
    assert!(v.act(err,&native::Details::default()).unwrap().changed);
    assert_eq!(v.state(),&[0]);
    let mut handlers=Vec::new();
    v.visit(|node|if let Node::Platform{events,native:false,..}=node{handlers=events});
    assert_eq!(handlers.len(),2);
    let handle=|key:&str|handlers.iter().find(|(name,_)|name==key).unwrap().1;
    let mut emit=|name:&str,value|v.act(handle(name),&native::Details{reply:Some(&value),..Default::default()});
    assert!(emit("found",PlatformProp::Int(8)).unwrap().changed);
    assert!(emit("result",PlatformProp::Record(vec![("ready".into(),PlatformProp::Bool(true))])).is_none());
    assert!(emit("result",PlatformProp::Record(vec![("count".into(),PlatformProp::Int(42)),("ready".into(),PlatformProp::Bool(true))])).unwrap().changed);
    assert_eq!(v.state(),&[42]);
    assert_eq!((calls[0].anchor,calls[0].name),("page","back"));
    assert!(calls[0].args.is_empty());
    assert_eq!((calls[1].anchor,calls[1].name),("page","find"));
    assert!(matches!(calls[1].args.as_slice(),[PlatformProp::Str(s),PlatformProp::Bool(true)] if s=="needle"));
    assert!(v.take_platform_commands().is_empty());
}
"#);
    }
}

#[test]
fn compiled_menu_at_pointer_closes_and_rejects_retired_taps() {
    let project = Project::new("context-popup");
    let source = r#"
View Main() {
    var pinned = false
    Row #[width: 240, height: 60] {
        Text("Tab")
        ContextMenu { MenuItem("Pin") #[checked: pinned] => pinned = !pinned }
        Text("Tail")
    }
}
"#;
    let host = r"
pub mod native;
use native::{Details,Event,MenuEntry,Node,View};
fn main(){
    let mut view=View::default();
    let mut owner=None;
    view.visit(|node| if let Node::Area(area)=node {
        for &(event,id) in area.on { if event==Event::Context {owner=Some(id);} }
    });
    let owner=owner.unwrap();
    assert!(view.menu_entries().is_empty());
    let item=|view:&View|match view.collect_menu(Some(owner)).pop().unwrap() {
        MenuEntry::Item(item)=>item,
        _=>panic!(),
    };
    let tap=item(&view).tap;
    assert_eq!(item(&view).checked,Some(false));
    assert!(view.tap(tap).is_none());
    view.act(owner,&Details{x:25.,y:38.,..Default::default()}).unwrap();
    let mut pos=None;
    view.visit(|node| if let Node::AnchorPoint(x,y)=node {pos=Some((x,y));});
    assert_eq!(pos,Some((25.,38.)));
    assert!(view.tap(tap).unwrap().changed);
    assert_eq!(item(&view).checked,Some(true));
    assert!(view.tap(tap).is_none());
    view.visit(|node|assert!(!matches!(node,Node::Overlay{..})));
}
";
    for edition in ["2026", "2027"] {
        let output = project.emit(edition, source);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        project.run(&output.stdout, host);
    }
}

#[test]
fn split_prefix_is_total_only_with_a_nonempty_separator() {
    compare::assert_equivalent(
        "split-prefix",
        r#"
type Name = { head: Str }
fn prefix(text: Str) -> Str => text.split("::")[0]
View Main() {
    let name: Name = { head: prefix("a::b::c") }
    Column {
        Text(name.head)
        Text(prefix(""))
        Text(prefix("::b"))
        Text(prefix("whole"))
        Text("".split("")[0] ?? "empty")
        Text("whole".split("::")[1] ?? "missing")
    }
}
"#,
    );
}

#[test]
fn native_optional_guard_keeps_the_rest_of_the_condition() {
    compare::assert_equivalent(
        "guarded-frame",
        r#"
//# tap: Show
//# tap: Next
//# tap: Show
//# tap: Next
//# tap: Show
type Frame = {file: Str, id: Int}
fn pickFrame(files: List<Frame>, index: Int) -> Frame? => files.filter(f => f.id == index).first()
fn showFile(path: Str) -> Str => path
View Main() {
    var files = [{file: "", id: 0}, {file: "main.byd", id: 1}]
    var index = 0
    var shown = ""
    Column {
        Button("Show") => {
            let at = pickFrame(files, index)
            if at != none && at.file != "" { shown = showFile(at.file) } else { shown = "unknown" }
        }
        Button("Next") => index += 1
        Text(shown)
    }
}
"#,
    );
}

#[test]
fn iris_emits_a_window_module_with_only_the_platform_host() {
    let iris = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../iris");
    let output = Command::new(env!("CARGO_BIN_EXE_byard-cli"))
        .args(["build", "--emit-window"])
        .arg(iris)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let source = std::str::from_utf8(&output.stdout).unwrap();
    assert!(source.contains("pub fn program()"));
    assert!(source.contains("Node::CodeEditor"));
    assert!(!source.contains("byard_core::"));
    assert!(!source.contains("byard_compiler::"));
}

#[test]
fn iris_launch_projects_preferences_from_the_shipping_contract() {
    let project = Project::new("iris-launch");
    let descriptors = project.0.join("controllers");
    fs::create_dir(&descriptors).unwrap();
    fs::write(
        descriptors.join("Iris.json"),
        include_bytes!("../../../iris/controllers/Iris.json"),
    )
    .unwrap();
    let source = r#"
type Prefs = { language: Str }
type SettingsNow = { languages: Map<Str, Prefs>, keys: Map<Str, Str> }
type Launch = { now: SettingsNow }
View Main() {
    inject Iris as iris
    var language = ""
    on mount => {
        iris.launch() ok reply => {
            let launch = reply as Launch
            language = launch.now.languages["es"]?.language ?? ""
        }
    }
    Text(language)
}
"#;
    for edition in ["2026", "2027"] {
        let output = project.emit(edition, source);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        project.run(
            &output.stdout,
            r"
pub mod native;
fn main() {
    let mut view = native::View::default();
    assert_eq!(view.take_orders().len(), 1);
}
",
        );
    }
}

#[test]
fn native_palette_reverses_scheme_fades_and_restarts_from_a_repaint() {
    let project = Project::new("palette-reversal");
    fs::write(
        project.0.join("byard.toml"),
        "[project]\nname = \"palette\"\nentry = \"main.byd\"\nedition = \"2027\"\n",
    )
    .unwrap();
    let source = r#"
View Main() {
    inject Theme as t
    Column {
        Text("{t.surface}")
        Button("Flip") => t.dark = !t.dark
        Button("Paint") => t.lightColors = ["surface": 0]
    }
}
"#;
    fs::write(project.0.join("main.byd"), source).unwrap();
    let mut theme = byard_compiler::interp::theme::Theme::byard_base();
    theme.active_dark = false;
    theme.transition_ms = 100;
    let module = byard_compiler::aot::emit_rust(&project.program(), &theme).unwrap();
    project.run(
        module.as_bytes(),
        r"
pub mod native;
use native::{Node, View};
fn sample(v: &mut View, time: u64) -> i64 {
    let _ = v.advance(time);
    let mut result = None;
    v.visit(|node| if let Node::Text {label,..} = node {
        result = Some(label.to_string().parse().unwrap());
    });
    // Interpolated colours have an explicit alpha channel, unlike opaque tokens.
    let hex: i64 = result.unwrap();
    assert!(hex >> 24 == 0 || hex >> 24 == 0x1ff);
    hex & 0xffffff
}
fn main() {
    let mut v = View::default();
    let light = sample(&mut v, 0);
    assert!(!v.animates());
    v.tap(0).unwrap();
    assert_eq!(sample(&mut v, 0), light);
    let quarter = sample(&mut v, 25);
    assert_ne!(quarter, light);
    assert!(v.animates());
    v.tap(0).unwrap();
    assert_eq!(sample(&mut v, 25), quarter);
    assert_eq!(sample(&mut v, 50), light);
    assert!(!v.animates());
    v.tap(1).unwrap();
    assert_eq!(sample(&mut v, 50), light);
    let half = sample(&mut v, 100);
    assert_ne!(half, light);
    v.tap(0).unwrap();
    assert_eq!(sample(&mut v, 100), half);
    assert!(v.animates());
    assert_ne!(sample(&mut v, 150), sample(&mut v, 200));
    v.tap(0).unwrap();
    sample(&mut v, 200);
    assert_eq!(sample(&mut v, 300), 0);
    assert!(!v.animates());
}
",
    );
}

#[test]
fn focused_text_field_observes_navigation_and_editing_keys() {
    compare::assert_equivalent(
        "field-key",
        r#"
//# key: Tab
//# append: 0 hello
//# key: ArrowDown
//# key: Backspace
//# key: PageUp
View Main() {
    var text = ""
    var last = ""
    Column {
        TextField #[bind: text, width: 200, height: 40, key_down(k) => last = k]
        Text("{last}/{text}")
    }
}
"#,
    );
}

#[test]
fn remote_hover_tracks_a_text_field() {
    compare::assert_equivalent(
        "remote-hover",
        r#"
//# hover: 20 20
//# hover: 300 200
View Main() {
    var text = ""
    Column {
        TextField #[bind: text, width: 160, height: 40] as field
        Text("Label") #[color: 0x101010] {
            on field.hover { color: 0xFFFFFF }
        }
    }
}
"#,
    );
}

#[test]
fn enumerate_tracks_indices_before_mapping_and_filtering() {
    compare::assert_equivalent(
        "enumerate",
        r#"
//# tap: Reverse
//# tap: Clear
type Entry = { name: Str }
View Main() {
    var items: List<Entry> = [{ name: "a" }, { name: "b" }, { name: "c" }]
    let shown = items.enumerate().map(p => { name: p.item.name, top: p.index * 10 }).filter(p => p.top > 0)
    Column {
        Button("Reverse") => items = items.reverse()
        Button("Clear") => items = []
        for p in shown key p.name { Text("{p.name}/{p.top}") }
        for p in items.reverse().enumerate() key p.index { Text("{p.index}/{p.item.name}") }
    }
}
"#,
    );
}

#[test]
fn nested_computed_keys_can_read_the_outer_row() {
    compare::assert_equivalent(
        "outer-row-key",
        r#"
//# tap: Reverse
type Batch = { name: Str, parts: List<Str> }
View Main() {
    var batches: List<Batch> = [{ name: "a", parts: ["x", "y"] }, { name: "b", parts: ["x"] }]
    Column {
        Button("Reverse") => batches = batches.reverse()
        for batch in batches key batch.name {
            for part in batch.parts key "{batch.name}/{part}" {
                Text("{batch.name}: {part}")
            }
        }
    }
}
"#,
    );
}

#[test]
fn computed_record_keys_preserve_row_state_across_reordering() {
    compare::assert_equivalent(
        "computed-record-key",
        r#"
//# tap: a-0
//# tap: Reverse
//# tap: a-1
type Entry = { group: Str, name: Str }
fn keyOf(item: Entry) -> Str => "{item.group}:{item.name}"
View Main() {
    var entries: List<Entry> = [{ group: "x", name: "a" }, { group: "y", name: "b" }]
    Column {
        Button("Reverse") => entries = entries.reverse()
        for item in entries key keyOf(item) {
            Counter(item.name)
        }
    }
}
View Counter(name: Str) {
    var clicks = 0
    Text("{name} {clicks}")
    Button("{name}-{clicks}") => clicks++
}
"#,
    );
}

#[test]
fn overlay_resolves_a_later_anchor_in_each_row() {
    compare::assert_equivalent(
        "later-anchor",
        r#"
//# tap: Toggle
//# tap: Toggle
View Main() {
    var shown = true
    Column {
        Button("Toggle") => shown = !shown
        for name in ["one", "two"] key name {
            when shown {
                Overlay #[modal: false] {
                    Column #[anchor_to: picture, anchor_edge: below, anchor_gap: 4] {
                        Text(name)
                    }
                }
            }
            ZStack #[width: 150, height: 48] as picture { Text(name) }
        }
    }
}
"#,
    );
}

#[test]
fn sibling_overlay_follows_a_conditionally_mounted_component() {
    compare::assert_equivalent(
        "sibling-anchor",
        r#"
//# tap: Toggle
//# tap: Toggle
View Main() {
    var shown = true
    Column {
        Button("Toggle") => shown = !shown
        when shown {
            Trigger() as outside
        }
    }
    when shown {
        Overlay #[modal: false] {
            Column #[anchor_to: outside, anchor_edge: below, anchor_gap: 8] {
                Text("Popup")
            }
        }
    }
}
View Trigger() {
    Row #[width: 140, height: 36, tap => {}] as inside {
        Text("Target")
    }
}
"#,
    );
}

#[test]
fn named_component_and_root_share_keyboard_state() {
    compare::assert_equivalent(
        "component-anchor",
        r#"
//# key: Tab
//# key: Tab
View Main() {
    Column {
        Field() as outer
        Text("Outside") #[color: 0x121212] {
            on outer.focus_within { color: 0xFFFFFF }
        }
        Button("Next") => {}
    }
}
View Field() {
    var text = ""
    Row as inner {
        TextField #[bind: text, width: 160, height: 40]
        Text("Inside") #[color: 0x121212] {
            on inner.focus_within { color: 0xFFFFFF }
        }
    }
}
"#,
    );
}

#[test]
fn optional_record_is_present_only_in_the_guarded_ternary_arm() {
    compare::assert_equivalent(
        "optional-record-arm",
        r#"
//# tap: Clear
type Entry = { name: Str }
fn read(item: Entry) -> Entry => { name: item.name }
View Main() {
    var entries: List<Entry> = [{ name: "first" }]
    let item = entries.first()
    let a = item == none ? { name: "empty" } : read(item)
    let b = none != item ? read(item) : { name: "missing" }
    Column {
        Text(a.name)
        Text(b.name)
        Button("Clear") => entries = []
    }
}
"#,
    );
}

#[test]
fn autofocus_chooses_first_marked_field_once() {
    compare::assert_equivalent(
        "autofocus",
        r#"
//# append: 1 hello
//# key: Tab
//# append: 2 world
View Main() {
    var a = ""
    var b = ""
    var c = ""
    Column {
        TextField #[bind: a, width: 160, height: 40]
        TextField #[bind: b, width: 160, height: 40, autofocus: true] {
            on focused { bg: 0x123456 }
        }
        TextField #[bind: c, width: 160, height: 40, autofocus: true] {
            on focused { bg: 0x654321 }
        }
    }
}
"#,
    );
}

#[test]
fn focus_within_tracks_nested_fields_across_siblings() {
    compare::assert_equivalent(
        "focus-within",
        r#"
//# key: Tab
//# append: 0 hello
//# key: Tab
//# append: 1 world
//# key: Tab
View Main() {
    Column {
        Field()
        Field()
        Button("Outside") => {}
    }
}
View Field() {
    var text = ""
    ZStack #[bg: 0xFFFFFF] as wrapper {
        on focus_within { bg: 0x6750A4 }
        Row #[bg: 0x121212] {
            on wrapper.focus_within { bg: 0x79747E }
            TextField #[bind: text, width: 200, height: 50] {
                on focus_within { border: 0xFF0000, border_width: 2 }
            }
        }
    }
}
"#,
    );
}

#[test]
fn forward_anchor_reads_follow_focus_in_each_component() {
    compare::assert_equivalent(
        "forward-focus",
        r#"
//# key: Tab
//# append: 0 hello
//# key: Tab
//# append: 1 world
View Main() {
    Column {
        Field("First")
        Field("Second")
    }
}
View Field(label: Str) {
    var text = ""
    Column {
        Text(label) #[color: 0x79747E] {
            on inputField.focused { color: 0x6750A4 }
        }
        TextField #[bind: text, width: 200, height: 50] as inputField
        Box #[width: 200, height: 1, bg: 0x79747E] {
            on inputField.focused { bg: 0x6750A4 }
        }
    }
}
"#,
    );
}

#[test]
fn keyed_exit_runs_unmount_once_while_the_snapshot_is_visible() {
    compare::assert_equivalent(
        "row-exit-effects",
        r#"
//# tap: Toggle
//# wait: 40
//# tap: Toggle
//# wait: 200
//# tap: Toggle
//# wait: 200
View Main() {
    var xs = ["A"]
    var removed = ""
    Column {
        Button("Toggle") => xs = xs.len == 0 ? ["A"] : []
        Text("Removed {removed}")
        for x in xs key x {
            on unmount => removed = removed + x
            Box {
                on leave { opacity: 0.0 with anim.ease(160ms) }
                Text(x)
            }
        }
    }
}
"#,
    );
}

#[test]
fn keyed_exit_keeps_the_last_values_until_the_host_releases_them() {
    compare::assert_equivalent(
        "row-exit-static",
        "View Main() {\n var xs = [1]\n Column {\n for x in xs key x {\n Box {\n on leave { opacity: 0.0 }\n Text(\"hi\")\n }\n }\n }\n}",
    );
    compare::assert_equivalent(
        "row-exit",
        r#"
//# tap: Remove
//# wait: 80
//# wait: 160
//# tap: Clear
//# wait: 200
View Main() {
    var tags = ["Ada", "Bea", "Cal"]
    Column {
        Button("Remove") => tags = tags.filter(t => t != "Bea")
        Button("Clear") => tags = []
        for tag in tags key tag {
            Box {
                on leave { opacity: 0.0 with anim.ease(160ms) }
                Text(tag)
            }
        }
    }
}
"#,
    );
}

#[test]
fn keyed_exit_revives_the_row_before_release_and_retires_stale_actions() {
    let project = Project::new("row-revival");
    let source = r#"
View Main() {
    var xs = ["A"]
    Column {
        Button("Toggle") => xs = xs.len == 0 ? ["A"] : []
        for x in xs key x { Item(x) }
    }
}
View Item(name: Str) {
    var n = 0
    Box {
        on leave { opacity: 0.0 with anim.ease(160ms) }
        Button("{name}/{n}") => n++
    }
}
"#;
    for edition in ["2026", "2027"] {
        let output = project.emit(edition, source);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        project.run(
            &output.stdout,
            r#"
pub mod native;
use native::{Node,View};
fn shown(view: &View) -> (Vec<(String,usize)>, Vec<usize>) {
    let mut buttons = Vec::new();
    let mut leaving = Vec::new();
    view.visit(|n| match n {
        Node::Button { label, action, .. } => buttons.push((label.to_string(),action)),
        Node::Leaving { id } => leaving.push(id),
        _ => {}
    });
    (buttons,leaving)
}
fn main() {
    let mut view = View::default();
    let buttons = shown(&view).0;
    let (toggle, action) = (buttons[0].1,buttons[1].1);
    view.tap(action).unwrap();
    assert_eq!(shown(&view).0[1].0, "A/1");
    view.tap(toggle).unwrap();
    let (hidden, ids) = shown(&view);
    assert_eq!(hidden[1].0, "A/1");
    assert_eq!(ids.len(), 1);
    assert!(view.tap(action).is_none());
    view.tap(toggle).unwrap();
    let (back, live) = shown(&view);
    assert!(live.is_empty());
    assert_eq!(back[1], hidden[1]);
    view.tap(toggle).unwrap();
    view.leave(&ids).unwrap();
    assert_eq!(shown(&view).0.len(), 1);
    view.tap(toggle).unwrap();
    let new = shown(&view).0;
    assert_ne!(new[1].1, action);
    assert_eq!(new[1].0, "A/0");
    assert!(view.tap(action).is_none());
}
"#,
        );
    }
}

#[test]
fn untyped_none_preserves_empty_text_and_reports_only_an_ordinary_read() {
    compare::assert_equivalent(
        "nested-none",
        "View Main() { var s = true\nColumn { when s { Bad() } } }\nView Bad() { var x = none\nText(\"b\") }",
    );
    let project = Project::new("none-warning");
    for edition in ["2026", "2027"] {
        let output = project.emit(
            edition,
            r#"
View Main() {
    var user = none
    Text("before{user.name}/{user?.alias}after")
}
"#,
        );
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let exe = project.build(
            &output.stdout,
            r#"
pub mod native;
fn main() {
    let view = native::View::default();
    for _ in 0..2 {
        view.visit(|n| if let native::Node::Text{label,..} = n {println!("{label}")});
    }
}
"#,
        );
        let run = Command::new(exe).output().unwrap();
        assert!(run.status.success());
        assert_eq!(
            String::from_utf8_lossy(&run.stdout)
                .lines()
                .collect::<Vec<_>>(),
            ["before/after"; 2]
        );
        let warnings = String::from_utf8_lossy(&run.stderr);
        assert_eq!(warnings.matches("ReadOfNothing").count(), 1, "{warnings}");
        assert!(warnings.contains(".name") && !warnings.contains(".alias"));
        let write = project.emit(
            edition,
            r#"View Main() {
            var x = none
            Button("Set") => x = 1
        }"#,
        );
        assert!(!write.status.success());
        assert!(matches!(write.stdout.as_slice(), []));
    }
}

#[test]
fn drag_out_uses_the_current_value_and_drains_once() {
    let project = Project::new("drag-out");
    let source = r#"
View Main() {
    var path = "old"
    Column {
        Button("Change") => path = "new"
        Box #[width: 100, height: 40, drag_out: {kind: .file, value: path}] { Text(path) }
        Box #[width: 100, height: 40, drag_out: {kind: .url, value: "https://example.org"}] { Text("URL") }
    }
}
"#;
    for edition in ["2026", "2027"] {
        let output = project.emit(edition, source);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        project.run(&output.stdout, r#"
pub mod native;
use native::{Event, Node, View};
fn main() {
    let mut view = View::default();
    let mut change = None;
    let mut offers = Vec::new();
    view.visit(|node| match node {
        Node::Button{action,..} => change = Some(action),
        Node::Area(area) => offers.extend(area.on.iter().filter_map(|&(event,id)| matches!(event, Event::DragOut).then_some(id))),
        _ => {}
    });
    assert_eq!(offers.len(),2);
    view.tap(change.unwrap()).unwrap();
    assert_eq!(view.take_drag_out(), None);
    for (id, kind, value) in [(offers[0],"file","new"),(offers[1],"url","https://example.org")] {
        view.tap(id).unwrap();
        assert_eq!(view.take_drag_out(),Some((kind,value.to_owned())));
        assert_eq!(view.take_drag_out(),None);
    }
}
"#);
    }
}

#[test]
fn incoming_drop_reads_paths_then_links_then_optional_text() {
    let project = Project::new("incoming-drop");
    let source = r#"
View Main() {
    var status = "start"
    Box #[width: 120, height: 40, drop_accept: [.files, .urls, .text],
        drop(d) => status = d.files[0] ?? d.urls[0] ?? d.text ?? "empty"
    ] { on drop_target { bg: 0xFFAABB } Text(status) }
}
"#;
    for edition in ["2026", "2027"] {
        let output = project.emit(edition, source);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        project.run(
            &output.stdout,
            r#"
pub mod native;
use native::{Details, Event, Node, View};
fn main() {
    let mut view = View::default();
    let mut action = None;
    view.visit(|node| if let Node::Area(area) = node {
        assert_eq!(area.drop_accept, [true, true, true, false]);
        action = area.on.iter().find(|(event, _)| *event == Event::Drop).map(|(_,id)| *id);
    });
    let files = ["a b".to_owned()];
    let urls = ["https://example.org".to_owned()];
    let mut data = Details { files: &files, urls: &urls, text: Some("niño"), ..Details::default() };
    for expected in ["a b", "https://example.org", "niño", "empty"] {
        view.act(action.unwrap(), &data).unwrap();
        let mut out = String::new();
        view.visit(|node| if let Node::Text {label,..} = node { out = label.to_string(); });
        assert_eq!(out, expected);
        if !data.files.is_empty() { data.files = &[]; }
        else if !data.urls.is_empty() { data.urls = &[]; }
        else { data.text = None; }
    }
}
"#,
        );
    }
}

#[test]
fn incoming_drop_highlights_the_target_and_preserves_image_bytes() {
    let project = Project::new("image-drop");
    let source = r#"
View Main() {
    var pixels: List<Int> = []
    Box #[width: 120, height: 60, drop_accept: [.image],
           drop(d) => pixels = d.image ?? []] {
        on drop_target { bg: 0xFFAABB }
        Text("{pixels[0] ?? 0}")
    }
}
"#;
    for edition in ["2026", "2027"] {
        let output = project.emit(edition, source);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        project.run(
            &output.stdout,
            r#"
pub mod native;
use native::{Details, Event, Node, Target, Touch, View};
fn read(view: &View) -> (bool, String) {
    let mut highlighted = false;
    let mut label = String::new();
    view.visit(|node| match node {
        Node::Open {props} => highlighted = props.bg.is_some(),
        Node::Text {label: text,..} => label = text.to_string(),
        _ => {}
    });
    (highlighted, label)
}
fn main() {
    let mut view = View::default();
    let mut action = None;
    view.visit(|node| if let Node::Area(area) = node {
        assert_eq!(area.drop_accept, [false, false, false, true]);
        action = area.on.iter().find(|(event, _)| *event == Event::Drop).map(|(_,id)| *id);
    });
    let id = action.unwrap();
    assert_eq!(read(&view), (false, "0".into()));
    assert!(view.touch(Touch { drop_target: Some(Target::Action(id)), ..Touch::default() }));
    assert_eq!(read(&view), (true, "0".into()));
    view.act(id, &Details { image: Some(&[255, 0, 128]), ..Details::default() }).unwrap();
    assert!(view.touch(Touch::default()));
    assert_eq!(read(&view), (false, "255".into()));
    view.act(id, &Details::default()).unwrap();
    assert_eq!(read(&view), (false, "0".into()));
}
"#,
        );
    }
}

#[test]
fn native_safe_insets_are_reactive_and_reset_in_full_screen() {
    let project = Project::new("safe-insets");
    let source = r#"
View Main() {
    let edges = window.safe_insets
    Row #[drag_region: window.safe_insets.left > 0, p: (left: window.safe_insets.left)] {
        Text("{edges.top}/{edges.left}/{edges.bottom}/{edges.right}")
    }
}
"#;
    for edition in ["2026", "2027"] {
        let output = project.emit(edition, source);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        project.run(
            &output.stdout,
            r#"
pub mod native;
use native::{Node, View, Window};
fn label(view: &View) -> (bool, String) {
    let mut drag = None;
    let mut result = String::new();
    view.visit(|node| match node {
        Node::Area(area) => drag = Some(area.drag_region),
        Node::Text { label, .. } => result = label.to_string(),
        _ => {}
    });
    (drag.unwrap(), result)
}
fn main() {
    let mut view = View::default();
    let plain = label(&view);
    assert!(!plain.0);
    let inset = Window { safe_insets: [2.5, 74.5, 1.5, 8.5], ..Window::default() };
    assert!(view.window(inset).unwrap().changed);
    assert_eq!(label(&view), (true, "2.5/74.5/1.5/8.5".into()));
    assert!(view.window(inset).is_none());
    assert!(view.window(Window { width: 400.0, ..inset }).is_none());
    assert!(view.window(Window::default()).unwrap().changed);
    assert_eq!(label(&view), plain);
}
"#,
        );
    }
}

#[test]
fn native_drag_end_exposes_screen_coordinates_only_at_release() {
    let project = Project::new("drag-end");
    let source = r#"
View Main() {
    var status = "inside"
    Box #[width: 80, height: 40, drag_end(e) => {
        if e.outside { status = "{e.screen.x}/{e.screen.y}/{e.dx}" }
    }] { Text(status) }
}
"#;
    for edition in ["2026", "2027"] {
        let output = project.emit(edition, source);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        project.run(&output.stdout, r#"
pub mod native;
use native::{Details, Event, Node, View};
fn main() {
    let mut view = View::default();
    let mut action = None;
    view.visit(|node| if let Node::Area(area) = node {
        action = area.on.iter().find(|(event, _)| *event == Event::DragEnd).map(|(_, id)| *id);
    });
    for (outside, expected) in [(false, "inside"), (true, "-33.5/64.5/-12.5")] {
        view.act(action.unwrap(), &Details { outside, screen_x: -33.5, screen_y: 64.5, dx: -12.5, ..Details::default() }).unwrap();
        let mut actual = String::new();
        view.visit(|node| if let Node::Text {label, ..} = node {actual = label.to_string();});
        assert_eq!(actual, expected);
    }
}
"#);
        let early = project.emit(edition, &source.replace("drag_end(e)", "drag(e)"));
        assert!(!early.status.success());
    }
}

#[test]
fn window_comparison_keeps_identical_frames_and_controls_local() {
    compare::assert_equivalent(
        "window-cache",
        r#"
View Main() {
    var n = 0
    Window { Text("same") }
    Window { Text("same") }
    Window { Button("Add") => n = n + 1 }
    Window { Text("Count {n}") }
}
"#,
    );
}

#[test]
fn panel_tracks_output_changes_and_does_not_reuse_a_disconnected_key() {
    let project = Project::new("panel-output-changes");
    let source = r#"
View Main() {
    for s in screens key s.name {
        Panel #[screen: s, edge: top, height: 40] { Text("{s.name} {s.width}") }
    }
}
"#;
    let host = r#"
pub mod native;
use native::{View,Node};
fn outputs(v:&View)->Vec<(String,usize)> {
    let mut active=Vec::new();
    v.windows(|s| active.push((s.screen.unwrap(),s.key)));
    active
}
fn main() {
    let mut v=View::default();
    let screen=|name:&str,width:f64|(name.to_owned(),String::new(),[0.,0.,width,900.,1.]);
    let both=||[screen("left",1200.),screen("right",1600.)];
    assert!(outputs(&v).is_empty());
    assert!(v.set_screens(both()).unwrap().changed);
    let original=outputs(&v);
    assert_eq!(original.len(),2);
    assert!(v.set_screens(both()).is_none());
    v.set_screens([screen("right",1440.)]);
    assert_eq!(outputs(&v),original[1..]);
    v.select_window(original[1].1);
    let mut text=String::new();
    v.visit(|node|if let Node::Text{label,..}=node{text=label.to_string()});
    assert!(text.starts_with("right 1440"),"{text}");
    v.set_screens(both());
    let again=outputs(&v);
    assert_ne!(original[0].1,again[0].1);
    assert_eq!(original[1],again[1]);
    v.set_screens([]);
    assert!(outputs(&v).is_empty());
}
"#;
    for edition in ["2026", "2027"] {
        let output = project.emit(edition, source);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        project.run(&output.stdout, host);
    }
}

#[test]
fn window_actions_share_the_model_and_remount_with_a_fresh_key() {
    let project = Project::new("conditional-windows");
    let source = r#"
View Main() {
    var count = 0
    var open = true
    Window #[title: "Main"] {
        Column {
            Button("Add") => count += 1
            Button("Show") => open = true
        }
    }
    when open {
        Window #[title: "Count {count}", close => open = false] {
            Text("Shared {count}")
        }
    }
}
"#;
    for edition in ["2026", "2027"] {
        let output = project.emit(edition, source);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        project.run(
            &output.stdout,
            r#"
pub mod native;
use native::{NativeWindow, Node, View};
fn roots(view:&View) -> Vec<NativeWindow> {
    let mut roots = Vec::new();
    view.windows(|window| roots.push(window));
    roots
}
fn main() {
    let mut view = View::default();
    let first = roots(&view);
    assert_eq!(first.len(), 2);
    let inspector = first[1].key;
    assert!(first[1].handles_close);
    view.select_window(first[0].key);
    let mut actions = Vec::new();
    view.visit(|node| if let Node::Button{action,..}=node {actions.push(action)});
    view.tap(actions[0]).unwrap();
    assert_eq!(roots(&view)[1].title, "Count 1");
    assert_eq!(roots(&view)[1].key, inspector);
    view.select_window(inspector);
    let mut labels = Vec::new();
    view.visit(|node| if let Node::Text{label,..}=node {labels.push(label.to_string())});
    assert_eq!(labels, ["Shared 1"]);
    view.tap(inspector).unwrap();
    assert_eq!(roots(&view).len(), 1);
    view.select_window(first[0].key);
    view.tap(actions[1]).unwrap();
    assert_ne!(roots(&view)[1].key, inspector);
    assert!(view.tap(inspector).is_none());
    assert_eq!(roots(&view).len(), 2);
}
"#,
        );
    }
}

#[test]
fn live_springs_and_clear_glass_reach_the_native_visitor() {
    let project = Project::new("live_springs");
    let source = r#"
View Main() {
    var k = 100.0
    var bounce = 0.4
    var ms = 300
    Column {
        Box #[width: 20, height: 20, refract: 7,
              scale: 2 with anim.spring(stiffness: k, damping_ratio: 1.0 - bounce)] {}
        Box #[width: 20, height: 20, scale: 2 with anim.easeOut(duration: ms)] {}
        Button("Change") => {
            k = 400.0
            ms = 500
        }
    }
}
"#;
    for edition in ["2026", "2027"] {
        let output = project.emit(edition, source);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        project.run(
            &output.stdout,
            r#"
pub mod native;
use native::{Curve, Node, View};
fn main() {
    let mut view = View::default();
    for (k, d, ms) in [(100.0, 12.0, 300.0), (400.0, 24.0, 500.0)] {
        let mut seen = [false; 3];
        view.visit(|node| match node {
            Node::Effects(e) if e.refract == 7.0 && e.blur_saturation == 1.0 => seen[0] = true,
            Node::Move {curve: Curve::Spring {stiffness, damping, ..}, ..} => {
                assert_eq!(stiffness, k);
                assert!((damping - d).abs() < 0.001);
                seen[1] = true;
            }
            Node::Move {curve: Curve::EaseOut(value), ..} => {
                assert_eq!(value, ms);
                seen[2] = true;
            }
            _ => {}
        });
        assert!(seen.into_iter().all(|item| item));
        view.tap(0).unwrap();
    }
}
"#,
        );
    }
}

#[test]
fn sync_keeps_transitive_inputs_and_skips_display_locals() {
    let project = Project::new("sync_inputs");
    let source = r#"
View Main() {
    var count = 2
    let caption = "display_only_{count}"
    let first = count + 1
    let second = first + 1
    Column {
        when count > 0 {
            Button(caption) => count = 0
            Values(seed: second)
        }
    }
}
View Values(seed: Int) {
    var start = seed
    let rows = [start, start + 1]
    for n in rows key n {
        Cell(initial: n + seed)
    }
}
View Cell(initial: Int) {
    var value = initial
    Button("{value}") => value += 1
}
"#;
    for edition in ["2026", "2027"] {
        let output = project.emit(edition, source);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let module = String::from_utf8_lossy(&output.stdout);
        let (sync, view) = module.split_once("type ByldState =").unwrap();
        assert!(sync.matches("fn byld_sync_").count() >= 2);
        assert!(!sync.contains("display_only_"));
        assert!(view.contains("display_only_"));
        project.run(
            &output.stdout,
            r#"
pub mod native;
use native::{Node, View};
fn main() {
    let mut view = View::default();
    let mut lines = Vec::new();
    let mut actions = Vec::new();
    view.visit(|node| {
        if let Node::Button {label, action, ..} = node {
            lines.push(label.to_string());
            actions.push(action);
        }
    });
    assert_eq!(lines, ["display_only_2", "8", "9"]);
    assert!(view.tap(actions[1]).unwrap().changed);
    assert!(view.tap(actions[0]).unwrap().changed);
    assert!(view.tap(actions[0]).is_none());
    assert!(view.tap(actions[1]).is_none());
}
"#,
        );
    }
}

#[test]
fn windowed_groups_keep_nested_loops_local() {
    let project = Project::new("groups");
    let source = r#"
View Main() {
    var active = true
    ScrollView #[height: 60, windowed: true, row_height: 20] {
        Column {
            when active {
                for a in ["A","B"] key a {
                    Row { for b in ["1","2"] key b { Text("{a}{b}") } }
                }
            }
            for c in ["C","D"] key c {
                Row #[tap => active = false] { Text(c) }
            }
            Text("footer")
        }
    }
}
"#;
    for edition in ["2026", "2027"] {
        let output = project.emit(edition, source);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        project.run(
            &output.stdout,
            r#"
pub mod native;
use native::{Node,View};
fn main() {
    let view = View::default();
    let mut lines = Vec::new();
    view.visit(|node| match node {
        Node::Rows {shown,..} => { assert_eq!(*shown,0..2); *shown = 1..2; }
        Node::EndRows => lines.push(String::from("end")),
        Node::Text {label,..} => lines.push(format!("{label}")),
        _ => {}
    });
    assert_eq!(lines, ["B1","B2","end","D","end","footer"]);
}
"#,
        );
    }
}

#[test]
fn shortcut_keeps_its_row_binding() {
    let project = Project::new("row_keys");
    let source = r#"
View Main() {
    var last = ""
    for entry in ["ctrl+k", "ctrl+p"] key entry {
        shortcut "mod+j" #[keys: entry] => last = entry
    }
    Text(last)
}
"#;
    let output = project.emit("2027", source);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    project.run(
        &output.stdout,
        r#"
pub mod native;
fn main() {
    let mut view = native::View::default();
    for key in ["p","k"] {
        assert!(view.shortcut(2,key).is_some_and(|u| u.changed));
        let mut text = String::new();
        view.visit(|node| if let native::Node::Text {label,..} = node { text = format!("{label}"); });
        assert_eq!(text, format!("ctrl+{key}"));
    }
}
"#,
    );
}

#[test]
fn controller_batches_across_action_groups_keep_delivery_order() {
    use std::fmt::Write as _;
    let project = Project::new("many-actions");
    let descriptors = project.0.join("controllers");
    fs::create_dir(&descriptors).unwrap();
    fs::write(
        descriptors.join("Tests.json"),
        r#"{
        "format":[1,0], "name":"Tests", "types":{},
        "methods":{"read":{"params":[],"ok":"Str"}}
    }"#,
    )
    .unwrap();
    let mut source =
        String::from("View Main() {\n inject Tests as tests\n var log = \"\"\n Column {\n");
    for i in 0..65 {
        writeln!(source, "Button(\"{i}\") => {{ tests.read() ok reply => {{ log = \"{{log}}{i}:{{reply}};\" }} }}").unwrap();
    }
    source.push_str("Text(log)\n}\n}");
    let output = project.emit("2027", &source);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    project.run(
        &output.stdout,
        r#"
pub mod native;
use native::*;
fn main() {
    let mut view = View::default();
    let mut actions = Vec::new();
    view.visit(|node| if let Node::Button {action,..} = node { actions.push(action); });
    assert_eq!(actions.len(), 65);
    for i in [0,31,32,64] { view.tap(actions[i]).unwrap(); }
    assert_eq!(view.take_orders().len(),4);
    let batch = [4,2,3,1].map(|id|(id,Answer::M0(Ok(id.to_string()))));
    assert!(view.answer(Vec::from(batch)).unwrap().changed);
    let mut log = String::new();
    view.visit(|node| if let Node::Text {label,..} = node { log = label.to_string(); });
    assert_eq!(log, "64:4;31:2;32:3;0:1;");
}
"#,
    );
}

#[test]
fn open_items_and_text_indexes_follow_the_edition() {
    let project = Project::new("open-item");
    let source = r#"
View Main() {
    var shown = ""
    on open(item) => shown = item.url ?? item.path ?? ""
    Text("{shown}|{shown[1] ?? "-"}|{shown[-1] ?? "-"}")
}
"#;
    for edition in ["2026", "2027"] {
        let output = project.emit(edition, source);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        project.run(&output.stdout,r#"
pub mod native;
use native::*;
fn main() {
    let mut view=View::default();
    for (url,path,expected) in [(None, Some("e\u{301}x"), if EDITION=="2027" { "e\u{301}x|x|-" } else { "e\u{301}x|\u{301}|-" }), (Some("abc"),None,"abc|b|-")] {
        assert!(view.open(url,path).unwrap().changed);
        let mut text=String::new();
        view.visit(|n| if let Node::Text{label,..}=n {text=label.to_string()});
        assert_eq!(text,expected);
    }
}
"#);
    }
}

#[test]
fn chunk_and_zip_keep_typed_items_in_order() {
    let project = Project::new("group-lists");
    let source = r#"
View Main() {
    var xs = [1, 2, 3]
    Column {
        Text("{xs.chunk(2)}")
        Text("{xs.chunk(2).len}")
        Text("{xs.chunk(2).map(e => e.len).len}")
        Text("{xs.zip(xs).map(e => e.first).len}")
        Text("{xs.zip(["a", "b"]).map(p => "{p.first}{p.second}").join(",")}")
        Text("{xs.chunk(0).len}")
        Text("{xs.groupBy(x => x % 2).len}")
    }
}
"#;
    for edition in ["2026", "2027"] {
        let output = project.emit(edition, source);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        project.run(
            &output.stdout,
            r#"
pub mod native;
use native::*;
fn main() {
    let view=View::default();
    let mut lines=Vec::new();
    view.visit(|n| if let Node::Text{label,..}=n {lines.push(label.to_string())});
    assert_eq!(lines,[if EDITION=="2027" {"[[1, 2], [3]]"} else {""},"2","2","3","1a,2b","0","2"]);
}
"#,
        );
    }
}
