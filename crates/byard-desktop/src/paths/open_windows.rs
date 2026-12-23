//! Opening exactly what was checked, on Windows.
//!
//! There is no opening one part at a time here, so what was opened is asked
//! where it is, and refused when that is not the path that was checked.

#![allow(unsafe_code)]

use std::fs::File;
use std::io;
use std::os::windows::ffi::OsStringExt as _;
use std::os::windows::io::AsRawHandle as _;
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::HANDLE;
use windows::Win32::Storage::FileSystem::{GetFinalPathNameByHandleW, VOLUME_NAME_DOS};

/// The file at `path`, which has no links, to read. `None` when there is none.
pub(crate) fn file(path: &Path) -> io::Result<Option<File>> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(e) if super::missing(&e) => return Ok(None),
        Err(e) => return Err(e),
    };
    is_at(&file, path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("it is not a plain file"));
    }
    Ok(Some(file))
}

/// Puts `text` at `path`, which has no links, in one step.
pub(crate) fn replace(path: &Path, text: &[u8]) -> io::Result<()> {
    use std::io::Write as _;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(io::Error::other("it is a directory"));
    };
    std::fs::create_dir_all(parent)?;
    let mut beside = std::ffi::OsString::from(".");
    beside.push(name);
    beside.push(format!(
        ".{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let beside = parent.join(beside);
    let mut file = File::options().write(true).create_new(true).open(&beside)?;
    let written = is_at(&file, &beside)
        .and_then(|()| file.write_all(text))
        .and_then(|()| file.sync_data());
    drop(file);
    let written = written.and_then(|()| std::fs::rename(&beside, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&beside);
    }
    written
}

/// An error unless `file` is the one at `path`.
fn is_at(file: &File, path: &Path) -> io::Result<()> {
    let mut name = vec![0_u16; 32_768];
    // SAFETY: the handle is `file`'s, open for the call, and the buffer is a
    // slice that carries its length.
    let length = unsafe {
        GetFinalPathNameByHandleW(HANDLE(file.as_raw_handle()), &mut name, VOLUME_NAME_DOS)
    };
    let length = usize::try_from(length).unwrap_or(0);
    let Some(name) = name.get(..length).filter(|name| !name.is_empty()) else {
        return Err(io::Error::last_os_error());
    };
    let there = PathBuf::from(std::ffi::OsString::from_wide(name));
    // Both without the `\\?\` in front, and with the names as they are on disk.
    if std::fs::canonicalize(path)? == there {
        return Ok(());
    }
    Err(io::Error::other("a link was put on the way to it"))
}
