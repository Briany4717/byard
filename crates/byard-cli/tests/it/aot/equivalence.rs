//! Native Byld against the interpreter, on every example, every program of the
//! guide and a fixture for each feature the native backend says it has.
//!
//! A program has two outcomes in an edition, and no third:
//!
//! - it compiles natively, and then the compiled view and the interpreter are
//!   taken through one script and must say the same after every step;
//! - it is refused with `error[aot]`, and then it is listed with the reason in
//!   `tests/equivalence/refused.txt`, which is the list of what native Byld
//!   lacks. An entry that is not in the list, one that is and now compiles, and
//!   one with another reason all fail. `BYARD_BLESS=1` writes the list again.
//!
//! A panic of the compiler, and code `rustc` has a warning for, are failures.
//! Nothing is ever half written: [`compile`] gives a whole module or an error.
//!
//! # The programs
//!
//! - each project under `examples/` and `crates/byard-cli/examples/`, and each
//!   `.byd` file there that is in no project;
//! - each `byld` block of `docs/guide/src/` and `docs/language/` that is a
//!   program, or the body of one (`byld,fragment`), read as `guide.rs` reads
//!   them, and named by the heading it is under;
//! - `tests/equivalence/*.byd`, made for this test.
//!
//! Each runs in both editions, but for a block of the guide that names one and
//! a fixture that does with `//# edition: 2027`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use super::compare::{Entry, Source, Tally, directives, run};
use crate::guide;

/// Under [`guide::repo_root`], which [`from_root`] names a file from: on
/// Windows a path written another way is not one of its files.
fn suite_dir() -> PathBuf {
    guide::repo_root().join("crates/byard-cli/tests/equivalence")
}

// ── The programs ────────────────────────────────────────────────────────────

/// Every file under `dir` with this extension, in order.
fn files_under(dir: &Path, extension: &str, out: &mut Vec<PathBuf>) {
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
        .map(|entry| entry.unwrap().path())
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            files_under(&path, extension, out);
        } else if path.extension().is_some_and(|e| e == extension) {
            out.push(path);
        }
    }
}

