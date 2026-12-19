//! The messages of the protocol (RFC-0077 §1): the handshake, the requests a
//! client sends and what the server sends back.

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::detail::{ElementInfo, Picked};
use crate::tree::{FileEntry, Ops, Tree};
use crate::version::Version;

/// Defines an enum of names that travel as strings, with a variant that keeps
/// a name this version does not know, so a newer peer's list still reads.
macro_rules! open_names {
    (
        $(#[$meta:meta])*
        pub enum $name:ident {
            $( $(#[$vmeta:meta])* $variant:ident = $text:literal, )*
        }
    ) => {
        $(#[$meta])*
        #[derive(Clone, Debug, PartialEq, Eq, Hash)]
        pub enum $name {
            $( $(#[$vmeta])* $variant, )*
            /// A name this version does not know, kept as it was sent.
            Other(String),
        }

        impl $name {
            /// The name as it travels.
            #[must_use]
            pub fn as_str(&self) -> &str {
                match self {
                    $( Self::$variant => $text, )*
                    Self::Other(name) => name,
                }
            }

            /// The variant `name` stands for, or [`Self::Other`].
            #[must_use]
            pub fn parse(name: &str) -> Self {
                match name {
                    $( $text => Self::$variant, )*
                    other => Self::Other(other.to_string()),
                }
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(self.as_str())
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let name = std::borrow::Cow::<'de, str>::deserialize(deserializer)?;
                Ok(Self::parse(&name))
            }
        }
    };
}

open_names! {
    /// A part of the protocol a session may use. The server lists what it
    /// offers, the client what it wants, and the session has both.
    pub enum Feature {
        /// The element tree: `watch tree`, `tree`, `ops`, `files`.
        Tree = "tree",
        /// View instances' state: `watch state`, `more`.
        State = "state",
        /// Controller calls: `watch calls`.
        Calls = "calls",
        /// Frame times, reloads and faults: `watch telemetry`, `trace`.
        Telemetry = "telemetry",
        /// Writing a `var`: `write_var`. A client that does not ask for it
        /// cannot change the app.
        Write = "write",
        /// Picking and highlighting elements in the app's window.
        Pick = "pick",
    }
}

open_names! {
    /// What a `watch` asks for.
    pub enum Watch {
        /// The element tree.
        Tree = "tree",
        /// One element's layout and resolved style.
        Element = "element",
        /// One view instance's state.
        State = "state",
        /// Controller calls.
        Calls = "calls",
        /// Frame times, reloads and faults.
        Telemetry = "telemetry",
    }
}

impl Watch {
    /// The feature a session needs to watch this.
    #[must_use]
    pub fn feature(&self) -> Option<Feature> {
        match self {
            Self::Tree | Self::Element => Some(Feature::Tree),
            Self::State => Some(Feature::State),
            Self::Calls => Some(Feature::Calls),
            Self::Telemetry => Some(Feature::Telemetry),
            Self::Other(_) => None,
        }
    }
}

open_names! {
    /// Why the server refused a connection or a request.
    pub enum Reason {
        /// The two sides speak different major versions. Names both.
        Protocol = "protocol",
        /// The app already has as many clients as it takes. Names the limit.
        Clients = "clients",
        /// A line was longer than the protocol allows. Names the limit.
        Line = "line",
        /// The client's first message was not its `hello`, or did not come
        /// in time.
        Handshake = "handshake",
        /// The client reads none of the encodings the server writes.
        Encoding = "encoding",
        /// A message did not read as the message its `t` names.
        Malformed = "malformed",
        /// The request needs a feature this session does not have. Names it.
        Feature = "feature",
        /// The request names something the app does not have.
        NotFound = "not_found",
        /// The server knows the request and does not answer it in this
        /// version, or the request names something this version does not
        /// know.
        Unsupported = "unsupported",
    }
}

/// The server's half of the handshake, the first line it sends.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ServerHello {
    /// The protocol version the server speaks.
    pub protocol: Version,
    /// The version of Byard the app runs on.
    pub byard: String,
    /// The app's name.
    pub app: String,
    /// The app's process id.
    pub pid: u32,
    /// The project's directory.
    pub project: String,
    /// The entry file, relative to the project.
    pub entry: String,
    /// The encodings the server can send. `json` always.
    pub encodings: Vec<String>,
    /// The features the server offers.
    pub features: Vec<Feature>,
}

/// The client's half of the handshake, the first line it sends.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ClientHello {
    /// The protocol version the client speaks.
    pub protocol: Version,
    /// The client's name (`glowjar`, a test's name).
    pub client: String,
    /// The client's own version.
    pub version: String,
    /// The encodings the client reads.
    pub encodings: Vec<String>,
    /// The features the client wants.
    pub features: Vec<Feature>,
}

impl ClientHello {
    /// A hello at this crate's version that reads JSON and wants `features`.
    #[must_use]
    pub fn new(client: &str, version: &str, features: Vec<Feature>) -> Self {
        Self {
            protocol: crate::PROTOCOL,
            client: client.to_string(),
            version: version.to_string(),
            encodings: vec![crate::JSON.to_string()],
            features,
        }
    }
}

/// A refusal: of the connection (then the server closes it) or of one
/// request (then it echoes the request's `id`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Refused {
    /// The request refused, when it was one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u64>,
    /// Why.
    pub reason: Reason,
    /// The server's version, when the reason is the protocol.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<Version>,
    /// The client's version, when the reason is the protocol.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<Version>,
    /// The limit that was reached, for `clients` and `line`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u64>,
    /// The feature the request needed, for `feature`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feature: Option<Feature>,
    /// The message refused, by its `t`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub of: Option<String>,
}

impl Refused {
    /// A refusal for `reason` with nothing else named.
    #[must_use]
    pub const fn new(reason: Reason) -> Self {
        Self {
            id: None,
            reason,
            server: None,
            client: None,
            limit: None,
            feature: None,
            of: None,
        }
    }

    /// The two sides speak different major versions.
    #[must_use]
    pub const fn protocol(server: Version, client: Version) -> Self {
        let mut refused = Self::new(Reason::Protocol);
        refused.server = Some(server);
        refused.client = Some(client);
        refused
    }

    /// A limit was reached: [`Reason::Clients`] or [`Reason::Line`].
    #[must_use]
    pub const fn limit(reason: Reason, limit: u64) -> Self {
        let mut refused = Self::new(reason);
        refused.limit = Some(limit);
        refused
    }

    /// The request `id` (a message `of` that kind) needs `feature`, which
    /// the session does not have.
    #[must_use]
    pub fn feature(id: Option<u64>, of: &str, feature: Feature) -> Self {
        let mut refused = Self::new(Reason::Feature);
        refused.id = id;
        refused.of = Some(of.to_owned());
        refused.feature = Some(feature);
        refused
    }

    /// The message did not read as the message its `t` names, or had none.
    #[must_use]
    pub fn malformed(of: Option<&str>) -> Self {
        let mut refused = Self::new(Reason::Malformed);
        refused.of = of.map(str::to_owned);
        refused
    }
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match (&self.reason, self.server, self.client) {
            (Reason::Protocol, Some(server), Some(client)) => write!(
                f,
                "the app speaks inspect protocol {server} and this client {client}; \
                 their major versions differ"
            ),
            (reason, ..) => {
                write!(f, "refused ({reason})")?;
                if let Some(limit) = self.limit {
                    write!(f, ", the limit is {limit}")?;
                }
                if let Some(feature) = &self.feature {
                    write!(f, ", the session does not have `{feature}`")?;
                }
                if let Some(of) = &self.of {
                    write!(f, ", of `{of}`")?;
                }
                Ok(())
            }
        }
    }
}

/// What the server sends.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum ServerMessage {
    /// The server's half of the handshake.
    Hello(ServerHello),
    /// A connection or a request refused.
    Refused(Refused),
    /// The program's source files, which every span indexes into. Sent
    /// before the first tree and again whenever they change.
    Files {
        /// The files, by index.
        files: Vec<FileEntry<'static>>,
    },
    /// The whole tree, to a client that starts watching it or fell behind.
    Tree(Tree),
    /// What changed in the tree since the last `tree` or `ops`.
    Ops(Ops),
    /// The client fell behind and these frames were not sent to it. A fresh
    /// `tree` follows.
    Dropped {
        /// How many frames were skipped.
        frames: u64,
    },
    /// The answer to a message the server does not know.
    Unknown {
        /// That message's `t`.
        of: String,
    },
    /// The app is closing.
    Bye,
    /// A watched element's layout and resolved style. Since 1.1.
    Element(ElementInfo),
    /// What is under the pointer while picking. Since 1.1.
    Picked(Picked),
    /// A watched view instance's bindings. Since 1.2.
    State(crate::state::StateInfo),
    /// The answer to `write_var`. Since 1.2.
    Wrote(crate::state::Wrote),
    /// A page of a long value, the answer to `more`. Since 1.2.
    Page(crate::state::PageInfo),
    /// An event of a controller call. Since 1.2.
    Call(crate::state::CallInfo),
    /// A reading of the app's frames, while watching telemetry. Since 1.3.
    Telemetry(crate::telemetry::TelemetryInfo),
    /// The program was reloaded, while watching telemetry. Since 1.3.
    Reload(crate::telemetry::ReloadInfo),
    /// The program faulted, while watching telemetry. Since 1.3.
    Fault(crate::telemetry::FaultInfo),
    /// The system asked for memory back, while watching telemetry. Since
    /// 1.3.
    Pressure(crate::telemetry::PressureInfo),
    /// The answer to `trace`. Since 1.3.
    Traced(crate::telemetry::Traced),
}

impl ServerMessage {
    /// Every `t` this version knows.
    pub const TAGS: &'static [&'static str] = &[
        "hello",
        "refused",
        "files",
        "tree",
        "ops",
        "dropped",
        "unknown",
        "bye",
        "element",
        "picked",
        "state",
        "wrote",
        "page",
        "call",
        "telemetry",
        "reload",
        "fault",
        "pressure",
        "traced",
    ];
}

