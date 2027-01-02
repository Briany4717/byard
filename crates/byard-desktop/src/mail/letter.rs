//! What is in a letter: its pieces, and the words of each.

use std::borrow::Cow;
use std::fmt::Write as _;

use mail_parser::{HeaderValue, Message, MessageParser, MimeHeaders as _};

use super::reply::Value;

/// The largest text that is shown of a letter.
pub(super) const TEXT: u32 = 1 << 20;

/// How many pieces of a letter are looked at.
const PIECES: usize = 200;

/// A piece of a letter that has none inside.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Piece {
    /// Its number for the server, such as `1.2`.
    pub at: String,
    /// Its kind in lower case, such as `text/plain`.
    pub kind: String,
    /// What says how its letters are written, and its name, as in the head of a
    /// letter.
    head: String,
    pub coding: Coding,
    /// How many bytes it has as it is sent.
    pub size: u32,
    /// Whether the letter says that it is a file.
    attached: bool,
}

/// How the bytes of a piece are written to go through mail.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Coding {
    Plain,
    Base64,
    Quoted,
}

/// The pieces of a letter, from what the server says of its structure.
pub(super) fn pieces(structure: &Value<'_>) -> Vec<Piece> {
    let mut pieces = Vec::new();
    gather(structure, "", &mut pieces);
    pieces
}

fn gather(value: &Value<'_>, at: &str, pieces: &mut Vec<Piece>) {
    let Some(list) = value.list() else {
        return;
    };
    let many = matches!(list.first(), Some(Value::List(_)));
    if many {
        for (nth, inside) in list.iter().enumerate() {
            if pieces.len() >= PIECES || inside.list().is_none() {
                break;
            }
            let dot = if at.is_empty() { "" } else { "." };
            gather(inside, &format!("{at}{dot}{}", nth + 1), pieces);
        }
        return;
    }
    let [kind, subkind, params, _, _, coding, size, rest @ ..] = list else {
        return;
    };
    let word = |value: &Value<'_>| value.text().unwrap_or_default().to_ascii_lowercase();
    let kind = format!("{}/{}", word(kind), word(subkind));
    let mut head = format!("Content-Type: {}", clean(&kind));
    write(&mut head, params);
    // Where it is says how long the rest is: a text has its lines first.
    let disposition = rest.iter().find_map(|value| {
        let [what, params] = value.list()? else {
            return None;
        };
        let what = what.text()?.to_ascii_lowercase();
        ["attachment", "inline"]
            .contains(&what.as_str())
            .then_some((what, params))
    });
    if let Some((what, params)) = &disposition {
        let _ = write!(head, "\r\nContent-Disposition: {what}");
        write(&mut head, params);
    }
    let coding = word(coding);
    let attached = disposition.is_some_and(|(what, _)| what == "attachment");
    pieces.push(Piece {
        at: if at.is_empty() {
            String::from("1")
        } else {
            String::from(at)
        },
        kind,
        head,
        coding: match coding.as_str() {
            "base64" => Coding::Base64,
            "quoted-printable" => Coding::Quoted,
            _ => Coding::Plain,
        },
        size: size.number().unwrap_or(0),
        attached,
    });
}

/// `text` with nothing in it that ends a line of the head.
fn clean(text: &str) -> Cow<'_, str> {
    if text.contains(char::is_control) {
        Cow::Owned(text.replace(char::is_control, " "))
    } else {
        Cow::Borrowed(text)
    }
}

/// Writes the parameters of a field of the head.
fn write(head: &mut String, params: &Value<'_>) {
    for pair in params.list().unwrap_or_default().chunks_exact(2) {
        let (Some(name), Some(value)) = (pair[0].text(), pair[1].text()) else {
            continue;
        };
        let (name, value) = (clean(&name), clean(&value));
        // One with a star says itself how it is written, and has no quotes.
        let _ = if name.ends_with('*') {
            write!(head, ";\r\n {name}={value}")
        } else {
            let value = value.replace('\\', "\\\\").replace('"', "\\\"");
            write!(head, ";\r\n {name}=\"{value}\"")
        };
    }
}

