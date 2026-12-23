//! What a connection keeps track of, shared by its task and its users.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::{Notify, oneshot};

use crate::error::Error;
use crate::inbox::{Event, Inbox, Note, Ownership};
use crate::incoming::Taken;
use crate::message::{Kind, Message};
use crate::rule::{BUS, BUS_PATH, Rule};
use crate::serve::Object;
use crate::value::Value;
use crate::wire::Order;

/// How many bytes may wait for a bus that does not read them.
const MOST_WAITING: usize = 1 << 24;

/// Who waits for the answer to a call.
enum Asker {
    /// Somebody who called.
    Caller(oneshot::Sender<Result<Message, Error>>),
    /// The rule it asked the bus for.
    Rule(String),
    /// The name whose owner it asked for.
    Owner(String),
    /// The name it asked to have, by the number of the request: one that was
    /// given up and asked for again is another.
    Name(u64),
}

/// A name whose owner somebody has to know.
struct Followed {
    name: String,
    users: usize,
    /// Whether the bus has said who has it.
    known: bool,
    owner: Option<Arc<str>>,
}

/// Somebody who listens.
struct Listener {
    id: u64,
    /// The signals it wants, with the rule as the bus knows it.
    rule: Option<(Rule, String)>,
    /// The name it is told the owner of.
    name: Option<String>,
    inbox: Arc<Inbox>,
}

/// A name this program asked for.
struct Claim {
    id: u64,
    name: String,
    /// Whether the bus has answered. What it says before is about a request
    /// that is over.
    answered: bool,
    /// Whether it stays in line when it loses the name.
    waits: bool,
    inbox: Arc<Inbox>,
}

#[derive(Default)]
pub(crate) struct Tables {
    /// What is to be sent, one message after another.
    outbox: Vec<u8>,
    serial: u32,
    asked: Vec<(u32, Asker)>,
    /// The rules the bus was asked for, and how many use each.
    rules: Vec<(String, usize)>,
    names: Vec<Followed>,
    listeners: Vec<Listener>,
    claims: Vec<Claim>,
    pub(crate) objects: Vec<Object>,
    last_id: u64,
    /// Whether nobody uses the connection any more.
    pub(crate) unused: bool,
    /// Why the connection is over.
    over: Option<Arc<str>>,
}

#[derive(Default)]
pub(crate) struct Shared {
    tables: Mutex<Tables>,
    /// Wakes the task: there is something to send, or nothing more to do.
    pub(crate) work: Notify,
}

impl std::fmt::Debug for Shared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Shared")
    }
}

fn closed(why: &Arc<str>) -> Error {
    Error::Closed(Arc::clone(why))
}

/// A call of a method of the bus itself.
pub(crate) fn bus_call(member: &str) -> Message {
    Message::call(BUS, BUS_PATH, BUS, member)
}

impl Tables {
    /// Whether something can be asked of the bus. What a user asks for may
    /// take several messages, so it is looked at once and before the first.
    fn ready(&self) -> Result<(), Error> {
        match &self.over {
            Some(why) => Err(closed(why)),
            None if self.outbox.len() > MOST_WAITING => Err(Error::Busy),
            None => Ok(()),
        }
    }

    pub(crate) fn is_open(&self) -> bool {
        self.over.is_none()
    }

    /// A number for something that can be taken away again.
    pub(crate) fn new_id(&mut self) -> u64 {
        self.last_id += 1;
        self.last_id
    }

    /// Puts `message` in line to be sent, and says the number it was given.
    fn send(&mut self, message: &mut Message) -> Result<u32, Error> {
        if let Some(why) = &self.over {
            return Err(closed(why));
        }
        // Zero is no number, and one of four thousand million calls ago that
        // is still waiting does not exist: every call has a deadline.
        self.serial = self.serial.checked_add(1).unwrap_or(1);
        message.serial = self.serial;
        message.write(Order::NATIVE, &mut self.outbox)?;
        Ok(self.serial)
    }

    fn ask(&mut self, mut message: Message, asker: Asker) -> Result<u32, Error> {
        let serial = self.send(&mut message)?;
        self.asked.push((serial, asker));
        Ok(serial)
    }

    /// Uses a rule: the bus is asked for it once, however many do.
    fn use_rule(&mut self, text: &str) -> Result<(), Error> {
        if let Some((_, users)) = self.rules.iter_mut().find(|(rule, _)| rule == text) {
            *users += 1;
            return Ok(());
        }
        self.ask(bus_call("AddMatch").arg(text), Asker::Rule(text.into()))?;
        self.rules.push((text.into(), 1));
        Ok(())
    }

