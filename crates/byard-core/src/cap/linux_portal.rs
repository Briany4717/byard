//! A client of `org.freedesktop.portal.Notification` (RFC-0073 §5), over the
//! program's own session bus connection (RFC-0083 §10).

#![cfg(all(unix, not(target_os = "macos"), feature = "notifications"))]

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use byard_dbus::{Connection, Error, Event, Message, PATIENCE, Rule, Subscription, Value};
use tokio::sync::Mutex as AsyncMutex;
use tokio::task::JoinHandle;

use super::system::{Notification, SystemError};

/// Callback invoked when the user clicks a posted notification.
pub type ClickCallback = Arc<dyn Fn(String) + Send + Sync>;

const PORTAL: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const NOTIFICATIONS: &str = "org.freedesktop.portal.Notification";
const PERMISSIONS: &str = "org.freedesktop.impl.portal.PermissionStore";
const PERMISSIONS_PATH: &str = "/org/freedesktop/impl/portal/PermissionStore";

/// How many posted notifications are remembered, to say which was clicked.
const REMEMBERED: usize = 256;

/// The name of each posted notification on the desktop, and its `id` in the
/// app, the oldest first.
type Posted = Arc<Mutex<VecDeque<(String, String)>>>;

/// Posts notifications and hears their clicks. Nothing is connected until the
/// first one is posted.
pub(crate) struct PortalClient {
    app_id: String,
    on_click: ClickCallback,
    posted: Posted,
    listening: AsyncMutex<Option<Listening>>,
    next_id: AtomicU32,
}

/// The task that hears clicks, on one connection. It ends with the client.
struct Listening {
    bus: Arc<Connection>,
    task: JoinHandle<()>,
}

impl Drop for Listening {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl PortalClient {
    pub(crate) fn new(app_id: String, on_click: ClickCallback) -> Self {
        Self {
            app_id,
            on_click,
            posted: Posted::default(),
            listening: AsyncMutex::new(None),
            next_id: AtomicU32::new(1),
        }
    }

    /// Posts `notification`, checking the desktop's permissions first on every
    /// call.
    pub(crate) async fn notify(&self, notification: Notification) -> Result<(), SystemError> {
        let bus = byard_dbus::session().await.map_err(|why| match why {
            Error::NoBus(_) => SystemError::unsupported(why.to_string()),
            _ => SystemError::failed(why.to_string()),
        })?;
        self.notify_on(&bus, notification).await
    }

    async fn notify_on(
        &self,
        bus: &Arc<Connection>,
        notification: Notification,
    ) -> Result<(), SystemError> {
        self.listen_on(bus).await?;
        self.check_permission(bus).await?;

        let id = notification.id.unwrap_or_default();
        let name = if id.is_empty() {
            let nth = self.next_id.fetch_add(1, Ordering::Relaxed);
            format!("byard-notification-{nth}")
        } else {
            String::from(&*id)
        };
        let mut fields = vec![
            ("title", Value::from(notification.title)),
            ("default-action", "default".into()),
            ("default-action-target", Value::from(&*id)),
        ];
        if let Some(body) = notification.body.filter(|body| !body.is_empty()) {
            fields.push(("body", body.into()));
        }
        let post = Message::call(PORTAL, PORTAL_PATH, NOTIFICATIONS, "AddNotification")
            .arg(&*name)
            .arg(Value::record(fields));

        // Remembered before it is posted: its click can come before the
        // answer does.
        remember(&self.posted, name, id);
        match bus.call_within(post, PATIENCE).await {
            Ok(_) => Ok(()),
            Err(Error::Refused { name, message }) if is_denied_error(&name) => {
                Err(SystemError::denied(message))
            }
            Err(why) => Err(SystemError::failed(format!(
                "the notification was not posted: {why}"
            ))),
        }
    }

