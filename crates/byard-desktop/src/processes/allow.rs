//! Which programs `[desktop.processes]` allows.

use std::path::{Path, PathBuf};

use crate::ServiceError;
use crate::paths::{expand, resolve, shown};

const LIST: &str = "[desktop.processes] allow";

/// The programs that may be started.
pub(crate) struct Programs {
    entries: Vec<String>,
    project: PathBuf,
}

impl Programs {
    pub fn new(entries: &[String], project: &Path) -> Self {
        Self {
            entries: entries.iter().map(|e| String::from(e.as_str())).collect(),
            project: project.into(),
        }
    }

    /// The file that `word`, the first of a command, runs, when it may.
    ///
    /// It is one of the list when it leads to the same file by the same name:
    /// a program with many names, as `busybox` is, does something else under
    /// each. The file is the one with no links, so none put there later is
    /// followed.
    pub fn check(&self, word: &str) -> Result<PathBuf, ServiceError> {
        let asked = self.find(word)?;
        let all = self.entries.iter().any(|entry| entry == "*");
        let same = |entry: &String| {
            entry == word
                || name(entry) == name(word)
                    && matches!(
                        (self.find(entry), &asked),
                        (Ok(Some(entry)), Some(asked)) if entry == *asked
                    )
        };
        if !all && !self.entries.iter().any(same) {
            let more = match &asked {
                Some(file) if Path::new(word) != file && !is_name(word) => {
                    format!(", which is `{}`,", shown(file))
                }
                _ => String::new(),
            };
            return Err(ServiceError::denied(format!(
                "`{LIST}` does not allow `{word}`{more}: add `\"{word}\"` to it in byard.toml"
            )));
        }
        asked.ok_or_else(|| {
            ServiceError::refused(if is_name(word) {
                format!("`{word}` is not installed: no directory of `PATH` has it")
            } else {
                format!("there is no program at `{word}`")
            })
        })
    }

    /// The project or the program of an app that `word` names, when it may be
    /// shown: one of this project, or one of the list.
    #[cfg(all(unix, feature = "guest"))]
    pub fn check_app(&self, word: &str) -> Result<PathBuf, ServiceError> {
        let at = |word: &str| -> Result<_, ServiceError> {
            Ok(resolve(&expand(word, &self.project)?)
                .ok()
                .filter(|real| real.exists))
        };
        let Some(asked) = at(word)? else {
            return Err(ServiceError::refused(format!(
                "there is no app at `{word}`"
            )));
        };
        let own = resolve(&self.project).is_ok_and(|own| asked.path.starts_with(own.path));
        let listed = || {
            self.entries
                .iter()
                .filter(|entry| !is_name(entry))
                .any(|entry| matches!(at(entry), Ok(Some(entry)) if entry.path == asked.path))
        };
        if own || self.entries.iter().any(|entry| entry == "*") || listed() {
            return Ok(asked.path);
        }
        Err(ServiceError::denied(format!(
            "`{LIST}` does not allow the app at `{word}`: add `\"{word}\"` to it in byard.toml"
        )))
    }

    /// The file `word` runs, with no links: from `PATH`, when it is a name.
    fn find(&self, word: &str) -> Result<Option<PathBuf>, ServiceError> {
        let at = |path: &Path| {
            resolve(path)
                .ok()
                .filter(|real| real.exists && runs(&real.path))
                .map(|real| real.path)
        };
        if !is_name(word) {
            return Ok(at(&expand(word, &self.project)?));
        }
        // The shell's own, and never one that the call gives.
        let path = std::env::var_os("PATH").unwrap_or_default();
        Ok(std::env::split_paths(&path)
            .filter(|dir| dir.is_absolute())
            .flat_map(|dir| names(word).map(move |name| dir.join(name)))
            .find_map(|file| at(&file)))
    }
}

/// Whether `word` is only a name, to be looked for in `PATH`.
fn is_name(word: &str) -> bool {
    !word.is_empty() && !word.contains(std::path::is_separator) && !word.starts_with(['~', '$'])
}

fn name(word: &str) -> &str {
    let name = word.rsplit(std::path::is_separator).next().unwrap_or(word);
    if cfg!(windows) {
        name.strip_suffix(".exe").unwrap_or(name)
    } else {
        name
    }
}

/// The file names a program called `word` may have.
fn names(word: &str) -> impl Iterator<Item = String> + use<> {
    let plain = String::from(word);
    let whole = Path::new(word)
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("exe"));
    let exe = (cfg!(windows) && !whole).then(|| format!("{word}.exe"));
    exe.into_iter().chain([plain])
}

/// Whether `file` can be started by this user.
#[cfg(unix)]
fn runs(file: &Path) -> bool {
    file.is_file() && rustix::fs::access(file, rustix::fs::Access::EXEC_OK).is_ok()
}

#[cfg(windows)]
fn runs(file: &Path) -> bool {
    file.is_file()
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;
    use crate::paths::tests::Scratch;

    fn program(scratch: &Scratch, name: &str) -> PathBuf {
        let path = scratch.file(name, "#!/bin/sh\n");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[test]
    fn a_program_is_allowed_by_its_file_and_its_name() {
        let scratch = Scratch::new("programs");
        let box_ = program(&scratch, "bin/box");
        program(&scratch, "other/box");
        scratch.link("bin/ls", "box");
        scratch.link("bin/rm", "box");
        scratch.link("also/ls", "../bin/ls");
        let sh = "/bin/sh";
        let table = [
            ("bin/ls", "bin/ls", true),
            // The same file under another name does something else.
            ("bin/ls", "bin/rm", false),
            ("bin/ls", "bin/box", false),
            // Another way to the same file and name.
            ("bin/ls", "also/ls", true),
            ("bin/box", "other/box", false),
            ("sh", "sh", true),
            (sh, "sh", true),
            ("sh", sh, true),
            ("sh", "bin/box", false),
            ("*", "bin/box", true),
        ];
        for (entry, word, expected) in table {
            let programs = Programs::new(&[entry.into()], &scratch.0);
            let found = programs.check(word);
            assert_eq!(found.is_ok(), expected, "{entry} and {word}: {found:?}");
        }
        let all = Programs::new(&["*".into()], &scratch.0);
        assert_eq!(all.check("bin/ls"), Ok(box_), "with no links");
    }

    #[test]
    fn what_is_wrong_is_said() {
        let scratch = Scratch::new("words");
        let programs = Programs::new(&["no-such-program".into()], &scratch.0);
        let said = |word: &str| programs.check(word).unwrap_err().to_string();
        assert!(said("sh").contains("add `\"sh\"`"), "{}", said("sh"));
        let missing = said("no-such-program");
        assert!(missing.contains("not installed"), "{missing}");
    }
}
