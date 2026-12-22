//! Finding Glowjar and starting it on a file, for "Open in Glowjar" when no
//! Glowjar is connected (RFC-0077 §10, "Releases").

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Glowjar's executable name on this platform.
const NAME: &str = if cfg!(windows) {
    "glowjar.exe"
} else {
    "glowjar"
};

/// The one command that installs the Glowjar of this server's version.
#[must_use]
pub fn install_command() -> String {
    format!(
        "cargo install glowjar --version {}",
        env!("CARGO_PKG_VERSION")
    )
}

/// What to say when no Glowjar can be found.
#[must_use]
pub fn missing() -> String {
    format!(
        "Glowjar was not found. Install it with `{}`, or set byld.glowjar.path to where it is.",
        install_command()
    )
}

/// Where Glowjar is: `configured` when the editor's setting names a path
/// (which is never second-guessed: a path that is not a file finds
/// nothing), else next to this server's own executable, as a release
/// unpacks them, else on `PATH`, else in cargo's `bin` folder, where
/// `cargo install` puts it and where an editor started from a desktop often
/// has no `PATH` to.
#[must_use]
pub fn find(configured: Option<&Path>) -> Option<PathBuf> {
    if let Some(path) = configured {
        return path.is_file().then(|| path.to_path_buf());
    }
    let beside = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(NAME)));
    let on_path = std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).collect::<Vec<_>>())
        .unwrap_or_default();
    let cargo_bin = std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| home().map(|h| h.join(".cargo")))
        .map(|c| c.join("bin"));
    beside
        .into_iter()
        .chain(on_path.into_iter().map(|dir| dir.join(NAME)))
        .chain(cargo_bin.map(|dir| dir.join(NAME)))
        .find(|candidate| candidate.is_file())
}

fn home() -> Option<PathBuf> {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(var).map(PathBuf::from)
}

/// The arguments that open `file`'s project in Glowjar. Where in the file
/// to look is said over the channel once the new Glowjar says hello (a
/// command line cannot say it to a Glowjar that is already running).
#[must_use]
pub fn arguments(file: &Path) -> Vec<OsString> {
    vec![file.as_os_str().to_os_string()]
}

/// Starts `program` with `arguments`, in `dir`, as a process of its own:
/// nothing on its standard streams (this server's are the editor's
/// protocol), and on Unix in a process group of its own, so the editor
/// stopping the server does not close the window the user is working in.
///
/// # Errors
///
/// Why it could not be started.
pub fn start(program: &Path, arguments: &[OsString], dir: Option<&Path>) -> std::io::Result<u32> {
    let mut command = std::process::Command::new(program);
    command
        .args(arguments)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    if let Some(dir) = dir {
        command.current_dir(dir);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        /// `DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP`.
        const DETACHED: u32 = 0x0000_0008 | 0x0000_0200;
        command.creation_flags(DETACHED);
    }
    let mut child = command.spawn()?;
    let pid = child.id();
    // Waited for on a thread of its own, so one that ends leaves no zombie.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(pid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_configured_path_is_taken_only_when_it_is_a_file() {
        let exe = std::env::current_exe().unwrap();
        assert_eq!(find(Some(&exe)), Some(exe.clone()));
        let dir = exe.parent().unwrap();
        assert_eq!(find(Some(dir)), None);
        assert_eq!(find(Some(&dir.join("no-such-glowjar"))), None);
    }

    #[test]
    fn the_missing_line_names_the_command_of_this_version() {
        let line = missing();
        assert!(
            line.contains(&format!(
                "cargo install glowjar --version {}",
                env!("CARGO_PKG_VERSION")
            )),
            "{line}"
        );
        assert_eq!(
            arguments(Path::new("/p/a.byd")),
            vec![OsString::from("/p/a.byd")]
        );
    }
}
