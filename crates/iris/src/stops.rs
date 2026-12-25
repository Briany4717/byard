//! The lines where a program that is debugged stops, in each file of the
//! project.
//!
//! They are kept with Iris's data, and not in the project: where somebody looks
//! at a program is theirs. In a document that is open each one is pinned to its
//! line, so it goes with it as the text is edited.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use byard_compiler::code::Pin;
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

/// A line where the program stops.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StopRow {
    /// The line, from 1.
    pub line: i64,
    /// Whether it stops there: one that is off is kept.
    pub on: bool,
    /// What has to be so for it to stop, or the empty text.
    #[serde(default)]
    pub when: String,
    /// Whether the debugger could not find it in the program that runs.
    #[serde(skip)]
    pub lost: bool,
}

/// One of them with its file, as the views show it.
#[derive(Debug, Clone, Default, PartialEq, Eq, byard::IntoHostValue)]
pub struct StopAt {
    /// The file's id in the project.
    pub id: String,
    /// The line, from 1.
    pub line: i64,
    /// Whether it stops there.
    pub on: bool,
    /// What has to be so for it to stop, or the empty text.
    pub only: String,
    /// Whether the debugger could not find it in the program that runs.
    pub lost: bool,
}

struct Stop {
    /// What its pin has.
    id: u32,
    row: StopRow,
}

#[derive(Default)]
struct Held {
    root: PathBuf,
    /// Where they are kept.
    file: Option<PathBuf>,
    of: BTreeMap<PathBuf, Vec<Stop>>,
    next: u32,
    /// Whether an edit moved one since they were kept.
    moved: bool,
}

/// Those of the open project.
#[derive(Default)]
pub struct Stops {
    held: Mutex<Held>,
    told: watch::Sender<u64>,
}

impl std::fmt::Debug for Stops {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Stops").finish_non_exhaustive()
    }
}

impl Stops {
    fn held(&self) -> MutexGuard<'_, Held> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Each time there is one more, one less, or one that is another.
    #[must_use]
    pub fn changes(&self) -> watch::Receiver<u64> {
        self.told.subscribe()
    }

    fn changed(&self) {
        self.told.send_modify(|times| *times += 1);
    }

    /// Has them be those of the project in `root`, kept in `file`.
    pub fn open_project(&self, root: &Path, file: Option<PathBuf>) {
        let kept = file.as_ref().and_then(|f| std::fs::read(f).ok());
        let kept: BTreeMap<PathBuf, Vec<StopRow>> = kept
            .and_then(|text| serde_json::from_slice(&text).ok())
            .unwrap_or_default();
        {
            let mut held = self.held();
            let mut next = 0;
            let mut stop = |row| {
                next += 1;
                Stop { id: next, row }
            };
            let of = kept
                .into_iter()
                .map(|(file, rows)| (root.join(file), rows.into_iter().map(&mut stop).collect()))
                .collect();
            *held = Held {
                root: root.to_path_buf(),
                file,
                of,
                next,
                moved: false,
            };
        }
        self.changed();
    }

    /// Changes those of the file at `path`, which are left in the order of
    /// their lines, and keeps them.
    fn change<R>(&self, path: &Path, change: impl FnOnce(&mut Vec<Stop>, &mut u32) -> R) -> R {
        let done = {
            let mut held = self.held();
            let Held { of, next, .. } = &mut *held;
            let stops = of.entry(path.to_path_buf()).or_default();
            let done = change(stops, next);
            stops.sort_by_key(|s| s.row.line);
            if stops.is_empty() {
                of.remove(path);
            }
            done
        };
        self.keep();
        self.changed();
        done
    }

    /// Puts one at `line` of the file at `path`, or takes away the one there.
    pub fn toggle(&self, path: &Path, line: i64) {
        self.change(path, |stops, next| {
            let before = stops.len();
            stops.retain(|s| s.row.line != line);
            if stops.len() == before {
                *next += 1;
                let row = StopRow {
                    line,
                    on: true,
                    ..StopRow::default()
                };
                stops.push(Stop { id: *next, row });
            }
        });
    }

    /// Has the one at `line` of the file at `path` stop only when `when` is so,
    /// and puts it when there is none. With the empty text it always does.
    pub fn only_when(&self, path: &Path, line: i64, when: &str) {
        self.change(path, |stops, next| {
            let at = stops.iter().position(|s| s.row.line == line);
            let at = at.unwrap_or_else(|| {
                *next += 1;
                let row = StopRow {
                    line,
                    ..StopRow::default()
                };
                stops.push(Stop { id: *next, row });
                stops.len() - 1
            });
            let row = &mut stops[at].row;
            when.trim().clone_into(&mut row.when);
            row.on = true;
        });
    }

    /// Turns the one at `line` of the file at `path` on or off.
    pub fn switch(&self, path: &Path, line: i64) {
        self.change(path, |stops, _| {
            for s in stops.iter_mut().filter(|s| s.row.line == line) {
                s.row.on = !s.row.on;
            }
        });
    }

    /// Takes all of them away, and gives the files that had one.
    pub fn clear(&self) -> Vec<PathBuf> {
        let had = std::mem::take(&mut self.held().of);
        self.keep();
        self.changed();
        had.into_keys().collect()
    }

