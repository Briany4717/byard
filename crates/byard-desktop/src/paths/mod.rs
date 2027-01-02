//! Paths as a view and the manifest write them, and what they really name.
//!
//! A table of `[desktop]` allows what a path names after its links are
//! resolved. So a path is resolved here, by hand, one part at a time: that
//! gives the real path, and also every place where a link or a missing part
//! could change it later, which is what a service watches.

use std::collections::VecDeque;
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Component, Path, PathBuf};

use crate::ServiceError;

pub(crate) mod allow;
#[cfg(unix)]
pub(crate) mod open;
#[cfg(windows)]
#[path = "open_windows.rs"]
pub(crate) mod open;

pub(crate) use allow::Allowed;

/// How many links a path may go through, as Linux has it.
const LINKS: usize = 40;

/// A name in a directory that decides what a path names: a link on the way, the
/// thing itself, or the first part that is not there.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Spot {
    /// The directory, itself free of links.
    pub dir: PathBuf,
    /// The name in it.
    pub name: OsString,
}

/// A path with its links resolved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Real {
    /// The path. What is missing of it is as it was written.
    pub path: PathBuf,
    /// Whether there is something there.
    pub exists: bool,
    /// Where it could change, in the order it was walked. The last one is where
    /// it ends, or where it stops being there.
    pub spots: Vec<Spot>,
}

/// `text` as a path: `~` and `$XDG_…` at its start expanded, and taken from
/// `project`, the project's directory, when it says no place of its own.
pub(crate) fn expand(text: &str, project: &Path) -> Result<PathBuf, ServiceError> {
    let (head, rest) = match text.split_once(['/', std::path::MAIN_SEPARATOR]) {
        // `~//x` is still in the home directory.
        Some((head, rest)) => (head, rest.trim_start_matches(std::path::is_separator)),
        None => (text, ""),
    };
    let start = if head == "~" {
        home()?
    } else if let Some(name) = head.strip_prefix('$') {
        directory(name)?
    } else {
        return Ok(project.join(text));
    };
    Ok(if rest.is_empty() {
        start
    } else {
        start.join(rest)
    })
}

fn home() -> Result<PathBuf, ServiceError> {
    std::env::home_dir()
        .filter(|home| home.is_absolute())
        .ok_or_else(|| ServiceError::refused("this user has no home directory to put for `~`"))
}

/// The directory an `$XDG_…` variable names, or the one the specification gives
/// when it is not set.
fn directory(variable: &str) -> Result<PathBuf, ServiceError> {
    let unset = match variable {
        "XDG_CONFIG_HOME" => Some(".config"),
        "XDG_DATA_HOME" => Some(".local/share"),
        "XDG_STATE_HOME" => Some(".local/state"),
        "XDG_CACHE_HOME" => Some(".cache"),
        name if name.starts_with("XDG_") => None,
        _ => {
            return Err(ServiceError::refused(format!(
                "`${variable}` is not expanded: only `~` and the `$XDG_…` directories are"
            )));
        }
    };
    let set = std::env::var_os(variable)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute());
    match (set, unset) {
        (Some(path), _) => Ok(path),
        (None, Some(unset)) => Ok(home()?.join(unset)),
        (None, None) => Err(ServiceError::refused(format!(
            "`${variable}` is not set to a directory"
        ))),
    }
}

/// Walks `path`, which is absolute, through every link on it.
pub(crate) fn resolve(path: &Path) -> io::Result<Real> {
    let mut real = PathBuf::new();
    let mut parts = VecDeque::new();
    take_apart(path, &mut real, &mut parts);
    let mut spots = Vec::new();
    let mut links = 0;
    while let Some(part) = parts.pop_front() {
        if part == ".." {
            real.pop();
            continue;
        }
        let next = real.join(&part);
        let kind = match next.symlink_metadata() {
            Ok(found) => found.file_type(),
            // A part under something that is no directory is missing too.
            Err(e) if missing(&e) => {
                spots.push(Spot {
                    dir: real,
                    name: part,
                });
                let mut path = next;
                for part in parts {
                    if part == ".." {
                        path.pop();
                    } else {
                        path.push(part);
                    }
                }
                return Ok(Real {
                    path,
                    exists: false,
                    spots,
                });
            }
            Err(e) => return Err(e),
        };
        let link = kind.is_symlink();
        if link || parts.is_empty() {
            spots.push(Spot {
                dir: PathBuf::from(&real),
                name: part,
            });
        }
        if !link {
            real = next;
            continue;
        }
        links += 1;
        if links > LINKS {
            return Err(io::Error::other(format!(
                "`{}` goes through more than {LINKS} links",
                path.display()
            )));
        }
        let mut target = VecDeque::new();
        take_apart(&std::fs::read_link(&next)?, &mut real, &mut target);
        target.append(&mut parts);
        parts = target;
    }
    Ok(Real {
        path: real,
        exists: true,
        spots,
    })
}

