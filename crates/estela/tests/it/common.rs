//! What the tests share: a folder of their own, and a window whose picture is taken.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use byard::{ByardError, Shot};
use estela::Parts;

/// One at a time: a software GPU has no room for two windows.
static TURN: Mutex<()> = Mutex::new(());

/// Waits for this test's turn at the GPU.
pub fn turn() -> MutexGuard<'static, ()> {
    TURN.lock().unwrap_or_else(PoisonError::into_inner)
}

/// An empty folder for the test `name`.
pub fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("estela-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The state with `key` open, one of what one can start from.
pub fn open(name: &str, key: &str) -> Parts {
    let parts = Parts::new(scratch(name));
    parts
        .studio
        .change(|i| i.show(estela::samples::make(key), None));
    parts
}

/// Takes the picture `name` of the window over `parts` as `plan` says. It goes to
/// `ESTELA_SHOTS` when that is set, to look at. Says whether there was a GPU to take it.
pub fn shot(parts: &Parts, name: &str, plan: &Shot) -> bool {
    shot_at(parts, name, (1440, 860), plan)
}

/// [`shot`] of a window `size` large.
pub fn shot_at(parts: &Parts, name: &str, size: (u32, u32), plan: &Shot) -> bool {
    let _turn = turn();
    let folder = std::env::var_os("ESTELA_SHOTS").map_or_else(
        || Path::new(env!("CARGO_TARGET_TMPDIR")).to_path_buf(),
        PathBuf::from,
    );
    let png = folder.join(format!("{name}.png"));
    let done = estela::with(parts).size(size.0, size.1).shot(&png, plan);
    if let Err(ByardError::Platform(says)) = &done {
        if says.starts_with("no GPU") {
            println!("skipped: {says}");
            return false;
        }
    }
    done.unwrap();
    true
}