    fn drop_rule(&mut self, text: &str) {
        let Some(at) = self.rules.iter().position(|(rule, _)| rule == text) else {
            return;
        };
        self.rules[at].1 -= 1;
        if self.rules[at].1 == 0 {
            self.rules.swap_remove(at);
            let mut remove = bus_call("RemoveMatch").arg(text);
            remove.no_reply = true;
            // Failing to say so means that the bus is gone, and the rule.
            let _ = self.send(&mut remove);
        }
    }

    /// Follows who has `name`, once, however many want to know.
    fn use_name(&mut self, name: &str) -> Result<(), Error> {
        if let Some(known) = self.names.iter_mut().find(|known| known.name == name) {
            known.users += 1;
            return Ok(());
        }
        // The rule first: the bus takes both in order, so no change can fall
        // between the answer and the first signal.
        self.use_rule(&Rule::owner_of(name).text()?)?;
        self.ask(
            bus_call("GetNameOwner").arg(name),
            Asker::Owner(name.into()),
        )?;
        self.names.push(Followed {
            name: name.into(),
            users: 1,
            known: false,
            owner: None,
        });
        Ok(())
    }

    fn drop_name(&mut self, name: &str) {
        let Some(at) = self.names.iter().position(|known| known.name == name) else {
            return;
        };
        self.names[at].users -= 1;
        if self.names[at].users == 0 {
            self.names.swap_remove(at);
            if let Ok(rule) = Rule::owner_of(name).text() {
                self.drop_rule(&rule);
            }
        }
    }

    /// The bus said who has `name`.
    fn owner_is(&mut self, name: &str, owner: &str) {
        let owner = (!owner.is_empty()).then(|| Arc::from(owner));
        let Some(followed) = self.names.iter_mut().find(|known| known.name == name) else {
            return;
        };
        if followed.known && followed.owner == owner {
            return;
        }
        for listener in &self.listeners {
            if listener.name.as_deref() == Some(name) {
                listener.inbox.overflowed();
                listener.tell_owner(owner.as_ref());
            }
        }
        followed.known = true;
        followed.owner = owner;
    }

    /// The bus says that a name this program asked for has come or gone.
    fn claim_is(&self, name: &str, now: Ownership) {
        let mut claims = self.claims.iter();
        if let Some(claim) = claims.find(|claim| claim.answered && claim.name == name) {
            claim.tell(now);
        }
    }

    /// Ends whoever waits for what the bus refused.
    fn refuse(&mut self, asker: Asker, why: Error) {
        let over = |what: &str| Arc::from(format!("the bus refused {what}: {why}"));
        match asker {
            Asker::Caller(caller) => drop(caller.send(Err(why))),
            Asker::Rule(rule) => {
                self.rules.retain(|(known, _)| *known != rule);
                let over = over("a match rule");
                for listener in &self.listeners {
                    let own = listener
                        .rule
                        .as_ref()
                        .is_some_and(|(_, text)| *text == rule);
                    let of_name = |name| Rule::owner_of(name).text().is_ok_and(|text| text == rule);
                    if own || listener.name.as_deref().is_some_and(of_name) {
                        listener.inbox.end(&over);
                    }
                }
            }
            // The error it says when nobody has the name.
            Asker::Owner(name) => self.owner_is(&name, ""),
            Asker::Name(id) => {
                if let Some(claim) = self.claims.iter().find(|claim| claim.id == id) {
                    claim.inbox.end(&over("the name"));
                }
            }
        }
    }

    fn asker(&mut self, serial: u32) -> Option<Asker> {
        let at = self.asked.iter().position(|(asked, _)| *asked == serial)?;
        Some(self.asked.swap_remove(at).1)
    }

    fn answered(&mut self, answer: Message) {
        let Some(asker) = answer.reply_to.and_then(|serial| self.asker(serial)) else {
            return;
        };
        if answer.kind == Kind::Error {
            return self.refuse(asker, answer.into_error());
        }
        match asker {
            Asker::Caller(caller) => drop(caller.send(Ok(answer))),
            Asker::Rule(_) => {}
            Asker::Owner(name) => {
                let owner = answer.body.first().and_then(Value::as_str);
                self.owner_is(&name, owner.unwrap_or_default());
            }
            Asker::Name(id) => {
                if let Some(claim) = self.claims.iter_mut().find(|claim| claim.id == id) {
                    claim.answered = true;
                    claim.tell(match answer.body.first().and_then(Value::as_int) {
                        // The new owner, or the owner already.
                        Some(1 | 4) => Ownership::Owned,
                        _ => Ownership::Waiting,
                    });
                }
            }
        }
    }

