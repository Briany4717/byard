//! The tests of a project: those written in a file, for the marks beside them,
//! and what became of the ones that were run.

use std::path::Path;

use super::TestRow;

/// Something of a Rust file that can be run: a test, the tests of a module or
/// the program.
#[derive(Debug, Clone, Default, PartialEq, Eq, byard::IntoHostValue)]
pub struct RunMark {
    /// Its line, from 1.
    pub line: i64,
    /// `test`, `tests` or `main`.
    pub kind: String,
    /// Its name, with the modules of the file it is in.
    pub name: String,
}

/// The module the Rust file at `path` is, `buffers::language`, as the names of
/// its tests begin. It is where its folder says, from the `src` of its package
/// or from the folder of its test, example or bench.
#[must_use]
pub fn module_of(path: &Path) -> String {
    let package = path
        .ancestors()
        .skip(1)
        .find(|f| f.join(super::FILE).is_file());
    let inside = package.and_then(|p| path.strip_prefix(p).ok());
    let Some(inside) = inside else {
        return String::new();
    };
    let parts: Vec<&str> = inside.iter().filter_map(|p| p.to_str()).collect();
    let own = match parts.as_slice() {
        ["src", "bin", _, own @ ..]
        | ["tests" | "examples" | "benches", _, own @ ..]
        | ["src", own @ ..] => own,
        _ => &[],
    };
    let Some((file, folders)) = own.split_last() else {
        return String::new();
    };
    let file = file.strip_suffix(".rs").unwrap_or(file);
    let is_root = folders.is_empty() && matches!(file, "main" | "lib");
    let own = (!is_root && file != "mod").then_some(file);
    let modules: Vec<&str> = folders.iter().copied().chain(own).collect();
    modules.join("::")
}

/// What can be run of the Rust file `text`, whose module is `module`. A line is
/// read at a time and only for what it begins with: a file that does not
/// compile has its marks too.
#[must_use]
pub fn marks(text: &str, module: &str) -> Vec<RunMark> {
    let mut out: Vec<RunMark> = Vec::new();
    // The modules a line is in, with how far in each is written.
    let mut inside: Vec<(usize, &str)> = Vec::new();
    // Whether what comes next is a test, and whether a module is of tests.
    let (mut is_test, mut of_tests) = (false, false);
    let mut in_comment = false;
    for (number, whole) in text.lines().enumerate() {
        let line = whole.trim_start();
        if in_comment {
            in_comment = !line.contains("*/");
            continue;
        }
        if line.is_empty() || line.starts_with("//") {
            continue;
        }
        if line.starts_with("/*") {
            in_comment = !line.contains("*/");
            continue;
        }
        let far = whole.len() - line.len();
        while inside.last().is_some_and(|(of, _)| far <= *of) {
            inside.pop();
        }
        if let Some(attribute) = line.strip_prefix("#[") {
            let name = attribute.split([']', '(']).next().unwrap_or_default();
            // `tokio::test` and its like are tests as well.
            is_test |= name.trim().rsplit("::").next() == Some("test");
            of_tests |= attribute.starts_with("cfg(test)");
            continue;
        }
        let mut words = line.split_whitespace().skip_while(|w| {
            w.starts_with("pub") || matches!(*w, "async" | "const" | "unsafe" | "extern" | "\"C\"")
        });
        let (word, name) = (words.next(), words.next().unwrap_or_default());
        let end = name.find(|c: char| !(c.is_alphanumeric() || c == '_'));
        let name = &name[..end.unwrap_or(name.len())];
        let mut add = |kind: &str, name: &str| {
            let above = inside.iter().map(|(_, m)| *m);
            let above = Some(module)
                .filter(|m| !m.is_empty())
                .into_iter()
                .chain(above);
            let name: Vec<&str> = above.chain([name]).collect();
            out.push(RunMark {
                line: i64::try_from(number).unwrap_or(0) + 1,
                kind: kind.to_owned(),
                name: name.join("::"),
            });
        };
        match word {
            Some("fn") if is_test => add("test", name),
            Some("fn") if name == "main" && far == 0 => add("main", name),
            Some("mod") if !line.contains(';') => {
                if of_tests {
                    add("tests", name);
                }
                inside.push((far, name));
            }
            _ => {}
        }
        (is_test, of_tests) = (false, false);
    }
    out
}

/// What became of the tests of a run, read from what the programs of the tests
/// write.
#[derive(Default)]
pub(super) struct Results {
    /// The programs, in the order `cargo` runs them.
    programs: Vec<String>,
    /// How many of them began to say what they do.
    begun: usize,
    /// Each test with which program it is in.
    rows: Vec<(usize, TestRow)>,
    /// The test whose words are being read.
    saying: Option<usize>,
}

