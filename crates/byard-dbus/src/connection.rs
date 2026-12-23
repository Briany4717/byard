//! A connection to a bus, and what can be asked of it.

use std::future::Future;
use std::io::ErrorKind;
use std::sync::Arc;
use std::time::Duration;

use tokio::net::UnixStream;
use tokio::sync::oneshot;
use tokio::time::timeout;

use crate::error::Error;
use crate::inbox::{Event, Inbox, Note, Ownership};
use crate::incoming::Incoming;
use crate::message::{Kind, Limits, Message};
use crate::names;
use crate::rule::{BUS, Rule};
use crate::tables::{Shared, bus_call};
use crate::value::Value;
use crate::{address, auth};

/// How long a call waits for its answer, when it does not say.
pub const DEADLINE: Duration = Duration::from_secs(2);

/// How long to wait for a program the bus may have to start first, or for one
/// that asks a person.
pub const PATIENCE: Duration = Duration::from_secs(25);

/// When to look for a bus again after it has gone.
pub const RETRIES: [Duration; 3] = [
    Duration::from_millis(250),
    Duration::from_secs(1),
    Duration::from_secs(4),
];

const ALLOW_REPLACEMENT: u32 = 1;
const REPLACE_EXISTING: u32 = 2;
pub(crate) const DO_NOT_QUEUE: u32 = 4;

/// The methods of the bus that change what it does for this connection. The
/// connection calls them itself and keeps count, so they are not for a user:
/// a rule added behind its back would never be removed, and `BecomeMonitor`
/// would hand this program what others say to each other.
const RESERVED: [&str; 6] = [
    "AddMatch",
    "BecomeMonitor",
    "Hello",
    "ReleaseName",
    "RemoveMatch",
    "RequestName",
];

/// A connection to a bus.
///
/// It is shared (`Arc`), and lives while somebody has it, a [`Subscription`],
/// an [`OwnedName`] or a [`Served`](crate::Served). One task on the runtime it
/// was opened on reads and writes its socket, and sleeps until there is
/// something to read or write.
///
/// When the bus goes it ends and stays ended: everything waited for says
/// [`Error::Closed`]. A new connection has another name, no rules and no
/// memory of what the bus said, so making one is left to whoever knows what to
/// read again. [`session`](crate::session) gives one that works.
#[derive(Debug)]
pub struct Connection {
    pub(crate) shared: Arc<Shared>,
    name: String,
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.shared.lock().unused = true;
        self.shared.work.notify_one();
    }
}

impl Connection {
    /// Connects to the bus at `address`, or to the first that lets it in when
    /// there are several, as in `DBUS_SESSION_BUS_ADDRESS`.
    ///
    /// Has to be called on a tokio runtime with its I/O and its clock on.
    ///
    /// # Errors
    ///
    /// [`Error::NoBus`] when none can be used, [`Error::TimedOut`] when one
    /// does not answer.
    pub async fn open(address: &str) -> Result<Arc<Self>, Error> {
        timeout(DEADLINE, Self::connect(address))
            .await
            .map_err(|_| Error::TimedOut)?
    }

    async fn connect(addresses: &str) -> Result<Arc<Self>, Error> {
        let mut last = String::from("no address says where it is");
        for one in addresses.split(';').filter(|one| !one.is_empty()) {
            match Self::enter(one).await {
                Ok(stream) => return Self::start(stream).await,
                Err(why) => last = why,
            }
        }
        Err(Error::NoBus(last))
    }

    async fn enter(address: &str) -> Result<UnixStream, String> {
        let socket = address::socket(address)?;
        let stream = UnixStream::connect(&socket)
            .await
            .map_err(|why| format!("{}: {why}", socket.display()))?;
        auth::authenticate(&stream).await?;
        Ok(stream)
    }

