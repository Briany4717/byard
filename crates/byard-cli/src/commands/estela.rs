//! `byard estela [file]`: starts Estela, Byard's studio for icons and
//! drawings, on a file or on the start screen.
//!
//! Estela is looked for where it is installed beside this command: the
//! `BYARD_ESTELA` variable when it names a file (never second-guessed), next
//! to this executable, on `PATH`, in cargo's `bin` folder, and on macOS in
//! `Applications`. The one found is asked its version first; if it is missing
//! or cannot run, the one command that installs the Estela of this version is
//! printed.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::commands::companion::{self, Companion};
use crate::style;

/// What `byard estela` was asked.
#[derive(Debug, Default)]
pub struct EstelaArgs<'a> {
    /// The drawing file to open, or `None` for the start screen.
    pub file: Option<&'a Path>,
}

/// The variable that names Estela's executable.
pub const ENV: &str = "BYARD_ESTELA";

const COMPANION: Companion = Companion {
    name: "Estela",
    package: "estela",
    env: ENV,
    unix_bin: "estela",
    windows_bin: "estela.exe",
    macos_app: "Estela.app/Contents/MacOS/estela",
};

/// The one command that installs the Estela of this command's version.
#[must_use]
pub fn install_command() -> String {
    COMPANION.install_command()
}

/// Reads the version from what `estela --version` printed (`estela <version>`).
#[must_use]
pub fn parse_version(output: &str) -> Option<&str> {
    let line = output.lines().find(|l| l.starts_with("estela "))?;
    let mut words = line.split_whitespace();
    words.next()?;
    words.next()
}

/// Where Estela may be, in the order they are tried, without `BYARD_ESTELA`.
#[cfg(test)]
#[must_use]
pub fn candidates(
    beside: Option<&Path>,
    path: Option<&std::ffi::OsStr>,
    home: Option<&Path>,
    cargo_home: Option<&Path>,
) -> Vec<PathBuf> {
    COMPANION.candidates(beside, path, home, cargo_home)
}

/// Where Estela is: `BYARD_ESTELA` when it is set, else the first
/// candidate that is a file.
///
/// # Errors
///
/// A `BYARD_ESTELA` that names no file, which is said rather than searched
/// past.
pub fn find() -> Result<Option<PathBuf>, String> {
    COMPANION.find()
}

/// The arguments Estela is started with.
#[must_use]
pub fn arguments(args: &EstelaArgs<'_>) -> Vec<OsString> {
    let mut out = Vec::new();
    if let Some(file) = args.file {
        out.push(file.as_os_str().to_os_string());
    }
    out
}

/// Runs `byard estela`.
///
/// # Errors
///
/// No Estela, one that will not answer `--version`, or one that would not
/// start: each says the one command that installs the right one when missing
/// or unrunnable.
pub fn run(args: &EstelaArgs<'_>) -> Result<(), String> {
    let estela = find()?.ok_or_else(|| {
        COMPANION
            .cannot_start("Estela was not found next to byard, on PATH or in cargo's bin folder.")
    })?;
    let text = companion::probe_output(&estela).map_err(|e| COMPANION.cannot_start(&e))?;
    let found = parse_version(&text).ok_or_else(|| {
        COMPANION.cannot_start(&format!(
            "{} did not report its version as `estela <version>`",
            estela.display()
        ))
    })?;
    let pid = companion::start(&estela, &arguments(args))?;
    let on = args.file.map_or_else(
        || "the start screen".to_string(),
        |p| p.display().to_string(),
    );
    style::info(&format!("started Estela {found} on {on} (process {pid})"));
    if found != env!("CARGO_PKG_VERSION") {
        style::info(&format!(
            "this is byard {}; `{}` installs the matching Estela",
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
    fn the_version_line_of_estela_is_read() {
        assert_eq!(parse_version("estela 0.2.0\n"), Some("0.2.0"));
        assert_eq!(parse_version("estela 0.2.0-beta.1\n"), Some("0.2.0-beta.1"));
        assert_eq!(parse_version("estela\n"), None);
        assert_eq!(parse_version("something else"), None);
    }

    #[test]
    fn estela_is_looked_for_beside_byard_then_on_path_then_in_cargo() {
        let path = std::env::join_paths(["/a", "/b"]).unwrap();
        let list = candidates(
            Some(Path::new("/opt/byard")),
            Some(&path),
            Some(Path::new("/home/ana")),
            None,
        );
        let name = COMPANION.file_name();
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
    fn the_arguments_carry_the_optional_file() {
        let args = EstelaArgs {
            file: Some(Path::new("icons.estela")),
        };
        assert_eq!(arguments(&args), vec![OsString::from("icons.estela")]);
        assert_eq!(arguments(&EstelaArgs::default()), Vec::<OsString>::new());
    }

    #[test]
    fn the_install_command_names_estela_and_this_version() {
        assert_eq!(
            install_command(),
            format!(
                "cargo install estela --version {}",
                env!("CARGO_PKG_VERSION")
            )
        );
    }
}