impl Results {
    /// `cargo` runs another program: `Running unittests src/lib.rs (…)`,
    /// `Running tests/it/main.rs (…)` or `Doc-tests iris`.
    pub(super) fn program(&mut self, said: &str) {
        let name = if let Some(package) = said.strip_prefix("Doc-tests ") {
            format!("doc {}", package.trim())
        } else {
            // Cargo writes native separators. The test list uses this label as
            // part of its key, alongside the test name.
            let target = said
                .strip_prefix("Running ")
                .unwrap_or_default()
                .trim_start();
            let path = target.strip_prefix("unittests ").unwrap_or(target);
            let path = path.split_once(" (").map_or(path, |(path, _)| path);
            path.replace('\\', "/")
        };
        self.programs.push(name);
    }

    /// Reads a line one of them wrote. Says whether there is something new.
    pub(super) fn line(&mut self, line: &str) -> bool {
        if line.starts_with("running ") && line.trim_end().ends_with(['t', 's']) {
            self.begun += 1;
            self.saying = None;
            return false;
        }
        if let Some(name) = line
            .strip_prefix("---- ")
            .and_then(|l| l.strip_suffix(" stdout ----"))
        {
            let of = self.begun;
            self.saying = self
                .rows
                .iter()
                .position(|(p, r)| *p == of && r.name == name);
            return false;
        }
        if line == "failures:" || line.starts_with("test result: ") {
            self.saying = None;
            return false;
        }
        if let Some(at) = self.saying {
            let row = &mut self.rows[at].1;
            if row.file.is_empty() {
                if let Some((file, line)) = place_of(line) {
                    (row.file, row.line) = (file, line);
                }
            }
            row.said.push_str(line);
            row.said.push('\n');
            return true;
        }
        let Some((name, end)) = line
            .strip_prefix("test ")
            .and_then(|l| l.rsplit_once(" ... "))
        else {
            return false;
        };
        let state = match end.split([',', ' ']).next() {
            Some("ok") => "ok",
            Some("FAILED") => "failed",
            Some("ignored") => "ignored",
            _ => return false,
        };
        let name = name.strip_suffix(" - should panic").unwrap_or(name);
        self.rows.push((
            self.begun,
            TestRow {
                name: name.to_owned(),
                state: state.to_owned(),
                ..TestRow::default()
            },
        ));
        true
    }

    /// The tests that ended, those that failed first.
    pub(super) fn rows(&self) -> Vec<TestRow> {
        let mut rows: Vec<TestRow> = self
            .rows
            .iter()
            .map(|(program, row)| {
                let program = program.checked_sub(1).and_then(|p| self.programs.get(p));
                TestRow {
                    program: program.map(|p| p.as_str().to_owned()).unwrap_or_default(),
                    said: row.said.trim().to_owned(),
                    ..TestRow::clone(row)
                }
            })
            .collect();
        rows.sort_by_key(|r| r.state != "failed");
        rows
    }
}

/// The place a line that says where it panicked names:
/// `thread 'a' (12) panicked at src/lib.rs:3:5:`.
fn place_of(line: &str) -> Option<(String, i64)> {
    let at = line.split_once("panicked at ")?.1.trim_end_matches(':');
    let mut parts = at.rsplitn(3, ':');
    let (_column, line, file) = (parts.next()?, parts.next()?, parts.next()?);
    Some((file.to_owned(), line.parse().ok()?))
}

