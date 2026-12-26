//! `byard iris [path] [--attach <pid>]`: starts Iris, Byard's design and
//! inspection tool, on a project (RFC-0077 §10).
//!
//! Iris is looked for where it is installed beside this command: the
//! `BYARD_IRIS` variable when it names a file (never second-guessed), next
//! to this executable (a release archive and a Linux prefix put them in one
//! folder), on `PATH`, in cargo's `bin` folder, and on macOS in
//! `Applications`. The one found is asked its version first: one whose inspect
//! protocol is of another major version than this command's apps speak could
//! attach to none of them, so it is not started, and neither is a missing one.
//! Both say the one command that installs the Iris of this version.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::style;

/// What `byard iris` was asked.
#[derive(Debug, Default)]
pub struct IrisArgs<'a> {
    /// The project, a `.byd` file of it, or the current folder.
    pub path: Option<&'a Path>,
    /// A running app to attach to, by process id.
    pub attach: Option<u32>,
}

/// The variable that names Iris's executable.
pub const ENV: &str = "BYARD_IRIS";

/// Iris's executable name on this platform.
fn file_name() -> &'static str {
    if cfg!(windows) { "iris.exe" } else { "iris" }
}

/// The one command that installs the Iris of this command's version.
#[must_use]
pub fn install_command() -> String {
    format!("cargo install iris --version {}", env!("CARGO_PKG_VERSION"))
}

/// What `iris --version` says: its version and the inspect protocol it
/// speaks, as `iris 0.2.0 (inspect protocol 1.2, channel 1.0)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Probe {
    /// Iris's version.
    pub version: String,
    /// Its inspect protocol, `[major, minor]`.
    pub protocol: (u16, u16),
}

/// Reads what `iris --version` printed.
#[must_use]
pub fn parse_version(output: &str) -> Option<Probe> {
    let line = output.lines().find(|l| l.starts_with("iris "))?;
    let mut words = line.split_whitespace();
    words.next()?;
    let version = words.next()?.to_string();
    let rest = line.split_once("inspect protocol ")?.1;
    let number: String = rest
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    let (major, minor) = number.split_once('.')?;
    Some(Probe {
        version,
        protocol: (major.parse().ok()?, minor.parse().ok()?),
    })
}

/// Where Iris may be, in the order they are tried, without `BYARD_IRIS`.
#[must_use]
pub fn candidates(
    beside: Option<&Path>,
    path: Option<&std::ffi::OsStr>,
    home: Option<&Path>,
    cargo_home: Option<&Path>,
) -> Vec<PathBuf> {
    let name = file_name();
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
        let app = Path::new("Iris.app/Contents/MacOS/iris");
        out.push(Path::new("/Applications").join(app));
        if let Some(home) = home {
            out.push(home.join("Applications").join(app));
        }
    }
    out
}

/// Where Iris is: `BYARD_IRIS` when it is set, else the first
/// candidate that is a file.
///
/// # Errors
///
/// A `BYARD_IRIS` that names no file, which is said rather than searched
/// past.
pub fn find() -> Result<Option<PathBuf>, String> {
    if let Some(named) = std::env::var_os(ENV).filter(|v| !v.is_empty()) {
        let named = PathBuf::from(named);
        return if named.is_file() {
            Ok(Some(named))
        } else {
            Err(cannot_start(&format!(
                "{ENV} names {}, which is not a file.",
                named.display()
            )))
        };
    }
    let exe = std::env::current_exe().ok();
    let beside = exe.as_deref().and_then(Path::parent);
    let home = home();
    let cargo_home = std::env::var_os("CARGO_HOME").map(PathBuf::from);
    Ok(candidates(
        beside,
        std::env::var_os("PATH").as_deref(),
        home.as_deref(),
        cargo_home.as_deref(),
    )
    .into_iter()
    .find(|c| c.is_file()))
}

fn home() -> Option<PathBuf> {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(var).map(PathBuf::from)
}

/// What to say when no Iris can be started: why, and the one command.
fn cannot_start(why: &str) -> String {
    format!(
        "{why}\nInstall the Iris of this version with:\n\n    {}\n",
        install_command()
    )
}