    /// Hears clicks on `bus`, which is another connection than the last time
    /// when the session's bus has gone and come back.
    async fn listen_on(&self, bus: &Arc<Connection>) -> Result<(), SystemError> {
        let mut listening = self.listening.lock().await;
        if listening
            .as_ref()
            .is_some_and(|listening| Arc::ptr_eq(&listening.bus, bus))
        {
            return Ok(());
        }
        let clicks = bus
            .subscribe(
                Rule::new(NOTIFICATIONS, "ActionInvoked")
                    .sender(PORTAL)
                    .path(PORTAL_PATH),
            )
            .map_err(|why| SystemError::failed(why.to_string()))?;
        let task = hear_clicks(clicks, Arc::clone(&self.posted), Arc::clone(&self.on_click));
        *listening = Some(Listening {
            bus: Arc::clone(bus),
            task: tokio::spawn(task),
        });
        Ok(())
    }

    /// Says `denied` when the desktop has a refusal for this app. A store that
    /// is absent or has no entry leaves it to the portal.
    async fn check_permission(&self, bus: &Connection) -> Result<(), SystemError> {
        let question = Message::call(PERMISSIONS, PERMISSIONS_PATH, PERMISSIONS, "Lookup")
            .arg("notifications")
            .arg("notification");
        let Ok(answer) = bus.call_within(question, PATIENCE).await else {
            return Ok(());
        };
        if answer
            .body
            .first()
            .is_some_and(|table| is_permission_denied(table, &self.app_id))
        {
            return Err(SystemError::denied("notification permission was denied"));
        }
        Ok(())
    }
}

/// Calls `on_click` with the app's `id` of each notification that is clicked,
/// for as long as the bus is there.
async fn hear_clicks(mut clicks: Subscription, posted: Posted, on_click: ClickCallback) {
    while let Ok(event) = clicks.next().await {
        let Event::Signal(signal) = event else {
            continue;
        };
        let Some(name) = signal.body.first().and_then(Value::as_str) else {
            continue;
        };
        // One posted by an earlier run of the app is not remembered: its `id`
        // is what comes back as the target of its action.
        let id = forget(&posted, name).unwrap_or_else(|| {
            let target = signal.body.get(2).and_then(Value::items);
            let target = target
                .and_then(|target| target.first())
                .and_then(Value::as_str);
            target.unwrap_or(name).into()
        });
        on_click(id);
    }
}

fn remember(posted: &Posted, name: String, id: String) {
    let mut posted = posted.lock().unwrap_or_else(PoisonError::into_inner);
    // Posting the same name again replaces the notification.
    posted.retain(|(known, _)| *known != name);
    if posted.len() == REMEMBERED {
        posted.pop_front();
    }
    posted.push_back((name, id));
}

fn forget(posted: &Posted, name: &str) -> Option<String> {
    let mut posted = posted.lock().unwrap_or_else(PoisonError::into_inner);
    let at = posted.iter().position(|(known, _)| known == name)?;
    posted.remove(at).map(|(_, id)| id)
}

fn is_denied_error(name: &str) -> bool {
    name == "org.freedesktop.portal.Error.NotAllowed"
        || name == "org.freedesktop.DBus.Error.AccessDenied"
}

/// Whether the permission table `table`, of type `a{sas}`, refuses `app_id`.
/// The entry of an empty name is for the apps the desktop cannot name.
fn is_permission_denied(table: &Value, app_id: &str) -> bool {
    let entry = table.get(app_id).or_else(|| table.get(""));
    let says = |answer: &str| {
        let answers = entry.and_then(Value::items).unwrap_or_default();
        answers.iter().any(|given| given.as_str() == Some(answer))
    };
    says("no") && !says("yes")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cap::system::SystemErrorKind;
    use byard_dbus::testing::PrivateBus;
    use byard_dbus::{Ask, Fault, OwnedName, Ownership, Served};
    use tokio::sync::mpsc;

    /// A desktop: the portal and the permission store, on a connection of
    /// their own.
    struct Desktop {
        bus: Arc<Connection>,
        permission: Arc<Mutex<&'static str>>,
        posted: mpsc::UnboundedReceiver<(String, Value)>,
        _served: [Served; 2],
        _names: [OwnedName; 2],
    }

    impl Desktop {
        async fn start(address: &str) -> Self {
            let bus = Connection::open(address).await.unwrap();
            let permission = Arc::new(Mutex::new("yes"));
            let given = Arc::clone(&permission);
            let store = bus.serve(PERMISSIONS_PATH, PERMISSIONS, "", move |request| {
                assert!(matches!(request.ask, Ask::Method("Lookup", _)));
                let given = *given.lock().unwrap();
                let entry = ("com.example.app".into(), Value::texts([given]));
                Ok(vec![
                    Value::dict("s", "as", vec![entry]),
                    Value::Byte(0).into_variant(),
                ])
            });
            let (post, posted) = mpsc::unbounded_channel();
            let portal = bus.serve(PORTAL_PATH, NOTIFICATIONS, "", move |request| {
                let Ask::Method("AddNotification", arguments) = request.ask else {
                    return Err(Fault::unknown());
                };
                let mut arguments = arguments.into_iter();
                let name = arguments.next().and_then(Value::into_string).unwrap();
                if name == "refused" {
                    let name = "org.freedesktop.portal.Error.NotAllowed";
                    return Err(Fault::new(name, "not this one"));
                }
                post.send((name, arguments.next().unwrap())).unwrap();
                Ok(Vec::new())
            });
            let mut names = [bus.own(PERMISSIONS).unwrap(), bus.own(PORTAL).unwrap()];
            for name in &mut names {
                assert_eq!(name.next().await.unwrap(), Ownership::Owned);
            }
            Self {
                bus,
                permission,
                posted,
                _served: [store.unwrap(), portal.unwrap()],
                _names: names,
            }
        }

        /// A person clicks the notification called `name`.
        fn click(&self, app: &Connection, name: &str, target: &str) {
            let click = Message {
                destination: Some(app.name().into()),
                ..Message::signal(PORTAL_PATH, NOTIFICATIONS, "ActionInvoked")
            };
            let target = Value::array("v", vec![Value::from(target).into_variant()]);
            let click = click.arg(name).arg("default").arg(target);
            self.bus.send(click).unwrap();
        }
    }

    fn client() -> (PortalClient, mpsc::UnboundedReceiver<String>) {
        let (click, clicked) = mpsc::unbounded_channel();
        let on_click = Arc::new(move |id| click.send(id).unwrap());
        (
            PortalClient::new("com.example.app".into(), on_click),
            clicked,
        )
    }

    fn notification(title: &str, id: Option<&str>) -> Notification {
        Notification {
            title: title.into(),
            body: Some("Ready".into()),
            id: id.map(Into::into),
        }
    }

    /// Runs a test, which has to end by itself long before this gives up.
    fn block_on(test: impl Future<Output = ()>) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let limit = std::time::Duration::from_secs(60);
                let ended = tokio::time::timeout(limit, test).await;
                assert!(ended.is_ok(), "the test still waits after {limit:?}");
            });
    }

    #[test]
    fn dbus_portal_posts_notification_handles_denial_and_delivers_click() {
        block_on(async {
            let Some(private) = PrivateBus::start() else {
                return;
            };
            let mut desktop = Desktop::start(&private.address()).await;
            let bus = Connection::open(&private.address()).await.unwrap();
            let (client, mut clicked) = client();

            let build = notification("Build done", Some("build-42"));
            client.notify_on(&bus, build).await.unwrap();
            let (name, fields) = desktop.posted.recv().await.unwrap();
            assert_eq!(name, "build-42");
            for (field, text) in [
                ("title", "Build done"),
                ("body", "Ready"),
                ("default-action", "default"),
                ("default-action-target", "build-42"),
            ] {
                assert_eq!(fields.get(field).and_then(Value::as_str), Some(text));
            }
            desktop.click(&bus, "build-42", "build-42");
            assert_eq!(clicked.recv().await.unwrap(), "build-42");

            // One without an `id` has a name of its own, and its click says
            // that it had none.
            client
                .notify_on(&bus, notification("A", None))
                .await
                .unwrap();
            let (name, _) = desktop.posted.recv().await.unwrap();
            assert_eq!(name, "byard-notification-1");
            desktop.click(&bus, &name, "");
            assert_eq!(clicked.recv().await.unwrap(), "");

            // One an earlier run posted.
            desktop.click(&bus, "byard-notification-7", "old");
            assert_eq!(clicked.recv().await.unwrap(), "old");

            *desktop.permission.lock().unwrap() = "no";
            let denied = client.notify_on(&bus, notification("Blocked", None)).await;
            assert_eq!(denied.unwrap_err().kind, SystemErrorKind::Denied);
            *desktop.permission.lock().unwrap() = "yes";
            let refused = notification("Blocked", Some("refused"));
            let denied = client.notify_on(&bus, refused).await.unwrap_err();
            assert_eq!(denied.kind, SystemErrorKind::Denied);
            assert!(desktop.posted.try_recv().is_err(), "nothing was posted");
        });
    }

    /// Only the portal says what was clicked: any program can send the app a
    /// signal that looks the same.
    #[test]
    fn a_click_that_is_not_the_portals_is_not_heard() {
        block_on(async {
            let Some(private) = PrivateBus::start() else {
                return;
            };
            let desktop = Desktop::start(&private.address()).await;
            let bus = Connection::open(&private.address()).await.unwrap();
            let other = Connection::open(&private.address()).await.unwrap();
            let (client, mut clicked) = client();
            let build = notification("Build done", Some("build-42"));
            client.notify_on(&bus, build).await.unwrap();

            let lie = Message {
                destination: Some(bus.name().into()),
                ..Message::signal(PORTAL_PATH, NOTIFICATIONS, "ActionInvoked")
            };
            other.send(lie.arg("lie").arg("default")).unwrap();
            // Answered once the bus has passed the lie on.
            let id = Message::call(
                "org.freedesktop.DBus",
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                "GetId",
            );
            other.call(id).await.unwrap();
            desktop.click(&bus, "build-42", "build-42");
            assert_eq!(clicked.recv().await.unwrap(), "build-42");
        });
    }

    /// The session's bus and its portal end and start again, and the app goes
    /// on without knowing.
    #[test]
    fn notifications_go_on_after_the_bus_came_back() {
        block_on(async {
            let Some(mut private) = PrivateBus::start() else {
                return;
            };
            let (client, mut clicked) = client();
            for id in ["first", "second"] {
                let mut desktop = Desktop::start(&private.address()).await;
                let bus = Connection::open(&private.address()).await.unwrap();
                client
                    .notify_on(&bus, notification("Hello", Some(id)))
                    .await
                    .unwrap();
                assert_eq!(desktop.posted.recv().await.unwrap().0, id);
                desktop.click(&bus, id, id);
                assert_eq!(clicked.recv().await.unwrap(), id);
                private.restart();
            }
        });
    }

    #[test]
    fn dbus_session_bus_connects_and_queries_permission_store_when_available() {
        block_on(async {
            let Ok(bus) = byard_dbus::session().await else {
                return;
            };
            let client = PortalClient::new("com.example.byard.test".into(), Arc::new(|_| {}));
            client.listen_on(&bus).await.unwrap();
            // PermissionStore may allow, have no entry, or deny, but must not
            // fail with a wire or protocol error.
            if let Err(err) = client.check_permission(&bus).await {
                assert_eq!(err.kind, SystemErrorKind::Denied);
            }
            assert!(bus.is_open());
        });
    }

    #[test]
    fn a_table_refuses_by_name_and_then_in_general() {
        let table = |entries: &[(&str, &[&str])]| {
            let entries = entries
                .iter()
                .map(|(app, says)| ((*app).into(), Value::texts(says.iter().copied())))
                .collect();
            Value::dict("s", "as", entries)
        };
        let denied = |entries: &[(&str, &[&str])]| is_permission_denied(&table(entries), "app");
        assert!(!denied(&[]));
        assert!(denied(&[("app", &["no"])]));
        assert!(denied(&[("", &["no"])]));
        assert!(!denied(&[("", &["no"]), ("app", &["yes"])]));
        assert!(!denied(&[("other", &["no"])]));
        assert!(!denied(&[("app", &["no", "yes"])]));
    }

    #[test]
    fn the_oldest_notification_is_forgotten_first() {
        let posted = Posted::default();
        for nth in 0..=REMEMBERED {
            remember(&posted, nth.to_string(), format!("id {nth}"));
        }
        assert_eq!(forget(&posted, "0"), None);
        assert_eq!(forget(&posted, "1").as_deref(), Some("id 1"));
        assert_eq!(forget(&posted, "1"), None);
    }
}
