//! Shared lookup and detached launch for Byard's companion desktop tools
//! (`byard iris`, `byard estela`).

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

/// A companion tool started by `byard <tool>`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Companion {
    /// Human-readable product name (`"Iris"`, `"Estela"`).
    pub name: &'static str,
    /// Cargo package name (`"iris"`, `"estela"`).
    pub package: &'static str,
    /// Environment variable that overrides lookup (`"BYARD_IRIS"`, `"BYARD_ESTELA"`).
    pub env: &'static str,
    /// Executable base name on Unix (`"iris"`, `"estela"`).
    pub unix_bin: &'static str,
    /// Executable name on Windows (`"iris.exe"`, `"estela.exe"`).
    pub windows_bin: &'static str,
    /// macOS bundle executable path relative to an `Applications` folder.
    pub macos_app: &'static str,
}

impl Companion {
    /// The executable file name on this platform.
    pub(crate) fn file_name(self) -> &'static str {
        if cfg!(windows) {
            self.windows_bin
        } else {
            self.unix_bin
        }
    }

    /// The one command that installs the version matching this `byard`.
    pub(crate) fn install_command(self) -> String {
        format!(
            "cargo install {} --version {}",
            self.package,
            env!("CARGO_PKG_VERSION")
        )
    }

    /// What to say when the companion cannot be started: why, and the one
    /// command that installs the matching version.
    pub(crate) fn cannot_start(self, why: &str) -> String {
        format!(
            "{why}\nInstall the {} of this version with:\n\n    {}\n",
            self.name,
            self.install_command()
        )
    }

    /// Where the companion may be, in the order they are tried, without the
    /// environment override.
    pub(crate) fn candidates(
        self,
        beside: Option<&Path>,
        path: Option<&OsStr>,
        home: Option<&Path>,
        cargo_home: Option<&Path>,
    ) -> Vec<PathBuf> {
        let name = self.file_name();
        let mut out = Vec::new();
        if let Some(dir) = beside {
            out.push(dir.join(name));
        }
        if let Some(path) = path {
            out.extend(std::env::split_paths(path).map(|dir| dir.join(name)));
        }
        let cargo = cargo_home
            .map(Path::to_path_buf)
            .or_else(|| home.map(|h| h.join(".cargo")));
        if let Some(cargo) = cargo {
            out.push(cargo.join("bin").join(name));
        }
        if cfg!(target_os = "macos") {
            let app = Path::new(self.macos_app);
            out.push(Path::new("/Applications").join(app));
            if let Some(home) = home {
                out.push(home.join("Applications").join(app));
            }
        }
        out
    }

    /// Where the companion is: its environment override when set, else the
    /// first candidate that is a file.
    pub(crate) fn find(self) -> Result<Option<PathBuf>, String> {
        if let Some(named) = std::env::var_os(self.env).filter(|v| !v.is_empty()) {
            let named = PathBuf::from(named);
            return if named.is_file() {
                Ok(Some(named))
            } else {
                Err(self.cannot_start(&format!(
                    "{} names {}, which is not a file.",
                    self.env,
                    named.display()
                )))
            };
        }
        let exe = std::env::current_exe().ok();
        let beside = exe.as_deref().and_then(Path::parent);
        let home = home();
        let cargo_home = std::env::var_os("CARGO_HOME").map(PathBuf::from);
        Ok(self
            .candidates(
                beside,
                std::env::var_os("PATH").as_deref(),
                home.as_deref(),
                cargo_home.as_deref(),
            )
            .into_iter()
            .find(|c| c.is_file()))
    }
}

fn home() -> Option<PathBuf> {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(var).map(PathBuf::from)
}

/// Runs `exe --version` and returns its stdout text.
pub(crate) fn probe_output(exe: &Path) -> Result<String, String> {
    let output = std::process::Command::new(exe)
        .arg("--version")
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("cannot run {}: {e}", exe.display()))?;
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Starts a companion tool as the user's own window: in a process group of
/// its own, so closing the terminal does not close it, with nothing on the
/// terminal.
pub(crate) fn start(exe: &Path, arguments: &[OsString]) -> Result<u32, String> {
    let mut command = std::process::Command::new(exe);
    command
        .args(arguments)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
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
    command
        .spawn()
        .map(|child| child.id())
        .map_err(|e| format!("cannot start {}: {e}", exe.display()))
}