/// Whether `error` says that there is nothing at a path.
pub(crate) fn missing(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}

/// Appends the parts of `path` to `parts`, and makes `from` its root when it
/// has one.
fn take_apart(path: &Path, from: &mut PathBuf, parts: &mut VecDeque<OsString>) {
    for part in path.components() {
        match part {
            Component::Prefix(prefix) => *from = PathBuf::from(prefix.as_os_str()),
            Component::RootDir => {
                // Under the prefix just seen, or in place of what there was.
                if !matches!(from.components().next(), Some(Component::Prefix(_))) {
                    *from = PathBuf::new();
                }
                from.push(std::path::MAIN_SEPARATOR_STR);
            }
            Component::CurDir => {}
            Component::ParentDir => parts.push_back(OsString::from("..")),
            Component::Normal(name) => parts.push_back(name.into()),
        }
    }
}

/// `path` as a person writes it, with `~` for the home directory.
pub(crate) fn shown(path: &Path) -> String {
    if let Some(home) = std::env::home_dir()
        && home.parent().is_some()
        && let Ok(inside) = path.strip_prefix(&home)
    {
        return if inside == OsStr::new("") {
            "~".into()
        } else {
            format!("~/{}", inside.display())
        };
    }
    path.display().to_string()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A directory of a test's own, by its name, free of links on the way and
    /// gone with it.
    pub(crate) struct Scratch(pub PathBuf);

    impl Scratch {
        pub fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("byard-desktop-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(std::fs::canonicalize(dir).unwrap())
        }

        pub fn file(&self, name: &str, text: &str) -> PathBuf {
            let path = self.0.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
            path
        }

        #[cfg(unix)]
        pub fn link(&self, name: &str, to: impl AsRef<Path>) -> PathBuf {
            let path = self.0.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let _ = std::fs::remove_file(&path);
            std::os::unix::fs::symlink(to, &path).unwrap();
            path
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn the_start_of_a_path_is_expanded_and_nothing_else_is() {
        let project = Path::new("/desk");
        let home = std::env::home_dir().unwrap();
        assert_eq!(expand("~", project).unwrap(), home);
        assert_eq!(expand("~/a/b", project).unwrap(), home.join("a/b"));
        assert_eq!(
            expand("bar.json", project).unwrap(),
            project.join("bar.json")
        );
        assert_eq!(expand("a/~/b", project).unwrap(), project.join("a/~/b"));
        assert!(expand("$HOME/x", project).is_err(), "not one of them");
        assert!(expand("$XDG_NOTHING/x", project).is_err(), "not set");
    }

    #[cfg(unix)]
    #[test]
    fn a_path_is_walked_through_its_links() {
        let scratch = Scratch::new("walk");
        let real = scratch.file("dots/bar.json", "{}");
        scratch.link("config", "dots");
        let link = scratch.link("config/now.json", "bar.json");

        let found = resolve(&link).unwrap();
        assert_eq!(found.path, real);
        assert!(found.exists);
        let names: Vec<_> = found.spots.iter().map(|spot| &spot.name).collect();
        assert_eq!(names, ["config", "now.json", "bar.json"]);

        let gone = resolve(&scratch.0.join("config/a/../b.json")).unwrap();
        assert_eq!(gone.path, scratch.0.join("dots/b.json"));
        assert!(!gone.exists);

        scratch.link("round", "round");
        assert!(resolve(&scratch.0.join("round")).is_err(), "it never ends");
    }
}
