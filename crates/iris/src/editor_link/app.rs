//! The attached app and the editor following each other (RFC-0077 §4, G16):
//! where each element the app drew is written, so the editor's cursor
//! outlines the element under it, and an element inspected in the Live tool
//! window is shown in the editor.

use crate::live::Live;

/// One element the app drew: its handle, the index of its file, its bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Entry {
    handle: u32,
    file: u32,
    start: u32,
    end: u32,
}

/// Where the attached app's elements are written, as its last tree said.
#[derive(Debug, Default)]
pub struct Written {
    /// The app's key.
    key: String,
    /// Its project files' ids, by the index its spans name; `None` for a
    /// package's.
    files: Vec<Option<String>>,
    entries: Vec<Entry>,
}

impl Written {
    /// Takes what `live` shows in, in place of what was there.
    pub fn note(&mut self, live: &Live) {
        self.key.clone_from(&live.key);
        self.files.clear();
        self.files.extend(
            live.files
                .iter()
                .map(|f| f.editable.then(|| f.path.clone())),
        );
        self.entries.clear();
        self.entries.extend(
            live.rows
                .iter()
                .filter(|r| r.kind == "element")
                .filter_map(|r| {
                    Some(Entry {
                        handle: u32::try_from(r.handle).ok()?,
                        file: u32::try_from(r.file).ok()?,
                        start: u32::try_from(r.start).ok()?,
                        end: u32::try_from(r.end).ok()?,
                    })
                }),
        );
    }

    /// The app's key, and the innermost element written in the project file
    /// `file` (by its id) whose span holds byte `offset`.
    #[must_use]
    pub fn at(&self, file: &str, offset: usize) -> Option<(&str, u32)> {
        let index = self.files.iter().position(|f| f.as_deref() == Some(file))?;
        let index = u32::try_from(index).ok()?;
        let offset = u32::try_from(offset).ok()?;
        self.entries
            .iter()
            .enumerate()
            .filter(|(_, e)| e.file == index && e.start <= offset && offset <= e.end)
            .min_by_key(|(at, e)| (e.end - e.start, std::cmp::Reverse(*at)))
            .map(|(_, e)| (self.key.as_str(), e.handle))
    }

    /// Where element `handle` is written: its project file's id and bytes.
    #[must_use]
    pub fn of(&self, handle: u32) -> Option<(&str, usize, usize)> {
        let entry = self.entries.iter().find(|e| e.handle == handle)?;
        let file = self
            .files
            .get(usize::try_from(entry.file).ok()?)?
            .as_deref()?;
        Some((file, entry.start as usize, entry.end as usize))
    }
}
