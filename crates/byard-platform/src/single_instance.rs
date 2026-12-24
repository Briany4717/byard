//! Single-instance argument forwarding (RFC-0073 §6).
//!
//! When an app declares URL schemes or file types, Linux launches a
//! second process with the clicked link or file path in its arguments. The
//! second process forwards those arguments to the already-running instance over
//! a local socket keyed by the app's bundle identifier and exits; the primary
//! instance turns them into [`byard_core::OpenItem`]s and delivers them to
//! `on open`.
//!
//! Windows currently starts an independent instance without forwarding.
//! On macOS, `LaunchServices` routes opened URLs and files directly to the
//! running application delegate (`macos_open`).

#[cfg(any(target_os = "linux", test))]
use std::io::Write;
#[cfg(any(unix, test))]
use std::io::{self, Read};

use byard_core::OpenItem;

/// Maximum number of arguments accepted in a single forwarded launch.
#[cfg(any(unix, test))]
const MAX_ARGS: usize = 4096;

/// Maximum byte length of a single forwarded argument (1 MiB).
#[cfg(any(unix, test))]
const MAX_ARG_BYTES: usize = 1024 * 1024;

/// Result of claiming the single-instance lock for an app identifier.
pub enum Claim {
    /// This process is the primary instance and owns the listener.
    Primary(InstanceLock),
    /// Another instance is already running; this process's arguments were
    /// forwarded to it and this process should exit.
    Forwarded,
}

/// Listener handle held by the primary instance until the event loop starts
/// accepting forwarded launches.
pub struct InstanceLock {
    #[cfg(unix)]
    listener: Option<std::os::unix::net::UnixListener>,
}

/// Starts delivering forwarded launches to the sink it is handed. What a host
/// stores instead of the [`InstanceLock`] itself, so that running the host does
/// not by itself reach the forwarding code: only the app that asked for
/// single-instance forwarding does.
pub(crate) type Forwarder = Box<dyn FnOnce(Box<dyn Fn(OpenItem) + Send>)>;

impl InstanceLock {
    /// Turns the lock into the [`Forwarder`] a host runs once its event loop
    /// exists.
    pub(crate) fn into_forwarder(self) -> Forwarder {
        Box::new(move |send| self.spawn_forwarder(send))
    }

    /// A no-op lock used when single-instance forwarding is handled by the OS
    /// (macOS) or not active for this launch.
    #[must_use]
    pub fn noop() -> Self {
        Self {
            #[cfg(unix)]
            listener: None,
        }
    }

    /// Spawns a background thread that reads forwarded arguments from incoming
    /// connections and passes each parsed [`OpenItem`] to `send`.
    #[cfg_attr(not(unix), allow(clippy::unused_self))]
    pub(crate) fn spawn_forwarder(self, send: impl Fn(OpenItem) + Send + 'static) {
        #[cfg(unix)]
        if let Some(listener) = self.listener {
            let _ = std::thread::Builder::new()
                .name("byard-single-instance".into())
                .spawn(move || {
                    for mut stream in listener.incoming().flatten() {
                        if let Ok(args) =
                            verified_args(&mut stream, byard_shared::peer_cred::verify_peer_uid)
                        {
                            for item in OpenItem::from_args(args) {
                                send(item);
                            }
                        }
                    }
                });
        }
        #[cfg(not(unix))]
        let _ = (self, send);
    }
}

#[cfg(unix)]
fn verified_args<R: Read>(
    stream: &mut R,
    verify: impl FnOnce(&R) -> io::Result<byard_shared::peer_cred::PeerIdentity>,
) -> io::Result<Vec<String>> {
    verify(stream)?;
    read_args(stream)
}

/// Claims the single-instance socket for `id` or forwards `args` to the running
/// primary instance.
///
/// On Linux this binds an abstract Unix domain socket (`byard/<id>`), which
/// the kernel cleans up automatically if the process exits or crashes. On macOS
/// `LaunchServices` already enforces single-instance delivery via the app
/// delegate, so this returns [`Claim::Primary`] with a no-op lock.
#[must_use]
pub fn claim(id: &str, args: &[String]) -> Claim {
    #[cfg(target_os = "linux")]
    {
        if let Ok(addr) = abstract_addr(id) {
            return claim_at_unix_addr(&addr, args);
        }
        Claim::Primary(InstanceLock::noop())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (id, args);
        Claim::Primary(InstanceLock::noop())
    }
}

#[cfg(target_os = "linux")]
fn abstract_addr(id: &str) -> io::Result<std::os::unix::net::SocketAddr> {
    use std::os::linux::net::SocketAddrExt as _;
    let name = format!("byard/{id}");
    std::os::unix::net::SocketAddr::from_abstract_name(name.as_bytes())
}

#[cfg(any(target_os = "linux", all(unix, test)))]
fn claim_at_unix_addr(addr: &std::os::unix::net::SocketAddr, args: &[String]) -> Claim {
    use std::os::unix::net::{UnixListener, UnixStream};

    if let Ok(mut stream) = UnixStream::connect_addr(addr)
        && byard_shared::peer_cred::verify_peer_uid(&stream).is_ok()
        && write_args(&mut stream, args).is_ok()
    {
        return Claim::Forwarded;
    }

    match UnixListener::bind_addr(addr) {
        Ok(listener) => Claim::Primary(InstanceLock {
            listener: Some(listener),
        }),
        Err(err) if err.kind() == io::ErrorKind::AddrInUse => {
            if let Ok(mut stream) = UnixStream::connect_addr(addr)
                && byard_shared::peer_cred::verify_peer_uid(&stream).is_ok()
                && write_args(&mut stream, args).is_ok()
            {
                return Claim::Forwarded;
            }
            Claim::Primary(InstanceLock::noop())
        }
        Err(_) => Claim::Primary(InstanceLock::noop()),
    }
}