    async fn start(stream: UnixStream) -> Result<Arc<Self>, Error> {
        let shared = Arc::<Shared>::default();
        // Made before the bus has given it a name, so that the task ends if
        // the bus never does.
        let mut connection = Self {
            shared: Arc::clone(&shared),
            name: String::new(),
        };
        tokio::spawn(run(stream, shared));
        let mut answer = connection.ask(bus_call("Hello"), DEADLINE).await?;
        let name = answer.body.pop().and_then(Value::into_string);
        connection.name = name.ok_or_else(|| Error::NoBus("it gave no name".into()))?;
        Ok(Arc::new(connection))
    }

    /// The name the bus gave this connection, `:1.42`.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Whether the bus is still there.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.shared.lock().is_open()
    }

    /// Calls a method and gives its answer, after [`DEADLINE`] at most.
    ///
    /// ```no_run
    /// # #[cfg(all(unix, not(target_os = "macos")))]
    /// # async fn example() -> Result<(), byard_dbus::Error> {
    /// use byard_dbus::Message;
    ///
    /// let bus = byard_dbus::session().await?;
    /// let answer = bus
    ///     .call(
    ///         Message::call(
    ///             "org.freedesktop.portal.Desktop",
    ///             "/org/freedesktop/portal/desktop",
    ///             "org.freedesktop.portal.Settings",
    ///             "Read",
    ///         )
    ///         .arg("org.freedesktop.appearance")
    ///         .arg("color-scheme"),
    ///     )
    ///     .await?;
    /// println!("{:?}", answer.body);
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// [`Error::Refused`] with the other side's error, [`Error::TimedOut`]
    /// when it says nothing, [`Error::Closed`] when the bus goes, and
    /// [`Error::Invalid`] for a message that cannot be sent or a method of the
    /// bus that the connection calls itself (`AddMatch`, `RequestName` and the
    /// like, and `BecomeMonitor`).
    pub fn call(&self, message: Message) -> impl Future<Output = Result<Message, Error>> + Send {
        self.call_within(message, DEADLINE)
    }

    /// As [`call`](Self::call), waiting for the answer as long as `deadline`:
    /// [`PATIENCE`] for a program that has to be started, or that asks a
    /// person.
    ///
    /// # Errors
    ///
    /// As [`call`](Self::call).
    pub async fn call_within(
        &self,
        message: Message,
        deadline: Duration,
    ) -> Result<Message, Error> {
        let member = message.member.as_deref().unwrap_or_default();
        match message.destination.as_deref() {
            // The bus would take it for one of its own, whatever it is.
            None => Err(Error::Invalid("a call does not say who it is for")),
            Some(BUS) if RESERVED.contains(&member) => Err(Error::Invalid(
                "the connection calls this method of the bus itself",
            )),
            Some(_) if message.kind != Kind::Call => Err(Error::Invalid("this is not a call")),
            Some(_) => self.ask(message, deadline).await,
        }
    }

    async fn ask(&self, message: Message, deadline: Duration) -> Result<Message, Error> {
        /// Stops waiting, also when the caller does.
        struct Wait<'a>(&'a Shared, u32);
        impl Drop for Wait<'_> {
            fn drop(&mut self) {
                self.0.forget(self.1);
            }
        }

        let (caller, answer) = oneshot::channel();
        let serial = self.shared.call(message, caller)?;
        let _wait = Wait(&self.shared, serial);
        match timeout(deadline, answer).await {
            Ok(Ok(answer)) => answer,
            // The other end is only dropped with an answer in it.
            Ok(Err(_)) | Err(_) => Err(Error::TimedOut),
        }
    }

    /// Sends a signal, or a call whose answer does not matter.
    ///
    /// # Errors
    ///
    /// [`Error::Closed`] when the bus has gone, [`Error::Invalid`] for a
    /// message that cannot be sent, [`Error::Busy`] when the bus reads
    /// nothing.
    pub fn send(&self, mut message: Message) -> Result<(), Error> {
        match (message.kind, message.destination.as_deref()) {
            (_, Some(BUS)) | (Kind::Call, None) => {
                return Err(Error::Invalid("the bus is called, and not sent to"));
            }
            (Kind::Call | Kind::Signal, _) => message.no_reply = true,
            _ => return Err(Error::Invalid("only a served interface answers")),
        }
        self.shared.send(&mut message)
    }

    /// Listens to the signals `rule` asks for.
    ///
    /// From here on none is missed: a value asked for after this is never
    /// older than the last signal before it. Two subscriptions with the same
    /// rule are one for the bus.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] when a name in the rule is not one,
    /// [`Error::Closed`] when the bus has gone.
    pub fn subscribe(self: &Arc<Self>, rule: Rule) -> Result<Subscription, Error> {
        let name = rule.owned_sender().map(String::from);
        self.listen(Some(rule), name)
    }

    /// Follows who has `name`: every [`Event`] is an [`Event::Owner`], the
    /// first with who has it now. For the names that start alike, subscribe to
    /// the bus's `NameOwnerChanged` with [`Rule::first_in`].
    ///
    /// # Errors
    ///
    /// As [`subscribe`](Self::subscribe).
    pub fn watch(self: &Arc<Self>, name: &str) -> Result<Subscription, Error> {
        if !names::is_bus(name) {
            return Err(Error::Invalid("what is to be watched is not a name"));
        }
        self.listen(None, Some(name.into()))
    }

    fn listen(
        self: &Arc<Self>,
        rule: Option<Rule>,
        name: Option<String>,
    ) -> Result<Subscription, Error> {
        let inbox = Arc::<Inbox>::default();
        let id = self.shared.listen(rule, name, Arc::clone(&inbox))?;
        Ok(Subscription {
            bus: Arc::clone(self),
            id,
            inbox,
        })
    }

    /// Asks for `name`, and to be next if another program has it.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] when it is not a name a program may have, or this
    /// connection has asked for it already.
    pub fn own(self: &Arc<Self>, name: &str) -> Result<OwnedName, Error> {
        self.claim(name, 0)
    }

    /// As [`own`](Self::own), and takes the name from a program that has it
    /// and [allows it](Self::own_replaceable).
    ///
    /// # Errors
    ///
    /// As [`own`](Self::own).
    pub fn own_replacing(self: &Arc<Self>, name: &str) -> Result<OwnedName, Error> {
        self.claim(name, REPLACE_EXISTING)
    }

    /// As [`own`](Self::own), and lets a program that asks take it.
    ///
    /// # Errors
    ///
    /// As [`own`](Self::own).
    pub fn own_replaceable(self: &Arc<Self>, name: &str) -> Result<OwnedName, Error> {
        self.claim(name, ALLOW_REPLACEMENT)
    }

    /// As [`own`](Self::own), without waiting: a name that another program has
    /// is [`Ownership::Refused`].
    ///
    /// # Errors
    ///
    /// As [`own`](Self::own).
    pub fn own_now(self: &Arc<Self>, name: &str) -> Result<OwnedName, Error> {
        self.claim(name, DO_NOT_QUEUE)
    }

    fn claim(self: &Arc<Self>, name: &str, flags: u32) -> Result<OwnedName, Error> {
        if !names::is_bus(name) || name.starts_with(':') || name == BUS {
            return Err(Error::Invalid("this is not a name a program may have"));
        }
        let inbox = Arc::<Inbox>::default();
        self.shared.claim(name, flags, Arc::clone(&inbox))?;
        Ok(OwnedName {
            bus: Arc::clone(self),
            name: name.into(),
            inbox,
        })
    }
}

