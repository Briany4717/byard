//! Opening a URL and showing a file with the desktop's own programs.

use super::SystemError;

/// Opens `url` with the program the user has for it.
pub(super) fn open(url: &str) -> Result<(), SystemError> {
    hand_over(open_command(url))
}

/// Shows `path` in the file manager.
pub(super) fn reveal(path: &str) -> Result<(), SystemError> {
    hand_over(reveal_command(path))
}

/// Starts `command` and says whether the platform took it. The process is not
/// waited for: opening a browser is not something the app has an answer for.
fn hand_over(mut command: std::process::Command) -> Result<(), SystemError> {
    command
        .spawn()
        .map(|_| ())
        .map_err(|e| SystemError::failed(format!("the platform did not take it: {e}")))
}

/// The command that opens `url` with the platform's handler.
fn open_command(url: &str) -> std::process::Command {
    #[cfg(target_os = "macos")]
    {
        let mut command = std::process::Command::new("open");
        command.arg(url);
        command
    }
    #[cfg(target_os = "windows")]
    {
        let mut command = std::process::Command::new("cmd");
        command.args(["/C", "start", "", url]);
        command
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let mut command = std::process::Command::new("xdg-open");
        command.arg(url);
        command
    }
}

/// Formats `path` as a `file://` URI for D-Bus `FileManager1.ShowItems`.
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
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

/// Calls `org.freedesktop.FileManager1.ShowItems` via `dbus-send` so the
/// Linux file manager opens the folder with the item selected.
#[cfg(all(test, not(any(target_os = "macos", target_os = "windows"))))]
fn file_manager_reveal_command(uri: &str) -> std::process::Command {
    let mut command = std::process::Command::new("dbus-send");
    command.args([
        "--session",
        "--dest=org.freedesktop.FileManager1",
        "--type=method_call",
        "/org/freedesktop/FileManager1",
        "org.freedesktop.FileManager1.ShowItems",
        &format!("array:string:{uri}"),
        "string:",
    ]);
    command
}

/// The command that shows `path` in the platform's file manager.
fn reveal_command(path: &str) -> std::process::Command {
    #[cfg(target_os = "macos")]
    {
        let mut command = std::process::Command::new("open");
        command.arg("-R").arg(path);
        command
    }
    #[cfg(target_os = "windows")]
    {
        let mut command = std::process::Command::new("explorer");
        command.arg(format!("/select,{path}"));
        command
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        // Try the file manager's D-Bus interface first so the item is selected,
        // falling back to opening the containing folder with `xdg-open`.
        let uri = file_uri(path);
        let parent = std::path::Path::new(path)
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(std::path::Path::new("."));
        let mut command = std::process::Command::new("sh");
        command.args([
            "-c",
            "dbus-send --session --dest=org.freedesktop.FileManager1 --type=method_call \
             /org/freedesktop/FileManager1 org.freedesktop.FileManager1.ShowItems \
             \"array:string:$1\" string: >/dev/null 2>&1 || exec xdg-open \"$2\"",
            "byard-reveal",
            &uri,
            &parent.to_string_lossy(),
        ]);
        command
    }
}

#[cfg(all(test, not(any(target_os = "macos", target_os = "windows"))))]
mod tests {
    use super::*;

    #[test]
    fn linux_reveal_formats_file_uri_and_dbus_call() {
        let uri = file_uri("/tmp/my file#1.txt");
        assert!(uri.starts_with("file:///"), "{uri}");
        assert!(uri.ends_with("/tmp/my%20file%231.txt"), "{uri}");

        let cmd = file_manager_reveal_command(&uri);
        assert_eq!(cmd.get_program(), "dbus-send");
        let args: Vec<_> = cmd.get_args().map(|a| a.to_string_lossy()).collect();
        assert!(args.contains(&"org.freedesktop.FileManager1.ShowItems".into()));
        assert!(args.contains(&format!("array:string:{uri}").into()));
    }
}
