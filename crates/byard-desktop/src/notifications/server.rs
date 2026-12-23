//! The server the other programs send their notifications to: the name on the
//! bus, the interface behind it, and what a view is told (RFC-0083 §6, §12).
//!
//! One task does it all, and only while somebody reads. What another program
//! calls is answered on the task of the connection, which changes the shelf
//! and wakes this one.

use std::hash::{BuildHasher as _, RandomState};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use byard_core::bridge::Stream;
use byard_dbus::{
    Answer, Ask, Connection, DEADLINE, Error, Event, Fault, Message, OwnedName, RETRIES, Request,
    Served, Subscription, Value,
};
use byard_project::desktop::NotificationsConfig;
use tokio::sync::Notify;
use tokio::task::{JoinSet, spawn_blocking};

use super::looks::{Looked, Looks};
use super::shelf::{Card, Closed, Reason, Row, Shelf};
use super::{Notification, message, text};
use crate::files::watch::{Watch, Watcher};
use crate::shared::{Say, Sources};
use crate::{ServiceError, ServiceState, ServiceStatus, paths};

/// The name on the bus and the interface, which are the same.
const NAME: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";

const DESCRIPTION: &str = r#"
<interface name="org.freedesktop.Notifications"><method name="GetCapabilities"><arg name="capabilities" type="as" direction="out"/></method><method name="Notify"><arg name="app_name" type="s" direction="in"/><arg name="replaces_id" type="u" direction="in"/><arg name="app_icon" type="s" direction="in"/><arg name="summary" type="s" direction="in"/><arg name="body" type="s" direction="in"/><arg name="actions" type="as" direction="in"/><arg name="hints" type="a{sv}" direction="in"/><arg name="expire_timeout" type="i" direction="in"/><arg name="id" type="u" direction="out"/></method><method name="CloseNotification"><arg name="id" type="u" direction="in"/></method><method name="GetServerInformation"><arg name="name" type="s" direction="out"/><arg name="vendor" type="s" direction="out"/><arg name="version" type="s" direction="out"/><arg name="spec_version" type="s" direction="out"/></method><signal name="NotificationClosed"><arg name="id" type="u"/><arg name="reason" type="u"/></signal><signal name="ActionInvoked"><arg name="id" type="u"/><arg name="action_key" type="s"/></signal><signal name="ActivationToken"><arg name="id" type="u"/><arg name="activation_token" type="s"/></signal><signal name="NotificationReplied"><arg name="id" type="u"/><arg name="text" type="s"/></signal></interface>
"#;

/// What the service does with a notification. `body-markup` is not here: a
/// program that asks sends plain text (RFC-0083 §6).
const CAPABILITIES: [&str; 5] = [
    "actions",
    "body",
    "icon-static",
    "inline-reply",
    "persistence",
];

/// How long another server has to say what it is called.
const NAMING: Duration = Duration::from_secs(1);

/// Which bus it is on.
enum Bus {
    Session,
    #[cfg(test)]
    At(String),
}

impl Bus {
    async fn open(&self) -> Result<Arc<Connection>, Error> {
        match self {
            Self::Session => byard_dbus::session().await,
            #[cfg(test)]
            Self::At(address) => Connection::open(address).await,
        }
    }

    /// What tells that the bus may be there again, already listening when this
    /// returns. Nothing for a bus with no file.
    async fn door(&self) -> Option<Watch> {
        let file = match self {
            Self::Session => byard_dbus::session_socket(),
            #[cfg(test)]
            Self::At(address) => byard_dbus::socket_file(address),
        }?;
        let mut door = Watcher::watch();
        let armed = spawn_blocking(move || {
            let look = || paths::resolve(&file).map_err(|e| ServiceError::refused(e.to_string()));
            door.settle(look).is_ok().then_some(door)
        });
        armed.await.ok().flatten()
    }
}

/// What the readers are told.
#[derive(PartialEq)]
pub(super) struct Said {
    status: Arc<ServiceStatus>,
    list: Arc<[Row]>,
}

/// What the connection's task and the service's own both touch. Nobody waits
/// while holding it.
struct Line {
    shelf: Shelf,
    /// Where the senders are, while they can be told anything.
    bus: Weak<Connection>,
}

