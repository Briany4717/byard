//! Shared helpers for talking to system D-Bus services on Linux.

use std::ffi::{OsStr, OsString};
use std::mem::MaybeUninit;
use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::Duration;

use byard_dbus::{Connection, Error as DbusError, Message, Value};
use rustix::fs::inotify::{self, CreateFlags, ReadFlags, WatchFlags};
use tokio::io::unix::AsyncFd;
use tokio::sync::Mutex;

use crate::ServiceError;

pub(crate) const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
pub(crate) const OBJECT_MANAGER: &str = "org.freedesktop.DBus.ObjectManager";

const DEFAULT_SYSTEM_SOCKET: &str = "/var/run/dbus/system_bus_socket";
const FALLBACK_WAIT: Duration = Duration::from_secs(4);

/// A handle to either the shared system bus or a test bus address.
pub(crate) struct BusHandle {
    address: Option<Arc<str>>,
    cached: Mutex<Weak<Connection>>,
}

impl Default for BusHandle {
    fn default() -> Self {
        Self {
            address: None,
            cached: Mutex::new(Weak::new()),
        }
    }
}

impl BusHandle {
    #[cfg(test)]
    pub(crate) fn on_address(address: impl Into<Arc<str>>) -> Self {
        Self {
            address: Some(address.into()),
            cached: Mutex::new(Weak::new()),
        }
    }

    pub(crate) async fn open(&self) -> Result<Arc<Connection>, DbusError> {
        let Some(address) = &self.address else {
            return byard_dbus::system().await;
        };
        let mut slot = self.cached.lock().await;
        if let Some(open) = slot.upgrade().filter(|bus| bus.is_open()) {
            return Ok(open);
        }
        let bus = Connection::open(address).await?;
        *slot = Arc::downgrade(&bus);
        Ok(bus)
    }

    /// Waits without polling for the bus socket (or its missing parent
    /// directory) to appear via inotify.
    pub(crate) async fn wait_for_bus(&self) {
        let Some(socket) = socket_path(self.address.as_deref()) else {
            tokio::time::sleep(FALLBACK_WAIT).await;
            return;
        };
        if !wait_for_path(&socket).await {
            tokio::time::sleep(FALLBACK_WAIT).await;
        }
    }
}

pub(crate) async fn get_all(
    bus: &Connection,
    dest: &str,
    path: &str,
    iface: &str,
) -> Result<Value, DbusError> {
    let answer = bus
        .call(Message::call(dest, path, PROPERTIES, "GetAll").arg(iface))
        .await?;
    answer
        .body
        .into_iter()
        .next()
        .ok_or(DbusError::Invalid("empty GetAll reply"))
}

pub(crate) async fn get_prop(
    bus: &Connection,
    dest: &str,
    path: &str,
    iface: &str,
    prop: &str,
) -> Result<Value, DbusError> {
    let answer = bus
        .call(
            Message::call(dest, path, PROPERTIES, "Get")
                .arg(iface)
                .arg(prop),
        )
        .await?;
    answer
        .body
        .into_iter()
        .next()
        .map(Value::into_plain)
        .ok_or(DbusError::Invalid("empty Get reply"))
}

pub(crate) async fn set_prop(
    bus: &Connection,
    dest: &str,
    path: &str,
    iface: &str,
    prop: &str,
    value: Value,
) -> Result<(), DbusError> {
    bus.call(
        Message::call(dest, path, PROPERTIES, "Set")
            .arg(iface)
            .arg(prop)
            .arg(value.into_variant()),
    )
    .await?;
    Ok(())
}

pub(crate) fn is_missing_owner(err: &DbusError) -> bool {
    matches!(err, DbusError::NoBus(_) | DbusError::Closed(_))
        || matches!(
            err,
            DbusError::Refused { name, .. }
                if matches!(
                    name.as_str(),
                    "org.freedesktop.DBus.Error.ServiceUnknown"
                        | "org.freedesktop.DBus.Error.NameHasNoOwner"
                )
        )
}

pub(crate) fn denied_message(err: &DbusError) -> Option<String> {
    match err {
        DbusError::Refused { name, message }
            if name.contains("AccessDenied")
                || name.contains("NotAuthorized")
                || name.contains("PermissionDenied") =>
        {
            Some(if message.is_empty() {
                name.as_str().into()
            } else {
                message.as_str().into()
            })
        }
        _ => None,
    }
}

