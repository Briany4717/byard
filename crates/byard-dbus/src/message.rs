//! Whole messages: the header, its fields and the body.

use crate::error::{Error, Malformed};
use crate::incoming::Taken;
use crate::value::{self, Value};
use crate::wire::{Order, Reader, Writer};
use crate::{names, signature};

/// The longest a message may be, in bytes (128 MiB).
const LONGEST: usize = 1 << 27;

/// The longest the array of header fields may be, as any array.
const LONGEST_FIELDS: usize = 1 << 26;

/// How much of a message comes before its fields.
pub(crate) const PREFIX: usize = 16;

/// The one version of the protocol there is.
const VERSION: u8 = 1;

const NO_REPLY: u8 = 1;
const NO_START: u8 = 2;
const INTERACTIVE: u8 = 4;

const PATH: u8 = 1;
const INTERFACE: u8 = 2;
const MEMBER: u8 = 3;
const ERROR_NAME: u8 = 4;
const REPLY_SERIAL: u8 = 5;
const DESTINATION: u8 = 6;
const SENDER: u8 = 7;
const SIGNATURE: u8 = 8;
const DESCRIPTORS: u8 = 9;

/// What a message is for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    /// Something a later version of the specification may have, to be ignored.
    #[default]
    Unknown,
    /// Asks an object to do something.
    Call,
    /// Answers a call that went well.
    Return,
    /// Answers a call that did not.
    Error,
    /// Says that something happened.
    Signal,
}

/// How large a message may be to be read. What the specification allows is
/// [`SPECIFICATION`](Self::SPECIFICATION); a program that takes messages from
/// others is better off with [`CONNECTION`](Self::CONNECTION).
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// The most bytes in a message's body.
    pub body: usize,
    /// The most bytes in its header.
    pub header: usize,
    /// The most values in it, those inside others counted too: each costs far
    /// more memory than the byte or two it may take in the message.
    pub values: usize,
}

impl Limits {
    /// Everything D-Bus allows: 128 MiB, as many values as fit.
    pub const SPECIFICATION: Self = Self {
        body: LONGEST,
        header: LONGEST,
        values: usize::MAX,
    };

    /// What a [`Connection`](crate::Connection) reads. Any program of the
    /// session can send any other a message of 128 MiB, and nothing a desktop
    /// says is near these: the largest is a picture, 4 MiB at 1024 pixels a
    /// side.
    pub const CONNECTION: Self = Self {
        body: 1 << 24,
        header: 1 << 16,
        values: 1 << 18,
    };
}

/// A message.
///
/// One that was read has every name in it checked, and one that is sent has
/// them checked as it is written.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Message {
    /// What it is for.
    pub kind: Kind,
    /// Whether whoever sent it wants no answer.
    pub no_reply: bool,
    /// Whether the bus must not start the program it is for.
    pub no_start: bool,
    /// Whether the caller can wait for a person to allow it.
    pub interactive: bool,
    /// The number its sender gave it, never zero.
    pub serial: u32,
    /// The object it is for, or comes from.
    pub path: Option<String>,
    /// The interface of its member.
    pub interface: Option<String>,
    /// The method called, or the signal.
    pub member: Option<String>,
    /// Which error it is.
    pub error: Option<String>,
    /// The number of the call it answers.
    pub reply_to: Option<u32>,
    /// The connection it is for.
    pub destination: Option<String>,
    /// The unique name of the connection that sent it, as the bus writes it.
    pub sender: Option<String>,
    /// Its arguments.
    pub body: Vec<Value>,
}

/// A message's header, and what it says of the body that comes after it.
pub(crate) struct Head {
    /// The message, with no body yet.
    pub(crate) message: Message,
    order: Order,
    signature: String,
    /// The length of the body.
    pub(crate) body: usize,
}

/// The sizes a message's first [`PREFIX`] bytes say.
pub(crate) struct Sizes {
    /// All of the header, up to where the body starts.
    pub(crate) header: usize,
    /// The body.
    pub(crate) body: usize,
}

