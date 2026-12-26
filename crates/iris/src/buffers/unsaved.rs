//! The text of the files that were not saved, kept from one run to the next.
//!
//! Each is a file of Iris's data directory with the text, where it goes, and a
//! digest of what the file said when it was read: one that something else wrote
//! since is told apart, and saving it asks which of the two to keep.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::layout::project_stem;

/// A text that was not saved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Held {
    /// What the file said when it was read, or `None` when that is not known.
    pub disk: Option<u64>,
    /// The text.
    pub text: String,
}

/// Where they are.
#[derive(Debug, Clone)]
pub(super) struct Unsaved(PathBuf);

impl Unsaved {
    pub fn at(data: &Path) -> Self {
        Self(data.join("unsaved"))
    }

    fn place(&self, key: &str) -> PathBuf {
        self.0
            .join(format!("{}.json", project_stem(Path::new(key))))
    }

    /// Keeps `held` as what the file `key` is to say.
    pub fn keep(&self, key: &str, held: &Held) -> std::io::Result<()> {
        // A digest does not fit in a JSON number.
        let disk = held.disk.map(|d| format!("{d:016x}"));
        let kept = json!({ "file": key, "disk": disk, "text": held.text });
        crate::layout::write_json(&self.place(key), &kept)
    }

    /// Forgets what is kept of the file `key`.
    pub fn forget(&self, key: &str) {
        // There is none for most, which is what is wanted.
        let _ = std::fs::remove_file(self.place(key));
    }

    /// What is kept of the file `key`.
    pub fn of(&self, key: &str) -> Option<Held> {
        let (file, held) = read(&self.place(key))?;
        (file == Path::new(key)).then_some(held)
    }

    /// The files under `root` there is a text of.
    pub fn under(&self, root: &Path) -> Vec<PathBuf> {
        let kept = std::fs::read_dir(&self.0).into_iter().flatten();
        let mut files: Vec<PathBuf> = kept
            .filter_map(|entry| read(&entry.ok()?.path()))
            .map(|(file, _)| file)
            .filter(|file| file.starts_with(root))
            .collect();
        files.sort_unstable();
        files
    }
}

fn read(kept: &Path) -> Option<(PathBuf, Held)> {
    let text = std::fs::read_to_string(kept).ok()?;
    let Value::Object(mut all) = serde_json::from_str(&text).ok()? else {
        return None;
    };
    let mut take = |name: &str| match all.remove(name) {
        Some(Value::String(text)) => Some(text),
        _ => None,
    };
    let disk = take("disk").and_then(|d| u64::from_str_radix(&d, 16).ok());
    let (file, text) = (take("file")?, take("text")?);
    Some((PathBuf::from(file), Held { disk, text }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_not_saved_is_there_until_it_is_forgotten() {
        let dir = std::env::temp_dir().join(format!("iris-unsaved-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let unsaved = Unsaved::at(&dir);
        assert_eq!(unsaved.under(Path::new("/p")), [""; 0].map(Path::new));
        let held = Held {
            disk: Some(u64::MAX),
            text: "View Main() {}\n".to_string(),
        };
        unsaved.keep("/p/a.byd", &held).unwrap();
        unsaved.keep("/q/a.byd", &held).unwrap();
        assert_eq!(unsaved.of("/p/a.byd"), Some(held));
        assert_eq!(unsaved.of("/p/b.byd"), None);
        assert_eq!(unsaved.under(Path::new("/p")), [Path::new("/p/a.byd")]);
        unsaved.forget("/p/a.byd");
        assert_eq!(unsaved.of("/p/a.byd"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
