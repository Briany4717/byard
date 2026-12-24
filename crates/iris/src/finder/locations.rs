//! Recent Locations: the places of a project the caret was at and the
//! canvas changed, newest first, kept between runs.
//!
//! A place is a file and a line. One near the last place of the same file
//! (within [`NEAR`] lines) moves that place rather than adding one, so
//! reading down a view is one place and not twenty. An edit marks the place
//! as changed, and it stays so when the caret comes back to it.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use byard_compiler::fmt::Edit;
use serde::{Deserialize, Serialize};

use crate::canvas::edits::Sink;

/// How many places a project keeps.
pub const KEPT: usize = 60;
/// How many lines apart two places of one file are one place.
pub const NEAR: u32 = 4;
/// How often the places are written to disk at most, while they change.
const SAVE_EVERY: Duration = Duration::from_secs(2);

/// One place.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    /// The file, by its id in the project.
    pub file: String,
    /// The line, from 1.
    pub line: u32,
    /// The column, from 1.
    pub column: u32,
    /// Whether the canvas changed the file here.
    pub edited: bool,
    /// When it was last at, in seconds since 1970.
    pub at: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Kept {
    /// By project folder, newest first.
    projects: HashMap<String, VecDeque<Place>>,
}

#[derive(Debug)]
struct State {
    kept: Kept,
    dirty: bool,
    saved: Option<Instant>,
}

/// Every project's places, shared by Search Everywhere, the canvas's edits
/// and the window.
#[derive(Debug)]
pub struct Locations {
    state: Mutex<State>,
    /// Where they are kept, or `None` for a test's, kept in memory.
    file: Option<PathBuf>,
}

impl Locations {
    /// Places kept in `file`, read from it when it is there. A file that
    /// does not read is started again: the places are a convenience.
    #[must_use]
    pub fn at(file: PathBuf) -> Self {
        let kept = std::fs::read(&file)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Self::with(kept, Some(file))
    }

    /// Places kept in memory only.
    #[must_use]
    pub fn in_memory() -> Self {
        Self::with(Kept::default(), None)
    }