const NOT_A_MESSAGE: Malformed = Malformed::Broken("this is not a D-Bus message");

impl Sizes {
    /// Reads them, and refuses what the specification does not allow before
    /// anything is made for it.
    pub(crate) fn read(prefix: &[u8]) -> Result<Self, Malformed> {
        let order = match prefix.first() {
            Some(b'l') => Order::Little,
            Some(b'B') => Order::Big,
            _ => return Err(NOT_A_MESSAGE),
        };
        let mut reader = Reader::new(prefix, order, 0);
        reader.uint32()?;
        let body = reader.uint32()? as usize;
        reader.uint32()?;
        let fields = reader.uint32()? as usize;
        if fields > LONGEST_FIELDS || body > LONGEST {
            return Err(Malformed::Broken("a message is longer than 128 MiB"));
        }
        let header = (PREFIX + fields).next_multiple_of(8);
        if header + body > LONGEST {
            return Err(Malformed::Broken("a message is longer than 128 MiB"));
        }
        Ok(Self { header, body })
    }
}

impl Head {
    /// Reads a header, all of it and nothing after it.
    pub(crate) fn read(header: &[u8]) -> Result<Self, Malformed> {
        let sizes = Sizes::read(header)?;
        let order = if header.first() == Some(&b'B') {
            Order::Big
        } else {
            Order::Little
        };
        let mut reader = Reader::new(header, order, usize::MAX);
        reader.byte()?;
        let kind = reader.byte()?;
        let flags = reader.byte()?;
        if reader.byte()? != VERSION {
            return Err(Malformed::Broken("a message is of another version"));
        }
        reader.uint32()?;
        let mut head = Self {
            message: Message {
                no_reply: flags & NO_REPLY != 0,
                no_start: flags & NO_START != 0,
                interactive: flags & INTERACTIVE != 0,
                serial: reader.uint32()?,
                ..Message::default()
            },
            order,
            signature: String::new(),
            body: sizes.body,
        };
        if head.message.serial == 0 {
            return Err(Malformed::Broken("a message has no number"));
        }
        let end = PREFIX + reader.uint32()? as usize;
        let mut fields = Reader::new(header.get(..end).ok_or(NOT_A_MESSAGE)?, order, usize::MAX);
        fields.skip(PREFIX)?;
        while !fields.is_at_end() {
            fields.align(8)?;
            head.field(&mut fields)?;
        }
        reader.skip(end - PREFIX)?;
        reader.align(8)?;
        head.require(kind)?;
        Ok(head)
    }

