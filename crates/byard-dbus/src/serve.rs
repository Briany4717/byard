//! Objects of this program that others call.

use std::sync::Arc;

use crate::connection::Connection;
use crate::error::Error;
use crate::message::{Kind, Message};
use crate::names;
use crate::tables::Shared;
use crate::value::Value;

const PEER: &str = "org.freedesktop.DBus.Peer";
const INTROSPECTABLE: &str = "org.freedesktop.DBus.Introspectable";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

/// The interfaces every object has, as `Introspect` describes them.
const EVERY_OBJECTS: &str = r#"
<interface name="org.freedesktop.DBus.Peer"><method name="Ping"/><method name="GetMachineId"><arg name="machine_uuid" type="s" direction="out"/></method></interface>
<interface name="org.freedesktop.DBus.Introspectable"><method name="Introspect"><arg name="xml_data" type="s" direction="out"/></method></interface>
<interface name="org.freedesktop.DBus.Properties"><method name="Get"><arg name="interface_name" type="s" direction="in"/><arg name="property_name" type="s" direction="in"/><arg name="value" type="v" direction="out"/></method><method name="GetAll"><arg name="interface_name" type="s" direction="in"/><arg name="properties" type="a{sv}" direction="out"/></method><method name="Set"><arg name="interface_name" type="s" direction="in"/><arg name="property_name" type="s" direction="in"/><arg name="value" type="v" direction="in"/></method><signal name="PropertiesChanged"><arg name="interface_name" type="s"/><arg name="changed_properties" type="a{sv}"/><arg name="invalidated_properties" type="as"/></signal></interface>
"#;

/// What another program asks of an interface this one serves.
#[derive(Debug)]
pub struct Request<'a> {
    /// The unique name of the program that asks. The bus writes it, so it
    /// cannot be another's.
    pub sender: &'a str,
    /// What it asks.
    pub ask: Ask<'a>,
}