pub(crate) fn map_error(service: &str, err: DbusError) -> ServiceError {
    if let Some(what) = denied_message(&err) {
        return ServiceError::denied(what);
    }
    match err {
        DbusError::NoBus(_) | DbusError::Closed(_) => ServiceError::Unavailable {
            service: service.into(),
        },
        DbusError::Refused { name, .. }
            if matches!(
                name.as_str(),
                "org.freedesktop.DBus.Error.ServiceUnknown"
                    | "org.freedesktop.DBus.Error.NameHasNoOwner"
            ) =>
        {
            ServiceError::Unavailable {
                service: service.into(),
            }
        }
        DbusError::Refused { name, message } => {
            let reason = if message.is_empty() { name } else { message };
            ServiceError::Refused { reason }
        }
        DbusError::TimedOut => ServiceError::refused(format!("`{service}` did not answer in time")),
        other => ServiceError::refused(format!("{other}")),
    }
}

fn socket_path(address: Option<&str>) -> Option<PathBuf> {
    if let Some(addr) = address {
        return parse_unix_path(addr);
    }
    match std::env::var("DBUS_SYSTEM_BUS_ADDRESS") {
        Ok(addr) if !addr.is_empty() => parse_unix_path(&addr),
        _ => Some(PathBuf::from(DEFAULT_SYSTEM_SOCKET)),
    }
}

fn parse_unix_path(addresses: &str) -> Option<PathBuf> {
    for one in addresses.split(';').filter(|s| !s.is_empty()) {
        let Some(pairs) = one.strip_prefix("unix:") else {
            continue;
        };
        for pair in pairs.split(',') {
            let Some(("path", value)) = pair.split_once('=') else {
                continue;
            };
            let bytes = unescape(value)?;
            if !bytes.is_empty() {
                return Some(OsString::from_vec(bytes).into());
            }
        }
    }
    None
}

fn unescape(value: &str) -> Option<Vec<u8>> {
    let mut bytes = value.bytes();
    let mut out = Vec::with_capacity(value.len());
    while let Some(byte) = bytes.next() {
        out.push(match byte {
            b'%' => {
                let mut digit = || char::from(bytes.next()?).to_digit(16);
                u8::try_from(digit()? * 16 + digit()?).ok()?
            }
            b if b.is_ascii_alphanumeric() || b"-_/.\\*".contains(&b) => b,
            _ => return None,
        });
    }
    Some(out)
}

async fn wait_for_path(target: &Path) -> bool {
    loop {
        if target.exists() {
            return true;
        }
        let Some((dir, name)) = watch_target(target) else {
            return false;
        };
        if !watch_entry(&dir, &name, target).await {
            return false;
        }
    }
}

/// Finds the deepest existing ancestor of `target` and the child name inside
/// it that must appear next on the way to `target`.
fn watch_target(target: &Path) -> Option<(PathBuf, OsString)> {
    let mut child = target;
    while let Some(parent) = child.parent() {
        if parent.as_os_str().is_empty() {
            return None;
        }
        if parent.is_dir() {
            let name = child.file_name()?.into();
            return Some((parent.into(), name));
        }
        child = parent;
    }
    None
}