impl Line {
    /// Tells everybody that these are over. Only their numbers go out, and more
    /// than one program may wait for the same: each that sent it.
    fn tell(&self, over: impl IntoIterator<Item = Closed>) {
        let Some(bus) = self.bus.upgrade() else {
            return;
        };
        for Closed { id, why } in over {
            let signal = Message::signal(PATH, NAME, "NotificationClosed");
            // A bus that takes nothing more is one that is gone.
            let _ = bus.send(signal.arg(id).arg(why as u32));
        }
    }
}

pub(super) struct Server {
    config: NotificationsConfig,
    /// What it is called for the programs that ask.
    name: String,
    bus: Bus,
    /// The activation token of the last press. Blocks.
    token: fn() -> Option<String>,
    line: Mutex<Line>,
    changed: Notify,
    said: Sources<(), Said>,
    /// Whether it waits for a bus that is not there.
    #[cfg(test)]
    waits: std::sync::atomic::AtomicBool,
}

impl Server {
    pub fn new(config: NotificationsConfig, app_id: &str) -> Self {
        Self::on(Bus::Session, config, app_id, byard_core::activation::take)
    }

    #[cfg(test)]
    pub fn private(
        config: NotificationsConfig,
        app_id: &str,
        address: String,
        token: fn() -> Option<String>,
    ) -> Self {
        Self::on(Bus::At(address), config, app_id, token)
    }

    fn on(
        bus: Bus,
        config: NotificationsConfig,
        app_id: &str,
        token: fn() -> Option<String>,
    ) -> Self {
        // Below half of what there is, so that it does not start over soon.
        let first = RandomState::new().hash_one(NAME) >> 33;
        let first = u32::try_from(first).unwrap_or_default();
        Self {
            name: app_id.into(),
            bus,
            token,
            line: Mutex::new(Line {
                shelf: Shelf::new(config, first),
                bus: Weak::new(),
            }),
            config,
            changed: Notify::new(),
            said: Sources::default(),
            #[cfg(test)]
            waits: std::sync::atomic::AtomicBool::default(),
        }
    }

    fn line(&self) -> MutexGuard<'_, Line> {
        self.line.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn follow(self: &Arc<Self>) -> crate::shared::Reader<Said> {
        self.said.follow((), |say| Arc::clone(self).run(say))
    }

    pub fn status(self: &Arc<Self>) -> impl Stream<Item = ServiceStatus> + use<> {
        self.follow().part(
            |said| Arc::clone(&said.status),
            |status| ServiceStatus::clone(status),
        )
    }

    pub fn list(self: &Arc<Self>) -> impl Stream<Item = Vec<Notification>> + use<> {
        self.follow().part(
            |said| Arc::clone(&said.list),
            |rows| rows.iter().map(Row::shown).collect(),
        )
    }

    #[cfg(test)]
    pub fn running(&self) -> usize {
        self.said.running()
    }