impl Piece {
    fn named(&self) -> Option<String> {
        let head = format!("{}\r\n\r\n", self.head);
        let message = MessageParser::default().parse_headers(head.as_bytes())?;
        let name = message.attachment_name()?.trim();
        (!name.is_empty()).then(|| String::from(name))
    }

    /// What the file is called, when this is one and not the letter's words.
    pub fn file(&self) -> Option<String> {
        let name = self.named();
        if !self.attached && name.is_none() {
            return None;
        }
        Some(name.unwrap_or_else(|| {
            let what = self.kind.rsplit('/').next().unwrap_or("file");
            format!("{}.{what}", self.at)
        }))
    }

    /// How large it is once it is read, near enough.
    pub fn whole(&self) -> u32 {
        match self.coding {
            // Four letters are three bytes, and each line ends with two more.
            Coding::Base64 => u32::try_from(u64::from(self.size) * 57 / 78).unwrap_or(u32::MAX),
            Coding::Plain | Coding::Quoted => self.size,
        }
    }

    /// The words of a text piece, whose bytes are `body`.
    pub fn words(&self, body: &[u8]) -> String {
        let coding = match self.coding {
            Coding::Plain => "8bit",
            Coding::Base64 => "base64",
            Coding::Quoted => "quoted-printable",
        };
        let mut whole = Vec::with_capacity(self.head.len() + body.len() + 64);
        whole.extend_from_slice(self.head.as_bytes());
        whole.extend_from_slice(b"\r\nContent-Transfer-Encoding: ");
        whole.extend_from_slice(coding.as_bytes());
        whole.extend_from_slice(b"\r\n\r\n");
        whole.extend_from_slice(body);
        let message = MessageParser::default().parse(&whole);
        let Some(message) = &message else {
            return String::new();
        };
        if self.kind == "text/html" {
            let page = message.body_html(0).unwrap_or_default();
            return tidy(&super::page::text(&page));
        }
        tidy(&message.body_text(0).unwrap_or_default())
    }
}

/// The piece with the letter's words: the plain ones, or else the page.
pub(super) fn words(pieces: &[Piece]) -> [Option<&Piece>; 2] {
    ["text/plain", "text/html"].map(|kind| {
        pieces
            .iter()
            .find(|piece| piece.kind == kind && piece.file().is_none())
    })
}

/// `text` with one way to end a line, and never more than one empty after
/// another: pages turned into text are mostly those.
fn tidy(text: &str) -> String {
    let mut tidy = String::with_capacity(text.len());
    let mut empty = 0;
    for line in text.lines() {
        let line = line.trim_end();
        empty = if line.is_empty() { empty + 1 } else { 0 };
        if empty < 2 && (empty == 0 || !tidy.is_empty()) {
            tidy.push_str(line);
            tidy.push('\n');
        }
    }
    tidy.truncate(tidy.trim_end().len());
    tidy
}

/// The head of a letter, read.
pub(super) fn head(bytes: &[u8]) -> Option<Message<'_>> {
    MessageParser::default().parse_headers(bytes)
}

/// Who a letter is from: a name, or the address again, and the address.
pub(super) fn sender(head: &Message<'_>) -> (String, String) {
    let first = head.from().and_then(|from| from.first());
    let address = first.and_then(|one| one.address()).unwrap_or_default();
    let name = first.and_then(|one| one.name()).unwrap_or_default();
    let name = if name.trim().is_empty() {
        address
    } else {
        name
    };
    (line(name), String::from(address))
}

/// `name <address>` for each of a field's.
pub(super) fn people(field: Option<&mail_parser::Address<'_>>) -> Vec<String> {
    let all = field.into_iter().flat_map(|all| all.iter());
    all.filter_map(|one| {
        let address = one.address()?;
        Some(match one.name().filter(|name| !name.trim().is_empty()) {
            Some(name) => format!("{} <{address}>", line(name)),
            None => String::from(address),
        })
    })
    .collect()
}

