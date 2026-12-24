//! What the services that speak D-Bus share (RFC-0083 §10, §12): which bus,
//! when to look for one that is not there, and the calls all of them make.

use std::slice::Iter;
use std::sync::Arc;
use std::time::Duration;

use byard_dbus::{Connection, Error, Message, RETRIES, Value};
use tokio::task::spawn_blocking;

use crate::watch::{Watch, Watcher};
use crate::{ServiceError, paths};

/// The name, the object and the interface of the bus itself.
#[cfg(feature = "media")]
pub(crate) const DBUS: &str = "org.freedesktop.DBus";
#[cfg(feature = "media")]
pub(crate) const DBUS_PATH: &str = "/org/freedesktop/DBus";
pub(crate) const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
pub(crate) const OBJECT_MANAGER: &str = "org.freedesktop.DBus.ObjectManager";

/// Which bus a service is on.
pub(crate) enum Bus {
    Session,
    System,
    /// A bus of a test's own, and the one connection to it.
    #[cfg(test)]
    At(String, tokio::sync::Mutex<std::sync::Weak<Connection>>),
}

impl Bus {
    #[cfg(test)]
    pub fn at(address: impl Into<String>) -> Self {
        Self::At(address.into(), tokio::sync::Mutex::default())
    }

    /// The connection this program has to it, opened when there is none.
    pub async fn open(&self) -> Result<Arc<Connection>, Error> {
        match self {
            Self::Session => byard_dbus::session().await,
            Self::System => byard_dbus::system().await,
            #[cfg(test)]
            Self::At(address, open) => {
                let mut open = open.lock().await;
                if let Some(bus) = open.upgrade().filter(|bus| bus.is_open()) {
                    return Ok(bus);
                }
                let bus = Connection::open(address).await?;
                *open = Arc::downgrade(&bus);
                Ok(bus)
            }
        }
    }

    /// What tells that the bus may be there again, already listening when this
    /// returns. Nothing for a bus with no file.
    async fn door(&self) -> Option<Watch> {
        let file = match self {
            Self::Session => byard_dbus::session_socket(),
            Self::System => byard_dbus::system_socket(),
            #[cfg(test)]
            Self::At(address, _) => byard_dbus::socket_file(address),
        }?;
        let mut door = Watcher::watch();
        let armed = spawn_blocking(move || {
            let look = || paths::resolve(&file).map_err(|e| ServiceError::refused(e.to_string()));
            door.settle(look).is_ok().then_some(door)
        });
        armed.await.ok().flatten()
    }
}

/// When to look for a bus that was not there: soon and a few times, and then
/// each time it makes its file. In between nothing wakes.
pub(crate) struct Tries {
    waits: Iter<'static, Duration>,
    door: Option<Watch>,
}

impl Tries {
    pub fn new() -> Self {
        Self {
            waits: RETRIES.iter(),
            door: None,
        }
    }

    /// The bus was there and did what it was asked.
    pub fn found(&mut self) {
        *self = Self::new();
    }

    /// Ends when it is time to look again. `false` when it never will be: a bus
    /// with no file cannot be waited for.
    pub async fn again(&mut self, bus: &Bus) -> bool {
        if let Some(wait) = self.waits.next() {
            tokio::time::sleep(*wait).await;
            return true;
        }
        // The file may have been made before anybody looked, so once more after
        // looking, and a file that a bus left behind is no reason to try.
        let Some(door) = &self.door else {
            self.door = bus.door().await;
            return self.door.is_some();
        };
        door.changed().await;
        // The file is there before the bus listens at it.
        self.found();
        true
    }

    /// Whether only the file of the bus will wake it now.
    #[cfg(test)]
    pub const fn at_the_door(&self) -> bool {
        self.door.is_some()
    }
}

/// The first value of an answer.
fn only(answer: Message) -> Result<Value, Error> {
    let first = answer.body.into_iter().next();
    first.ok_or(Error::Invalid("the answer has no value"))
}

/// Lists all names currently registered on the bus.
#[cfg(feature = "media")]
pub(crate) async fn list_names(bus: &Connection) -> Result<Vec<String>, Error> {
    let reply = bus
        .call(Message::call(DBUS, DBUS_PATH, DBUS, "ListNames"))
        .await?;
    let items = only(reply)?
        .into_items()
        .ok_or(Error::Invalid("`ListNames` did not return an array"))?;
    Ok(items.into_iter().filter_map(Value::into_string).collect())
}