    /// Reads one field: its code, its type and its value.
    fn field(&mut self, reader: &mut Reader<'_>) -> Result<(), Malformed> {
        const WRONG: Malformed = Malformed::Broken("a header field is not valid");
        let code = reader.byte()?;
        let signature = reader.variant()?;
        let named = |reader: &mut Reader<'_>, valid: fn(&str) -> bool| {
            let name = reader.string()?;
            if signature != "s" || !valid(name) {
                return Err(WRONG);
            }
            Ok(Some(String::from(name)))
        };
        let message = &mut self.message;
        match code {
            0 => return Err(WRONG),
            PATH if signature == "o" => message.path = Some(reader.path()?.into()),
            INTERFACE => message.interface = named(reader, names::is_interface)?,
            MEMBER => message.member = named(reader, names::is_member)?,
            ERROR_NAME => message.error = named(reader, names::is_interface)?,
            REPLY_SERIAL if signature == "u" => {
                message.reply_to = Some(reader.uint32()?).filter(|&serial| serial != 0);
            }
            DESTINATION => message.destination = named(reader, names::is_bus)?,
            SENDER => message.sender = named(reader, names::is_bus)?,
            SIGNATURE if signature == "g" => self.signature = reader.signature()?.into(),
            PATH | REPLY_SERIAL | SIGNATURE => return Err(WRONG),
            DESCRIPTORS if signature != "u" => return Err(WRONG),
            // A field of a later version, or one that means nothing here: it
            // has to be well formed, and is ignored.
            _ => drop(reader.value(signature, 0)?),
        }
        Ok(())
    }

    /// Checks that the fields a message of this `kind` cannot do without came.
    fn require(&mut self, kind: u8) -> Result<(), Malformed> {
        let message = &mut self.message;
        let member = message.path.is_some() && message.member.is_some();
        let answer = message.reply_to.is_some();
        let (kind, complete) = match kind {
            0 => return Err(NOT_A_MESSAGE),
            1 => (Kind::Call, member),
            2 => (Kind::Return, answer),
            3 => (Kind::Error, answer && message.error.is_some()),
            4 => (Kind::Signal, member && message.interface.is_some()),
            _ => (Kind::Unknown, true),
        };
        message.kind = kind;
        if !complete {
            return Err(Malformed::Broken("a message lacks a field it needs"));
        }
        if self.signature.is_empty() != (self.body == 0) {
            return Err(Malformed::Broken("a message's body has no type"));
        }
        Ok(())
    }

    /// Reads the `body` that came after this header, of no more than `values`
    /// values.
    pub(crate) fn with_body(self, body: &[u8], values: usize) -> Result<Taken, Malformed> {
        let mut message = self.message;
        let mut reader = Reader::new(body, self.order, values);
        message.body = match reader.values(&self.signature, 0) {
            Err(Malformed::TooLarge) => return Ok(Taken::TooLarge(message)),
            read => read?,
        };
        if !reader.is_at_end() {
            return Err(Malformed::Broken(
                "a message's body is longer than its type",
            ));
        }
        Ok(Taken::Whole(message))
    }
}

impl Message {
    /// Reads the message `bytes` start with, and says how long it was. `None`
    /// when the rest of it has not come yet.
    ///
    /// # Errors
    ///
    /// When the bytes are not a message, or one larger than `limits`. Nothing
    /// is allocated for a size before it is checked.
    pub fn read(bytes: &[u8], limits: Limits) -> Result<Option<(Self, usize)>, Malformed> {
        let Some(prefix) = bytes.get(..PREFIX) else {
            return Ok(None);
        };
        let sizes = Sizes::read(prefix)?;
        if sizes.header > limits.header || sizes.body > limits.body {
            return Err(Malformed::TooLarge);
        }
        let end = sizes.header + sizes.body;
        let (Some(header), Some(body)) = (bytes.get(..sizes.header), bytes.get(sizes.header..end))
        else {
            return Ok(None);
        };
        match Head::read(header)?.with_body(body, limits.values)? {
            Taken::Whole(message) => Ok(Some((message, end))),
            _ => Err(Malformed::TooLarge),
        }
    }

    /// A call of `member`, of the `interface` of the object at `path`, for the
    /// program called `destination`.
    #[must_use]
    pub fn call(destination: &str, path: &str, interface: &str, member: &str) -> Self {
        Self {
            kind: Kind::Call,
            destination: Some(destination.into()),
            ..Self::about(path, interface, member)
        }
    }

    /// A signal of the object at `path`, for whoever listens. Give it a
    /// [`destination`](Self::destination) to tell one program alone.
    #[must_use]
    pub fn signal(path: &str, interface: &str, member: &str) -> Self {
        Self {
            kind: Kind::Signal,
            ..Self::about(path, interface, member)
        }
    }

    fn about(path: &str, interface: &str, member: &str) -> Self {
        Self {
            path: Some(path.into()),
            interface: Some(interface.into()),
            member: Some(member.into()),
            ..Self::default()
        }
    }

    /// The answer to this call when it went well, with nothing in it yet.
    #[must_use]
    pub fn into_answer(self) -> Self {
        Self {
            kind: Kind::Return,
            reply_to: Some(self.serial),
            destination: self.sender,
            ..Self::default()
        }
    }