/// Asks `iris` its version.
fn probe(iris: &Path) -> Result<Probe, String> {
    let output = std::process::Command::new(iris)
        .arg("--version")
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("cannot run {}: {e}", iris.display()))?;
    let text = String::from_utf8_lossy(&output.stdout);
    parse_version(&text).ok_or_else(|| {
        cannot_start(&format!(
            "{} did not say which protocol it speaks; it is older than this command",
            iris.display()
        ))
    })
}

/// The arguments Iris is started with.
#[must_use]
pub fn arguments(args: &IrisArgs<'_>) -> Vec<OsString> {
    let mut out = Vec::new();
    if let Some(path) = args.path {
        out.push(path.as_os_str().to_os_string());
    }
    if let Some(pid) = args.attach {
        out.push("--attach".into());
        out.push(pid.to_string().into());
    }
    out
}

/// Starts Iris as the user's own window: in a process group of its own,
/// so closing the terminal does not close it, with nothing on the terminal.
fn start(iris: &Path, arguments: &[OsString]) -> Result<u32, String> {
    let mut command = std::process::Command::new(iris);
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
        .map_err(|e| format!("cannot start {}: {e}", iris.display()))
}

/// Runs `byard iris`.
///
/// # Errors
///
/// No Iris, one of another protocol major, or one that would not start:
/// each says the one command that installs the right one.
pub fn run(args: &IrisArgs<'_>) -> Result<(), String> {
    let iris = find()?.ok_or_else(|| {
        cannot_start("Iris was not found next to byard, on PATH or in cargo's bin folder.")
    })?;
    let found = probe(&iris)?;
    let ours = byard_inspect_protocol::PROTOCOL;
    if found.protocol.0 != ours.major {
        return Err(cannot_start(&format!(
            "{} is Iris {}, which speaks inspect protocol {}.{}; this byard's apps speak {ours}.",
            iris.display(),
            found.version,
            found.protocol.0,
            found.protocol.1,
        )));
    }
    let pid = start(&iris, &arguments(args))?;
    let on = args.path.map_or_else(
        || "the start screen".to_string(),
        |p| p.display().to_string(),
    );
    style::info(&format!(
        "started Iris {} on {on} (process {pid})",
        found.version
    ));
    if found.version != env!("CARGO_PKG_VERSION") {
        style::info(&format!(
            "this is byard {}; `{}` installs the matching Iris",
            env!("CARGO_PKG_VERSION"),
            install_command()
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_version_line_of_iris_is_read() {
        assert_eq!(
            parse_version("iris 0.2.0-beta.1 (inspect protocol 1.2, channel 1.0)\n"),
            Some(Probe {
                version: "0.2.0-beta.1".into(),
                protocol: (1, 2),
            })
        );
        assert_eq!(parse_version("iris 0.1.0\n"), None);
        assert_eq!(parse_version("something else"), None);
    }

    #[test]
    fn iris_is_looked_for_beside_byard_then_on_path_then_in_cargo() {
        let path = std::env::join_paths(["/a", "/b"]).unwrap();
        let list = candidates(
            Some(Path::new("/opt/byard")),
            Some(&path),
            Some(Path::new("/home/ana")),
            None,
        );
        let name = file_name();
        assert_eq!(list[0], Path::new("/opt/byard").join(name));
        assert_eq!(list[1], Path::new("/a").join(name));
        assert_eq!(list[2], Path::new("/b").join(name));
        assert_eq!(list[3], Path::new("/home/ana/.cargo/bin").join(name));
        let cargo = candidates(
            None,
            None,
            Some(Path::new("/home/ana")),
            Some(Path::new("/c")),
        );
        assert_eq!(cargo[0], Path::new("/c/bin").join(name));
    }

    #[test]
    fn the_arguments_carry_the_project_and_the_app() {
        let args = IrisArgs {
            path: Some(Path::new("shop")),
            attach: Some(42),
        };
        assert_eq!(
            arguments(&args),
            vec![OsString::from("shop"), "--attach".into(), "42".into()]
        );
        assert_eq!(arguments(&IrisArgs::default()), Vec::<OsString>::new());
        assert!(install_command().starts_with("cargo install iris --version "));
    }
}
