//! User cache and private runtime directory resolution (RFC-0076).

use std::io;
use std::path::{Path, PathBuf};

/// Returns the user cache directory used for passive disk caches
/// (`PipelineCache`, `FontIndex`).
///
/// Honors `BYARD_CACHE_DIR` when set to a non-empty path; otherwise resolves
/// the platform cache directory via `directories::ProjectDirs`.
#[must_use]
pub fn cache_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("BYARD_CACHE_DIR")
        && !dir.is_empty()
    {
        return Some(PathBuf::from(dir));
    }
    directories::ProjectDirs::from("dev", "byard", "byard").map(|d| d.cache_dir().to_path_buf())
}

/// Resolves and secures the per-user private runtime directory for `byardd`
/// sockets and shared memory segments.
///
/// Honors `BYARD_RUNTIME_DIR` when set, otherwise `$XDG_RUNTIME_DIR/byard`
/// on Linux or `$TMPDIR/byard-<uid>` on other Unix systems. On Unix, enforces
/// `0o700` permissions and verifies that the directory is owned by the current
/// effective UID.
pub fn runtime_dir() -> io::Result<PathBuf> {
    let base = if let Some(dir) = std::env::var_os("BYARD_RUNTIME_DIR")
        && !dir.is_empty()
    {
        PathBuf::from(dir)
    } else if let Some(xdg) = std::env::var_os("XDG_RUNTIME_DIR")
        && !xdg.is_empty()
    {
        PathBuf::from(xdg).join("byard")
    } else {
        default_runtime_subdir()
    };

    ensure_private_dir(&base)?;
    Ok(base)
}

/// Returns the default Unix domain socket path for `byardd`.
pub fn daemon_socket_path() -> io::Result<PathBuf> {
    Ok(runtime_dir()?.join("byardd.sock"))
}

fn default_runtime_subdir() -> PathBuf {
    #[cfg(unix)]
    {
        let uid = current_euid();
        std::env::temp_dir().join(format!("byard-{uid}"))
    }
    #[cfg(not(unix))]
    {
        std::env::temp_dir().join("byard-runtime")
    }
}

#[cfg(unix)]
#[allow(unsafe_code)]
pub(crate) fn current_euid() -> u32 {
    // SAFETY: `geteuid` is thread-safe, takes no pointers, and cannot fail.
    unsafe { libc::geteuid() }
}

/// Creates `dir` if needed and verifies private ownership and `0o700` mode on
/// Unix.
pub fn ensure_private_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, PermissionsExt as _};

        if !dir.exists() {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)?;
        }
        let meta = std::fs::symlink_metadata(dir)?;
        if !meta.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "runtime path exists and is not a directory",
            ));
        }
        let expected_uid = current_euid();
        if meta.uid() != expected_uid {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "runtime directory is not owned by the current user",
            ));
        }
        let mode = meta.permissions().mode() & 0o777;
        if mode & 0o077 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "runtime directory must be private (0700)",
            ));
        }
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "private runtime directories are unsupported on this platform",
        ))
    }
    #[cfg(unix)]
    Ok(())
}