    /// The answer to this call when it did not: the error called `name`, and
    /// what to tell a person.
    #[must_use]
    pub fn into_refusal(self, name: &str, text: &str) -> Self {
        Self {
            kind: Kind::Error,
            error: Some(name.into()),
            body: vec![text.into()],
            ..self.into_answer()
        }
    }

    /// This message with one more argument.
    #[must_use]
    pub fn arg(mut self, value: impl Into<Value>) -> Self {
        self.body.push(value.into());
        self
    }

    /// Writes this message at the end of `out`, in the byte order `order`.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] when a name in it is not one, a field its kind needs
    /// is missing, a value is not of the type its container says, or it is
    /// larger than D-Bus allows. `out` is then as it was.
    pub fn write(&self, order: Order, out: &mut Vec<u8>) -> Result<(), Error> {
        let start = out.len();
        let written = self.write_all(&mut Writer::new(out, order), order);
        if written.is_err() {
            out.truncate(start);
        }
        written
    }

    fn write_all(&self, writer: &mut Writer<'_>, order: Order) -> Result<(), Error> {
        const NO_NAME: Error = Error::Invalid("a message has a name that is not one");
        let member = self.path.is_some() && self.member.is_some();
        let (kind, complete) = match self.kind {
            Kind::Unknown => (0, false),
            Kind::Call => (1, member),
            Kind::Return => (2, self.reply_to.is_some()),
            Kind::Error => (3, self.reply_to.is_some() && self.error.is_some()),
            Kind::Signal => (4, member && self.interface.is_some()),
        };
        if !complete || self.serial == 0 {
            return Err(Error::Invalid("a message lacks a field it needs"));
        }
        let signature = value::sign_all(&self.body);
        if !signature::is_valid(&signature) {
            return Err(Error::Invalid("a value's type is not one D-Bus has"));
        }

        writer.byte(match order {
            Order::Little => b'l',
            Order::Big => b'B',
        });
        writer.byte(kind);
        let flag = |set: bool, bit: u8| if set { bit } else { 0 };
        writer.byte(
            flag(self.no_reply, NO_REPLY)
                | flag(self.no_start, NO_START)
                | flag(self.interactive, INTERACTIVE),
        );
        writer.byte(VERSION);
        writer.uint32(0);
        let body = writer.len();
        writer.uint32(self.serial);
        writer.uint32(0);

        let names = [
            (PATH, "o", &self.path),
            (INTERFACE, "s", &self.interface),
            (MEMBER, "s", &self.member),
            (ERROR_NAME, "s", &self.error),
            (DESTINATION, "s", &self.destination),
            (SENDER, "s", &self.sender),
        ];
        for (code, kind, name) in names {
            let Some(name) = name else { continue };
            let valid = match code {
                PATH => names::is_path(name),
                MEMBER => names::is_member(name),
                DESTINATION | SENDER => names::is_bus(name),
                _ => names::is_interface(name),
            };
            if !valid {
                return Err(NO_NAME);
            }
            writer.align(8);
            writer.byte(code);
            writer.signature(kind)?;
            writer.string(name)?;
        }
        if let Some(serial) = self.reply_to {
            writer.align(8);
            writer.byte(REPLY_SERIAL);
            writer.signature("u")?;
            writer.uint32(serial);
        }
        if !signature.is_empty() {
            writer.align(8);
            writer.byte(SIGNATURE);
            writer.signature("g")?;
            writer.signature(&signature)?;
        }
        writer.fill_length(PREFIX, PREFIX, LONGEST_FIELDS)?;

        writer.align(8);
        let from = writer.len();
        writer.values(&self.body, &signature, 0)?;
        writer.fill_length(body, from, LONGEST - from)
    }

    /// Why a call failed, from the message that says so.
    pub(crate) fn into_error(self) -> Error {
        let text = self.body.into_iter().next().and_then(Value::into_string);
        Error::Refused {
            name: self.error.unwrap_or_default(),
            message: text.unwrap_or_default(),
        }
    }
}