/// `path` from the repository's root, as the list writes it.
fn from_root(path: &Path) -> String {
    let root = guide::repo_root();
    path.strip_prefix(&root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

/// An example that is no program by itself: the package it depends on is
/// fetched from a server its reader starts.
const NEEDS_A_SERVER: &str = "crates/byard-cli/examples/packages/over_http";

/// The projects under `dir`, each once, and the files in none.
fn examples_under(dir: &Path, out: &mut Vec<Entry>) {
    let mut files = Vec::new();
    files_under(dir, "byd", &mut files);
    let mut paths = BTreeSet::new();
    for file in files {
        let path = match file
            .ancestors()
            .take_while(|up| *up != dir)
            .find(|up| up.join("byard.toml").is_file())
        {
            Some(up) => up.to_path_buf(),
            None => file,
        };
        paths.insert(path);
    }
    for path in paths {
        let manifest = byard_project::manifest::Manifest::discover(Some(&path));
        let name = from_root(&path);
        // A library has no view of its own to run.
        if name != NEEDS_A_SERVER && manifest.is_ok_and(|m| !m.library) {
            out.push(Entry::file(name, path));
        }
    }
}

/// The programs of the guide and of the language's own documents.
fn documented(out: &mut Vec<Entry>) {
    let root = guide::repo_root();
    let mut blocks = guide::all_blocks();
    let mut documents = Vec::new();
    files_under(&root.join("docs/language"), "md", &mut documents);
    for path in documents {
        let text = fs::read_to_string(&path).unwrap();
        blocks.extend(guide::blocks_of(&from_root(&path), &text));
    }
    let mut views = crate::conformance::web_view();
    let mut under: BTreeMap<(&str, String), usize> = BTreeMap::new();
    for block in &blocks {
        guide::declare_views(block, &mut views).unwrap();
        if block.language() != "byld" {
            continue;
        }
        let Ok(mode @ (guide::Mode::Whole | guide::Mode::Fragment | guide::Mode::Faults)) =
            guide::mode_of(block)
        else {
            continue;
        };
        let chapter = fs::read_to_string(root.join(&block.file)).unwrap();
        let section = guide::section_at(&chapter, block.line);
        let mut name = format!("{}#{section}", block.file);
        // The second block under a heading is told apart by a number.
        let nth = under.entry((&block.file, section)).or_default();
        *nth += 1;
        if *nth > 1 {
            let _ = write!(name, "-{nth}");
        }
        out.push(Entry {
            name,
            line: Some(block.line),
            source: Source::Sample(
                guide::source_of(block, mode).0,
                views.iter().map(std::sync::Arc::clone).collect(),
            ),
            editions: guide::editions_of(block),
            steps: Vec::new(),
        });
    }
}

/// The programs written for this test.
fn fixtures(out: &mut Vec<Entry>) {
    let mut files = Vec::new();
    files_under(&suite_dir(), "byd", &mut files);
    for mut path in files {
        let text = fs::read_to_string(&path).unwrap();
        let name = from_root(&path);
        let (steps, editions) = directives(&name, &text);
        let source = if !path.with_file_name("byard.toml").is_file() {
            Source::Sample(text, crate::conformance::web_view())
        } else if !steps.is_empty() {
            path.pop();
            Source::Path(path)
        } else {
            // One with a descriptor has a scripted host of its own below.
            continue;
        };
        out.push(Entry {
            name,
            line: None,
            source,
            editions,
            steps,
        });
    }
}

// ── The list of what is refused ─────────────────────────────────────────────

const LIST_HEAD: &str = "\
# What native Byld refuses, of the programs `aot::equivalence` reads.
#
# Under each reason are the programs it stops, the first reason of each: one that
# goes may leave another behind it. An edition after a name means the program is
# refused for that reason in that edition alone.
#
# The test fails when a program is refused and is not here, when one here
# compiles, and when the reason is another. After a change that is meant to move
# this list, write it again and read the diff:
#
#     BYARD_BLESS=1 cargo test -p byard-cli --test it aot::equivalence
";

/// The list as the file has it.
fn listed(tally: &Tally<'_>, entries: &[Entry]) -> String {
    let mut out = String::from(LIST_HEAD);
    for (reason, programs) in &tally.refused {
        let _ = writeln!(out, "\n{reason}");
        for (name, editions) in programs {
            let all = entries
                .iter()
                .find(|entry| entry.name == *name)
                .is_some_and(|entry| entry.editions.len() == editions.len());
            let only: Vec<&str> = editions.iter().map(|e| e.as_str()).collect();
            if all {
                let _ = writeln!(out, "    {name}");
            } else {
                let _ = writeln!(out, "    {name} ({})", only.join(", "));
            }
        }
    }
    out
}

/// Each program of a list with its reason.
fn reasons(list: &str) -> BTreeSet<(&str, &str)> {
    let mut reason = "";
    let mut out = BTreeSet::new();
    for line in list.lines().filter(|l| !l.starts_with('#')) {
        if let Some(name) = line.strip_prefix("    ") {
            out.insert((name, reason));
        } else if !line.is_empty() {
            reason = line;
        }
    }
    out
}

/// What the committed list says that is no longer so, and the other way round.
fn stale(committed: &str, now: &str) -> Vec<String> {
    fn reason_in<'a>(list: &BTreeSet<(&'a str, &'a str)>, name: &str) -> Option<&'a str> {
        list.iter()
            .find(|(n, _)| *n == name)
            .map(|(_, reason)| *reason)
    }
    let (was, is) = (reasons(committed), reasons(now));
    let mut out = Vec::new();
    for (name, reason) in is.difference(&was) {
        out.push(match reason_in(&was, name) {
            Some(before) => format!("{name}: refused for `{reason}`, listed for `{before}`"),
            None => format!("{name}: refused for `{reason}` and not listed"),
        });
    }
    for (name, reason) in was.difference(&is) {
        if reason_in(&is, name).is_none() {
            out.push(format!(
                "{name}: listed for `{reason}` and no longer refused"
            ));
        }
    }
    out
}

// ── The tests ───────────────────────────────────────────────────────────────

#[test]
fn native_byld_matches_the_interpreter_or_refuses() {
    byard_desktop::link();
    let mut entries = Vec::new();
    let root = guide::repo_root();
    examples_under(&root.join("examples"), &mut entries);
    examples_under(&root.join("crates/byard-cli/examples"), &mut entries);
    documented(&mut entries);
    fixtures(&mut entries);
    if let Some(only) = std::env::var_os("BYARD_EQUIVALENCE_ONLY") {
        let only = only.to_string_lossy();
        entries.retain(|entry| entry.name.contains(&*only));
        assert!(!entries.is_empty(), "no program has `{only}` in its name");
        let tally = run("equivalence-only", &entries);
        println!("{}", listed(&tally, &entries));
        assert!(tally.problems.is_empty(), "{}", tally.problems.join("\n\n"));
        return;
    }
    let started = std::time::Instant::now();
    let tally = run("equivalence", &entries);
    let refused: BTreeSet<_> = tally.refused.values().flat_map(BTreeMap::keys).collect();
    println!(
        "{} programs, {} refused in at least one edition, {} distinct reasons, in {:.1} s",
        entries.len(),
        refused.len(),
        tally.refused.len(),
        started.elapsed().as_secs_f32()
    );
    for edition in byard_compiler::edition::Edition::ALL {
        let eligible = entries
            .iter()
            .filter(|entry| entry.editions.contains(&edition))
            .count();
        let compiled = tally
            .compiled
            .get(edition.as_str())
            .copied()
            .unwrap_or_default();
        let rejected = tally
            .refused
            .values()
            .flat_map(BTreeMap::values)
            .filter(|editions| editions.contains(&edition))
            .count();
        println!(
            "edition {}: {compiled}/{eligible} compiled, {rejected} refused",
            edition.as_str()
        );
        if tally.problems.is_empty() {
            assert_eq!(compiled + rejected, eligible, "missing edition outcome");
        }
    }
    assert!(
        tally.problems.is_empty(),
        "native Byld and the interpreter differ, or a program is neither compiled nor refused:\n\n{}\n",
        tally.problems.join("\n\n")
    );
    let list = listed(&tally, &entries);
    let path = suite_dir().join("refused.txt");
    if std::env::var_os("BYARD_BLESS").is_some() {
        fs::write(&path, &list).unwrap();
    }
    // A Windows checkout may have given the file CRLF line ends.
    let committed = fs::read_to_string(&path)
        .unwrap_or_default()
        .replace("\r\n", "\n");
    let stale = stale(&committed, &list);
    assert!(
        stale.is_empty() && committed == list,
        "{} is not what native Byld refuses now. If that is meant, write it again with BYARD_BLESS=1 and read the diff.\n\n{}\n",
        from_root(&path),
        stale.join("\n")
    );
}

fn conformance_entries() -> Vec<Entry> {
    byard_desktop::link();
    let entries: Vec<Entry> = crate::conformance::all_cases()
        .into_iter()
        .filter(crate::conformance::Case::is_valid_program)
        .map(|case| Entry {
            name: case.corpus_name(),
            line: None,
            editions: vec![case.edition()],
            steps: if case.preview().is_some() {
                // Match the conformance clock. Check every frame, including
                // intermediate stream items and the last partial interval.
                let wait = case.wait_ms();
                (0..wait)
                    .step_by(16)
                    .map(|at| super::compare::Step::Wait((wait - at).min(16)))
                    .collect()
            } else if case.wait_ms() == 0 {
                Vec::new()
            } else {
                vec![super::compare::Step::Wait(case.wait_ms())]
            },
            source: Source::Conformance(Box::new(case)),
        })
        .collect();
    assert!(entries.len() >= 600, "the conformance corpus is incomplete");
    let names: BTreeSet<_> = entries.iter().map(|entry| &entry.name).collect();
    assert_eq!(
        names.len(),
        entries.len(),
        "duplicate conformance case names"
    );
    entries
}

#[test]
fn preview_programs_match_on_every_tick() {
    let mut entries = conformance_entries();
    entries.retain(
        |entry| matches!(&entry.source, Source::Conformance(case) if case.preview().is_some()),
    );
    assert!(!entries.is_empty());
    assert_all_equivalent("preview-equivalence", &entries);
}

#[test]
fn untyped_reply_displays_match_the_interpreter() {
    let mut entries = conformance_entries();
    entries.retain(|entry| {
        entry
            .name
            .ends_with(":a-field-read-out-of-the-json-of-an-http-answer-is-a-warning")
            || entry
                .name
                .ends_with(":a-reply-passed-on-whole-is-not-a-read")
            || entry
                .name
                .ends_with(":reading-a-field-of-a-reply-nothing-checks-is-a-warning")
    });
    assert_eq!(entries.len(), 3);
    assert_all_equivalent("untyped-display", &entries);
}

#[test]
fn legacy_display_assignments_match_the_interpreter() {
    let mut entries = conformance_entries();
    entries.retain(|entry| {
        entry
            .name
            .ends_with(":before-2027-a-callback-lambda-is-held-to-nothing-more")
            || entry.name.ends_with(":stream-arms-on-a-controller")
    });
    assert_eq!(entries.len(), 2);
    assert_all_equivalent("legacy-display", &entries);
}

#[test]
fn native_view_commands_match_the_interpreter() {
    let mut entries = conformance_entries();
    entries.retain(|entry| entry.name.starts_with("conformance/17_commands.byd:"));
    assert!(entries.len() >= 3);
    assert_all_equivalent("native-commands", &entries);
}

fn assert_all_equivalent(name: &str, entries: &[Entry]) {
    let tally = run(name, entries);
    assert_eq!(
        tally.compiled.values().sum::<usize>(),
        entries.len(),
        "{}",
        listed(&tally, entries)
    );
    assert!(tally.problems.is_empty(), "{}", tally.problems.join("\n\n"));
}

/// Compare every valid conformance program in the edition it declares.
/// Warnings and runtime faults are valid language behavior and are included.
#[test]
#[ignore = "strict native audit, including programs that need preview and controller hosts"]
fn conformance_programs_match_natively() {
    let mut entries = conformance_entries();
    let only = std::env::var_os("BYARD_EQUIVALENCE_ONLY");
    if let Some(only) = &only {
        let only = only.to_string_lossy();
        entries.retain(|entry| entry.name.contains(&*only));
        assert!(
            !entries.is_empty(),
            "no conformance program has `{only}` in its name"
        );
    }
    let started = std::time::Instant::now();
    let tally = run("conformance-equivalence", &entries);
    let refused: usize = tally.refused.values().map(BTreeMap::len).sum();
    let compiled: usize = tally.compiled.values().sum();
    println!(
        "{} conformance programs, {compiled} compiled, {refused} refused or unsupported, {} comparison problems in {:.1} s",
        entries.len(),
        tally.problems.len(),
        started.elapsed().as_secs_f32(),
    );
    let list = listed(&tally, &entries);
    assert_eq!(
        compiled + refused,
        entries.len(),
        "missing conformance outcome"
    );
    assert!(
        tally.problems.is_empty() && refused == 0,
        "conformance differences:\n{}\nrefusals and unsupported cases:\n{list}",
        tally.problems.join("\n\n")
    );
}

fn compare_replies(name: &str, script: &str) {
    use byard_compiler::interp::eval::Interpreter;
    use byard_core::frame::RenderFrame;
    let dir = suite_dir().join(name);
    let mut manifest = byard_project::manifest::Manifest::discover(Some(&dir)).unwrap();
    let project = super::Project::new(name);
    let host = [
        r#"
#[allow(dead_code)]
mod native;
use native::*;
fn show(view: &View) {
    view.visit(|node| if let Node::Text { label, .. } | Node::Button { label, .. } = node {println!("{label}")});
}
fn main() {
"#,
        script,
        "}",
    ]
    .concat();
    for edition in byard_compiler::edition::Edition::ALL {
        fs::write(project.0.join("byard.toml"), "").unwrap();
        fs::write(project.0.join("main.byd"), "").unwrap();
        manifest.edition = edition;
        let (program, _) = byard_project::deps::resolve_project(&manifest).unwrap();
        let module = byard_compiler::aot::emit_rust(&program, &manifest.theme).unwrap();
        let mut interp = Interpreter::new();
        interp.load_views(&program.views);
        let preview = &program.previews[0];
        interp.use_preview(preview);
        let tree = interp.lower_view(&preview.root, &["Main"]);
        let mut expected = String::new();
        for ms in [0, 100, 200] {
            interp.set_now_ms(ms);
            interp.tick();
            let mut frame = RenderFrame::new();
            interp.render(&tree, &mut frame, 400., 400.);
            for label in frame.texts() {
                writeln!(expected, "{}", label.text).unwrap();
            }
        }
        assert!(interp.errors().is_empty(), "{:?}", interp.errors());
        let actual = project.printed(module.as_bytes(), &host, edition.as_str());
        assert_eq!(actual, expected, "{name} in {}", edition.as_str());
    }
}

#[test]
fn replies_settle_once_and_a_retired_scope_ignores_late_answers() {
    compare_replies(
        "replies",
        r#"
    let mut view = View::default();
    assert_eq!(CONTRACTS[0].name, "Feed");
    assert!(CONTRACTS[0].text.contains(CONTRACTS[0].digest));
    let orders = view.take_orders();
    assert!(matches!(orders.as_slice(), [
        Order::Start{id:1, call:Call::M0{}},
        Order::Start{id:2, call:Call::M1{p0:0}},
        Order::Start{id:3, call:Call::M1{p0:1}},
        Order::Start{id:4, call:Call::M1{p0:2}},
        Order::Start{id:5, call:Call::M1{p0:3}},
        Order::Start{id:6, call:Call::M2{}},
    ]));
    show(&view);
    view.advance(100);
    let failed = || Answer::Failed(Failure {kind:"failed".into(), message:"offline".into()});
    assert!(view.answer(vec![(1, Answer::M0(Step::Item(3))), (2, failed()),
        (3, Answer::M1(Ok(1))), (4, Answer::M1(Ok(2)))]).unwrap().changed);
    assert!(matches!(view.take_orders().as_slice(), [Order::Cancel{id:5}]));
    show(&view);
    view.advance(200);
    assert!(view.answer(vec![(5, Answer::M1(Ok(4)))]).is_none());
    assert!(view.answer(vec![(1, Answer::M0(Step::Item(4)))]).unwrap().changed);
    show(&view);
    assert!(!view.answer(vec![(1, Answer::M0(Step::Item(42))), (1, Answer::M0(Step::Item(0)))]).unwrap().changed);
    assert!(view.answer(vec![(1, Answer::M0(Step::Done))]).unwrap().changed);
    assert!(view.answer(vec![(6,failed())]).unwrap().unhandled.is_some());
    for _ in 0..2 {assert!(!view.tap(0).unwrap().changed);}
    assert!(matches!(view.take_orders().as_slice(),[
        Order::Start{id:7,call:Call::M1{p0:9}},
        Order::Cancel{id:7},
        Order::Start{id:8,call:Call::M1{p0:9}}
    ]));
    assert!(view.answer(vec![(7,Answer::M1(Ok(30)))]).is_none());
    let update=view.answer(vec![(8,Answer::M1(Ok(i64::MAX)))]).unwrap();
    assert!(update.changed && update.overflow.is_some());
"#,
    );
}

#[test]
fn capture_only_the_locals_read_by_the_reply() {
    let dir = suite_dir().join("records_reply");
    let manifest = byard_project::manifest::Manifest::discover(Some(&dir)).unwrap();
    let (program, _) = byard_project::deps::resolve_project(&manifest).unwrap();
    let module = byard_compiler::aot::emit_rust(&program, &manifest.theme).unwrap();
    // list uses offset in its success arm. save and both error paths do not.
    let captures = module
        .split_once("enum Resume {")
        .unwrap()
        .1
        .lines()
        .next()
        .unwrap();
    assert_eq!(captures.matches("f0:").count(), 1, "{captures}");
    assert_eq!(module.matches("let _c0 = ").count(), 1);
}

#[test]
fn record_list_reply_keeps_action_locals_and_retires_a_complete_call_without_cancel() {
    compare_replies(
        "records_reply",
        r#"
    let mut view = View::default();
    assert!(matches!(view.take_orders().as_slice(), [
        Order::Start{id:1,call:Call::M0{}}, Order::Start{id:2,call:Call::M1{}}
    ]));
    show(&view);
    view.advance(100);
    let item=Payload0{f0:"bolt".into(),f1:2};
    assert!(view.answer(vec![(1, Answer::M0(Ok(vec![item])))]).unwrap().changed);
    assert!(view.take_orders().is_empty());
    show(&view);
    view.advance(200);
    assert!(view.answer(vec![(2,Answer::M1(Ok(9)))]).is_none());
    show(&view);
"#,
    );
}

#[test]
fn records_go_to_a_controller_as_they_were_when_it_was_called() {
    compare_replies(
        "records_sent",
        r#"
    let mut view = View::default();
    let line = |name: &str, qty, price| Data::Record(vec![
        ("name".into(), Data::Str(name.into())), ("qty".into(), Data::Int(qty)),
        ("price".into(), Data::Float(price)),
    ]);
    let names = ["bolt", "nut"].map(|name| Data::Str(name.into()));
    let lines = [line("bolt", 2, 0.5), line("nut", 4, 1.0)];
    fn same(a: &Data, b: &Data) -> bool {
        match (a, b) {
            (Data::Int(a), Data::Int(b)) => a == b,
            (Data::Float(a), Data::Float(b)) => a == b,
            (Data::Str(a), Data::Str(b)) => a == b,
            (Data::List(a), Data::List(b)) => a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b)),
            (Data::Record(a), Data::Record(b)) => a.len() == b.len()
                && a.iter().zip(b).all(|(a, b)| a.0 == b.0 && same(&a.1, &b.1)),
            _ => false,
        }
    }
    match view.take_orders().as_slice() {
        [Order::Start{id:1,call:Call::M0{p0,p1}}, Order::Start{id:2,call:Call::M1{p0:kept}}] => {
            assert!(same(p0, &Data::List(lines.into())));
            assert!(same(p1, &Data::List(names.into())));
            assert!(same(kept, &line("nut", 4, 1.0)));
        }
        _ => panic!("not what was called"),
    }
    show(&view);
    view.advance(100);
    assert!(view.answer(vec![(1, Answer::M0(Ok(5.0)))]).unwrap().changed);
    show(&view);
    view.advance(200);
    assert!(view.answer(vec![(2, Answer::M1(Ok(4)))]).unwrap().changed);
    show(&view);
"#,
    );
}

#[test]
fn a_typed_failure_can_leave_a_route_and_cancel_the_other_call() {
    compare_replies(
        "route_reply",
        r#"
    let mut view=View::default();
    assert!(matches!(view.take_orders().as_slice(), [
        Order::Start{id:1,call:Call::M0{}},Order::Start{id:2,call:Call::M1{}}
    ]));
    show(&view);
    view.advance(100);
    let error=Error0{kind:"short".into(),message:"short".into(),f0:Some(3)};
    assert!(view.answer(vec![(1,Answer::M0(Err(error)))]).unwrap().changed);
    assert!(matches!(view.take_orders().as_slice(),[Order::Cancel{id:2}]));
    show(&view);
    view.advance(200);
    assert!(view.answer(vec![(2,Answer::M1(Ok(10)))]).is_none());
    show(&view);
"#,
    );
}

#[test]
fn a_checked_reply_runs_the_error_arm_on_the_first_wrong_field() {
    compare_replies(
        "data_reply",
        r#"
    let mut view=View::default();
    assert!(matches!(view.take_orders().as_slice(), [
        Order::Start{id:1,call:Call::M0{p0:1}},Order::Start{id:2,call:Call::M0{p0:2}}
    ]));
    show(&view);
    let reply=|v|Answer::M0(Ok(Data::Record(vec![("count".into(),v)])));
    view.advance(100);
    assert!(view.answer(vec![(1,reply(Data::Int(3)))]).unwrap().changed);
    show(&view);
    view.advance(200);
    assert!(view.answer(vec![(2,reply(Data::Str("three".into())))]).unwrap().changed);
    show(&view);
"#,
    );
}

#[test]
fn a_reply_is_read_only_where_the_action_gets_to_reading_it() {
    compare_replies(
        "guarded_reply",
        r#"
    let mut view=View::default();
    assert_eq!(view.take_orders().len(), 3);
    show(&view);
    let reply=|v|Answer::M0(Ok(Data::Record(vec![("count".into(),v)])));
    let text=|said: &str|reply(Data::Str(said.into()));
    view.advance(100);
    let update=view.answer(vec![(1,reply(Data::Int(3))),(2,text("two"))]).unwrap();
    assert!(update.changed && update.unhandled.is_none());
    show(&view);
    view.advance(200);
    assert!(view.answer(vec![(3,text("three"))]).unwrap().changed);
    assert!(view.answer(vec![(3,text("three"))]).is_none());
    show(&view);
"#,
    );
}

#[test]
fn what_a_server_says_is_read_to_the_bottom_or_told_where_it_is_wrong() {
    compare_replies(
        "http_reply",
        r#"
    fn text(said: &str) -> Data { Data::Str(said.into()) }
    fn record<const N: usize>(fields: [(&str, Data); N]) -> Data {
        Data::Record(fields.into_iter().map(|(name, value)| (name.into(), value)).collect())
    }
    fn day(name: &str, max: Data, notes: Vec<Data>) -> Data {
        record([("name", text(name)), ("max", max), ("notes", Data::List(notes))])
    }
    fn reply(body: &str, json: Data) -> Answer {
        Answer::M0(Ok(Payload0 { f0: 200, f1: true, f2: body.into(), f3: json }))
    }
    fn forecast(days: Vec<Data>) -> Data {
        record([("place", record([("city", text("Lima"))])), ("days", Data::List(days))])
    }
    let mut view = View::default();
    assert_eq!(view.take_orders().len(), 3);
    show(&view);
    view.advance(100);
    let days = vec![
        day("Mon", Data::Int(21), vec![text("wind"), Data::Unit]),
        day("Tue", Data::Float(19.5), Vec::new()),
    ];
    assert!(view.answer(vec![(1, reply("", forecast(days)))]).unwrap().changed);
    show(&view);
    view.advance(200);
    let days = vec![day("Mon", Data::Int(21), Vec::new()), day("Tue", text("hot"), Vec::new())];
    let late = vec![(2, reply("", forecast(days))), (3, reply("plain", Data::Unit))];
    assert!(view.answer(late).unwrap().changed);
    show(&view);
"#,
    );
}

#[test]
fn keyed_rows_cancel_only_the_removed_subscription() {
    let dir = suite_dir().join("row_reply");
    let manifest = byard_project::manifest::Manifest::discover(Some(&dir)).unwrap();
    let (program, _) = byard_project::deps::resolve_project(&manifest).unwrap();
    let module = byard_compiler::aot::emit_rust(&program, &manifest.theme).unwrap();
    super::Project::new("row_reply").run(module.as_bytes(),r#"
pub mod native;
use native::*;
fn main(){
 let mut v=View::default();
 let mut ids=Vec::new();
 v.visit(|node| if let Node::Button{action,..}=node {ids.push(action)});
 v.tap(ids[1]);v.tap(ids[2]);v.tap(ids[0]);
 assert!(matches!(v.take_orders().as_slice(),[Order::Start{id:1,call:Call::M0{p0:1}},Order::Start{id:2,call:Call::M0{p0:2}},Order::Cancel{id:1}]));
 assert!(v.answer(vec![(1, Answer::M0(Ok(20)))]).is_none());
 assert!(v.answer(vec![(2, Answer::M0(Ok(2)))]).unwrap().changed);
 v.visit(|node| if let Node::Text{label,..}=node {assert_eq!(format!("{label}"),"5")});
}
"#);
}

#[test]
fn built_in_store_uses_its_real_contract_without_a_descriptor_file() {
    compare_replies(
        "store_data",
        r#"
    let mut view = View::default();
    assert_eq!(CONTRACTS.len(), 1);
    assert_eq!(CONTRACTS[0].name, "Store");
    assert!(matches!(view.take_orders().as_slice(), [
        Order::Start{id:1,call:Call::M0{p0:key,p1:Data::Bool(false)}},
        Order::Start{id:2,call:Call::M1{p0:_,p1:Data::Int(5)}},
        Order::Start{id:3,call:Call::M1{p0:_,p1:Data::List(items)}},
        Order::Start{id:4,call:Call::M1{p0:_,p1:Data::Str(label)}},
        Order::Start{id:5,call:Call::M1{p0:_,p1:Data::Unit}},
        Order::Start{id:6,call:Call::M1{p0:_,p1:Data::List(rows)}},
        Order::Start{id:7,call:Call::M0{p0:_,p1:Data::List(_)}},
        Order::Start{id:8,call:Call::M0{p0:_,p1:Data::List(_)}},
    ] if key == "seeded" && items.is_empty() && label == "Stockroom"
        && matches!(rows.as_slice(), [Data::Record(fields)] if matches!(fields.as_slice(),
            [(sku, Data::Str(s)), (qty, Data::Int(2)), (price, Data::Float(1.5)), (location, Data::Unit)]
            if sku == "sku" && s == "B" && qty == "qty" && price == "price" && location == "location"))));
    show(&view);
    view.advance(100);
    let row = |sku: &str, qty, price| Data::Record(vec![
        ("sku".into(), Data::Str(sku.into())), ("qty".into(), qty), ("price".into(), Data::Float(price))
    ]);
    let list = |rows| Answer::M0(Ok(Data::List(rows)));
    assert!(view.answer(vec![(1,Answer::M0(Ok(Data::Bool(true)))), (7,list(vec![row("A",Data::Int(1),3.5)]))]).unwrap().changed);
    show(&view);
    view.advance(200);
    let bad = Data::Record(vec![
        ("sku".into(), Data::Str("Y".into())),
        ("qty".into(), Data::Int(3)),
        ("price".into(), Data::Float(2.0)),
        ("location".into(), Data::Int(10)),
    ]);
    assert!(view.answer(vec![(8, list(vec![bad]))]).unwrap().changed);
    show(&view);
"#,
    );
}

#[test]
fn mount_overflow_empty_cursor_and_menus_match_interpreter() {
    use byard_compiler::edition::Edition;
    let cases = [
        (
            "mount-add-overflow-2026",
            vec![Edition::E2026],
            "View Main() {\nvar n = 9223372036854775807\non mount => { n += 1 }\nText(\"{n}\")\n}\n",
        ),
        (
            "mount-step-overflow-2027",
            vec![Edition::E2027],
            "View Main() {\nvar a = 9223372036854775807\nvar b = 9223372036854775807\nvar c = -9223372036854775807 - 1\non mount => { a += 1 b++ c-- }\nText(\"{a} {b} {c}\")\n}\n",
        ),
        (
            "empty-cursor-box-pressed",
            vec![Edition::E2026, Edition::E2027],
            "View Main() {\nvar busy = false\nColumn #[cursor: default] {\n    Text(\"link\") #[cursor: busy ? wait : pointer]\n    Box #[cursor: grab] {\n        on pressed { cursor: grabbing }\n    }\n}\n}\n",
        ),
        (
            "menu-bar-draws-and-dismisses",
            vec![Edition::E2026, Edition::E2027],
            "View Main() {\nMenuBar { Menu(\"File\") { MenuItem(\"New\") } }\nText(\"body\")\n}\n",
        ),
        (
            "menu-item-checked-attribute",
            vec![Edition::E2026, Edition::E2027],
            "View Main() {\nvar on = true\nMenuBar {\n    Menu(\"File\") {\n        MenuItem(\"Open\") #[enabled: on, checked: true, role: copy] => { }\n    }\n}\nText(\"View\")\n}\n",
        ),
        (
            "menu-item-shortcut-binding",
            vec![Edition::E2026, Edition::E2027],
            "View Main() {\nvar hits = 0\nMenuBar {\n    Menu(\"File\") {\n        MenuItem(\"New\") #[shortcut: \"mod+t\"] => { hits += 1 }\n    }\n}\nText(\"{hits}\")\n}\n",
        ),
    ];
    let entries: Vec<Entry> = cases
        .into_iter()
        .map(|(name, editions, src)| Entry {
            name: name.to_owned(),
            line: None,
            source: Source::Text(src.to_owned()),
            editions,
            steps: Vec::new(),
        })
        .collect();
    let tally = run("g4_regressions", &entries);
    assert!(
        tally.refused.is_empty() && tally.problems.is_empty(),
        "refused: {:?}\nproblems:\n{}",
        tally.refused,
        tally.problems.join("\n")
    );
}
