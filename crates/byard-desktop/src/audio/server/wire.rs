//! The messages as they are on the socket.
//!
//! `pulseaudio` writes them, and has the numbers they are made of. Its readers
//! of devices and streams are not used: they end at the first value they have
//! no name for, and the whole list with it. An output that takes a sound
//! format of films, which both servers offer and the crate does not know, would leave
//! a shell with no sound at all. Here what is not shown is passed over.

use std::io::{self, ErrorKind};

use pulseaudio::protocol::{
    self, Command, CommandTag, DESCRIPTOR_SIZE, MAX_VERSION, ProtocolError, PulseError,
    SubscriptionEvent, Tag, TagStructReader,
};
use tokio::io::{AsyncRead, AsyncReadExt as _};

use super::things::{Device, Kind, Level, Stream, clean};

/// The longest message that is read. One stream takes about two thousand
/// bytes, so this is more than any list has.
const LONGEST: usize = 16 * 1024 * 1024;
/// How much is read at a time, and kept between messages.
const ROOM: usize = 16 * 1024;
/// The oldest protocol that is spoken: that of 2012.
const OLDEST: u16 = 24;

type Read<T> = Result<T, ProtocolError>;

/// What is written and has not been sent.
#[derive(Default)]
pub(super) struct Outgoing {
    bytes: Vec<u8>,
    last: u32,
}

impl Outgoing {
    /// Adds `command`, and gives the number its answer will have.
    pub fn add(&mut self, command: &Command) -> Read<u32> {
        self.last = self.last.wrapping_add(1);
        protocol::write_command_message(&mut self.bytes, self.last, command, MAX_VERSION)?;
        Ok(self.last)
    }

    pub fn unsent(&self) -> &[u8] {
        &self.bytes
    }

    pub fn sent(&mut self, count: usize) {
        self.bytes.drain(..count);
    }
}

/// What has been read of a message that is not whole yet.
#[derive(Default)]
pub(super) struct Incoming {
    bytes: Vec<u8>,
}

impl Incoming {
    /// Reads what there is, once there is any. Nothing means that the server
    /// went.
    pub async fn fill(&mut self, from: &mut (impl AsyncRead + Unpin)) -> io::Result<usize> {
        self.bytes.reserve(ROOM);
        from.read_buf(&mut self.bytes).await
    }

    /// Hands every whole message to `take`.
    pub fn each<E: From<ProtocolError>>(
        &mut self,
        mut take: impl FnMut(&[u8]) -> Result<(), E>,
    ) -> Result<(), E> {
        let mut left = &self.bytes[..];
        while let Some((mut header, rest)) = left.split_at_checked(DESCRIPTOR_SIZE) {
            let header = protocol::read_descriptor(&mut header)?;
            let length = usize::try_from(header.length).unwrap_or(usize::MAX);
            if length > LONGEST {
                return Err(broken("a message is too long").into());
            }
            let Some((message, rest)) = rest.split_at_checked(length) else {
                break;
            };
            left = rest;
            // The others carry sound, and nobody here plays or records any.
            if header.channel == u32::MAX {
                take(message)?;
            }
        }
        let read = self.bytes.len() - left.len();
        self.bytes.drain(..read);
        if self.bytes.is_empty() {
            self.bytes.shrink_to(ROOM);
        }
        Ok(())
    }
}

fn broken(what: &str) -> ProtocolError {
    ProtocolError::Invalid(what.into())
}

/// What the server says.
pub(super) enum Message<'a> {
    /// What was asked for by the message of this number.
    Answer(u32, Fields<'a>),
    /// Why it was not done.
    Refused(u32, PulseError),
    Changed(SubscriptionEvent),
    /// Something nobody asked for.
    Other,
}

/// Reads one message. `version` is what both ends speak, once it is known.
pub(super) fn message(bytes: &[u8], version: u16) -> Read<Message<'_>> {
    let mut fields = Fields {
        left: bytes,
        version,
    };
    let command = fields.number()?;
    let number = fields.number()?;
    Ok(if command == CommandTag::Reply as u32 {
        Message::Answer(number, fields)
    } else if command == CommandTag::Error as u32 {
        let why = fields.reader().read_enum();
        Message::Refused(number, why.unwrap_or(PulseError::Unknown))
    } else if command == CommandTag::SubscribeEvent as u32 {
        let news = fields.reader().read();
        news.map_or(Message::Other, Message::Changed)
    } else {
        Message::Other
    })
}

/// What is left to read of a message.
pub(super) struct Fields<'a> {
    left: &'a [u8],
    version: u16,
}

impl<'a> Fields<'a> {
    pub fn is_empty(&self) -> bool {
        self.left.is_empty()
    }

