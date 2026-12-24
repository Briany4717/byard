//! Opening exactly what was checked.
//!
//! Between the check of a path and its opening a link could be put on it. So
//! the real path, which has no links, is opened from the root one part at a
//! time, and each part is refused when it is a link.

use std::fs::File;
use std::io;
use std::path::{Component, Path};

use rustix::fd::OwnedFd;
use rustix::fs::{AtFlags, FileType, Mode, OFlags};
use rustix::io::Errno;

/// How a directory is opened on the way to something in it. On Linux without
/// the right to list it, as a path through it needs none.
#[cfg(target_os = "linux")]
const PASS: OFlags = OFlags::PATH;
#[cfg(not(target_os = "linux"))]
const PASS: OFlags = OFlags::RDONLY;

const THROUGH: OFlags = OFlags::DIRECTORY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC)
    .union(PASS);

/// The directory `path`, which has no links, making the parts that are missing
/// when `make` says so.
pub(crate) fn directory(path: &Path, make: bool) -> io::Result<OwnedFd> {
    let mut dir = rustix::fs::open("/", THROUGH, Mode::empty())?;
    for part in path.components() {
        let Component::Normal(name) = part else {
            continue;
        };
        let next = match rustix::fs::openat(&dir, name, THROUGH, Mode::empty()) {
            Err(Errno::NOENT) if make => {
                match rustix::fs::mkdirat(&dir, name, Mode::from_raw_mode(0o777)) {
                    Ok(()) | Err(Errno::EXIST) => {}
                    Err(e) => return Err(e.into()),
                }
                rustix::fs::openat(&dir, name, THROUGH, Mode::empty())
            }
            opened => opened,
        };
        dir = next?;
    }
    Ok(dir)
}

/// The file at `path`, which has no links, to read. `None` when there is none,
/// and an error when it is not a plain file: a pipe would wait for a writer.
pub(crate) fn file(path: &Path) -> io::Result<Option<File>> {
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(io::Error::other("it is a directory"));
    };
    let opened = directory(parent, false).and_then(|dir| {
        // A pipe or a device is opened without waiting, and then refused.
        let how = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
        Ok(rustix::fs::openat(&dir, name, how, Mode::empty())?)
    });
    let opened = match opened {
        Ok(opened) => opened,
        Err(e) if super::missing(&e) => return Ok(None),
        Err(e) => return Err(e),
    };
    match FileType::from_raw_mode(rustix::fs::fstat(&opened)?.st_mode) {
        FileType::RegularFile => Ok(Some(File::from(opened))),
        FileType::Directory => Err(io::Error::other("it is a directory")),
        _ => Err(io::Error::other("it is not a plain file")),
    }
}

/// What is at `path`, which has no links, held without opening it: a socket is
/// connected to through this.
#[cfg(target_os = "linux")]
pub(crate) fn hold(path: &Path) -> io::Result<OwnedFd> {
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(io::Error::other("it is a directory"));
    };
    let how = OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let held = rustix::fs::openat(&directory(parent, false)?, name, how, Mode::empty())?;
    match FileType::from_raw_mode(rustix::fs::fstat(&held)?.st_mode) {
        FileType::Socket => Ok(held),
        _ => Err(io::Error::other("it is no socket")),
    }
}

/// The directory at `path`, which has no links, to list. `None` when there is
/// none.
pub(crate) fn listing(path: &Path) -> io::Result<Option<OwnedFd>> {
    let how = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let opened = match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => directory(parent, false)
            .and_then(|dir| Ok(rustix::fs::openat(&dir, name, how, Mode::empty())?)),
        _ => rustix::fs::open(path, how, Mode::empty()).map_err(io::Error::from),
    };
    match opened {
        Ok(opened) => Ok(Some(opened)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Puts `text` at `path`, which has no links, in one step: whoever reads it
/// finds what was there or all of `text`.
pub(crate) fn replace(path: &Path, text: &[u8]) -> io::Result<()> {
    use std::io::Write as _;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(io::Error::other("it is a directory"));
    };
    let dir = directory(parent, true)?;
    let mode = match rustix::fs::statat(&dir, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(there) => match FileType::from_raw_mode(there.st_mode) {
            FileType::RegularFile => Mode::from_raw_mode(there.st_mode),
            _ => return Err(io::Error::other("what is there is not a plain file")),
        },
        Err(Errno::NOENT) => Mode::from_raw_mode(0o666),
        Err(e) => return Err(e.into()),
    };
    let mut beside = std::ffi::OsString::from(".");
    beside.push(name);
    beside.push(format!(
        ".{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let how = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut file = File::from(rustix::fs::openat(&dir, &beside, how, mode)?);
    let written = file
        .write_all(text)
        // Before the name points at it: after a power cut there is the old
        // text or the new one.
        .and_then(|()| file.sync_data())
        .and_then(|()| Ok(rustix::fs::renameat(&dir, &beside, &dir, name)?));
    if written.is_err() {
        let _ = rustix::fs::unlinkat(&dir, &beside, AtFlags::empty());
    }
    written
}

#[cfg(test)]
mod tests {
    use std::io::Read as _;
    use std::os::unix::fs::PermissionsExt as _;

    use super::super::tests::Scratch;
    use super::*;

    #[test]
    fn a_link_put_there_after_the_check_is_not_followed() {
        let scratch = Scratch::new("swap");
        scratch.file("secret/key", "secret");
        let asked = scratch.0.join("open/key");
        // Checked while it was a plain file in a plain directory, opened when
        // the directory, and then the file, has become a link.
        scratch.link("open", "secret");
        assert!(!matches!(file(&asked), Ok(Some(_))));
        assert!(replace(&asked, b"x").is_err());
        std::fs::remove_file(scratch.0.join("open")).unwrap();
        scratch.link("open/key", "../secret/key");
        assert!(!matches!(file(&asked), Ok(Some(_))));
        assert!(replace(&asked, b"x").is_err());
        assert_eq!(
            std::fs::read_to_string(scratch.0.join("secret/key")).unwrap(),
            "secret"
        );
    }

    #[test]
    fn only_a_plain_file_is_read() {
        let scratch = Scratch::new("kinds");
        let mut text = String::new();
        let path = scratch.file("a", "hello");
        file(&path)
            .unwrap()
            .unwrap()
            .read_to_string(&mut text)
            .unwrap();
        assert_eq!(text, "hello");
        assert!(file(&scratch.0).is_err(), "a directory");
        assert!(file(&scratch.0.join("b")).unwrap().is_none());
        assert!(file(&path.join("under")).unwrap().is_none());
        // Nobody writes in this pipe, and it is told at once.
        let socket = scratch.0.join("socket");
        let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        assert!(file(&socket).is_err());
    }

    #[test]
    fn a_file_is_replaced_whole_and_keeps_its_mode() {
        let scratch = Scratch::new("replace");
        let path = scratch.0.join("made/on/the/way/state.json");
        replace(&path, b"one").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"one");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        replace(&path, b"two").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"two");
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        let beside = std::fs::read_dir(path.parent().unwrap()).unwrap().count();
        assert_eq!(beside, 1, "nothing is left beside it");
        assert!(replace(&scratch.0, b"x").is_err(), "a directory stays one");
    }
}
