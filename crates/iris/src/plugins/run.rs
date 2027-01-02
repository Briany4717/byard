//! Running a plugin's program: with no shell, in the project's folder, reading
//! what it is given and told where the caret is.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::programs;
use crate::words::{self, Arg, Language};

/// The most a program may write.
const MOST: usize = 8 * 1024 * 1024;
/// How often one that runs is looked at.
const LOOK: Duration = Duration::from_millis(8);

/// Where the person is when a program is run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Place {
    /// The project's folder.
    pub root: String,
    /// The file in front, whole.
    pub file: String,
    /// Its language.
    pub language: String,
    /// The line of the caret, from 1.
    pub line: usize,
    /// Its column, from 1.
    pub column: usize,
}

impl Place {
    /// `word` with the places written in it as they are.
    fn fill(&self, word: &str) -> String {
        if !word.contains('{') {
            return word.to_owned();
        }
        word.replace("{file}", &self.file)
            .replace("{root}", &self.root)
            .replace("{line}", &self.line.to_string())
            .replace("{column}", &self.column.to_string())
            .replace("{language}", &self.language)
    }
}

/// Runs `command` (a program and its words) of the plugin in `folder`, which
/// reads `input`, and gives what it writes. One that takes longer than `most`
/// is ended.
///
/// # Errors
///
/// Why it could not be run, or what it said when it failed.
pub fn run_in(
    lang: Language,
    command: &[String],
    folder: &Path,
    place: &Place,
    input: &str,
    most: Duration,
) -> Result<String, String> {
    let (name, words) = command
        .split_first()
        .ok_or_else(|| words::tr(lang, "there is nothing to run"))?;
    let program = program(name, folder).ok_or_else(|| {
        words::say(
            lang,
            "there is no program {name}",
            &[("name", Arg::from(name.as_str()))],
        )
    })?;
    let root = Some(Path::new(&place.root)).filter(|r| r.is_dir());
    let mut command = Command::new(program);
    programs::with_its_own(&mut command);
    let mut child = command
        .args(words.iter().map(|w| place.fill(w)))
        .current_dir(root.unwrap_or(folder))
        .env("IRIS_ROOT", &place.root)
        .env("IRIS_FILE", &place.file)
        .env("IRIS_LANGUAGE", &place.language)
        .env("IRIS_LINE", place.line.to_string())
        .env("IRIS_COLUMN", place.column.to_string())
        .env("IRIS_PLUGIN", folder)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            let err = e.to_string();
            words::say(
                lang,
                "{name} cannot be run: {error}",
                &[
                    ("name", Arg::from(name.as_str())),
                    ("error", Arg::from(err.as_str())),
                ],
            )
        })?;
    let (stdin, stdout, stderr) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
    std::thread::scope(|scope| {
        // Each on a thread of its own: a program that writes before it has read
        // everything would wait for Iris, and Iris for it.
        scope.spawn(move || {
            // One that does not read what it is given is no mistake.
            stdin.map(|mut to| to.write_all(input.as_bytes()))
        });
        let wrote = scope.spawn(move || read(stdout));
        let said = scope.spawn(move || read(stderr));
        let began = Instant::now();
        let ended = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Ok(status),
                Ok(None) if began.elapsed() < most => std::thread::sleep(LOOK),
                Ok(None) => {
                    programs::end(&mut child);
                    break Err(words::say(
                        lang,
                        "{name} took too long and was ended",
                        &[("name", Arg::from(name.as_str()))],
                    ));
                }
                Err(e) => break Err(e.to_string()),
            }
        };
        let wrote = wrote.join().unwrap_or_default();
        let said = said.join().unwrap_or_default();
        let status = ended?;
        if !status.success() {
            let said = String::from_utf8_lossy(&said);
            let last = said.lines().rev().find(|l| !l.trim().is_empty());
            return Err(if let Some(last) = last {
                format!("{name}: {}", last.trim())
            } else {
                let status = status.to_string();
                words::say(
                    lang,
                    "{name} failed ({status})",
                    &[
                        ("name", Arg::from(name.as_str())),
                        ("status", Arg::from(status.as_str())),
                    ],
                )
            });
        }
        if wrote.len() >= MOST {
            return Err(words::say(
                lang,
                "{name} wrote too much",
                &[("name", Arg::from(name.as_str()))],
            ));
        }
        String::from_utf8(wrote).map_err(|_| {
            words::say(
                lang,
                "what {name} wrote is no text",
                &[("name", Arg::from(name.as_str()))],
            )
        })
    })
}