    fn reader(&mut self) -> TagStructReader<'_> {
        TagStructReader::new(&mut self.left, self.version)
    }

    fn number(&mut self) -> Read<u32> {
        self.reader().read_u32()
    }

    fn index(&mut self) -> Read<Option<u32>> {
        self.reader().read_index()
    }

    fn truth(&mut self) -> Read<bool> {
        self.reader().read_bool()
    }

    fn take(&mut self, count: usize) -> Read<&'a [u8]> {
        let (taken, left) = self
            .left
            .split_at_checked(count)
            .ok_or_else(|| ProtocolError::Io(ErrorKind::UnexpectedEof.into()))?;
        self.left = left;
        Ok(taken)
    }

    fn byte(&mut self) -> Read<usize> {
        Ok(usize::from(self.take(1)?[0]))
    }

    /// Passes over `tag`, and `count` bytes after it.
    fn pass(&mut self, tag: Tag, count: usize) -> Read<()> {
        if self.byte()? != usize::from(tag as u8) {
            return Err(broken("a field is not what it should be"));
        }
        self.take(count).map(drop)
    }

    /// A text, as the program that wrote it left it.
    fn text(&mut self) -> Read<Option<&'a [u8]>> {
        let tag = self.byte()?;
        if tag == usize::from(Tag::StringNull as u8) {
            return Ok(None);
        }
        let end = self.left.iter().position(|byte| *byte == 0);
        match end {
            Some(end) if tag == usize::from(Tag::String as u8) => {
                let text = self.take(end)?;
                self.take(1)?;
                Ok(Some(text))
            }
            _ => Err(broken("a text is not one")),
        }
    }

    /// The volume of each channel.
    fn channels(&mut self) -> Read<Vec<u32>> {
        self.pass(Tag::CVolume, 0)?;
        let count = self.byte()?;
        let number = |bytes: &[u8]| bytes.iter().fold(0, |n, byte| n << 8 | u32::from(*byte));
        Ok(self.take(count * 4)?.chunks_exact(4).map(number).collect())
    }

    fn pass_layout(&mut self) -> Read<()> {
        self.pass(Tag::SampleSpec, 6)?;
        self.pass(Tag::ChannelMap, 0)?;
        let count = self.byte()?;
        self.take(count).map(drop)
    }

    /// Hands every property to `take`: its name, and its value without the
    /// zero that ends a text.
    fn properties(&mut self, mut take: impl FnMut(&'a [u8], &'a [u8])) -> Read<()> {
        self.pass(Tag::PropList, 0)?;
        while let Some(name) = self.text()? {
            let length = self.number()?;
            self.pass(Tag::Arbitrary, 4)?;
            let value = self.take(usize::try_from(length).unwrap_or(usize::MAX))?;
            take(name, value.strip_suffix(&[0]).unwrap_or(value));
        }
        Ok(())
    }

    fn pass_format(&mut self) -> Read<()> {
        self.pass(Tag::FormatInfo, 0)?;
        self.pass(Tag::U8, 1)?;
        self.properties(|_, _| {})
    }

    /// The version both ends speak, from the answer to the first message.
    pub fn agreed(&mut self) -> Read<u16> {
        // The upper half says what sound can be sent through.
        let theirs = u16::try_from(self.number()? & 0xffff).unwrap_or(0);
        if theirs < OLDEST {
            return Err(ProtocolError::UnsupportedVersion(theirs));
        }
        Ok(theirs.min(MAX_VERSION))
    }

    /// The names of the output and the input that programs use.
    pub fn defaults(&mut self) -> Read<[Option<&'a [u8]>; 2]> {
        for _ in 0..4 {
            self.text()?;
        }
        self.pass(Tag::SampleSpec, 6)?;
        Ok([self.text()?, self.text()?])
    }

    /// An output or an input. Both are written alike.
    pub fn device(&mut self, kind: Kind) -> Read<(u32, Device)> {
        let index = self.number()?;
        let name = self.text()?.unwrap_or_default();
        let label = self.text()?.unwrap_or_default();
        self.pass_layout()?;
        self.index()?;
        let channels = self.channels()?;
        let muted = self.truth()?;
        // An output says which input repeats it, and an input which output it
        // repeats.
        let other = self.index()?;
        self.text()?;
        self.pass(Tag::Usec, 8)?;
        self.text()?;
        let flags = self.number()?;
        let (mut form, mut api) = (&[][..], None);
        self.properties(|name, value| match name {
            b"device.form_factor" => form = value,
            b"device.api" => api = Some(value),
            _ => {}
        })?;
        self.pass(Tag::Usec, 8)?;
        self.pass(Tag::Volume, 4)?;
        for _ in 0..3 {
            self.number()?;
        }
        let port = self.port()?;
        let formats = self.byte_field()?;
        for _ in 0..formats {
            self.pass_format()?;
        }
        let device = Device {
            name: std::ffi::CString::new(name).map_err(|_| broken("a name has a zero"))?,
            id: format!("{}{}", kind.prefix(), String::from_utf8_lossy(name)),
            label: clean(if label.is_empty() { name } else { label }),
            kind: what_it_is(kind, port, form, api.is_some(), flags),
            level: Level::new(channels, muted),
            repeats: other.filter(|_| kind == Kind::Input),
        };
        Ok((index, device))
    }

    fn byte_field(&mut self) -> Read<usize> {
        self.pass(Tag::U8, 0)?;
        self.byte()
    }

    /// What the plug in use is for, by the server's number.
    fn port(&mut self) -> Read<u32> {
        let count = self.number()?;
        let mut ports = Vec::new();
        for _ in 0..count {
            let name = self.text()?;
            self.text()?;
            self.number()?;
            self.number()?;
            let mut what = 0;
            if self.version >= 34 {
                self.text()?;
                what = self.number()?;
            }
            ports.push((name, what));
        }
        let active = self.text()?;
        let port = ports.iter().find(|(name, _)| *name == active);
        Ok(port.map_or(0, |(_, what)| *what))
    }

    /// What a program plays or records.
    pub fn stream(&mut self, kind: Kind) -> Read<(u32, Stream)> {
        let index = self.number()?;
        let title = self.text()?.unwrap_or_default();
        self.index()?;
        self.index()?;
        let device = self.index()?;
        self.pass_layout()?;
        let playing = kind == Kind::Playing;
        // The two kinds have the same fields in another order.
        let mut channels = Vec::new();
        if playing {
            channels = self.channels()?;
        }
        self.pass(Tag::Usec, 8)?;
        self.pass(Tag::Usec, 8)?;
        let resampled = self.text()?;
        self.text()?;
        let mut muted = playing && self.truth()?;
        let mut names: [&[u8]; 3] = [&[]; 3];
        let mut icon: &[u8] = &[];
        let mut meter = resampled == Some(b"peaks");
        self.properties(|name, value| match name {
            b"application.name" => names[0] = value,
            b"application.process.binary" => names[1] = value,
            b"node.name" => names[2] = value,
            b"application.icon_name" => icon = value,
            b"resample.peaks" => meter |= value == b"true",
            _ => {}
        })?;
        let paused = self.truth()?;
        if !playing {
            channels = self.channels()?;
            muted = self.truth()?;
        }
        // Whether it has a volume, and whether it can be set.
        self.truth()?;
        self.truth()?;
        self.pass_format()?;
        let app = names.into_iter().find(|name| !name.is_empty());
        let stream = Stream {
            id: format!("{}{index}", kind.prefix()),
            app: clean(app.unwrap_or(title)),
            title: clean(title),
            icon: icon_source(if icon.is_empty() { names[1] } else { icon }),
            level: Level::new(channels, muted),
            paused,
            device,
            meter,
        };
        Ok((index, stream))
    }
}