    /// Those of the file at `path`, in the order of their lines.
    #[must_use]
    pub fn of(&self, path: &Path) -> Vec<StopRow> {
        let held = self.held();
        let stops = held.of.get(path).into_iter().flatten();
        stops.map(|s| StopRow::clone(&s.row)).collect()
    }

    /// The files that have one.
    #[must_use]
    pub fn files(&self) -> Vec<PathBuf> {
        let held = self.held();
        held.of.keys().map(|p| p.as_path().to_owned()).collect()
    }

    /// All of them, by their files.
    #[must_use]
    pub fn all(&self) -> Vec<StopAt> {
        let held = self.held();
        let root = &held.root;
        let of = |(path, stops): (&PathBuf, &Vec<Stop>)| {
            let id = crate::tree::slashed(path.strip_prefix(root).unwrap_or(path));
            let row = |s: &Stop| StopAt {
                id: id.as_str().to_owned(),
                line: s.row.line,
                on: s.row.on,
                only: s.row.when.as_str().to_owned(),
                lost: s.row.lost,
            };
            stops.iter().map(row).collect::<Vec<_>>()
        };
        held.of.iter().flat_map(of).collect()
    }

    /// The pins of the file at `path`, for its document.
    #[must_use]
    pub fn pins(&self, path: &Path) -> Vec<Pin> {
        let held = self.held();
        let stops = held.of.get(path).into_iter().flatten();
        let pin = |s: &Stop| Pin {
            id: s.id,
            line: usize::try_from(s.row.line - 1).unwrap_or(0),
        };
        stops.map(pin).collect()
    }

    /// Has those of the file at `path` be where the `pins` of its document are
    /// by now. The ones whose line was deleted are gone.
    pub fn follow(&self, path: &Path, pins: &[Pin]) {
        let mut held = self.held();
        let Some(stops) = held.of.get_mut(path) else {
            return;
        };
        let before = stops.len();
        let mut moved = false;
        stops.retain_mut(|s| {
            let Some(pin) = pins.iter().find(|p| p.id == s.id) else {
                return false;
            };
            let line = i64::try_from(pin.line + 1).unwrap_or(i64::MAX);
            moved |= line != s.row.line;
            s.row.line = line;
            true
        });
        moved |= stops.len() != before;
        if stops.is_empty() {
            held.of.remove(path);
        }
        held.moved |= moved;
        drop(held);
        if moved {
            self.changed();
        }
    }

    /// Has the ones at `lost` lines of the file at `path` be shown as ones the
    /// program that runs does not have.
    pub fn lose(&self, path: &Path, lost: &[i64]) {
        let mut held = self.held();
        for s in held.of.get_mut(path).into_iter().flatten() {
            s.row.lost = lost.contains(&s.row.line);
        }
    }

    /// Writes them, when an edit moved one since they were.
    pub fn keep_moved(&self) {
        if self.held().moved {
            self.keep();
        }
    }

    fn keep(&self) {
        let mut held = self.held();
        held.moved = false;
        let Some(file) = &held.file else {
            return;
        };
        let rows: BTreeMap<String, Vec<&StopRow>> = held
            .of
            .iter()
            .map(|(path, stops)| {
                let name = crate::tree::slashed(path.strip_prefix(&held.root).unwrap_or(path));
                (name, stops.iter().map(|s| &s.row).collect())
            })
            .collect();
        if rows.is_empty() {
            let _ = std::fs::remove_file(file);
            return;
        }
        // One that cannot be written is there until Iris closes.
        if let (Some(folder), Ok(text)) = (file.parent(), serde_json::to_string_pretty(&rows)) {
            let _ = std::fs::create_dir_all(folder);
            let _ = crate::buffers::write_atomically(file, &text);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn they_follow_their_lines_and_are_there_the_next_time() {
        let data = std::env::temp_dir().join(format!("iris-stops-{}", std::process::id()));
        let (root, file) = (data.join("app"), data.join("stops.json"));
        let (main, lib) = (root.join("src/main.rs"), root.join("src/lib.rs"));
        let stops = Stops::default();
        stops.open_project(&root, Some(file.as_path().to_owned()));
        stops.toggle(&main, 9);
        stops.toggle(&main, 3);
        stops.toggle(&lib, 1);
        stops.toggle(&lib, 1);
        stops.only_when(&main, 9, " n == 2 ");
        assert_eq!(stops.files(), [main.as_path()]);

        // Two lines more over the first, and the other one deleted.
        let mut pins = stops.pins(&main);
        assert_eq!(pins.iter().map(|p| p.line).collect::<Vec<_>>(), [2, 8]);
        pins[1].line = 10;
        stops.follow(&main, &pins[1..]);
        stops.keep_moved();
        let kept = Stops::default();
        kept.open_project(&root, Some(file.as_path().to_owned()));
        let row = StopRow {
            line: 11,
            on: true,
            when: "n == 2".to_owned(),
            lost: false,
        };
        assert_eq!(kept.of(&main), [row]);
        assert_eq!(kept.all()[0].id, "src/main.rs");

        kept.switch(&main, 11);
        assert!(!kept.of(&main)[0].on);
        assert_eq!(kept.clear(), [main]);
        assert!(!file.exists());
        std::fs::remove_dir_all(data).unwrap();
    }
}