/// What a client sends. Every request carries an `id` the client chooses,
/// which the answer echoes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum ClientMessage {
    /// The client's half of the handshake.
    Hello(ClientHello),
    /// Start receiving something: a snapshot, then its changes.
    Watch {
        /// The request's id.
        id: u64,
        /// What to watch.
        what: Watch,
        /// The element (a handle) or the instance, for `element` and `state`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key: Option<u32>,
    },
    /// Stop receiving it.
    Unwatch {
        /// The request's id.
        id: u64,
        /// What to stop watching.
        what: Watch,
        /// The element or the instance, for `element` and `state`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key: Option<u32>,
    },
    /// Turn picking in the app's window on or off.
    Pick {
        /// The request's id.
        id: u64,
        /// On or off.
        on: bool,
    },
    /// Outline these elements in the app's window; an empty list clears it.
    Highlight {
        /// The request's id.
        id: u64,
        /// The elements, by handle.
        keys: Vec<u32>,
        /// Also tint the first one's padding and the gaps between its
        /// children. Since 1.1.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        layout: bool,
    },
    /// Write a view instance's `var`.
    WriteVar {
        /// The request's id.
        id: u64,
        /// The view instance.
        instance: u32,
        /// The `var`'s name.
        name: String,
        /// The value to write.
        value: serde_json::Value,
    },
    /// Start or stop the app's trace file.
    Trace {
        /// The request's id.
        id: u64,
        /// On or off.
        on: bool,
    },
    /// The next page of a long list.
    More {
        /// The request's id.
        id: u64,
        /// The list, by name.
        of: String,
        /// Where the page starts.
        from: u64,
    },
    /// The client is leaving: the server answers `bye` and closes the
    /// connection, so the client's reader ends without a timeout. Since 1.1.
    Bye,
}

