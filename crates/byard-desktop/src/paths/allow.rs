//! What a table of `[desktop]` allows: `read = ["~/.config/desk/**"]`.

use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};

use super::{Real, expand, resolve, shown};
use crate::ServiceError;

/// One list of the manifest: the paths of it that may be reached.
#[derive(Debug)]
pub(crate) struct Allowed {
    /// The entries as they are written.
    entries: Vec<String>,
    /// How the list is written in the manifest: `[desktop.files] read`.
    list: &'static str,
    /// The directory a path that names no place of its own starts from.
    project: PathBuf,
}

impl Allowed {
    pub fn new(entries: &[String], list: &'static str, project: &Path) -> Self {
        Self {
            entries: entries.iter().map(|e| String::from(e.as_str())).collect(),
            list,
            project: project.into(),
        }
    }

    /// What `path`, as a view writes it, really names, when the list allows
    /// that. Nothing has been opened.
    ///
    /// Asked again before each opening, since a link may have changed.
    pub fn check(&self, path: &str) -> Result<Real, ServiceError> {
        let whole = expand(path, &self.project)?;
        let real = resolve(&whole)
            .map_err(|e| ServiceError::refused(format!("`{path}` cannot be followed: {e}")))?;
        if self
            .entries
            .iter()
            .any(|entry| self.names(entry, &real.path))
        {
            return Ok(real);
        }
        let list = self.list;
        let place = shown(&real.path);
        Err(ServiceError::denied(if real.path == whole {
            format!("`{list}` does not allow `{path}`: add `\"{place}\"` to it in byard.toml")
        } else {
            format!(
                "`{path}` leads to `{place}`, which `{list}` does not allow: add `\"{place}\"` \
                 to it in byard.toml"
            )
        }))
    }

    /// Whether `entry` names `real`, a path with no links.
    fn names(&self, entry: &str, real: &Path) -> bool {
        if entry == "*" {
            return true;
        }
        let Ok(entry) = expand(entry, &self.project) else {
            return false;
        };
        // The part before the first `*` is a place, whose links are resolved as
        // those of the path are.
        let mut parts = entry.components();
        let mut place = PathBuf::new();
        let pattern = loop {
            let rest = parts.as_path();
            match parts.next() {
                None => break Path::new(""),
                Some(Component::Normal(part)) if is_pattern(part) => break rest,
                Some(part) => place.push(part),
            }
        };
        let Ok(place) = resolve(&place) else {
            return false;
        };
        let Ok(inside) = real.strip_prefix(&place.path) else {
            return false;
        };
        let pattern: Vec<&OsStr> = pattern.iter().collect();
        let inside: Vec<&OsStr> = inside.iter().collect();
        parts_match(&pattern, &inside)
    }
}

fn is_pattern(part: &OsStr) -> bool {
    part.as_encoded_bytes()
        .iter()
        .any(|b| matches!(b, b'*' | b'?'))
}

/// Whether the parts of a path are what `pattern` says: `**` is any number of
/// them, none included.
fn parts_match(pattern: &[&OsStr], parts: &[&OsStr]) -> bool {
    match (pattern, parts) {
        ([], []) => true,
        ([any, rest @ ..], _) if *any == "**" => {
            (0..=parts.len()).any(|skip| parts_match(rest, &parts[skip..]))
        }
        ([one, pattern @ ..], [part, parts @ ..]) => {
            name_matches(one.as_encoded_bytes(), part.as_encoded_bytes())
                && parts_match(pattern, parts)
        }
        _ => false,
    }
}

/// Whether `name` is what `pattern` says: `*` is any text and `?` one byte.
fn name_matches(pattern: &[u8], name: &[u8]) -> bool {
    // Where to go on from when what followed the last `*` did not fit.
    let (mut p, mut n) = (0, 0);
    let mut again = None;
    while n < name.len() {
        match pattern.get(p) {
            Some(b'*') => {
                again = Some((p + 1, n));
                p += 1;
            }
            Some(&b) if b == b'?' || b == name[n] => {
                p += 1;
                n += 1;
            }
            _ => match again {
                Some((after, from)) => {
                    again = Some((after, from + 1));
                    p = after;
                    n = from + 1;
                }
                None => return false,
            },
        }
    }
    pattern[p..].iter().all(|&b| b == b'*')
}

#[cfg(test)]
mod tests {
    use super::super::tests::Scratch;
    use super::*;

    fn allowed(entries: &[&str], project: &Path) -> Allowed {
        let entries: Vec<String> = entries.iter().map(|e| String::from(*e)).collect();
        Allowed::new(&entries, "[desktop.files] read", project)
    }

    #[test]
    fn a_list_allows_what_its_entries_name() {
        let scratch = Scratch::new("allow");
        let table = [
            ("a.json", "a.json", true),
            ("a.json", "b.json", false),
            ("a.json", "a.json/x", false),
            ("dir/**", "dir", true),
            ("dir/**", "dir/a/b/c", true),
            ("dir/**", "directory/a", false),
            ("dir/**", "dir/../secret", false),
            ("dir/*", "dir/a", true),
            ("dir/*", "dir", false),
            ("dir/*", "dir/a/b", false),
            ("dir/*.json", "dir/a.json", true),
            ("dir/*.json", "dir/.json", true),
            ("dir/*.json", "dir/a.jsonc", false),
            ("dir/a?c", "dir/abc", true),
            ("dir/a?c", "dir/ac", false),
            ("**/a.json", "x/y/a.json", true),
            ("**/a/**/z", "x/a/b/c/z", true),
            ("*", "anything/at/all", true),
            ("$HOME/*", "a", false),
        ];
        for (entry, path, expected) in table {
            let given = allowed(&[entry], &scratch.0).check(path);
            assert_eq!(given.is_ok(), expected, "{entry} and {path}: {given:?}");
        }
        assert!(allowed(&[], &scratch.0).check("a").is_err(), "no table");
    }

    #[test]
    fn what_is_refused_says_the_line_to_add() {
        let scratch = Scratch::new("line");
        let refused = allowed(&["a"], &scratch.0).check("b.json").unwrap_err();
        let ServiceError::Denied { what } = refused else {
            panic!("{refused:?}");
        };
        let line = shown(&scratch.0.join("b.json"));
        assert!(what.contains(&format!("add `\"{line}\"`")), "{what}");
        assert!(what.contains("[desktop.files] read"), "{what}");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_is_judged_by_where_it_leads() {
        let scratch = Scratch::new("links");
        let secret = scratch.file("secret/key", "k");
        scratch.file("open/note", "n");
        scratch.link("open/way-out", "../secret/key");
        scratch.link("open/up", "..");
        scratch.link("shortcut", "open");
        let open = allowed(&["open/**"], &scratch.0);

        assert!(open.check("open/note").is_ok());
        assert!(open.check("shortcut/note").is_ok(), "it leads inside");
        assert!(open.check("open/up/secret/key").is_err());
        let refused = open.check("open/way-out").unwrap_err();
        let ServiceError::Denied { what } = refused else {
            panic!("{refused:?}");
        };
        assert!(what.contains(&shown(&secret)), "{what}");
        // The entry itself goes through a link.
        assert!(
            allowed(&["shortcut/**"], &scratch.0)
                .check("open/note")
                .is_ok()
        );
    }
}
