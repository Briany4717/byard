//! Peer credential verification for local IPC sockets (RFC-0076).

#[cfg(unix)]
use std::io;

/// Verified identity of a connected local peer process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PeerIdentity {
    /// Effective user ID of the peer.
    pub uid: u32,
    /// Effective group ID of the peer.
    pub gid: u32,
    /// Process ID of the peer, when the OS reports it (`SO_PEERCRED` on Linux).
    pub pid: Option<u32>,
}

/// Verifies that the peer connected to `stream` has the same effective UID as
/// the current process.
#[cfg(unix)]
#[allow(unsafe_code)]
pub fn verify_peer_uid(stream: &std::os::unix::net::UnixStream) -> io::Result<PeerIdentity> {
    use std::os::unix::io::AsRawFd as _;

    // SAFETY: `geteuid` is thread-safe and cannot fail.
    let expected_uid = unsafe { libc::geteuid() };
    let fd = stream.as_raw_fd();

    #[cfg(target_os = "linux")]
    {
        let mut cred = libc::ucred {
            pid: 0,
            uid: 0,
            gid: 0,
        };
        let mut len = libc::socklen_t::try_from(std::mem::size_of::<libc::ucred>())
            .map_err(|_| io::ErrorKind::InvalidData)?;
        // SAFETY: `fd` is a valid connected Unix socket and `cred` is properly
        // sized and aligned for `SO_PEERCRED`.
        let rc = unsafe {
            libc::getsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                (&raw mut cred).cast(),
                &raw mut len,
            )
        };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
        if cred.uid != expected_uid {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "peer UID does not match daemon UID",
            ));
        }
        let pid = u32::try_from(cred.pid).ok();
        Ok(PeerIdentity {
            uid: cred.uid,
            gid: cred.gid,
            pid,
        })
    }

    #[cfg(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly"
    ))]
    {
        let mut uid: libc::uid_t = 0;
        let mut group_id: libc::gid_t = 0;
        // SAFETY: `fd` is a valid connected Unix socket and `uid`/`group_id`
        // are valid stack pointers.
        let rc = unsafe { libc::getpeereid(fd, &raw mut uid, &raw mut group_id) };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
        if uid != expected_uid {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "peer UID does not match daemon UID",
            ));
        }
        Ok(PeerIdentity {
            uid,
            gid: group_id,
            pid: None,
        })
    }
    #[cfg(not(any(
        target_os = "linux",
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly"
    )))]
    {
        let _ = (fd, expected_uid);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "peer credential verification is unavailable",
        ))
    }
}