/// The place a line of the compiler's or of a panic's names:
/// `  --> src/lib.rs:3:5`.
pub(super) fn place_in(line: &str) -> Option<(String, i64, i64)> {
    line.split_whitespace().find_map(|word| {
        let word = word.trim_matches(|c: char| !(c.is_alphanumeric() || "./\\_-".contains(c)));
        let mut parts = word.rsplitn(3, ':');
        let (column, line, file) = (parts.next()?, parts.next()?, parts.next()?);
        Some((file.to_owned(), line.parse().ok()?, column.parse().ok()?))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_names_a_place() {
        let place = |file: &str, line, column| Some((file.to_owned(), line, column));
        assert_eq!(place_in("  --> src/a.rs:3:5"), place("src/a.rs", 3, 5));
        assert_eq!(
            place_in("thread 'a' (12) panicked at crates/a/src/lib.rs:7:9:"),
            place("crates/a/src/lib.rs", 7, 9)
        );
        assert_eq!(place_in("at C:\\a\\b.rs:1:2"), place("C:\\a\\b.rs", 1, 2));
        assert_eq!(place_in("one: two: three 1:2"), None);
    }

    #[test]
    fn a_file_is_a_module_by_its_folder() {
        let root = std::env::temp_dir().join(format!("iris-module-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join(crate::cargo::FILE), "").unwrap();
        for (file, module) in [
            ("src/lib.rs", ""),
            ("src/main.rs", ""),
            ("src/a.rs", "a"),
            ("src/a/mod.rs", "a"),
            ("src/a/b.rs", "a::b"),
            ("src/bin/tool/main.rs", ""),
            ("src/bin/tool/more.rs", "more"),
            ("src/bin/one.rs", ""),
            ("tests/one.rs", ""),
            ("tests/it/main.rs", ""),
            ("tests/it/common/mod.rs", "common"),
            ("build.rs", ""),
        ] {
            assert_eq!(module_of(&root.join(file)), module, "{file}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn what_can_be_run_is_found_with_its_modules() {
        let text = r"
//! #[test]
fn main() {}

/* mod no {
*/
#[cfg(test)]
mod tests {
    use super::*;

    mod inner {
        #[tokio::test(flavor = 1)]
        #[ignore]
        pub async fn one() {}
    }

    fn helper() {}

    #[test]
    fn two() {
        fn main() {}
    }
}
mod other;
";
        let found: Vec<_> = marks(text, "a::b")
            .into_iter()
            .map(|m| (m.line, m.kind, m.name))
            .collect();
        let row = |line, kind: &str, name: &str| (line, kind.to_owned(), name.to_owned());
        assert_eq!(
            found,
            [
                row(3, "main", "a::b::main"),
                row(8, "tests", "a::b::tests"),
                row(14, "test", "a::b::tests::inner::one"),
                row(20, "test", "a::b::tests::two"),
            ]
        );
    }

    #[test]
    fn cargo_test_programs_have_the_same_key_on_windows_and_unix() {
        for (header, expected) in [
            (
                r"Running unittests src\lib.rs (target\debug\deps\a.exe)",
                "src/lib.rs",
            ),
            (
                "Running unittests src/lib.rs (target/debug/deps/a)",
                "src/lib.rs",
            ),
            (
                r"Running tests\with spaces\main.rs (target\debug\deps\b.exe)",
                "tests/with spaces/main.rs",
            ),
            (
                "Running tests/with spaces/main.rs (target/debug/deps/b)",
                "tests/with spaces/main.rs",
            ),
            ("Doc-tests demo", "doc demo"),
        ] {
            let mut results = Results::default();
            results.program(header);
            results.line("running 1 test");
            results.line("test example ... ok");
            assert_eq!(results.rows()[0].program, expected, "{header}");
        }
    }

    #[test]
    fn what_became_of_each_test_is_read() {
        let mut results = Results::default();
        // The two streams may come in another order than they were written.
        results.line("running 3 tests");
        results.program("Running unittests src/lib.rs (target/debug/deps/a-1)");
        results.line("test tests::a ... ok");
        results.line("test tests::b - should panic ... ok");
        results.line("test tests::c ... FAILED");
        results.line("");
        results.line("failures:");
        results.line("");
        results.line("---- tests::c stdout ----");
        results.line("");
        results.line("thread 'tests::c' (12) panicked at crates/a/src/lib.rs:7:9:");
        results.line("assertion failed: 1 == 2");
        results.line("");
        results.line("failures:");
        results.line("    tests::c");
        results.line("test result: FAILED. 2 passed; 1 failed");
        results.program("Doc-tests a");
        results.line("running 1 test");
        results.line("test src/lib.rs - x (line 3) ... ignored, not now");
        let rows = results.rows();
        let told: Vec<_> = rows
            .iter()
            .map(|r| (&*r.name, &*r.program, &*r.state))
            .collect();
        assert_eq!(
            told,
            [
                ("tests::c", "src/lib.rs", "failed"),
                ("tests::a", "src/lib.rs", "ok"),
                ("tests::b", "src/lib.rs", "ok"),
                ("src/lib.rs - x (line 3)", "doc a", "ignored"),
            ]
        );
        assert_eq!(
            (rows[0].file.as_str(), rows[0].line),
            ("crates/a/src/lib.rs", 7)
        );
        assert!(
            rows[0].said.ends_with("assertion failed: 1 == 2"),
            "{}",
            rows[0].said
        );
    }
}
