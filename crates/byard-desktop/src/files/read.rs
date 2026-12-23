//! Reading a file or a directory once.

use std::io::Read as _;
use std::path::Path;
use std::sync::Arc;

use byard_core::bridge::HostValue;
use byard_core::cap::json::json_to_host;
use chrono::{DateTime, Local};

use super::Entry;
use crate::paths::open;

/// The most a view is given of one file. A message to a view has at most
/// 16 MiB with everything in it, so a file of exactly that does not fit.
const FILE: u64 = 16 * 1024 * 1024 - 1024;

/// The most entries of one directory.
const ENTRIES: usize = 10_000;

/// What was found at a path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Seen<T> {
    /// It is there.
    There(T),
    /// There is nothing.
    Missing,
    /// There is something, and why it is not given.
    Problem(String),
}

impl<T> Seen<T> {
    pub const fn there(&self) -> Option<&T> {
        match self {
            Self::There(value) => Some(value),
            _ => None,
        }
    }
}

/// The text of the file at `path`, which has no links.
pub(super) fn text(path: &Path) -> Seen<Arc<str>> {
    match read(path) {
        Seen::There(text) => Seen::There(text.into()),
        Seen::Missing => Seen::Missing,
        Seen::Problem(problem) => Seen::Problem(problem),
    }
}

fn read(path: &Path) -> Seen<String> {
    let file = match open::file(path) {
        Ok(Some(file)) => file,
        Ok(None) => return Seen::Missing,
        Err(e) => return Seen::Problem(e.to_string()),
    };
    let mut bytes = Vec::new();
    // Not by its size: a file of `/proc` says it has none.
    if let Err(e) = file.take(FILE + 1).read_to_end(&mut bytes) {
        return Seen::Problem(e.to_string());
    }
    if bytes.len() as u64 > FILE {
        return Seen::Problem("it has more than the 16 MiB a view can be given".into());
    }
    match String::from_utf8(bytes) {
        Ok(text) => Seen::There(text),
        Err(_) => Seen::Problem("it is not text in UTF-8".into()),
    }
}

/// The value of the JSON file at `path`, which has no links.
pub(super) fn json(path: &Path) -> Seen<HostValue> {
    let text = match read(path) {
        Seen::There(text) => text,
        Seen::Missing => return Seen::Missing,
        Seen::Problem(problem) => return Seen::Problem(problem),
    };
    // Some editors put a mark in front of what they save.
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    match serde_json::from_str(text) {
        Ok(value) => {
            let mut value = json_to_host(&value);
            match byard_core::bridge::fits(&mut value) {
                Ok(()) => Seen::There(value),
                Err(e) => Seen::Problem(e.to_string()),
            }
        }
        Err(e) => Seen::Problem(e.to_string()),
    }
}

/// What the directory at `path`, which has no links, holds, by name.
pub(super) fn listing(path: &Path) -> Seen<Arc<[Entry]>> {
    let (mut entries, more) = match entries(path) {
        Ok(Some(found)) => found,
        Ok(None) => return Seen::Missing,
        Err(e) => return Seen::Problem(e.to_string()),
    };
    if more {
        eprintln!(
            "byard: Files: `{}` holds more than {ENTRIES} entries, and a view is given that many",
            path.display()
        );
    }
    entries.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    Seen::There(entries.into())
}

fn entry(name: String, dir: bool, size: u64, modified: std::time::SystemTime) -> Entry {
    Entry {
        id: String::from(name.as_str()),
        name,
        dir,
        size: i64::try_from(size).unwrap_or(i64::MAX),
        modified: DateTime::<Local>::from(modified)
            .format("%Y-%m-%dT%H:%M:%S")
            .to_string(),
    }
}

/// The entries of a directory, and whether there are more than are given. A
/// link is shown as itself: where it leads may be outside what is allowed.
#[cfg(unix)]
fn entries(path: &Path) -> std::io::Result<Option<(Vec<Entry>, bool)>> {
    use std::time::{Duration, UNIX_EPOCH};

    use rustix::fs::{AtFlags, Dir, FileType};

    let Some(opened) = open::listing(path)? else {
        return Ok(None);
    };
    let mut found = Vec::new();
    for item in Dir::read_from(&opened)? {
        let item = item?;
        if matches!(item.file_name().to_bytes(), b"." | b"..") {
            continue;
        }
        if found.len() == ENTRIES {
            return Ok(Some((found, true)));
        }
        // One that went away since the listing is not there.
        let Ok(stat) = rustix::fs::statat(&opened, item.file_name(), AtFlags::SYMLINK_NOFOLLOW)
        else {
            continue;
        };
        let since = Duration::from_secs(u64::try_from(stat.st_mtime).unwrap_or(0));
        found.push(entry(
            item.file_name().to_string_lossy().into_owned(),
            FileType::from_raw_mode(stat.st_mode) == FileType::Directory,
            u64::try_from(stat.st_size).unwrap_or(0),
            UNIX_EPOCH + since,
        ));
    }
    Ok(Some((found, false)))
}

#[cfg(windows)]
fn entries(path: &Path) -> std::io::Result<Option<(Vec<Entry>, bool)>> {
    let items = match std::fs::read_dir(path) {
        Ok(items) => items,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let mut found = Vec::new();
    for item in items {
        let item = item?;
        if found.len() == ENTRIES {
            return Ok(Some((found, true)));
        }
        let Ok(about) = item.metadata() else {
            continue;
        };
        found.push(entry(
            item.file_name().to_string_lossy().into_owned(),
            about.is_dir(),
            about.len(),
            about.modified().unwrap_or(std::time::UNIX_EPOCH),
        ));
    }
    Ok(Some((found, false)))
}