/// Encodes `args` as a length-prefixed frame: `u32` count followed by
/// `(u32 len, utf8 bytes)` for each argument.
#[cfg(any(target_os = "linux", test))]
fn write_args(writer: &mut impl Write, args: &[String]) -> io::Result<()> {
    let count = args.len().min(MAX_ARGS);
    let count_u32 = u32::try_from(count).unwrap_or(u32::MAX);
    writer.write_all(&count_u32.to_le_bytes())?;
    for arg in &args[..count] {
        let bytes = arg.as_bytes();
        if bytes.len() > MAX_ARG_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "argument exceeds maximum length",
            ));
        }
        let len_u32 = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
        writer.write_all(&len_u32.to_le_bytes())?;
        writer.write_all(bytes)?;
    }
    writer.flush()
}

/// Reads a frame written by [`write_args`].
#[cfg(any(unix, test))]
fn read_args(reader: &mut impl Read) -> io::Result<Vec<String>> {
    let mut buf = [0u8; 4];
    reader.read_exact(&mut buf)?;
    let count = usize::try_from(u32::from_le_bytes(buf)).unwrap_or(usize::MAX);
    if count > MAX_ARGS {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "too many forwarded arguments",
        ));
    }
    let mut args = Vec::with_capacity(count);
    for _ in 0..count {
        reader.read_exact(&mut buf)?;
        let len = usize::try_from(u32::from_le_bytes(buf)).unwrap_or(usize::MAX);
        if len > MAX_ARG_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "forwarded argument exceeds maximum length",
            ));
        }
        let mut bytes = vec![0u8; len];
        reader.read_exact(&mut bytes)?;
        let text =
            String::from_utf8(bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        args.push(text);
    }
    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_rejected_peer_is_dropped_before_reading_even_the_length() {
        let mut bytes = Vec::new();
        write_args(&mut bytes, &[]).unwrap();
        let mut server = bytes.as_slice();
        let denied = verified_args(&mut server, |_| Err(io::ErrorKind::PermissionDenied.into()));
        assert_eq!(denied.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(server, bytes.as_slice());
    }

    #[test]
    fn args_frame_round_trips() {
        let args = vec![
            "myapp://open/1".to_string(),
            "/tmp/some file.html".to_string(),
            "--flag".to_string(),
        ];
        let mut wire = Vec::new();
        write_args(&mut wire, &args).unwrap();
        let decoded = read_args(&mut wire.as_slice()).unwrap();
        assert_eq!(decoded, args);

        let mut empty = Vec::new();
        write_args(&mut empty, &[]).unwrap();
        assert_eq!(
            read_args(&mut empty.as_slice()).unwrap(),
            Vec::<String>::new()
        );
    }

    #[cfg(unix)]
    #[test]
    fn second_instance_forwards_urls_and_files_to_primary() {
        let dir = std::env::temp_dir().join(format!("byard-si-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let sock_path = dir.join("instance.sock");
        let file_path = dir.join("note.txt");
        std::fs::write(&file_path, "hello").unwrap();

        let addr = std::os::unix::net::SocketAddr::from_pathname(&sock_path).unwrap();
        let Claim::Primary(lock) = claim_at_unix_addr(&addr, &[]) else {
            panic!("first process must be primary");
        };

        let (tx, rx) = std::sync::mpsc::channel();
        lock.spawn_forwarder(move |item| {
            let _ = tx.send(item);
        });

        let second_args = vec![
            "--verbose".to_string(),
            "myapp://inbox/42".to_string(),
            file_path.display().to_string(),
        ];
        assert!(matches!(
            claim_at_unix_addr(&addr, &second_args),
            Claim::Forwarded
        ));

        let first = rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("url item");
        let second = rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("file item");
        assert_eq!(first, OpenItem::url("myapp://inbox/42"));
        assert_eq!(second, OpenItem::path(file_path.display().to_string()));

        // A third launch also forwards to the same primary instance.
        assert!(matches!(
            claim_at_unix_addr(&addr, &["https://byard.dev".to_string()]),
            Claim::Forwarded
        ));
        let third = rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("third launch url");
        assert_eq!(third, OpenItem::url("https://byard.dev"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn abstract_socket_claim_forwards_to_primary() {
        let id = format!("byard-test-abstract-{}", std::process::id());
        let Claim::Primary(lock) = claim(&id, &[]) else {
            panic!("first process must be primary");
        };

        let (tx, rx) = std::sync::mpsc::channel();
        lock.spawn_forwarder(move |item| {
            let _ = tx.send(item);
        });

        let args = vec!["myapp://open/abstract".to_string()];
        assert!(matches!(claim(&id, &args), Claim::Forwarded));

        let item = rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("forwarded url over abstract socket");
        assert_eq!(item, OpenItem::url("myapp://open/abstract"));
    }
}
