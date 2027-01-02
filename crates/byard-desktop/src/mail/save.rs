//! A file of a letter, among what the person downloaded.

use std::fs::{File, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use crate::ServiceError;
use crate::paths::expand;

/// The longest name a file is given, in bytes. Most systems have 255.
const LONGEST: usize = 200;

/// A file that is being written. It goes with this, unless it is kept.
pub(super) struct New {
    file: File,
    path: PathBuf,
    kept: bool,
}

impl New {
    /// A new file in `dir` called `name`, or nearly.
    pub fn within(dir: &Path, name: &str) -> io::Result<Self> {
        std::fs::create_dir_all(dir)?;
        let name = harmless(name);
        let (stem, kind) = match name.rsplit_once('.') {
            Some((stem, kind)) if !stem.is_empty() => (stem, format!(".{kind}")),
            _ => (name.as_str(), String::new()),
        };
        for nth in 1..1000 {
            let path = if nth == 1 {
                dir.join(&name)
            } else {
                dir.join(format!("{stem} ({nth}){kind}"))
            };
            // Never one that is there, and never what a link leads to.
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(file) => {
                    return Ok(Self {
                        file,
                        path,
                        kept: false,
                    });
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
        }
        Err(io::ErrorKind::AlreadyExists.into())
    }

    /// Writes `bytes`, and leaves it with none.
    pub fn write(&mut self, bytes: &mut Vec<u8>) -> io::Result<()> {
        self.file.write_all(bytes)?;
        bytes.clear();
        Ok(())
    }

    /// Where it is, now that all of it is there.
    pub fn keep(mut self) -> PathBuf {
        self.kept = true;
        std::mem::take(&mut self.path)
    }
}

impl Drop for New {
    fn drop(&mut self) {
        if !self.kept {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

pub(super) fn failed(name: &str, error: &io::Error) -> ServiceError {
    ServiceError::refused(format!("`{name}` was not saved: {error}"))
}

/// `name` with nothing in it that leads elsewhere or hides it.
fn harmless(name: &str) -> String {
    let odd = |c: char| c.is_control() || "/\\:*?\"<>|".contains(c);
    let name = name.replace(odd, "_");
    let name = name.trim().trim_start_matches('.').trim_end_matches('.');
    if name.is_empty() {
        return String::from("file");
    }
    if name.len() <= LONGEST {
        return String::from(name);
    }
    // The end says what it is.
    let kind = name.rfind('.').filter(|at| name.len() - at <= 16);
    let kind = kind.map_or("", |at| &name[at..]);
    let mut end = LONGEST - kind.len();
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{kind}", &name[..end])
}

/// Where what a person downloads goes: what they chose, or `Downloads`.
pub(super) fn downloads() -> io::Result<PathBuf> {
    let home = std::env::home_dir().ok_or(io::ErrorKind::NotFound)?;
    let chosen = expand("$XDG_CONFIG_HOME/user-dirs.dirs", Path::new(""));
    let chosen = chosen
        .ok()
        .and_then(|path| crate::xdg::read(&path, 64 << 10));
    let chosen = chosen.and_then(|bytes| {
        let text = String::from_utf8(bytes).ok()?;
        chosen_in(&text, &home)
    });
    Ok(chosen.unwrap_or_else(|| home.join("Downloads")))
}

fn chosen_in(text: &str, home: &Path) -> Option<PathBuf> {
    let line = text
        .lines()
        .find_map(|line| line.trim().strip_prefix("XDG_DOWNLOAD_DIR="))?;
    let path = line.trim_matches('"');
    let path = match path.strip_prefix("$HOME/") {
        Some(rest) => home.join(rest),
        None => PathBuf::from(path),
    };
    path.is_absolute().then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::tests::Scratch;

    #[test]
    fn a_name_leads_nowhere_else() {
        assert_eq!(harmless("../../.bashrc"), "_.._.bashrc");
        assert_eq!(harmless(".profile"), "profile");
        assert_eq!(harmless("a\r\nb: c.pdf"), "a__b_ c.pdf");
        assert_eq!(harmless(" .. "), "file");
        let long = harmless(&format!("{}.pdf", "ñ".repeat(300)));
        assert!(long.len() <= LONGEST && long.ends_with("ñ.pdf"), "{long}");
    }

    #[test]
    fn a_file_is_never_written_over_and_goes_when_it_is_not_whole() {
        let scratch = Scratch::new("mail-save");
        let save = |text: &str| {
            let mut file = New::within(&scratch.0, "bill.pdf").unwrap();
            file.write(&mut text.into()).unwrap();
            file
        };
        let first = save("one").keep();
        let second = save("two").keep();
        assert_eq!(first, scratch.0.join("bill.pdf"));
        assert_eq!(second, scratch.0.join("bill (2).pdf"));
        assert_eq!(std::fs::read_to_string(first).unwrap(), "one");
        drop(save("three"));
        assert!(!scratch.0.join("bill (3).pdf").exists());
    }

    #[test]
    fn what_the_person_chose_is_where_it_goes() {
        let home = &std::env::temp_dir().join("ana");
        let text = "# x\nXDG_DOWNLOAD_DIR=\"$HOME/Descargas\"\n";
        assert_eq!(chosen_in(text, home), Some(home.join("Descargas")));
        let absolute = std::env::temp_dir().join("data").join("in");
        let setting = format!("XDG_DOWNLOAD_DIR=\"{}\"", absolute.display());
        assert_eq!(chosen_in(&setting, home), Some(absolute));
        assert_eq!(chosen_in("XDG_DOWNLOAD_DIR=\"in\"", home), None);
    }
}