    /// Hands `signal` to whoever asked for it.
    fn signalled(&mut self, signal: Message, whole: bool) {
        if signal.sender.as_deref() == Some(BUS) && signal.interface.as_deref() == Some(BUS) {
            let argument = |nth: usize| signal.body.get(nth).and_then(Value::as_str);
            match (signal.member.as_deref(), argument(0), argument(2)) {
                (Some("NameOwnerChanged"), Some(name), Some(owner)) => self.owner_is(name, owner),
                (Some("NameAcquired"), Some(name), _) => {
                    self.claim_is(name, Ownership::Owned);
                }
                (Some("NameLost"), Some(name), _) => {
                    self.claim_is(name, Ownership::Waiting);
                }
                _ => {}
            }
        }
        let signal = Arc::new(signal);
        for listener in &self.listeners {
            let Some((rule, _)) = &listener.rule else {
                continue;
            };
            if !rule.wants(&signal, self.owner_for(rule)) {
                continue;
            }
            if whole && !rule.accepts(&signal.body) {
                continue;
            }
            if listener.inbox.overflowed() {
                // Who has the name may be among what was forgotten.
                if let Some(followed) = self.followed(listener.name.as_deref()) {
                    listener.tell_owner(followed.owner.as_ref());
                }
            }
            listener.inbox.put(Note::Event(if whole {
                Event::Signal(Arc::clone(&signal))
            } else {
                Event::Missed
            }));
        }
    }

    /// The name `name`, once the bus has said who has it.
    fn followed(&self, name: Option<&str>) -> Option<&Followed> {
        self.names
            .iter()
            .find(|followed| followed.known && Some(&*followed.name) == name)
    }

    /// Who has the name of the sender `rule` asks for.
    fn owner_for(&self, rule: &Rule) -> Option<&str> {
        self.followed(rule.owned_sender())?.owner.as_deref()
    }

    fn wants(&self, message: &Message) -> bool {
        match message.kind {
            Kind::Return | Kind::Error => self
                .asked
                .iter()
                .any(|(serial, _)| Some(*serial) == message.reply_to),
            Kind::Call => !self.objects.is_empty(),
            Kind::Signal => {
                let from_bus = message.sender.as_deref() == Some(BUS)
                    && message.path.as_deref() == Some(BUS_PATH);
                (from_bus && !(self.names.is_empty() && self.claims.is_empty()))
                    || self.listeners.iter().any(|listener| {
                        listener
                            .rule
                            .as_ref()
                            .is_some_and(|(rule, _)| rule.wants(message, self.owner_for(rule)))
                    })
            }
            Kind::Unknown => false,
        }
    }
}

impl Listener {
    fn tell_owner(&self, owner: Option<&Arc<str>>) {
        let owner = owner.map(Arc::clone);
        self.inbox.put(Note::Event(Event::Owner(owner)));
    }
}

impl Claim {
    fn tell(&self, now: Ownership) {
        self.inbox.put(Note::Ownership(match now {
            Ownership::Waiting if !self.waits => Ownership::Refused,
            now => now,
        }));
    }
}

impl Shared {
    pub(crate) fn lock(&self) -> MutexGuard<'_, Tables> {
        self.tables.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Changes the tables and wakes the task, which sends what that added.
    fn change<T>(&self, change: impl FnOnce(&mut Tables) -> T) -> T {
        let changed = change(&mut self.lock());
        self.work.notify_one();
        changed
    }

    pub(crate) fn send(&self, message: &mut Message) -> Result<(), Error> {
        self.change(|tables| {
            tables.ready()?;
            tables.send(message).map(|_| ())
        })
    }

    /// Sends a call. Its answer goes to `caller`, until [`forget`](Self::forget)
    /// is told its number.
    pub(crate) fn call(
        &self,
        message: Message,
        caller: oneshot::Sender<Result<Message, Error>>,
    ) -> Result<u32, Error> {
        self.change(|tables| {
            tables.ready()?;
            tables.ask(message, Asker::Caller(caller))
        })
    }

    /// Nobody waits any more for the answer to the call `serial`.
    pub(crate) fn forget(&self, serial: u32) {
        self.lock().asker(serial);
    }

