//! Where the programs Iris starts are.

use std::path::{Path, PathBuf};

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