/// Signals being listened to, and who sends them. Dropping it stops.
#[must_use = "nothing is heard once this is dropped"]
#[derive(Debug)]
pub struct Subscription {
    bus: Arc<Connection>,
    id: u64,
    inbox: Arc<Inbox>,
}

impl Subscription {
    /// The connection it listens on.
    #[must_use]
    pub fn bus(&self) -> &Arc<Connection> {
        &self.bus
    }

    /// The next thing that happened, once it does. Nothing is lost when this
    /// is dropped before it answers.
    ///
    /// # Errors
    ///
    /// [`Error::Closed`] when nothing more will come: the bus went, or it
    /// refused the rule.
    pub async fn next(&mut self) -> Result<Event, Error> {
        loop {
            if let Note::Event(event) = self.inbox.next().await? {
                return Ok(event);
            }
        }
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        self.bus.shared.unlisten(self.id);
    }
}

/// A name this program asked for. Dropping it gives the name up.
#[must_use = "the name is given up once this is dropped"]
#[derive(Debug)]
pub struct OwnedName {
    bus: Arc<Connection>,
    name: String,
    inbox: Arc<Inbox>,
}

impl OwnedName {
    /// Where the name stands: first when the bus answers, and then each time
    /// it changes. Whether another program has it, and which, is what
    /// [`Connection::watch`] says.
    ///
    /// # Errors
    ///
    /// [`Error::Closed`] when nothing more will come: the bus went, or it does
    /// not let this program have the name.
    pub async fn next(&mut self) -> Result<Ownership, Error> {
        loop {
            if let Note::Ownership(now) = self.inbox.next().await? {
                return Ok(now);
            }
        }
    }
}