/// What a letter is about.
pub(super) fn subject(head: &Message<'_>) -> String {
    line(head.subject().unwrap_or_default())
}

/// Whether a letter says that it has more than its words.
pub(super) fn has_files(head: &Message<'_>) -> bool {
    matches!(head.header(mail_parser::HeaderName::ContentType), Some(HeaderValue::ContentType(kind))
        if kind.ctype().eq_ignore_ascii_case("multipart")
            && kind.subtype().is_some_and(|sub| sub.eq_ignore_ascii_case("mixed")))
}

/// `text` in one line.
fn line(text: &str) -> String {
    let mut words = text.split_whitespace();
    let mut line = String::with_capacity(text.len());
    if let Some(first) = words.next() {
        line.push_str(first);
    }
    for word in words {
        line.push(' ');
        line.push_str(word);
    }
    line.retain(|c| !c.is_control());
    line
}

/// Turns the pieces of a file as they are sent into its bytes, as they come.
pub(super) struct Decoder {
    coding: Coding,
    /// What came of a group that is not whole.
    left: Vec<u8>,
}

impl Decoder {
    pub const fn new(coding: Coding) -> Self {
        Self {
            coding,
            left: Vec::new(),
        }
    }

    /// Adds the bytes of `some` to `to`.
    pub fn take(&mut self, some: &[u8], to: &mut Vec<u8>) {
        match self.coding {
            Coding::Plain => to.extend_from_slice(some),
            Coding::Base64 => {
                for byte in some {
                    let Some(six) = six(*byte) else {
                        continue;
                    };
                    self.left.push(six);
                    if let [a, b, c, d] = *self.left {
                        to.extend_from_slice(&[a << 2 | b >> 4, b << 4 | c >> 2, c << 6 | d]);
                        self.left.clear();
                    }
                }
            }
            Coding::Quoted => {
                for byte in some {
                    match (self.left.as_slice(), byte) {
                        ([], b'=') => self.left.push(b'='),
                        ([], byte) => to.push(*byte),
                        // A line that goes on in the next.
                        ([_], b'\r') => {}
                        ([_], b'\n') => self.left.clear(),
                        ([_], byte) => self.left.push(*byte),
                        ([_, high, ..], low) => {
                            match (hex(*high), hex(*low)) {
                                (Some(high), Some(low)) => to.push(high << 4 | low),
                                _ => to.extend_from_slice(&[b'=', *high, *low]),
                            }
                            self.left.clear();
                        }
                    }
                }
            }
        }
    }

    /// Adds what was left to `to`, once all came.
    pub fn end(self, to: &mut Vec<u8>) {
        match (self.coding, self.left.as_slice()) {
            (Coding::Base64, [a, b, rest @ ..]) => {
                to.push(a << 2 | b >> 4);
                if let [c] = rest {
                    to.push(b << 4 | c >> 2);
                }
            }
            (Coding::Quoted, left) if left.len() > 1 => to.extend_from_slice(left),
            _ => {}
        }
    }
}

fn six(byte: u8) -> Option<u8> {
    Some(match byte {
        b'A'..=b'Z' => byte - b'A',
        b'a'..=b'z' => byte - b'a' + 26,
        b'0'..=b'9' => byte - b'0' + 52,
        b'+' => 62,
        b'/' => 63,
        _ => return None,
    })
}

fn hex(byte: u8) -> Option<u8> {
    char::from(byte)
        .to_digit(16)
        .and_then(|digit| u8::try_from(digit).ok())
}

/// `bytes` in base64, for the words that let a person in.
pub(super) fn base64(bytes: &[u8]) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for group in bytes.chunks(3) {
        let whole = group
            .iter()
            .fold(0_u32, |all, byte| all << 8 | u32::from(*byte));
        let whole = whole << (8 * (3 - group.len()));
        for nth in 0..4 {
            let six = (whole >> (18 - 6 * nth)) & 63;
            let letter = LETTERS[six as usize];
            text.push(if nth > group.len() {
                '='
            } else {
                char::from(letter)
            });
        }
    }
    text
}