/// Returns the unique connection name owning `name`, or `Ok(None)` when no
/// connection owns it.
#[cfg(any(feature = "media", feature = "power"))]
pub(crate) async fn get_name_owner(bus: &Connection, name: &str) -> Result<Option<String>, Error> {
    let reply = match bus
        .call(Message::call(DBUS, DBUS_PATH, DBUS, "GetNameOwner").arg(name))
        .await
    {
        Ok(reply) => reply,
        Err(Error::Refused { name: err_name, .. })
            if err_name == "org.freedesktop.DBus.Error.NameHasNoOwner"
                || err_name == "org.freedesktop.DBus.Error.ServiceUnknown" =>
        {
            return Ok(None);
        }
        Err(err) => return Err(err),
    };
    let owner = only(reply)?
        .into_string()
        .ok_or(Error::Invalid("`GetNameOwner` did not return a string"))?;
    Ok(Some(owner))
}

/// Reads every property on `iface` of the object at `path` owned by `dest`.
pub(crate) async fn get_all(
    bus: &Connection,
    dest: &str,
    path: &str,
    iface: &str,
) -> Result<Value, Error> {
    let reply = bus
        .call(Message::call(dest, path, PROPERTIES, "GetAll").arg(iface))
        .await?;
    only(reply)
}

/// Reads one property on `iface` of the object at `path` owned by `dest`,
/// unwrapped from its variant.
pub(crate) async fn get_prop(
    bus: &Connection,
    dest: &str,
    path: &str,
    iface: &str,
    prop: &str,
) -> Result<Value, Error> {
    let reply = bus
        .call(
            Message::call(dest, path, PROPERTIES, "Get")
                .arg(iface)
                .arg(prop),
        )
        .await?;
    Ok(only(reply)?.into_plain())
}

/// Reads one property on `iface` of the object at `path` owned by `dest`,
/// unwrapped from its variant, using [`byard_dbus::PATIENCE`] for controller
/// action methods.
#[cfg(feature = "media")]
pub(crate) async fn get_prop_action(
    bus: &Connection,
    dest: &str,
    path: &str,
    iface: &str,
    prop: &str,
) -> Result<Value, Error> {
    let reply = call_action(
        bus,
        Message::call(dest, path, PROPERTIES, "Get")
            .arg(iface)
            .arg(prop),
    )
    .await?;
    Ok(only(reply)?.into_plain())
}

/// Sends a D-Bus call for a controller action with [`byard_dbus::PATIENCE`].
///
/// Controller action methods annotated with `#[byard(deadline = "2s")]` should
/// time out via the controller harness (`timed_out` per RFC-0083 §12) rather
/// than racing with [`byard_dbus::DEADLINE`] (2 s) into [`ServiceError::Refused`].
#[cfg(any(feature = "media", feature = "power"))]
pub(crate) async fn call_action(bus: &Connection, msg: Message) -> Result<Message, Error> {
    bus.call_within(msg, byard_dbus::PATIENCE).await
}

/// Sets one property of the object at `path` of `dest`.
pub(crate) async fn set_prop(
    bus: &Connection,
    dest: &str,
    path: &str,
    iface: &str,
    prop: &str,
    value: Value,
) -> Result<(), Error> {
    bus.call(
        Message::call(dest, path, PROPERTIES, "Set")
            .arg(iface)
            .arg(prop)
            .arg(value.into_variant()),
    )
    .await?;
    Ok(())
}

/// Whether what was asked is not running, or the bus is not.
pub(crate) fn is_missing_owner(err: &Error) -> bool {
    matches!(err, Error::NoBus(_) | Error::Closed(_))
        || matches!(
            err,
            Error::Refused { name, .. }
                if matches!(
                    name.as_str(),
                    "org.freedesktop.DBus.Error.ServiceUnknown"
                        | "org.freedesktop.DBus.Error.NameHasNoOwner"
                )
        )
}