impl Drop for OwnedName {
    fn drop(&mut self) {
        self.bus.shared.unclaim(&self.name);
    }
}

/// The task of a connection: the only one that touches its socket.
async fn run(stream: UnixStream, shared: Arc<Shared>) {
    /// Ends the connection also when the task is dropped, with its runtime.
    struct End(Arc<Shared>);
    impl Drop for End {
        fn drop(&mut self) {
            self.0.end("the runtime of the D-Bus connection has ended");
        }
    }

    let end = End(shared);
    let why = carry(&stream, &end.0).await;
    end.0.end(&why);
}

/// Carries messages both ways until that cannot go on, and says why.
async fn carry(stream: &UnixStream, shared: &Shared) -> String {
    let mut incoming = Incoming::new(Limits::CONNECTION);
    let mut outbox = Vec::new();
    let mut sent = 0;
    loop {
        // Asked before the outbox is taken, which then has the last there is.
        let unused = shared.lock().unused;
        // Until there is nothing more, or the bus takes no more: a wait below
        // is told once that there is something, however much there is.
        loop {
            if sent == outbox.len() {
                shared.outbox(&mut outbox);
                sent = 0;
                if outbox.is_empty() {
                    break;
                }
            }
            match stream.try_write(&outbox[sent..]) {
                Ok(count) => sent += count,
                Err(why) if why.kind() == ErrorKind::WouldBlock => break,
                Err(why) => return format!("the D-Bus bus is gone: {why}"),
            }
        }
        if unused {
            // A bus that does not take the rest at once is not waited for.
            return "nobody uses the D-Bus connection".into();
        }
        // A bus that never stops talking does not keep the thread from others.
        tokio::task::coop::consume_budget().await;
        tokio::select! {
            ready = stream.readable() => {
                match ready.and_then(|()| stream.try_read(incoming.room())) {
                    Ok(0) => return "the D-Bus bus closed the connection".into(),
                    Ok(count) => incoming.filled(count),
                    Err(why) if why.kind() == ErrorKind::WouldBlock => continue,
                    Err(why) => return format!("the D-Bus bus is gone: {why}"),
                }
                loop {
                    match incoming.take(|message| shared.wants(message)) {
                        Ok(Some(taken)) => shared.arrived(taken),
                        Ok(None) => break,
                        Err(why) => {
                            return format!("the D-Bus bus sent what is not a message: {why}");
                        }
                    }
                }
            }
            ready = stream.writable(), if sent < outbox.len() => {
                if let Err(why) = ready {
                    return format!("the D-Bus bus is gone: {why}");
                }
            }
            () = shared.work.notified() => {}
        }
    }
}