/// Everything `from` gives, up to the most that is taken.
fn read(from: Option<impl Read>) -> Vec<u8> {
    let mut out = Vec::new();
    if let Some(from) = from {
        let _ = from.take(MOST as u64).read_to_end(&mut out);
    }
    out
}

/// The program `name`: in the plugin's `folder` when it begins with `./`, and
/// else one of the computer's.
fn program(name: &str, folder: &Path) -> Option<PathBuf> {
    match name.strip_prefix("./") {
        Some(own) => Some(folder.join(own)).filter(|p| p.is_file()),
        None if Path::new(name).is_absolute() => Some(PathBuf::from(name)),
        None => programs::find(name),
    }
}

#[test]
fn an_empty_command_reports_the_selected_language_without_starting_a_process() {
    for (lang, expected) in [
        (Language::En, "there is nothing to run"),
        (Language::Es, "no hay nada que ejecutar"),
    ] {
        let result = run_in(
            lang,
            &[],
            Path::new("."),
            &Place::default(),
            "",
            Duration::ZERO,
        );
        assert_eq!(result.unwrap_err(), expected);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::{Language, Place, run_in};
    use std::path::Path;
    use std::time::Duration;

    fn sh(script: &str, input: &str, most: u64) -> Result<String, String> {
        let place = Place {
            root: "/".into(),
            file: "/a b/c.rs".into(),
            language: "Rust".into(),
            line: 3,
            column: 9,
        };
        let command = ["sh", "-c", script, "sh", "{file}:{line}:{column}"].map(str::to_owned);
        run_in(
            Language::En,
            &command,
            Path::new("/tmp"),
            &place,
            input,
            Duration::from_millis(most),
        )
    }

    #[test]
    fn a_program_reads_what_it_is_given_and_knows_where_the_caret_is() {
        assert_eq!(sh("tr a-z A-Z", "abc", 5_000).unwrap(), "ABC");
        assert_eq!(
            sh("printf '%s %s %s' \"$1\" $IRIS_LANGUAGE $PWD", "", 5_000).unwrap(),
            "/a b/c.rs:3:9 Rust /"
        );
        // More than a pipe holds, both ways at once.
        let long = "x".repeat(300_000);
        assert_eq!(sh("cat", &long, 10_000).unwrap(), long);
        // One that reads nothing.
        assert_eq!(sh("echo hi", &long, 10_000).unwrap(), "hi\n");
    }

    #[test]
    fn one_that_fails_or_does_not_end_says_so() {
        assert_eq!(
            sh("echo first >&2; echo no such key >&2; exit 2", "", 5_000).unwrap_err(),
            "sh: no such key"
        );
        assert!(
            sh("exit 3", "", 5_000)
                .unwrap_err()
                .starts_with("sh failed")
        );
        // What it started goes with it.
        let began = std::time::Instant::now();
        assert_eq!(
            sh("sleep 5; true", "", 60).unwrap_err(),
            "sh took too long and was ended"
        );
        assert!(began.elapsed() < Duration::from_secs(4));
        assert_eq!(
            sh("printf '\\377'", "", 5_000).unwrap_err(),
            "what sh wrote is no text"
        );
        let none = ["byard-has-no-such".to_owned()];
        assert_eq!(
            run_in(
                Language::En,
                &none,
                Path::new("/tmp"),
                &Place::default(),
                "",
                Duration::ZERO
            )
            .unwrap_err(),
            "there is no program byard-has-no-such"
        );
    }
}
