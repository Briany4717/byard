//! The attached app's source files, as Glowjar finds them on disk: where a
//! path of the `files` table is, and the line and column of a byte in it
//! (RFC-0077 §2 sends bytes; a person reads lines).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use byard_project::manifest::{DepSource, Manifest};

/// The longest file whose lines are counted: a `.byd` file is far smaller.
const MAX_SOURCE: u64 = 8 << 20;

/// Where the files of one project are, and the starts of their lines once
/// read.
#[derive(Debug, Default)]
pub struct Sources {
    /// The project's folder.
    root: PathBuf,
    /// Each path package the project depends on, by name, and its folder.
    packages: Vec<(String, PathBuf)>,
    /// The byte where each line starts, by path, read when first asked.
    lines: HashMap<String, Option<Vec<u32>>>,
}

impl Sources {
    /// The sources of the project in `root`. A project whose manifest cannot
    /// be read still finds its own files; only its packages' are unknown.
    #[must_use]
    pub fn new(root: &Path) -> Self {
        let packages = Manifest::discover(Some(root))
            .map(|m| {
                m.dependencies
                    .into_iter()
                    .filter_map(|d| match d.source {
                        DepSource::Path(dir) => Some((d.name, m.project_root.join(dir))),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default();
        Self {
            root: root.to_path_buf(),
            packages,
            lines: HashMap::new(),
        }
    }

    /// Where the file `path` of the `files` table is: a project file under
    /// the project's folder, a package's (`kit/src/mark.byd`) under the
    /// folder of the package of that name. `None` for a package that is not
    /// a path package, and for a path that would leave the folder it names.
    #[must_use]
    pub fn locate(&self, path: &str, editable: bool) -> Option<PathBuf> {
        let (base, rest) = if editable {
            (self.root.as_path(), path)
        } else {
            let (name, rest) = path.split_once('/')?;
            let (_, dir) = self.packages.iter().find(|(n, _)| n == name)?;
            (dir.as_path(), rest)
        };
        let mut out = base.to_path_buf();
        for part in rest.split('/') {
            if part.is_empty() || part == "." || part == ".." || part.contains('\\') {
                return None;
            }
            out.push(part);
        }
        Some(out)
    }

    /// The line and column, from 1, of byte `at` of the file `path`, reading
    /// the file the first time it is asked about. `None` for a file that
    /// cannot be found or read.
    pub fn position(&mut self, path: &str, editable: bool, at: u32) -> Option<(u32, u32)> {
        if !self.lines.contains_key(path) {
            let starts = self
                .locate(path, editable)
                .and_then(|file| read_lines(&file));
            self.lines.insert(path.to_owned(), starts);
        }
        let starts = self.lines.get(path)?.as_ref()?;
        let line = starts.partition_point(|&s| s <= at).max(1);
        let column = at - starts[line - 1] + 1;
        Some((u32::try_from(line).unwrap_or(u32::MAX), column))
    }

    /// Forgets what was read: the files may have changed (a reload).
    pub fn forget(&mut self) {
        self.lines.clear();
    }
}

/// The byte where each line of the file at `path` starts.
fn read_lines(path: &Path) -> Option<Vec<u32>> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_SOURCE {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    let mut starts = vec![0];
    for (i, byte) in bytes.iter().enumerate() {
        if *byte == b'\n' {
            starts.push(u32::try_from(i + 1).ok()?);
        }
    }
    Some(starts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_byte_is_found_on_its_line() {
        let dir = std::env::temp_dir().join(format!("glowjar-sources-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("src/main.byd"),
            "View Main() {\n    Text(\"a\")\n}\n",
        )
        .unwrap();
        let mut sources = Sources::new(&dir);
        assert_eq!(sources.position("src/main.byd", true, 0), Some((1, 1)));
        assert_eq!(sources.position("src/main.byd", true, 18), Some((2, 5)));
        assert_eq!(sources.position("src/missing.byd", true, 0), None);
        assert_eq!(sources.locate("../outside.byd", true), None);
        assert_eq!(
            sources.locate("kit/src/mark.byd", false),
            None,
            "no such package"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_package_file_is_found_in_its_package() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/inventory");
        let sources = Sources::new(&root);
        let found = sources.locate("kit/src/mark.byd", false);
        assert!(found.is_some_and(|p| p.ends_with("assets/src/mark.byd") && p.is_file()));
    }
}
