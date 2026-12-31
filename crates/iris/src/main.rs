//! `iris [path]` opens the project at `path`, or the start screen.
//! `iris --attach <pid>` attaches to the running app with that process id.

// On Windows a program with a window of its own opens no console behind it.
#![cfg_attr(windows, windows_subsystem = "windows")]

use std::path::PathBuf;

const USAGE: &str = "usage: iris [path] [--attach <pid>]";

/// What `iris --version` says: its version and the protocols it speaks,
/// which `byard iris` reads before it starts it (RFC-0077 §10).
fn version() -> String {
    format!(
        "iris {} (inspect protocol {}, channel {})",
        env!("CARGO_PKG_VERSION"),
        byard_inspect_protocol::PROTOCOL,
        byld_channel::CHANNEL
    )
}

#[cfg(iris_aot)]
#[expect(
    dead_code,
    reason = "The generated module also exposes contracts and variants for other hosts"
)]
mod compiled {
    include!(concat!(env!("OUT_DIR"), "/iris_window.rs"));
}

fn run(start: iris::Start) -> Result<(), byard::ByardError> {
    let app = iris::app(start);
    #[cfg(iris_aot)]
    {
        app.run_compiled_windows(compiled::APP, compiled::program(), compiled::services())
    }
    #[cfg(not(iris_aot))]
    app.run()
}

fn main() -> std::process::ExitCode {
    if std::env::args().skip(1).any(|a| a == "-h" || a == "--help") {
        println!("Iris, Byard's design and inspection tool.\n{USAGE}");
        return std::process::ExitCode::SUCCESS;
    }
    if std::env::args()
        .skip(1)
        .any(|a| a == "-V" || a == "--version")
    {
        println!("{}", version());
        return std::process::ExitCode::SUCCESS;
    }
    match parse(std::env::args().skip(1)) {
        Ok(start) => {
            let data = byard::data_dir(iris::APP_ID);
            iris::usage::note_trouble(&data);
            match run(start) {
                Ok(()) => std::process::ExitCode::SUCCESS,
                Err(e) => {
                    iris::usage::note_stopped(&data, &e);
                    eprintln!("iris: {e}");
                    std::process::ExitCode::FAILURE
                }
            }
        }
        Err(message) => {
            eprintln!("iris: {message}\n{USAGE}");
            std::process::ExitCode::from(2)
        }
    }
}

/// What the arguments ask for.
fn parse(mut args: impl Iterator<Item = String>) -> Result<iris::Start, String> {
    let mut start = iris::Start::default();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--attach" => {
                let pid = args.next().ok_or("--attach needs a process id")?;
                let pid = pid
                    .parse::<u32>()
                    .ok()
                    .filter(|p| *p > 0)
                    .ok_or_else(|| format!("`{pid}` is not a process id"))?;
                start.attach = Some(pid);
            }
            flag if flag.starts_with('-') => return Err(format!("unknown option `{flag}`")),
            path => {
                if start.project.is_some() {
                    return Err("one project at a time".to_string());
                }
                // Relative to where Iris was started, as a shell user means it.
                let path = PathBuf::from(path);
                let path = if path.is_absolute() {
                    path
                } else {
                    std::env::current_dir()
                        .map_err(|e| e.to_string())?
                        .join(path)
                };
                start.project = Some(path);
            }
        }
    }
    Ok(start)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Result<iris::Start, String> {
        parse(list.iter().map(|s| (*s).to_string()))
    }

    #[test]
    fn a_path_and_a_pid_are_read() {
        // `/p/shop` is not absolute on Windows, where a path starts at a drive.
        let shop = std::env::temp_dir().join("shop");
        let start = args(&[&shop.to_string_lossy(), "--attach", "48211"]).unwrap();
        assert_eq!(start.project, Some(shop));
        assert_eq!(start.attach, Some(48211));
        assert_eq!(args(&[]).unwrap(), iris::Start::default());
    }

    #[test]
    fn the_version_names_the_protocols_byard_jar_reads() {
        let line = version();
        assert!(line.starts_with(&format!("iris {} (", env!("CARGO_PKG_VERSION"))));
        assert!(
            line.contains(&format!(
                "inspect protocol {}",
                byard_inspect_protocol::PROTOCOL
            )),
            "{line}"
        );
    }

    #[test]
    fn a_relative_path_is_taken_from_the_working_directory() {
        let start = args(&["examples/inventory"]).unwrap();
        let cwd = std::env::current_dir().unwrap();
        assert_eq!(start.project, Some(cwd.join("examples/inventory")));
    }

    #[test]
    fn bad_arguments_say_what_is_wrong() {
        assert_eq!(
            args(&["--attach"]).unwrap_err(),
            "--attach needs a process id"
        );
        assert_eq!(
            args(&["--attach", "x"]).unwrap_err(),
            "`x` is not a process id"
        );
        assert_eq!(
            args(&["--attach", "0"]).unwrap_err(),
            "`0` is not a process id"
        );
        assert_eq!(
            args(&["--verbose"]).unwrap_err(),
            "unknown option `--verbose`"
        );
        assert_eq!(args(&["a", "b"]).unwrap_err(), "one project at a time");
    }
}