impl ClientMessage {
    /// Every `t` this version knows.
    pub const TAGS: &'static [&'static str] = &[
        "hello",
        "watch",
        "unwatch",
        "pick",
        "highlight",
        "write_var",
        "trace",
        "more",
        "bye",
    ];

    /// The message's `t`.
    #[must_use]
    pub fn tag(&self) -> &'static str {
        match self {
            Self::Hello(_) => "hello",
            Self::Watch { .. } => "watch",
            Self::Unwatch { .. } => "unwatch",
            Self::Pick { .. } => "pick",
            Self::Highlight { .. } => "highlight",
            Self::WriteVar { .. } => "write_var",
            Self::Trace { .. } => "trace",
            Self::More { .. } => "more",
            Self::Bye => "bye",
        }
    }

    /// The request's id; a `hello` has none.
    #[must_use]
    pub fn id(&self) -> Option<u64> {
        match self {
            Self::Hello(_) | Self::Bye => None,
            Self::Watch { id, .. }
            | Self::Unwatch { id, .. }
            | Self::Pick { id, .. }
            | Self::Highlight { id, .. }
            | Self::WriteVar { id, .. }
            | Self::Trace { id, .. }
            | Self::More { id, .. } => Some(*id),
        }
    }

    /// The feature a session needs to send this, or `None` for one that
    /// needs none (`hello`, `bye`) or names something unknown.
    #[must_use]
    pub fn feature(&self) -> Option<Feature> {
        match self {
            Self::Hello(_) | Self::Bye => None,
            Self::Watch { what, .. } | Self::Unwatch { what, .. } => what.feature(),
            Self::Pick { .. } | Self::Highlight { .. } => Some(Feature::Pick),
            Self::WriteVar { .. } => Some(Feature::Write),
            Self::Trace { .. } => Some(Feature::Telemetry),
            Self::More { .. } => Some(Feature::State),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_this_version_does_not_know_still_reads() {
        let features: Vec<Feature> = serde_json::from_str(r#"["tree","shapes"]"#).unwrap();
        assert_eq!(features, [Feature::Tree, Feature::Other("shapes".into())]);
        assert_eq!(
            serde_json::to_string(&features).unwrap(),
            r#"["tree","shapes"]"#
        );
    }

    #[test]
    fn the_tag_lists_name_every_variant() {
        let messages = [
            ClientMessage::Hello(ClientHello::new("t", "0", vec![])),
            ClientMessage::Watch {
                id: 1,
                what: Watch::Tree,
                key: None,
            },
            ClientMessage::Unwatch {
                id: 1,
                what: Watch::Tree,
                key: None,
            },
            ClientMessage::Pick { id: 1, on: true },
            ClientMessage::Highlight {
                id: 1,
                keys: vec![],
                layout: false,
            },
            ClientMessage::WriteVar {
                id: 1,
                instance: 1,
                name: "a".into(),
                value: serde_json::Value::Null,
            },
            ClientMessage::Trace { id: 1, on: true },
            ClientMessage::More {
                id: 1,
                of: "a".into(),
                from: 0,
            },
            ClientMessage::Bye,
        ];
        for m in &messages {
            assert!(ClientMessage::TAGS.contains(&m.tag()));
            let json = serde_json::to_value(m).unwrap();
            assert_eq!(json["t"], m.tag());
        }
        assert_eq!(messages.len(), ClientMessage::TAGS.len());
    }

    #[test]
    fn a_refusal_names_only_what_it_has() {
        let r = Refused::protocol(Version::new(1, 0), Version::new(2, 0));
        assert!(r.to_string().contains("1.0"), "{r}");
        assert!(r.to_string().contains("2.0"), "{r}");
        let json = serde_json::to_string(&ServerMessage::Refused(r)).unwrap();
        assert_eq!(
            json,
            r#"{"t":"refused","reason":"protocol","server":[1,0],"client":[2,0]}"#
        );
        let r = Refused::limit(Reason::Clients, 4);
        assert_eq!(r.to_string(), "refused (clients), the limit is 4");
        assert_eq!(
            serde_json::to_string(&r).unwrap(),
            r#"{"reason":"clients","limit":4}"#
        );
    }

    #[test]
    fn bye_is_its_tag_alone() {
        assert_eq!(
            serde_json::to_string(&ServerMessage::Bye).unwrap(),
            r#"{"t":"bye"}"#
        );
    }
}
