//! Data directories in order of precedence and bounded reads of their files.
use std::io::Read as _;
use std::path::{Path, PathBuf};

pub fn data() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(home) = crate::paths::expand("$XDG_DATA_HOME", Path::new("")) {
        dirs.push(home);
    }
    let paths = std::env::var_os("XDG_DATA_DIRS")
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    for dir in std::env::split_paths(&paths).filter(|p| p.is_absolute()) {
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs
}

pub fn read(path: &Path, limit: u64) -> Option<Vec<u8>> {
    let path = path.canonicalize().ok()?;
    if !path.is_file() {
        return None;
    }
    let file = crate::paths::open::file(&path).ok()??;
    if file.metadata().ok()?.len() > limit {
        return None;
    }
    let mut bytes = Vec::new();
    (file.take(limit + 1).read_to_end(&mut bytes).ok()? as u64 <= limit).then_some(bytes)
}
