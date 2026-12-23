//! Handing a URL or a file to the program the platform has for it, behind
//! `System`'s `openUrl` and `reveal`.

#[cfg(unix)]
use std::process::Child;
use std::process::Command;
#[cfg(unix)]
use std::sync::{Mutex, PoisonError};

use super::system::SystemError;

/// Starts `command` and says whether the platform took it. The process is not
/// waited for: opening a browser is not something the app has an answer for.
fn hand_over(mut command: Command) -> Result<(), SystemError> {
    let started = command
        .spawn()
        .map_err(|e| SystemError::failed(format!("the platform did not take it: {e}")))?;
    #[cfg(unix)]
    leave(started, &STARTED);
    // Nothing is left of it here: it is only a handle to close.
    #[cfg(windows)]
    drop(started);
    Ok(())
}

/// The processes started and not yet seen to end.
#[cfg(unix)]
static STARTED: Mutex<Vec<Child>> = Mutex::new(Vec::new());

/// Leaves `child` to itself. A process that has ended stays in the system's
/// table until its parent asks how it went, for as long as the app runs, so
/// the ones before it are asked now. That needs no thread and no signal, and
/// what is left at any time is what was open at the last opening.
#[cfg(unix)]
fn leave(child: Child, started: &Mutex<Vec<Child>>) {
    let mut started = started.lock().unwrap_or_else(PoisonError::into_inner);
    started.retain_mut(|before| matches!(before.try_wait(), Ok(None)));
    started.push(child);
}

/// Opens `target`, a URL or a path, with the platform's handler.
pub(super) fn open(target: &str) -> Result<(), SystemError> {
    #[cfg(target_os = "macos")]
    let mut command = Command::new("open");
    #[cfg(target_os = "windows")]
    let mut command = {
        let mut command = Command::new("cmd");
        command.args(["/C", "start", ""]);
        command
    };
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let mut command = Command::new("xdg-open");
    command.arg(target);
    hand_over(command)
}

/// Shows `path` in the platform's file manager.
#[cfg(any(target_os = "macos", target_os = "windows"))]
#[allow(clippy::unused_async)] // Linux's asks the file manager and waits.
pub(super) async fn reveal(path: String) -> Result<(), SystemError> {
    #[cfg(target_os = "macos")]
    let command = {
        let mut command = Command::new("open");
        command.arg("-R").arg(path);
        command
    };
    #[cfg(target_os = "windows")]
    let command = {
        let mut command = Command::new("explorer");
        command.arg(format!("/select,{path}"));
        command
    };
    hand_over(command)
}

/// Shows `path` in the file manager, selected, or opens the folder it is in
/// where no file manager answers.
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
#[cfg_attr(not(feature = "runtime-io"), allow(clippy::unused_async))]
pub(super) async fn reveal(path: String) -> Result<(), SystemError> {
    #[cfg(feature = "runtime-io")]
    match show_item(byard_dbus::session().await, &file_uri(&path)).await {
        Ok(()) => return Ok(()),
        // It is there and may still be at it, so a second window is not opened.
        Err(why @ byard_dbus::Error::TimedOut) => {
            return Err(SystemError::failed(format!(
                "the file manager did not take it: {why}"
            )));
        }
        Err(_) => {}
    }
    let folder = std::path::Path::new(&path)
        .parent()
        .filter(|folder| !folder.as_os_str().is_empty())
        .unwrap_or(std::path::Path::new("."));
    open(&folder.to_string_lossy())
}

/// Asks the file manager to show what `uri` names: the interface the desktops
/// share for it, which starts the file manager when it is not running.
#[cfg(all(
    not(any(target_os = "macos", target_os = "windows")),
    feature = "runtime-io"
))]
async fn show_item(
    bus: Result<std::sync::Arc<byard_dbus::Connection>, byard_dbus::Error>,
    uri: &str,
) -> Result<(), byard_dbus::Error> {
    const MANAGER: &str = "org.freedesktop.FileManager1";
    let show = byard_dbus::Message::call(
        MANAGER,
        "/org/freedesktop/FileManager1",
        MANAGER,
        "ShowItems",
    )
    .arg(byard_dbus::Value::texts([uri]))
    .arg("");
    bus?.call_within(show, byard_dbus::PATIENCE).await.map(drop)
}

/// Formats `path` as the `file://` URI the file manager takes.
#[cfg(all(
    not(any(target_os = "macos", target_os = "windows")),
    feature = "runtime-io"
))]
fn file_uri(path: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";

    let resolved = std::fs::canonicalize(path)
        .or_else(|_| std::path::absolute(path))
        .unwrap_or_else(|_| std::path::PathBuf::from(path));
    let raw = resolved.to_string_lossy();
    let mut uri = String::from("file://");
    if !raw.starts_with('/') {
        uri.push('/');
    }
    for &byte in raw.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'_' | b'.' | b'~') {
            uri.push(char::from(byte));
        } else {
            uri.push('%');
            uri.push(char::from(HEX[(byte >> 4) as usize]));
            uri.push(char::from(HEX[(byte & 0xf) as usize]));
        }
    }
    uri
}

#[cfg(all(test, unix))]
mod process_tests {
    use super::*;
    use std::process::Stdio;

    #[test]
    fn a_process_that_has_ended_is_let_go_at_a_later_opening_and_one_that_runs_is_not() {
        let ends = Command::new("true").spawn().unwrap();
        let ended = ends.id();
        let started = Mutex::new(vec![ends]);
        let mut running = 0;
        while started.lock().unwrap().iter().any(|c| c.id() == ended) {
            // Runs until its input is closed.
            let runs = Command::new("cat").stdin(Stdio::piped()).spawn().unwrap();
            leave(runs, &started);
            running += 1;
        }
        let left = started.into_inner().unwrap();
        assert_eq!(left.len(), running);
        for mut child in left {
            // Closes its input first.
            child.wait().unwrap();
        }
    }
}

#[cfg(all(
    test,
    not(any(target_os = "macos", target_os = "windows")),
    feature = "runtime-io"
))]
mod tests {
    use super::*;
    use byard_dbus::testing::PrivateBus;
    use byard_dbus::{Ask, Connection, Error, Value};

    #[test]
    fn linux_reveal_formats_file_uri_and_dbus_call() {
        let uri = file_uri("/tmp/my file#1.txt");
        assert!(uri.starts_with("file:///"), "{uri}");
        assert!(uri.ends_with("/tmp/my%20file%231.txt"), "{uri}");

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let Some(private) = PrivateBus::start() else {
                return;
            };
            let address = private.address();
            let bus = || Connection::open(&address);
            // No file manager: the caller learns it, and opens the folder.
            let nobody = show_item(bus().await, &uri).await;
            assert!(matches!(nobody, Err(Error::Refused { .. })), "{nobody:?}");

            let desktop = bus().await.unwrap();
            let manager = "org.freedesktop.FileManager1";
            let (show, mut shown) = tokio::sync::mpsc::unbounded_channel();
            let _served = desktop
                .serve(
                    "/org/freedesktop/FileManager1",
                    manager,
                    "",
                    move |request| {
                        let Ask::Method("ShowItems", arguments) = request.ask else {
                            panic!("{request:?}");
                        };
                        show.send(arguments).unwrap();
                        Ok(Vec::new())
                    },
                )
                .unwrap();
            let mut name = desktop.own(manager).unwrap();
            name.next().await.unwrap();
            show_item(bus().await, &uri).await.unwrap();
            let arguments = shown.recv().await.unwrap();
            assert_eq!(arguments, [Value::texts([&*uri]), "".into()]);
        });
    }
}
