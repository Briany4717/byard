//! View state and controller calls, as the logic thread hands them to an
//! inspect server (RFC-0077 §5).
//!
//! A value of the program is turned into a [`Shown`] on the logic thread:
//! plain data that is `Send`, with long lists and long text cut to a page
//! ([`LIST_PAGE`], [`TEXT_PAGE`]) and their full length kept beside them, so
//! a client can ask for the rest with `more`. Nothing here is made while no
//! client watches state or calls.

use super::FileSpan;
use crate::bridge::HostValue;

/// The most items of a list or map sent at once; `more` pages the rest.
pub const LIST_PAGE: usize = 200;

/// The most bytes of a text sent at once; `more` pages the rest.
pub const TEXT_PAGE: usize = 4096;

/// A value as an inspector shows it.
#[derive(Clone, Debug, PartialEq)]
pub enum Shown {
    /// Nothing: the unit value, or a `none`.
    Unit,
    /// A `Bool`.
    Bool(bool),
    /// An `Int`.
    Int(i64),
    /// A `Float`.
    Float(f64),
    /// A text: its first [`TEXT_PAGE`] bytes (cut at a character boundary)
    /// and its full length in bytes.
    Str {
        /// The text, or its first page.
        text: String,
        /// The whole text's length in bytes.
        len: usize,
    },
    /// A list, or a set: its first [`LIST_PAGE`] items and how many it has.
    List {
        /// The items, or the first page of them.
        items: Vec<Shown>,
        /// How many items it has.
        len: usize,
    },
    /// A map, as its pairs: the first [`LIST_PAGE`] and how many it has.
    Map {
        /// The pairs, or the first page of them.
        pairs: Vec<(Shown, Shown)>,
        /// How many pairs it has.
        len: usize,
    },
    /// A record, its fields by name.
    Record(Vec<(String, Shown)>),
    /// A tuple, each field with its name when it has one.
    Tuple(Vec<(Option<String>, Shown)>),
    /// A function or a lambda, by what it is called.
    Fn(String),
    /// An injected controller: its type's name, and its fields by value when
    /// the app was built with `byard`'s `inspect` feature (RFC-0077 Q4).
    Controller {
        /// The controller's type name.
        name: String,
        /// Its fields, in declaration order; empty when it shows none.
        fields: Vec<(String, Shown)>,
    },
    /// A value the app holds a lock on, which an inspector does not wait for.
    Locked,
    /// A value Byard cannot show, by its type's name.
    Opaque(String),
    /// The injected theme, by its scheme.
    Theme(String),
    /// Bytes a controller returned, by their length.
    Bytes(usize),
}

impl Shown {
    /// A text, cut to its first page.
    #[must_use]
    pub fn text(text: &str) -> Self {
        let mut end = text.len().min(TEXT_PAGE);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        Self::Str {
            text: text[..end].to_owned(),
            len: text.len(),
        }
    }

    /// A value that crossed the controller boundary, cut as a program value
    /// is.
    #[must_use]
    pub fn from_host(value: &HostValue) -> Self {
        match value {
            HostValue::Unit => Self::Unit,
            HostValue::Bool(b) => Self::Bool(*b),
            HostValue::Int(n) => Self::Int(*n),
            HostValue::Float(f) => Self::Float(*f),
            HostValue::Str(s) => Self::text(s),
            HostValue::List(items) => Self::List {
                items: items.iter().take(LIST_PAGE).map(Self::from_host).collect(),
                len: items.len(),
            },
            HostValue::Record(fields) => Self::Record(
                fields
                    .iter()
                    .map(|(name, v)| (name.clone(), Self::from_host(v)))
                    .collect(),
            ),
            HostValue::Bytes(bytes) => Self::Bytes(bytes.len()),
        }
    }
}

/// Which kind of binding of a view instance a name is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BindingKind {
    /// A parameter the caller passed.
    Param,
    /// A `var`: state of the instance's own, which a tool may write.
    Var,
    /// A `let` or an `fn`.
    Let,
    /// An injected value: a controller, a context, the theme.
    Inject,
}

impl BindingKind {
    /// The kind's name on the wire.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Param => "param",
            Self::Var => "var",
            Self::Let => "let",
            Self::Inject => "inject",
        }
    }
}

/// One binding of a view instance and its current value.
#[derive(Clone, Debug, PartialEq)]
pub struct Binding {
    /// The name it is written with.
    pub name: String,
    /// What kind of binding it is.
    pub kind: BindingKind,
    /// Its value now.
    pub value: Shown,
}

/// The bindings of one view instance (RFC-0077 §5, "State").
#[derive(Clone, Debug, Default, PartialEq)]
pub struct InstanceState {
    /// The instance, `0` for the root view.
    pub inst: u32,
    /// Its parameters, `var`s, `let`s and injected names, in the order they
    /// are bound.
    pub bindings: Vec<Binding>,
}

/// A client's write to a `var` (RFC-0077 §5, "Writing a var").
#[derive(Clone, Debug, PartialEq)]
pub struct VarWrite {
    /// The client's request, echoed in the answer.
    pub id: u64,
    /// The view instance, `0` for the root view.
    pub inst: u32,
    /// The `var`'s name.
    pub name: String,
    /// The value to write, converted to the `var`'s type by the logic thread.
    pub value: Shown,
}

/// The next page of a long value of a watched instance.
#[derive(Clone, Debug, PartialEq)]
pub struct PageRequest {
    /// The client's request, echoed in the answer.
    pub id: u64,
    /// The view instance.
    pub inst: u32,
    /// The binding whose value is paged.
    pub name: String,
    /// The first item (or byte, for a text) of the page.
    pub from: usize,
}

/// A page of a long value.
#[derive(Clone, Debug, PartialEq)]
pub struct Page {
    /// The request it answers.
    pub id: u64,
    /// Where it starts.
    pub from: usize,
    /// The page: a [`Shown::List`], [`Shown::Map`] or [`Shown::Str`] holding
    /// at most one page, with the whole value's length, or `None` when the
    /// binding is gone or holds nothing to page.
    pub page: Option<Shown>,
}

/// What happened to a controller call (RFC-0077 §5, "Calls").
#[derive(Clone, Debug, PartialEq)]
pub enum CallPhase {
    /// Dispatched to the pool, with its arguments.
    Dispatched {
        /// The arguments, as values.
        args: Vec<Shown>,
        /// Whether anything waits for its answer: a fire-and-forget call is
        /// never answered.
        answered: bool,
        /// Whether it is a stream.
        stream: bool,
    },
    /// A stream delivered an item.
    Item(Shown),
    /// It answered with a value, or a stream ended.
    Done(Shown),
    /// It failed.
    Failed(Shown),
}

/// One event of a controller call, applied on the logic thread.
#[derive(Clone, Debug, PartialEq)]
pub struct CallEvent {
    /// The call, the same for each of its events.
    pub call: u64,
    /// The controller's type name.
    pub controller: String,
    /// The method.
    pub method: String,
    /// The view instance that made it.
    pub inst: u32,
    /// Where the call is written, when known.
    pub span: Option<FileSpan>,
    /// Microseconds since the app started recording calls.
    pub at_us: u64,
    /// For the answer of a one-shot call: when the pool started and finished
    /// running it, in microseconds since the app started recording calls.
    pub ran: Option<[u64; 2]>,
    /// What happened.
    pub phase: CallPhase,
}