/// One thing another program may ask.
#[derive(Debug)]
pub enum Ask<'a> {
    /// To call a method, with its arguments.
    Method(&'a str, Vec<Value>),
    /// The value of a property.
    Get(&'a str),
    /// Every property, answered with one [`Value::record`].
    GetAll,
    /// To change a property.
    Set(&'a str, Value),
}

/// Why a request was not done.
#[derive(Debug, PartialEq, Eq)]
pub struct Fault {
    name: &'static str,
    text: String,
}

impl Fault {
    /// The error called `name`, with `text` for a person.
    #[must_use]
    pub fn new(name: &'static str, text: impl Into<String>) -> Self {
        Self {
            name,
            text: text.into(),
        }
    }

    /// The method or the property does not exist.
    #[must_use]
    pub fn unknown() -> Self {
        Self::new(
            "org.freedesktop.DBus.Error.UnknownMethod",
            "there is no such method or property",
        )
    }

    /// The arguments are not the ones the method takes.
    #[must_use]
    pub fn arguments(text: impl Into<String>) -> Self {
        Self::new("org.freedesktop.DBus.Error.InvalidArgs", text)
    }
}

/// What a served interface answers: the values its method gives, the one of a
/// property, or why not.
pub type Answer = Result<Vec<Value>, Fault>;

type Respond = dyn Fn(Request<'_>) -> Answer + Send + Sync;

/// An interface of an object at a path.
pub(crate) struct Object {
    id: u64,
    path: String,
    interface: &'static str,
    description: &'static str,
    // Each interface is answered by its own closure, kept in one list.
    respond: Arc<Respond>,
}

/// An interface being served. Dropping it takes the interface away.
#[must_use = "the interface is served for as long as this is kept"]
#[derive(Debug)]
pub struct Served {
    bus: Arc<Connection>,
    id: u64,
}

impl Drop for Served {
    fn drop(&mut self) {
        let id = self.id;
        let mut tables = self.bus.shared.lock();
        let gone = tables.objects.iter().position(|object| object.id == id);
        let gone = gone.map(|at| tables.objects.swap_remove(at));
        // What it answers with may hold the connection: not under its lock.
        drop(tables);
        drop(gone);
    }
}

impl Connection {
    /// Serves `interface` at `path`: every call of it is answered with what
    /// `respond` gives. `description` is the `<interface>` element of its
    /// introspection data, which other programs may ask for.
    ///
    /// `respond` runs on the connection's own task, so it must not wait for
    /// anything. It may be given what it needs to change, but not this
    /// connection, which would then never end: a [`Weak`](std::sync::Weak) of
    /// it will do.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] when `path` or `interface` is not a name D-Bus has,
    /// or this connection serves it there already.
    pub fn serve(
        self: &Arc<Self>,
        path: &str,
        interface: &'static str,
        description: &'static str,
        respond: impl Fn(Request<'_>) -> Answer + Send + Sync + 'static,
    ) -> Result<Served, Error> {
        if !names::is_path(path) || !names::is_interface(interface) {
            return Err(Error::Invalid(
                "the object to serve has a name that is not one",
            ));
        }
        let mut tables = self.shared.lock();
        if tables.object(path, Some(interface)).is_some() {
            return Err(Error::Invalid("the interface is served there already"));
        }
        let id = tables.new_id();
        tables.objects.push(Object {
            id,
            path: path.into(),
            interface,
            description,
            respond: Arc::new(respond),
        });
        Ok(Served {
            bus: Arc::clone(self),
            id,
        })
    }
}

impl crate::tables::Tables {
    fn object(&self, path: &str, interface: Option<&str>) -> Option<&Object> {
        self.objects.iter().find(|object| {
            object.path == path && interface.is_none_or(|name| name == object.interface)
        })
    }

    /// What is at `path`, or below it, as the specification describes it.
    fn describe(&self, path: &str) -> Option<String> {
        let mut children: Vec<&str> = Vec::new();
        let mut xml = String::from(
            "<!DOCTYPE node PUBLIC \"-//freedesktop//DTD D-BUS Object Introspection 1.0//EN\" \
             \"http://www.freedesktop.org/standards/dbus/1.0/introspect.dtd\">\n<node>",
        );
        let mut found = false;
        for object in &self.objects {
            let Some(rest) = object.path.strip_prefix(path) else {
                continue;
            };
            if rest.is_empty() {
                xml.push_str(object.description);
                found = true;
                continue;
            }
            let Some(below) = rest.strip_prefix('/').or((path == "/").then_some(rest)) else {
                continue;
            };
            found = true;
            let child = below.split('/').next().unwrap_or(below);
            if !children.contains(&child) {
                children.push(child);
            }
        }
        xml.push_str(EVERY_OBJECTS);
        for child in children {
            xml.push_str("<node name=\"");
            xml.push_str(child);
            xml.push_str("\"/>");
        }
        xml.push_str("</node>\n");
        found.then_some(xml)
    }
}

/// The number of this computer, which `GetMachineId` answers.
fn machine() -> Answer {
    ["/etc/machine-id", "/var/lib/dbus/machine-id"]
        .iter()
        .find_map(|file| std::fs::read_to_string(file).ok())
        .map(|id| vec![id.trim().into()])
        .ok_or_else(|| {
            Fault::new(
                "org.freedesktop.DBus.Error.FileNotFound",
                "this computer has no number",
            )
        })
}

impl Shared {
    /// Answers a call, unless its caller wants no answer. One that is not
    /// `whole` was too large to be read.
    pub(crate) fn answer(&self, mut call: Message, whole: bool) {
        let body = std::mem::take(&mut call.body);
        let done = if whole {
            self.respond(&call, body)
        } else {
            Err(Fault::new(
                "org.freedesktop.DBus.Error.LimitsExceeded",
                "the message is too large",
            ))
        };
        if call.no_reply {
            return;
        }
        let mut answer = match done {
            Ok(body) => Message {
                body,
                ..call.into_answer()
            },
            Err(fault) => call.into_refusal(fault.name, &fault.text),
        };
        if let Err(Error::Invalid(why)) = self.send(&mut answer) {
            // What the interface gave cannot be sent, and its caller still
            // waits.
            answer.kind = Kind::Error;
            answer.error = Some("org.freedesktop.DBus.Error.Failed".into());
            answer.body = vec![why.into()];
            let _ = self.send(&mut answer);
        }
    }

    fn respond(&self, call: &Message, body: Vec<Value>) -> Answer {
        let path = call.path.as_deref().unwrap_or_default();
        let member = call.member.as_deref().unwrap_or_default();
        let sender = call.sender.as_deref().unwrap_or_default();
        match (call.interface.as_deref(), member) {
            (Some(PEER), "Ping") => Ok(Vec::new()),
            (Some(PEER), "GetMachineId") => machine(),
            (Some(INTROSPECTABLE), "Introspect") => {
                let described = self.lock().describe(path);
                described.map(|xml| vec![xml.into()]).ok_or_else(|| {
                    Fault::new(
                        "org.freedesktop.DBus.Error.UnknownObject",
                        "there is no such object",
                    )
                })
            }
            (Some(PROPERTIES), _) => {
                let mut arguments = body.into_iter();
                let interface = arguments.next();
                let property = arguments.next();
                let property = property.as_ref().and_then(Value::as_str);
                let ask = match (member, property, arguments.next()) {
                    ("Get", Some(property), None) => Ask::Get(property),
                    ("GetAll", None, None) => Ask::GetAll,
                    ("Set", Some(property), Some(value)) => Ask::Set(property, value.into_plain()),
                    _ => return Err(Fault::unknown()),
                };
                let one = matches!(ask, Ask::Get(_));
                let interface = interface.as_ref().and_then(Value::as_str);
                let mut answer = self.hand_over(path, interface, Request { sender, ask })?;
                if one {
                    answer = answer.into_iter().map(Value::into_variant).collect();
                }
                Ok(answer)
            }
            (interface, _) => {
                let ask = Ask::Method(member, body);
                self.hand_over(path, interface, Request { sender, ask })
            }
        }
    }

    /// Has the interface answer, out of the lock: it may serve another, or
    /// send a signal.
    fn hand_over(&self, path: &str, interface: Option<&str>, request: Request<'_>) -> Answer {
        let respond = {
            let tables = self.lock();
            let object = tables.object(path, interface);
            object.map(|object| Arc::clone(&object.respond))
        };
        match respond {
            Some(respond) => respond(request),
            None => Err(Fault::new(
                "org.freedesktop.DBus.Error.UnknownInterface",
                "there is no such object, or it has no such interface",
            )),
        }
    }
}