    #[cfg(test)]
    pub fn waits(&self) -> bool {
        self.waits.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn dismiss(&self, id: String) -> Result<(), ServiceError> {
        let mut line = self.line();
        let closed = number(&id).and_then(|id| line.shelf.close(id, Reason::Dismissed));
        if closed.is_none() {
            return Err(ServiceError::Gone { id });
        }
        line.tell(closed);
        self.changed.notify_one();
        Ok(())
    }

    #[allow(
        clippy::unnecessary_wraps,
        reason = "where the system shows them itself, it fails"
    )]
    pub fn dismiss_all(&self) -> Result<(), ServiceError> {
        let mut line = self.line();
        let closed = line.shelf.clear(Reason::Dismissed);
        line.tell(closed);
        self.changed.notify_one();
        Ok(())
    }

    pub fn hold(&self, id: String, on: bool) -> Result<(), ServiceError> {
        let is_there = number(&id).is_some_and(|id| self.line().shelf.hold(id, on, Instant::now()));
        if !is_there {
            return Err(ServiceError::Gone { id });
        }
        self.changed.notify_one();
        Ok(())
    }

    pub async fn invoke(&self, id: String, action: String) -> Result<(), ServiceError> {
        let Some((number, card, bus)) = self.find(&id) else {
            return Err(ServiceError::Gone { id });
        };
        if action == "default" {
            if !card.default {
                return Ok(());
            }
        } else if card.actions.iter().all(|known| known.id != action) {
            return Err(ServiceError::Gone { id: action });
        }
        if !is_there(&bus, &card.sender).await {
            return Err(ServiceError::Gone { id });
        }
        // The compositor gives one for a press that was just made, and a
        // program that has it may come to the front.
        let token = spawn_blocking(self.token).await.ok().flatten();
        let token = token.map(|token| ("ActivationToken", token));
        self.answer_sender(&bus, number, &card, token, ("ActionInvoked", action))
    }

    pub async fn reply(&self, id: String, text: String) -> Result<(), ServiceError> {
        let Some((number, card, bus)) = self.find(&id) else {
            return Err(ServiceError::Gone { id });
        };
        if card.reply.is_none() {
            return Err(ServiceError::refused("this one takes no answer"));
        }
        if !is_there(&bus, &card.sender).await {
            return Err(ServiceError::Gone { id });
        }
        self.answer_sender(&bus, number, &card, None, ("NotificationReplied", text))
    }

    /// The one a view calls `id`, as it is shown.
    fn find(&self, id: &str) -> Option<(u32, Arc<Card>, Arc<Connection>)> {
        let id = number(id)?;
        let line = self.line();
        let card = Arc::clone(line.shelf.card(id)?);
        Some((id, card, line.bus.upgrade()?))
    }

    /// Sends what a person did with a notification to the program it is of, and
    /// nobody else. Then it is over, unless its sender wants it to stay or has
    /// put another in its place.
    fn answer_sender(
        &self,
        bus: &Connection,
        id: u32,
        card: &Arc<Card>,
        before: Option<(&str, String)>,
        what: (&str, String),
    ) -> Result<(), ServiceError> {
        let mut line = self.line();
        for (signal, text) in before.into_iter().chain([what]) {
            let mut signal = Message::signal(PATH, NAME, signal).arg(id).arg(text);
            signal.destination = Some(card.sender.as_ref().into());
            bus.send(signal)
                .map_err(|why| ServiceError::refused(why.to_string()))?;
        }
        if !card.resident && line.shelf.is(id, card) {
            let closed = line.shelf.close(id, Reason::Dismissed);
            line.tell(closed);
            self.changed.notify_one();
        }
        Ok(())
    }

    /// Answers another program. On the task of the connection.
    fn respond(&self, request: Request<'_>) -> Answer {
        let (method, mut arguments) = match request.ask {
            Ask::Method(method, arguments) => (method, arguments),
            // It has none, which is an answer.
            Ask::GetAll => return Ok(vec![Value::record([])]),
            Ask::Get(_) | Ask::Set(..) => return Err(Fault::unknown()),
        };
        match method {
            "Notify" => {
                let at = chrono::Local::now().format("%Y-%m-%dT%H:%M:%S").to_string();
                let arrived = message::read(request.sender, arguments, at)?;
                let mut line = self.line();
                if line.bus.strong_count() == 0 {
                    // Between the last reader and giving the name up.
                    return Err(Fault::new(
                        "org.freedesktop.DBus.Error.ServiceUnknown",
                        "nobody shows notifications any more",
                    ));
                }
                let (id, over) = line.shelf.add(arrived, Instant::now());
                line.tell(over);
                self.changed.notify_one();
                Ok(vec![id.into()])
            }
            "CloseNotification" => {
                let (Some(Value::Uint32(id)), true) = (arguments.pop(), arguments.is_empty())
                else {
                    return Err(Fault::arguments("CloseNotification takes u"));
                };
                let mut line = self.line();
                let closed = line.shelf.close(id, Reason::Withdrawn);
                if closed.is_none() {
                    // "An empty D-Bus Error message", says the specification.
                    return Err(Fault::new(
                        "org.freedesktop.Notifications.Error.NotFound",
                        "",
                    ));
                }
                line.tell(closed);
                self.changed.notify_one();
                Ok(Vec::new())
            }
            "GetCapabilities" => Ok(vec![Value::texts(CAPABILITIES)]),
            "GetServerInformation" => Ok(vec![
                self.name.as_str().into(),
                "Byard".into(),
                env!("CARGO_PKG_VERSION").into(),
                "1.3".into(),
            ]),
            _ => Err(Fault::unknown()),
        }
    }

    /// Has the notifications for as long as somebody reads them, through a bus
    /// that ends and comes back.
    async fn run(self: Arc<Self>, say: Say<Said>) {
        self.say(
            &say,
            &Arc::new(ServiceStatus::plain(ServiceState::Starting)),
        );
        let mut waits = RETRIES.iter();
        let mut door = None;
        loop {
            let why = match self.bus.open().await {
                Ok(bus) => {
                    waits = RETRIES.iter();
                    door = None;
                    self.serve(&bus, &say).await
                }
                Err(why) => why,
            };
            self.say(&say, &Arc::new(missing(&why)));
            if let Some(wait) = waits.next() {
                tokio::time::sleep(*wait).await;
                continue;
            }
            // From here on it tries when the bus makes its file again. That may
            // have been before anybody looked, so once more after looking.
            let Some(there) = &door else {
                door = self.bus.door().await;
                if door.is_none() {
                    // A bus with no file cannot be waited for.
                    return;
                }
                continue;
            };
            #[cfg(test)]
            self.waits.store(true, std::sync::atomic::Ordering::Relaxed);
            there.changed().await;
            // The file is there before the bus listens at it.
            waits = RETRIES.iter();
            door = None;
        }
    }

    /// Is the server on `bus`, or in line for it, until the bus ends. Gives why
    /// it did.
    async fn serve(self: &Arc<Self>, bus: &Arc<Connection>, say: &Say<Said>) -> Error {
        let mut seat = match Seat::take(self, bus) {
            Ok(seat) => seat,
            Err(why) => return why,
        };
        let by = tokio::time::Instant::now() + DEADLINE;
        let mut status = Arc::new(ServiceStatus::plain(ServiceState::Starting));
        let mut refused = false;
        // The connection that has the name, when it is not this one.
        let mut other = None::<Arc<str>>;
        let mut jobs = JoinSet::new();
        let mut looking = false;
        loop {
            let next = {
                let mut line = self.line();
                let over = line.shelf.pass(Instant::now());
                line.tell(over);
                // One at a time: what comes meanwhile is the next one's.
                if !looking {
                    let looks = line.shelf.take_looks();
                    if !looks.is_empty() {
                        looking = true;
                        jobs.spawn_blocking(move || Found::Looks(look(looks)));
                    }
                }
                line.shelf.next()
            };
            self.say(say, &status);
            let pass = async {
                match next {
                    Some(at) => tokio::time::sleep_until(at.into()).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                who = seat.owner.next() => match who {
                    Err(why) => return why,
                    // Between one that has it and the next.
                    Ok(Event::Owner(None) | Event::Signal(_) | Event::Missed) => {}
                    Ok(Event::Owner(Some(_))) if refused => {}
                    Ok(Event::Owner(Some(who))) if *who == *bus.name() => {
                        other = None;
                        status = Arc::new(ServiceStatus::plain(ServiceState::Ready));
                    }
                    Ok(Event::Owner(Some(who))) => {
                        let mut line = self.line();
                        let over = line.shelf.clear(Reason::Undefined);
                        line.tell(over);
                        status = Arc::new(self.taken(None));
                        let bus = Arc::clone(bus);
                        other = Some(Arc::clone(&who));
                        jobs.spawn(async move {
                            let name = called(&bus, &who).await;
                            Found::Name(who, name)
                        });
                    }
                },
                now = seat.claim.next(), if !refused => if now.is_err() && bus.is_open() {
                    refused = true;
                    status = Arc::new(ServiceStatus {
                        state: ServiceState::Denied,
                        message: format!("the session bus does not let this program have `{NAME}`"),
                        owner: None,
                    });
                },
                Some(found) = jobs.join_next() => match found {
                    // One that has ended since is not the one there is.
                    Ok(Found::Name(who, name)) => if other.as_ref() == Some(&who) {
                        status = Arc::new(self.taken(name));
                    },
                    Ok(Found::Looks(found)) => {
                        looking = false;
                        let mut line = self.line();
                        for (arrival, looked) in found {
                            line.shelf.looked(arrival, looked);
                        }
                    }
                    Err(_) => looking = false,
                },
                () = self.changed.notified() => {}
                () = pass => {}
                () = tokio::time::sleep_until(by), if status.state == ServiceState::Starting => {
                    status = Arc::new(missing(&Error::TimedOut));
                }
            }
        }
    }

    /// Tells the readers how the service is and what there is.
    fn say(&self, say: &Say<Said>, status: &Arc<ServiceStatus>) {
        let list = self.line().shelf.rows();
        say.tell(Said {
            status: Arc::clone(status),
            list,
        });
    }

    fn taken(&self, owner: Option<String>) -> ServiceStatus {
        let who = owner.as_deref().unwrap_or("another program");
        let mut message = format!("{who} shows the notifications");
        if self.config.replace {
            message.push_str(", and does not let another take its place");
        }
        ServiceStatus {
            state: ServiceState::Taken,
            message,
            owner,
        }
    }
}