    pub(crate) fn listen(
        &self,
        rule: Option<Rule>,
        name: Option<String>,
        inbox: Arc<Inbox>,
    ) -> Result<u64, Error> {
        let rule = match rule {
            Some(rule) => {
                let text = rule.text()?;
                Some((rule, text))
            }
            None => None,
        };
        self.change(|tables| {
            tables.ready()?;
            // The name first, so that its owner is known when the first signal
            // of its rule comes.
            if let Some(name) = &name {
                tables.use_name(name)?;
            }
            if let Some((_, text)) = &rule {
                tables.use_rule(text)?;
            }
            let id = tables.new_id();
            let listener = Listener {
                id,
                rule,
                name,
                inbox,
            };
            if let Some(followed) = tables.followed(listener.name.as_deref()) {
                listener.tell_owner(followed.owner.as_ref());
            }
            tables.listeners.push(listener);
            Ok(id)
        })
    }

    pub(crate) fn unlisten(&self, id: u64) {
        self.change(|tables| {
            let Some(at) = tables.listeners.iter().position(|known| known.id == id) else {
                return;
            };
            let listener = tables.listeners.swap_remove(at);
            if let Some((_, text)) = &listener.rule {
                tables.drop_rule(text);
            }
            if let Some(name) = &listener.name {
                tables.drop_name(name);
            }
        });
    }

    pub(crate) fn claim(&self, name: &str, flags: u32, inbox: Arc<Inbox>) -> Result<(), Error> {
        self.change(|tables| {
            tables.ready()?;
            if tables.claims.iter().any(|claim| claim.name == name) {
                return Err(Error::Invalid(
                    "this program has asked for the name already",
                ));
            }
            let id = tables.new_id();
            let request = bus_call("RequestName").arg(name).arg(flags);
            tables.ask(request, Asker::Name(id))?;
            tables.claims.push(Claim {
                id,
                name: name.into(),
                answered: false,
                waits: flags & crate::connection::DO_NOT_QUEUE == 0,
                inbox,
            });
            Ok(())
        })
    }

    pub(crate) fn unclaim(&self, name: &str) {
        self.change(|tables| {
            tables.claims.retain(|claim| claim.name != name);
            let mut release = bus_call("ReleaseName").arg(name);
            release.no_reply = true;
            // As with a rule: a bus that is gone has forgotten the name.
            let _ = tables.send(&mut release);
        });
    }

    /// Whether anybody reads messages with the header `message` has.
    pub(crate) fn wants(&self, message: &Message) -> bool {
        self.lock().wants(message)
    }

    /// Hands what came to whoever waits for it.
    pub(crate) fn arrived(&self, taken: Taken) {
        let (message, whole) = match taken {
            Taken::Whole(message) => (message, true),
            Taken::Unwanted(message) if message.kind == Kind::Call => {
                return self.answer(message, true);
            }
            Taken::Unwanted(_) => return,
            Taken::TooLarge(message) => (message, false),
        };
        match message.kind {
            Kind::Call => self.answer(message, whole),
            Kind::Signal => self.lock().signalled(message, whole),
            Kind::Return | Kind::Error if whole => self.lock().answered(message),
            Kind::Return | Kind::Error => {
                let mut tables = self.lock();
                if let Some(asker) = message.reply_to.and_then(|serial| tables.asker(serial)) {
                    tables.refuse(asker, Error::TooLarge);
                }
            }
            Kind::Unknown => {}
        }
    }

    /// Gives the task what is to be sent, in the buffer it has finished with.
    pub(crate) fn outbox(&self, buffer: &mut Vec<u8>) {
        /// What is kept of a buffer that had a large message.
        const KEPT: usize = 1 << 12;
        buffer.clear();
        buffer.shrink_to(KEPT);
        std::mem::swap(&mut self.lock().outbox, buffer);
    }

    /// Ends the connection: everybody who waits is told `why`.
    pub(crate) fn end(&self, why: &str) {
        let mut tables = self.lock();
        if tables.over.is_some() {
            return;
        }
        let why = Arc::from(why);
        for (_, asker) in std::mem::take(&mut tables.asked) {
            if let Asker::Caller(caller) = asker {
                let _ = caller.send(Err(closed(&why)));
            }
        }
        for listener in &tables.listeners {
            listener.inbox.end(&why);
        }
        for claim in &tables.claims {
            claim.inbox.end(&why);
        }
        tables.outbox = Vec::new();
        // What the objects hold may hold the connection, so they are dropped
        // out of the lock.
        let objects = std::mem::take(&mut tables.objects);
        tables.over = Some(why);
        drop(tables);
        drop(objects);
    }
}
