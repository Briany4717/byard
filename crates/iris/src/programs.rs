//! Where the programs Iris starts are.

use std::path::{Path, PathBuf};
use std::process::{Child, Command};

/// The program `name`: beside Iris's own, then on the `PATH`, then where
/// `cargo install` puts programs. An app opened from the Finder or a launcher
/// has the system's `PATH`, which the last is not in.
#[must_use]
pub fn find(name: &str) -> Option<PathBuf> {
    let beside = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    let paths = std::env::var_os("PATH");
    let cargo = std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::home_dir().map(|home| home.join(".cargo")))
        .map(|home| home.join("bin"));
    find_in(
        name,
        beside
            .into_iter()
            .chain(paths.iter().flat_map(std::env::split_paths))
            .chain(cargo),
    )
}

/// Has `command` open no console on Windows, where a program that writes to one
/// opens it over Iris, which has none to lend.
pub fn with_no_console(command: &mut Command) -> &mut Command {
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(command, 0x0800_0000);
    command
}

/// Has what `command` starts be of one group, so that [`end`]ing it ends them.
pub fn with_its_own(command: &mut Command) {
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(command, 0);
    with_no_console(command);
}

/// Ends `child`, started [`with_its_own`], and what it started.
pub fn end(child: &mut Child) {
    #[cfg(unix)]
    if let Some(group) = i32::try_from(child.id())
        .ok()
        .and_then(rustix::process::Pid::from_raw)
    {
        let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
    }
    // Windows has no groups: the ones a program started are asked for one by
    // one.
    #[cfg(windows)]
    {
        let mut all = Command::new("taskkill");
        with_its_own(&mut all);
        let _ = all
            .args(["/T", "/F", "/PID", &child.id().to_string()])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// The program `name` in the first of `dirs` that has it.
fn find_in(name: &str, mut dirs: impl Iterator<Item = PathBuf>) -> Option<PathBuf> {
    let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    dirs.find_map(|dir| Some(dir.join(&file)).filter(|p| p.is_file()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_folder_that_has_it_wins() {
        let root = std::env::temp_dir().join(format!("iris-programs-{}", std::process::id()));
        let (empty, first, second) = (root.join("a"), root.join("b"), root.join("c"));
        let file = format!("tool{}", std::env::consts::EXE_SUFFIX);
        for dir in [&empty, &first, &second] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(first.join(&file), "").unwrap();
        std::fs::write(second.join(&file), "").unwrap();
        // A folder by that name is no program.
        std::fs::create_dir_all(empty.join(&file)).unwrap();

        let found = find_in("tool", [empty, first, second].into_iter());
        assert_eq!(found, Some(root.join("b").join(&file)));
        assert_eq!(find_in("tool", std::iter::empty()), None);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