    fn with(kept: Kept, file: Option<PathBuf>) -> Self {
        Self {
            state: Mutex::new(State {
                kept,
                dirty: false,
                saved: None,
            }),
            file,
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Notes that the caret is at, or the canvas `edited`, `line` and
    /// `column` of `file` in the project at `root`.
    pub fn note(&self, root: &str, file: &str, line: u32, column: u32, edited: bool) {
        let at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let mut state = self.lock();
        let places = state.kept.projects.entry(root.to_string()).or_default();
        let near = places
            .iter()
            .position(|p| p.file == file)
            .filter(|&i| places[i].line.abs_diff(line) <= NEAR);
        let place = match near.and_then(|i| places.remove(i)) {
            Some(mut place) => {
                place.line = line;
                place.column = column;
                place.edited |= edited;
                place.at = at;
                place
            }
            None => Place {
                file: file.to_string(),
                line,
                column,
                edited,
                at,
            },
        };
        places.push_front(place);
        places.truncate(KEPT);
        state.dirty = true;
        if state.saved.is_none_or(|t| t.elapsed() >= SAVE_EVERY) {
            self.save(&mut state);
        }
    }

    /// The places of the project at `root`, newest first; only the changed
    /// ones when `edited_only`.
    #[must_use]
    pub fn of(&self, root: &str, edited_only: bool) -> Vec<Place> {
        self.lock()
            .kept
            .projects
            .get(root)
            .map(|places| {
                places
                    .iter()
                    .filter(|p| !edited_only || p.edited)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The files of the project at `root` the caret was in, newest first,
    /// each once.
    #[must_use]
    pub fn files(&self, root: &str) -> Vec<String> {
        let state = self.lock();
        let mut out: Vec<String> = Vec::new();
        if let Some(places) = state.kept.projects.get(root) {
            for place in places {
                if !out.contains(&place.file) {
                    out.push(place.file.clone());
                }
            }
        }
        out
    }

    /// Writes what changed to the file.
    fn save(&self, state: &mut State) {
        let Some(file) = &self.file else {
            state.dirty = false;
            return;
        };
        if !state.dirty {
            return;
        }
        if let Ok(bytes) = serde_json::to_vec(&state.kept) {
            if let Some(dir) = file.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            // Written beside and moved over, so a crash leaves the old file.
            let fresh = file.with_extension("json.new");
            if std::fs::write(&fresh, bytes).is_ok() && std::fs::rename(&fresh, file).is_ok() {
                state.dirty = false;
            }
        }
        state.saved = Some(Instant::now());
    }
}

impl Drop for Locations {
    fn drop(&mut self) {
        let state = self.state.get_mut().unwrap_or_else(PoisonError::into_inner);
        let file = self.file.as_deref();
        if let (true, Some(file)) = (state.dirty, file) {
            if let Ok(bytes) = serde_json::to_vec(&state.kept) {
                let _ = std::fs::write(file, bytes);
            }
        }
    }
}

/// A sink that notes where each edit of the canvas lands, then writes it
/// with the sink it wraps.
pub struct NotingSink {
    inner: Box<dyn Sink>,
    root: String,
    locations: Arc<Locations>,
}

impl NotingSink {
    /// `inner`, noting its edits as places of the project at `root`.
    #[must_use]
    pub fn new(inner: Box<dyn Sink>, root: &Path, locations: Arc<Locations>) -> Self {
        Self {
            inner,
            root: root.to_string_lossy().into_owned(),
            locations,
        }
    }
}

impl Sink for NotingSink {
    fn read(&self, id: &str) -> Result<String, String> {
        self.inner.read(id)
    }

    fn write(&self, id: &str, before: &str, edits: &[Edit], after: &str) -> Result<(), String> {
        self.inner.write(id, before, edits, after)?;
        if let Some(first) = edits.iter().map(|e| e.start).min() {
            let (line, column) = line_and_column(before, first);
            self.locations.note(&self.root, id, line, column, true);
        }
        Ok(())
    }

    fn replay(&self, id: &str, before: &str, edits: &[Edit], after: &str) -> Result<(), String> {
        self.inner.replay(id, before, edits, after)
    }

    fn owns_undo(&self, id: &str) -> bool {
        self.inner.owns_undo(id)
    }
}

/// The line and the column (in characters), both from 1, of byte `at` of
/// `text`.
fn line_and_column(text: &str, at: usize) -> (u32, u32) {
    let at = at.min(text.len());
    let before = text.get(..at).unwrap_or(text);
    let line = before.matches('\n').count() + 1;
    let start = before.rfind('\n').map_or(0, |n| n + 1);
    let column = before[start..].chars().count() + 1;
    (
        u32::try_from(line).unwrap_or(u32::MAX),
        u32::try_from(column).unwrap_or(u32::MAX),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_place_near_the_last_of_its_file_moves_it() {
        let places = Locations::in_memory();
        places.note("/p", "src/main.byd", 10, 1, false);
        places.note("/p", "src/main.byd", 12, 5, false);
        places.note("/p", "src/parts.byd", 3, 1, false);
        places.note("/p", "src/main.byd", 40, 1, false);
        let kept = places.of("/p", false);
        let at: Vec<(&str, u32)> = kept.iter().map(|p| (p.file.as_str(), p.line)).collect();
        assert_eq!(
            at,
            vec![
                ("src/main.byd", 40),
                ("src/parts.byd", 3),
                ("src/main.byd", 12)
            ]
        );
        assert_eq!(places.files("/p"), vec!["src/main.byd", "src/parts.byd"]);
        assert_eq!(places.of("/other", false), Vec::<Place>::new());
    }

    #[test]
    fn an_edit_marks_its_place_and_the_place_stays_marked() {
        let places = Locations::in_memory();
        places.note("/p", "src/main.byd", 10, 1, true);
        places.note("/p", "src/main.byd", 11, 1, false);
        places.note("/p", "src/parts.byd", 3, 1, false);
        let edited = places.of("/p", true);
        assert_eq!(edited.len(), 1);
        assert_eq!((edited[0].line, edited[0].edited), (11, true));
    }

    #[test]
    fn a_project_keeps_its_newest_places() {
        let places = Locations::in_memory();
        for n in 0..(KEPT + 10) {
            places.note("/p", &format!("f{n}.byd"), 1, 1, false);
        }
        let kept = places.of("/p", false);
        assert_eq!(kept.len(), KEPT);
        assert_eq!(kept[0].file, format!("f{}.byd", KEPT + 9));
    }

    #[test]
    fn the_places_are_kept_between_runs() {
        let file = std::env::temp_dir()
            .join(format!("iris-locations-{}", std::process::id()))
            .join("locations.json");
        let _ = std::fs::remove_file(&file);
        {
            let places = Locations::at(file.clone());
            places.note("/p", "src/main.byd", 7, 3, true);
        }
        let again = Locations::at(file.clone());
        let kept = again.of("/p", false);
        assert_eq!(kept.len(), 1);
        assert_eq!((kept[0].line, kept[0].column, kept[0].edited), (7, 3, true));
        let _ = std::fs::remove_dir_all(file.parent().unwrap());
    }

    #[test]
    fn an_edit_of_the_canvas_is_noted_where_it_lands_once_written() {
        let root = std::env::temp_dir().join(format!("iris-noting-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).unwrap();
        let before = "View A() {\n    Text(\"a\")\n}\n";
        std::fs::write(root.join("src/a.byd"), before).unwrap();
        let places = Arc::new(Locations::in_memory());
        let sink = NotingSink::new(
            Box::new(crate::canvas::edits::DiskSink::new(&root)),
            &root,
            Arc::clone(&places),
        );
        let at = before.find("\"a\"").unwrap();
        let edits = [Edit {
            start: at,
            end: at + 3,
            text: "\"b\"".to_string(),
        }];
        let after = before.replace("\"a\"", "\"b\"");
        sink.write("src/a.byd", before, &edits, &after).unwrap();
        let noted = places.of(&root.to_string_lossy(), true);
        assert_eq!(noted.len(), 1);
        assert_eq!(
            (noted[0].file.as_str(), noted[0].line, noted[0].column),
            ("src/a.byd", 2, 10)
        );
        // A write that fails notes nothing.
        assert!(
            sink.write("../outside.byd", before, &edits, &after)
                .is_err()
        );
        assert_eq!(places.of(&root.to_string_lossy(), false).len(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_edit_is_placed_at_its_first_byte() {
        assert_eq!(line_and_column("ab\ncdé\nf", 7), (2, 4));
        assert_eq!(line_and_column("ab", 0), (1, 1));
        assert_eq!(line_and_column("ab", 99), (1, 3));
    }
}
