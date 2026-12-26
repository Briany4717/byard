//! The projects the person lets run code of their own when they are read.
//!
//! To read a Rust project is to run part of it: its build scripts and its
//! macros are programs. So nothing of a project is given to a server until the
//! person says that they trust it, once.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

const FILE: &str = "trusted.json";

/// The folders that are trusted, kept in a file.
#[derive(Debug, Default)]
pub struct Trust {
    file: Option<PathBuf>,
    folders: Mutex<BTreeSet<PathBuf>>,
}

impl Trust {
    /// Those kept in the data directory `data`.
    #[must_use]
    pub fn at(data: &Path) -> Self {
        let file = data.join(FILE);
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        Self {
            folders: Mutex::new(serde_json::from_str(&text).unwrap_or_default()),
            file: Some(file),
        }
    }

    fn folders(&self) -> MutexGuard<'_, BTreeSet<PathBuf>> {
        self.folders.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether the project in `folder` is trusted: it is, or one it is in.
    #[must_use]
    pub fn has(&self, folder: &Path) -> bool {
        let folders = self.folders();
        folder.ancestors().any(|f| folders.contains(f))
    }

    /// Trusts the project in `folder` from now on.
    ///
    /// # Errors
    ///
    /// When that cannot be kept. It is trusted until Iris closes then.
    pub fn add(&self, folder: &Path) -> std::io::Result<()> {
        let text = {
            let mut folders = self.folders();
            folders.insert(folder.to_path_buf());
            serde_json::to_string_pretty(&*folders)?
        };
        let Some(file) = &self.file else {
            return Ok(());
        };
        if let Some(data) = file.parent() {
            std::fs::create_dir_all(data)?;
        }
        crate::buffers::write_atomically(file, &text)
    }
}

#[cfg(test)]
mod tests {
    use super::Trust;
    use std::path::Path;

    #[test]
    fn a_folder_is_trusted_with_what_is_in_it_and_in_the_next_run() {
        let data = std::env::temp_dir().join(format!("iris-trust-{}", std::process::id()));
        let trust = Trust::at(&data);
        assert!(!trust.has(Path::new("/work/app")));
        trust.add(Path::new("/work/app")).unwrap();
        for trust in [&trust, &Trust::at(&data)] {
            assert!(trust.has(Path::new("/work/app")));
            assert!(trust.has(Path::new("/work/app/crates/one")));
            assert!(!trust.has(Path::new("/work")));
            assert!(!trust.has(Path::new("/work/application")));
        }
        let _ = std::fs::remove_dir_all(&data);
    }
}