/// What the refusal says, when it is one of who may do it.
pub(crate) fn denied_message(err: &Error) -> Option<String> {
    match err {
        Error::Refused { name, message }
            if name.contains("AccessDenied")
                || name.contains("AuthFailed")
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

/// Whether a call failed because its service, or its object, is not there.
fn is_gone(name: &str) -> bool {
    matches!(
        name,
        "org.freedesktop.DBus.Error.ServiceUnknown"
            | "org.freedesktop.DBus.Error.NameHasNoOwner"
            | "org.freedesktop.DBus.Error.UnknownObject"
    )
}

/// What a view is told when a call to `service` fails. `id` is what the call was
/// about, when it is one of many that come and go.
pub(crate) fn map_error(err: Error, service: &str, id: Option<&str>) -> ServiceError {
    if let Some(why) = denied_message(&err) {
        return ServiceError::denied(why);
    }
    let unavailable = || ServiceError::Unavailable {
        service: service.into(),
    };
    match err {
        Error::NoBus(_) | Error::Closed(_) => unavailable(),
        Error::Refused { name, .. } if is_gone(&name) => {
            id.map_or_else(unavailable, |id| ServiceError::Gone { id: id.into() })
        }
        Error::Refused { name, message } => {
            ServiceError::refused(if message.is_empty() { name } else { message })
        }
        Error::TimedOut => ServiceError::refused(format!("`{service}` did not answer in time")),
        other => ServiceError::refused(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifies_missing_owner_errors() {
        assert!(is_missing_owner(&Error::NoBus("gone".into())));
        assert!(is_missing_owner(&Error::Closed("closed".into())));
        assert!(is_missing_owner(&Error::Refused {
            name: "org.freedesktop.DBus.Error.ServiceUnknown".into(),
            message: String::new(),
        }));
        assert!(is_missing_owner(&Error::Refused {
            name: "org.freedesktop.DBus.Error.NameHasNoOwner".into(),
            message: String::new(),
        }));
        assert!(!is_missing_owner(&Error::TimedOut));
        assert!(!is_missing_owner(&Error::Refused {
            name: "org.freedesktop.DBus.Error.AccessDenied".into(),
            message: "no".into(),
        }));
    }

    #[test]
    fn identifies_denied_errors() {
        assert_eq!(
            denied_message(&Error::Refused {
                name: "org.freedesktop.DBus.Error.AccessDenied".into(),
                message: "policy refused".into(),
            }),
            Some("policy refused".into())
        );
        assert_eq!(
            denied_message(&Error::Refused {
                name: "org.freedesktop.DBus.Error.AccessDenied".into(),
                message: String::new(),
            }),
            Some("org.freedesktop.DBus.Error.AccessDenied".into())
        );
        assert_eq!(
            denied_message(&Error::Refused {
                name: "org.freedesktop.PolicyKit1.Error.NotAuthorized".into(),
                message: "not authorized".into(),
            }),
            Some("not authorized".into())
        );
        assert_eq!(
            denied_message(&Error::Refused {
                name: "org.freedesktop.NetworkManager.PermissionDenied".into(),
                message: "permission denied".into(),
            }),
            Some("permission denied".into())
        );
        assert_eq!(
            denied_message(&Error::Refused {
                name: "org.freedesktop.DBus.Error.ServiceUnknown".into(),
                message: String::new(),
            }),
            None
        );
        assert_eq!(denied_message(&Error::TimedOut), None);
    }

    #[test]
    fn maps_dbus_errors_to_service_errors() {
        assert_eq!(
            map_error(Error::NoBus("missing".into()), "NetworkManager", None),
            ServiceError::Unavailable {
                service: "NetworkManager".into(),
            }
        );
        assert_eq!(
            map_error(
                Error::Refused {
                    name: "org.freedesktop.DBus.Error.ServiceUnknown".into(),
                    message: String::new(),
                },
                "NetworkManager",
                None
            ),
            ServiceError::Unavailable {
                service: "NetworkManager".into(),
            }
        );
        assert_eq!(
            map_error(
                Error::Refused {
                    name: "org.freedesktop.DBus.Error.AccessDenied".into(),
                    message: "policy refused".into(),
                },
                "NetworkManager",
                None
            ),
            ServiceError::denied("policy refused")
        );
        assert_eq!(
            map_error(
                Error::Refused {
                    name: "org.freedesktop.NetworkManager.Settings.InvalidConnection".into(),
                    message: String::new(),
                },
                "NetworkManager",
                None
            ),
            ServiceError::Refused {
                reason: "org.freedesktop.NetworkManager.Settings.InvalidConnection".into(),
            }
        );
        assert_eq!(
            map_error(Error::TimedOut, "NetworkManager", None),
            ServiceError::refused("`NetworkManager` did not answer in time")
        );
        assert_eq!(
            map_error(Error::Busy, "NetworkManager", None),
            ServiceError::refused("the D-Bus bus is not reading what it is sent")
        );
    }
}