/// What the server has on a bus. It is let go in this order: those who sent
/// something are told while the name is still this program's, since that is how
/// they know who tells them.
struct Seat<'a> {
    _open: Open<'a>,
    owner: Subscription,
    claim: OwnedName,
    _interface: Served,
}

impl<'a> Seat<'a> {
    fn take(server: &'a Arc<Server>, bus: &Arc<Connection>) -> Result<Self, Error> {
        server.line().bus = Arc::downgrade(bus);
        let open = Open(server);
        let answering = Arc::clone(server);
        // Before the name, which the first notification comes right behind.
        let interface = bus.serve(PATH, NAME, DESCRIPTION, move |request| {
            answering.respond(request)
        })?;
        let owner = bus.watch(NAME)?;
        let claim = if server.config.replace {
            bus.own_replacing(NAME)?
        } else {
            bus.own(NAME)?
        };
        Ok(Self {
            _open: open,
            owner,
            claim,
            _interface: interface,
        })
    }
}

/// Puts them all away when the server stops, whatever stopped it.
struct Open<'a>(&'a Server);

impl Drop for Open<'_> {
    fn drop(&mut self) {
        let mut line = self.0.line();
        let over = line.shelf.clear(Reason::Undefined);
        line.tell(over);
        line.bus = Weak::new();
    }
}

