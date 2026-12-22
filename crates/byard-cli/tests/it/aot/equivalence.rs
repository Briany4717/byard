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
const NEEDS_A_SERVER: &str = "crates/byard-cli/examples/package_theme/app_http";

/// An example that declares a `WebView` of its own. A process holds one
/// declaration of a name, and in this one it is the reference's
/// ([`crate::conformance::declare_web_view`]).
const DECLARES_ITS_VIEW: &str = "examples/web_shell";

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
        if ![NEEDS_A_SERVER, DECLARES_ITS_VIEW].contains(&name.as_str())
            && manifest.is_ok_and(|m| !m.library)
        {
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
    crate::conformance::declare_web_view();
    let mut under: BTreeMap<(&str, String), usize> = BTreeMap::new();
    for block in &blocks {
        guide::declare_views(block);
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
            source: Source::Text(guide::source_of(block, mode).0),
            editions: guide::editions_of(block),
            steps: Vec::new(),
        });
    }
}

/// The programs written for this test.
fn fixtures(out: &mut Vec<Entry>) {
    let mut files = Vec::new();
    files_under(&suite_dir(), "byd", &mut files);
    for path in files {
        let text = fs::read_to_string(&path).unwrap();
        let name = from_root(&path);
        let (steps, editions) = directives(&name, &text);
        out.push(Entry {
            name,
            line: None,
            source: Source::Text(text),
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
    let refused: usize = tally.refused.values().map(BTreeMap::len).sum();
    println!(
        "{} programs, compiled {:?}, {refused} refused for {} reasons, in {:.1} s",
        entries.len(),
        tally.compiled,
        tally.refused.len(),
        started.elapsed().as_secs_f32()
    );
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
