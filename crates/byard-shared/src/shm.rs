//! Single-Writer, Multi-Reader (SWMR) shared memory helpers and atomic writes.

use std::fs::{File, OpenOptions};
use std::io::{self, Write as _};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use memmap2::Mmap;

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Atomically writes `bytes` to `path` via a sibling temporary file (`0o600`
/// on Unix), `sync_all`, and rename.
///
/// Readers that already hold an open file descriptor or `mmap` continue to see
/// the previous inode untouched until they reopen `path`.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }

    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("byard");
    let tmp_path = path.with_file_name(format!(".{file_name}.tmp.{pid}.{seq}"));

    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }

    let written = {
        // Closed before the rename, which Windows refuses for an open file.
        let mut file = opts.open(&tmp_path)?;
        file.write_all(bytes).and_then(|()| file.sync_all())
    };
    if let Err(err) = written {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(err) = std::fs::rename(&tmp_path, path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }
    Ok(())
}

/// Immutable bytes. Only kernel-sealed files can be mapped directly.
/// For ordinary files, keep a private snapshot even if another writer
/// overwrites or truncates the file after it has been validated.
#[derive(Debug)]
pub struct ReadOnlySegment {
    mmap: Mmap,
}

impl ReadOnlySegment {
    /// Reads a local snapshot, refusing special files and oversized segments.
    pub fn open(path: &Path) -> io::Result<Self> {
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
        }
        Self::from_file(&options.open(path)?)
    }

    /// Reads from offset zero without changing the caller's file position.
    #[cfg_attr(target_os = "linux", allow(unsafe_code))]
    pub fn from_file(file: &File) -> io::Result<Self> {
        let meta = file.metadata()?;
        if !meta.is_file() || meta.len() == 0 || meta.len() > 256 * 1024 * 1024 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        #[cfg(target_os = "linux")]
        {
            use std::os::fd::AsRawFd as _;
            let required = libc::F_SEAL_WRITE | libc::F_SEAL_SHRINK | libc::F_SEAL_GROW;
            // SAFETY: the descriptor is borrowed for the duration of fcntl.
            let seals = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GET_SEALS) };
            if seals >= 0 && seals & required == required {
                // SAFETY: kernel seals are irreversible and prevent both
                // changes to the bytes and changes to the mapping's length.
                return Ok(Self {
                    mmap: unsafe { Mmap::map(file)? },
                });
            }
        }
        let len = usize::try_from(meta.len()).map_err(|_| io::ErrorKind::InvalidData)?;
        let mut snapshot = memmap2::MmapMut::map_anon(len)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::FileExt as _;
            file.read_exact_at(&mut snapshot, 0)?;
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::FileExt as _;
            let mut offset = 0;
            while offset < len {
                let n = file.seek_read(&mut snapshot[offset..], offset as u64)?;
                if n == 0 {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
                offset += n;
            }
        }
        #[cfg(not(any(unix, windows)))]
        {
            use std::io::{Read as _, Seek as _};
            let mut reader = file.try_clone()?;
            reader.rewind()?;
            reader.read_exact(&mut snapshot)?;
        }
        Ok(Self {
            mmap: snapshot.make_read_only()?,
        })
    }

    /// Returns the mapped bytes as an immutable slice.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.mmap
    }

    /// Returns the mapped byte length.
    #[must_use]
    pub fn len(&self) -> usize {
        self.mmap.len()
    }

    /// Returns `true` if the segment is zero bytes long.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.mmap.is_empty()
    }
}

/// Creates a kernel-sealed read-only `memfd` containing `bytes` on Linux.
///
/// Applies `F_SEAL_WRITE | F_SEAL_SHRINK | F_SEAL_GROW | F_SEAL_SEAL` so no
/// process can alter or resize the segment after creation.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
pub fn create_sealed_memfd(name: &str, bytes: &[u8]) -> io::Result<File> {
    use std::ffi::CString;
    use std::os::unix::io::FromRawFd as _;

    let cname = CString::new(name)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "memfd name contains NUL byte"))?;
    let flags = libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING;
    // SAFETY: `cname` is a valid NUL-terminated string; `memfd_create` returns
    // a new owned fd or -1 on failure.
    let fd = unsafe { libc::syscall(libc::SYS_memfd_create, cname.as_ptr(), flags) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    #[allow(clippy::cast_possible_truncation)]
    let raw_fd = fd as std::os::unix::io::RawFd;
    // SAFETY: `raw_fd` was just returned by `memfd_create` and is uniquely owned.
    let mut file = unsafe { File::from_raw_fd(raw_fd) };
    file.write_all(bytes)?;
    file.flush()?;

    let seals = libc::F_SEAL_WRITE | libc::F_SEAL_SHRINK | libc::F_SEAL_GROW | libc::F_SEAL_SEAL;
    // SAFETY: `raw_fd` is a valid `memfd` descriptor with `MFD_ALLOW_SEALING`.
    let rc = unsafe { libc::fcntl(raw_fd, libc::F_ADD_SEALS, seals) };
    if rc < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncation_after_open_cannot_change_the_snapshot() {
        let path = std::env::temp_dir().join(format!("byard-segment-{}", std::process::id()));
        write_atomic(&path, b"first").unwrap();
        let segment = ReadOnlySegment::open(&path).unwrap();
        std::fs::write(&path, b"x").unwrap();
        assert_eq!(segment.as_bytes(), b"first");
        std::fs::remove_file(path).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn sealed_segments_read_from_the_start() {
        let file = create_sealed_memfd("byard-test", b"sealed").unwrap();
        assert_eq!(
            ReadOnlySegment::from_file(&file).unwrap().as_bytes(),
            b"sealed"
        );
    }
}