fn missing(why: &Error) -> ServiceStatus {
    let message = match why {
        Error::NoBus(why) => format!("there is no session bus: {why}"),
        why => format!("the session bus is not there: {why}"),
    };
    ServiceStatus {
        state: ServiceState::Missing,
        message,
        owner: None,
    }
}

/// What was found out while nobody waited for it.
enum Found {
    /// What the server behind a connection is called.
    Name(Arc<str>, Option<String>),
    /// The pictures of what came, by arrival.
    Looks(Vec<(u64, Looked)>),
}

/// The number of a notification, from what a view calls it.
fn number(id: &str) -> Option<u32> {
    id.parse().ok()
}

fn look(all: Vec<(u64, Looks)>) -> Vec<(u64, Looked)> {
    let each = |(arrival, looks): (u64, Looks)| (arrival, looks.look());
    all.into_iter().map(each).collect()
}

fn ask_bus(method: &str, who: &str) -> Message {
    const BUS: &str = "org.freedesktop.DBus";
    Message::call(BUS, "/org/freedesktop/DBus", BUS, method).arg(who)
}

/// Whether the connection `who` is still there.
async fn is_there(bus: &Connection, who: &str) -> bool {
    let answer = bus.call(ask_bus("NameHasOwner", who)).await;
    let there = |answer: Message| answer.body.first().and_then(Value::as_bool);
    answer.ok().and_then(there).unwrap_or_default()
}

/// What the server behind the connection `who` is called: what it says, or the
/// name of its process.
async fn called(bus: &Connection, who: &str) -> Option<String> {
    const LONGEST: usize = 512;

    let ask = Message::call(who, PATH, NAME, "GetServerInformation");
    if let Ok(answer) = bus.call_within(ask, NAMING).await {
        let name = answer.body.first().and_then(Value::as_str);
        let name = text::line(name.unwrap_or_default(), LONGEST);
        if !name.is_empty() {
            return Some(name);
        }
    }
    let answer = bus.call(ask_bus("GetConnectionUnixProcessID", who));
    let process = answer.await.ok()?.body.first()?.as_int()?;
    let read = move || std::fs::read_to_string(format!("/proc/{process}/comm"));
    let name = spawn_blocking(read).await.ok()?.ok()?;
    Some(text::line(&name, LONGEST)).filter(|name| !name.is_empty())
}