/// An icon by its name in the theme, as `Image` takes one (RFC-0083 §9). A
/// program could name any file there is, so one with a path is none.
fn icon_source(name: &[u8]) -> String {
    let name = clean(name);
    if name.is_empty() || name.contains('/') {
        return String::new();
    }
    format!("icon:{name}")
}

/// The word for a device: by the plug in use, by its form, and by what is
/// behind it.
fn what_it_is(kind: Kind, port: u32, form: &[u8], hardware: bool, flags: u32) -> &'static str {
    const NETWORK: u32 = 0x0008;

    match port {
        1 | 4 => return "line",
        2 | 16 | 19 => return "speakers",
        3 => return "headphones",
        5 => return "microphone",
        6 | 17 => return "headset",
        7 | 8 | 20 => return "phone",
        9 => return "digital",
        10 | 11 | 13 => return "screen",
        18 => return "car",
        21 => return "network",
        _ => {}
    }
    match form {
        b"speaker" | b"hifi" | b"portable" => "speakers",
        b"headphone" => "headphones",
        b"headset" | b"hands-free" => "headset",
        b"microphone" => "microphone",
        b"webcam" => "camera",
        b"handset" => "phone",
        b"tv" => "screen",
        b"car" => "car",
        _ if flags & NETWORK != 0 => "network",
        _ if !hardware => "virtual",
        _ if kind == Kind::Input => "microphone",
        _ => "speakers",
    }
}

#[cfg(test)]
mod tests;