async fn watch_entry(dir: &Path, name: &OsStr, target: &Path) -> bool {
    let Ok(fd) = inotify::init(CreateFlags::NONBLOCK | CreateFlags::CLOEXEC) else {
        return false;
    };
    let Ok(fd) = AsyncFd::new(fd) else {
        return false;
    };
    let flags =
        WatchFlags::CREATE | WatchFlags::MOVED_TO | WatchFlags::ONLYDIR | WatchFlags::DONT_FOLLOW;
    if inotify::add_watch(fd.get_ref(), dir, flags).is_err() {
        return false;
    }
    // Re-check after arming the watch so a creation right before add_watch is not missed.
    if target.exists() || dir.join(name).exists() {
        return true;
    }
    let want = name.as_bytes();
    let mut space = [MaybeUninit::uninit(); 4096];
    loop {
        let Ok(mut ready) = fd.readable().await else {
            return false;
        };
        let mut events = inotify::Reader::new(fd.get_ref(), &mut space);
        loop {
            match events.next() {
                Ok(event) => {
                    let what = event.events();
                    if what.contains(ReadFlags::QUEUE_OVERFLOW) {
                        return true;
                    }
                    if what.contains(ReadFlags::IGNORED) {
                        return target.exists() || dir.join(name).exists();
                    }
                    if event.file_name().map(std::ffi::CStr::to_bytes) == Some(want) {
                        return true;
                    }
                }
                Err(rustix::io::Errno::INTR) => {}
                Err(rustix::io::Errno::AGAIN) => {
                    ready.clear_ready();
                    break;
                }
                Err(_) => return false,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_unix_socket_paths() {
        assert_eq!(
            socket_path(Some("unix:path=/run/dbus/system_bus_socket")),
            Some(PathBuf::from("/run/dbus/system_bus_socket"))
        );
        assert_eq!(
            socket_path(Some("unix:guid=abcd,path=/tmp/my%20bus")),
            Some(PathBuf::from("/tmp/my bus"))
        );
        assert_eq!(
            socket_path(Some("tcp:host=127.0.0.1;unix:path=/tmp/second")),
            Some(PathBuf::from("/tmp/second"))
        );
        assert_eq!(socket_path(Some("unix:abstract=/tmp/foo")), None);
        assert_eq!(socket_path(Some("tcp:host=127.0.0.1,port=1234")), None);
    }

    #[test]
    fn identifies_missing_owner_errors() {
        assert!(is_missing_owner(&DbusError::NoBus("gone".into())));
        assert!(is_missing_owner(&DbusError::Closed("closed".into())));
        assert!(is_missing_owner(&DbusError::Refused {
            name: "org.freedesktop.DBus.Error.ServiceUnknown".into(),
            message: String::new(),
        }));
        assert!(is_missing_owner(&DbusError::Refused {
            name: "org.freedesktop.DBus.Error.NameHasNoOwner".into(),
            message: String::new(),
        }));
        assert!(!is_missing_owner(&DbusError::TimedOut));
        assert!(!is_missing_owner(&DbusError::Refused {
            name: "org.freedesktop.DBus.Error.AccessDenied".into(),
            message: "no".into(),
        }));
    }

    #[test]
    fn identifies_denied_errors() {
        assert_eq!(
            denied_message(&DbusError::Refused {
                name: "org.freedesktop.DBus.Error.AccessDenied".into(),
                message: "policy refused".into(),
            }),
            Some("policy refused".into())
        );
        assert_eq!(
            denied_message(&DbusError::Refused {
                name: "org.freedesktop.DBus.Error.AccessDenied".into(),
                message: String::new(),
            }),
            Some("org.freedesktop.DBus.Error.AccessDenied".into())
        );
        assert_eq!(
            denied_message(&DbusError::Refused {
                name: "org.freedesktop.PolicyKit1.Error.NotAuthorized".into(),
                message: "not authorized".into(),
            }),
            Some("not authorized".into())
        );
        assert_eq!(
            denied_message(&DbusError::Refused {
                name: "org.freedesktop.NetworkManager.PermissionDenied".into(),
                message: "permission denied".into(),
            }),
            Some("permission denied".into())
        );
        assert_eq!(
            denied_message(&DbusError::Refused {
                name: "org.freedesktop.DBus.Error.ServiceUnknown".into(),
                message: String::new(),
            }),
            None
        );
        assert_eq!(denied_message(&DbusError::TimedOut), None);
    }

    #[test]
    fn maps_dbus_errors_to_service_errors() {
        assert_eq!(
            map_error("NetworkManager", DbusError::NoBus("missing".into())),
            ServiceError::Unavailable {
                service: "NetworkManager".into(),
            }
        );
        assert_eq!(
            map_error(
                "NetworkManager",
                DbusError::Refused {
                    name: "org.freedesktop.DBus.Error.ServiceUnknown".into(),
                    message: String::new(),
                }
            ),
            ServiceError::Unavailable {
                service: "NetworkManager".into(),
            }
        );
        assert_eq!(
            map_error(
                "NetworkManager",
                DbusError::Refused {
                    name: "org.freedesktop.DBus.Error.AccessDenied".into(),
                    message: "policy refused".into(),
                }
            ),
            ServiceError::denied("policy refused")
        );
        assert_eq!(
            map_error(
                "NetworkManager",
                DbusError::Refused {
                    name: "org.freedesktop.NetworkManager.Settings.InvalidConnection".into(),
                    message: String::new(),
                }
            ),
            ServiceError::Refused {
                reason: "org.freedesktop.NetworkManager.Settings.InvalidConnection".into(),
            }
        );
        assert_eq!(
            map_error("NetworkManager", DbusError::TimedOut),
            ServiceError::refused("`NetworkManager` did not answer in time")
        );
        assert_eq!(
            map_error("NetworkManager", DbusError::Busy),
            ServiceError::refused("the D-Bus bus is not reading what it is sent")
        );
    }
}
