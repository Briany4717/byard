//! The system's trash, from where a person takes a file back.

use std::io;
use std::path::Path;

use crate::words::Language;

/// Puts what is at `path` in the trash, with fallback error text in `lang`.
#[cfg(target_os = "macos")]
pub fn take_in(_lang: Language, path: &Path) -> io::Result<()> {
    use objc2_foundation::{NSFileManager, NSString, NSURL};

    // The address of a file that is not there is one too.
    path.symlink_metadata()?;
    let text = path.to_str().ok_or(io::ErrorKind::InvalidInput)?;
    let url = NSURL::fileURLWithPath(&NSString::from_str(text));
    NSFileManager::defaultManager()
        .trashItemAtURL_resultingItemURL_error(&url, None)
        .map_err(|e| io::Error::other(e.localizedDescription().to_string()))
}

/// Puts what is at `path` in the trash, with fallback error text in `lang`.
#[cfg(windows)]
pub fn take_in(lang: Language, path: &Path) -> io::Result<()> {
    use std::os::windows::process::CommandExt;

    // No window of a terminal while it works.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    // The path goes in the environment, where nothing in it is code.
    const SAYS: &str = "$ErrorActionPreference = 'Stop'; \
        Add-Type -AssemblyName Microsoft.VisualBasic; \
        $f = [Microsoft.VisualBasic.FileIO.FileSystem]; \
        if (Test-Path -LiteralPath $env:IRIS_TRASH -PathType Container) { \
        $f::DeleteDirectory($env:IRIS_TRASH, 'OnlyErrorDialogs', 'SendToRecycleBin') } else { \
        $f::DeleteFile($env:IRIS_TRASH, 'OnlyErrorDialogs', 'SendToRecycleBin') }";

    path.symlink_metadata()?;
    let ran = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", SAYS])
        .env("IRIS_TRASH", crate::tree::shown(path))
        .creation_flags(CREATE_NO_WINDOW)
        .output()?;
    if ran.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&ran.stderr);
    Err(io::Error::other(
        said.lines()
            .next()
            .unwrap_or(crate::words::tr(lang, "Windows did not take it"))
            .to_owned(),
    ))
}

/// Puts what is at `path` in the trash, with fallback error text in `lang`.
#[cfg(not(any(target_os = "macos", windows)))]
pub fn take_in(_lang: Language, path: &Path) -> io::Result<()> {
    let data = std::env::var_os("XDG_DATA_HOME").map(std::path::PathBuf::from);
    let data = data.filter(|data| data.is_absolute());
    let data = data.or_else(|| Some(crate::tree::home()?.join(".local/share")));
    let own = data.ok_or(io::ErrorKind::NotFound)?.join("Trash");
    match put(path, &own, &now()) {
        // One on another disk has a trash there, which the desktop knows.
        Err(e) if e.kind() == io::ErrorKind::CrossesDevices => {
            let ran = std::process::Command::new("gio")
                .arg("trash")
                .arg("--")
                .arg(path)
                .output();
            match ran {
                Ok(ran) if ran.status.success() => Ok(()),
                _ => Err(e),
            }
        }
        done => done,
    }
}

/// Moves `path` to the trash at `trash` with the note that says where it was,
/// as the desktops agreed (freedesktop.org, Trash 1.0).
#[cfg(not(any(target_os = "macos", windows)))]
fn put(path: &Path, trash: &Path, now: &str) -> io::Result<()> {
    use std::io::Write;
    use std::os::unix::ffi::OsStrExt;

    use std::fmt::Write as _;

    let path = std::path::absolute(path)?;
    path.symlink_metadata()?;
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    let name = name.to_string_lossy();
    let (files, notes) = (trash.join("files"), trash.join("info"));
    std::fs::create_dir_all(&files)?;
    std::fs::create_dir_all(&notes)?;
    let mut was = String::new();
    for byte in path.as_os_str().as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => {
                was.push(char::from(*byte));
            }
            _ => {
                let _ = write!(was, "%{byte:02X}");
            }
        }
    }
    let note = format!("[Trash Info]\nPath={was}\nDeletionDate={now}\n");
    // The note is what takes a name: there is one of each.
    for n in 1_u32.. {
        let name = if n == 1 {
            name.to_string()
        } else {
            format!("{name}.{n}")
        };
        let at = notes.join(format!("{name}.trashinfo"));
        let mut file = match std::fs::File::create_new(&at) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            file => file?,
        };
        let to = files.join(&name);
        if to.symlink_metadata().is_ok() {
            let _ = std::fs::remove_file(&at);
            continue;
        }
        let done = file
            .write_all(note.as_bytes())
            .and_then(|()| std::fs::rename(&path, &to));
        if done.is_err() {
            let _ = std::fs::remove_file(&at);
        }
        return done;
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

/// The time a note is written with, `2026-12-26T17:04:05` where the computer is, or
/// the empty text when nothing tells it.
#[cfg(not(any(target_os = "macos", windows)))]
fn now() -> String {
    let said = std::process::Command::new("date")
        .arg("+%Y-%m-%dT%H:%M:%S")
        .output();
    said.map_or_else(
        |_| String::new(),
        |said| String::from_utf8_lossy(&said.stdout).trim().to_owned(),
    )
}

#[cfg(all(test, not(any(target_os = "macos", windows))))]
mod tests {
    use super::*;

    #[test]
    fn it_is_put_with_a_note_of_where_it_was_and_two_of_a_name_are_both_kept() {
        let base = std::env::temp_dir().join(format!("iris-trash-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let (file, trash) = (base.join("a card.byd"), base.join("Trash"));
        let now = now();
        assert_eq!(now.len(), "2026-12-26T17:04:05".len(), "{now}");
        for text in ["one", "two"] {
            std::fs::write(&file, text).unwrap();
            put(&file, &trash, &now).unwrap();
            assert!(!file.exists());
        }
        let read = |at: &str| std::fs::read_to_string(trash.join(at)).unwrap();
        assert_eq!(read("files/a card.byd"), "one");
        assert_eq!(read("files/a card.byd.2"), "two");
        let note = read("info/a card.byd.trashinfo");
        assert!(note.contains("/a%20card.byd\n"), "{note}");
        assert!(note.contains(&format!("DeletionDate={now}\n")), "{note}");
        assert!(put(&file, &trash, &now).is_err());
        assert!(!trash.join("info/a card.byd.3.trashinfo").exists());
        // An orphan entry in `files/` without a matching `.trashinfo` is skipped.
        let orphan = trash.join("files/orphan.byd");
        std::fs::write(&orphan, "stale").unwrap();
        let src = base.join("orphan.byd");
        std::fs::write(&src, "fresh").unwrap();
        put(&src, &trash, &now).unwrap();
        assert_eq!(read("files/orphan.byd"), "stale");
        assert_eq!(read("files/orphan.byd.2"), "fresh");
        assert!(!trash.join("info/orphan.byd.trashinfo").exists());
        assert!(trash.join("info/orphan.byd.2.trashinfo").exists());
        let _ = std::fs::remove_dir_all(&base);
    }
}
