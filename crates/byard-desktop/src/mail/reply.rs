//! What a mail server says, as IMAP writes it (RFC 9051 §7 and §9).

use std::borrow::Cow;

/// How deep a list may go. A letter inside a letter takes two.
const DEPTH: usize = 64;

/// A value of a reply.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Value<'a> {
    Nil,
    /// A word with no quotes: a number, a flag or a name.
    Word(&'a [u8]),
    /// A text, which may be any bytes.
    Text(Cow<'a, [u8]>),
    List(Vec<Self>),
}

impl Value<'_> {
    /// Its bytes, when it is a word or a text.
    pub fn bytes(&self) -> Option<&[u8]> {
        match self {
            Self::Word(word) => Some(word),
            Self::Text(text) => Some(text),
            Self::Nil | Self::List(_) => None,
        }
    }

    pub fn text(&self) -> Option<Cow<'_, str>> {
        self.bytes().map(String::from_utf8_lossy)
    }

    pub fn number(&self) -> Option<u32> {
        number(self.bytes()?)
    }

    pub fn list(&self) -> Option<&[Self]> {
        match self {
            Self::List(list) => Some(list),
            _ => None,
        }
    }

    pub fn is(&self, word: &str) -> bool {
        self.bytes()
            .is_some_and(|b| b.eq_ignore_ascii_case(word.as_bytes()))
    }
}

pub(super) fn number(digits: &[u8]) -> Option<u32> {
    std::str::from_utf8(digits).ok()?.parse().ok()
}

/// How an order ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum End {
    Ok,
    No,
    Bad,
}

/// One reply.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Reply<'a> {
    /// `+`: it waits for the rest.
    Go(&'a [u8]),
    /// An order of ours ended.
    Done {
        tag: &'a [u8],
        end: End,
        /// What is between brackets, and then what it says to a person.
        code: &'a [u8],
        text: &'a [u8],
    },
    /// `* OK`, `* NO`, `* BAD`, `* BYE` or `* PREAUTH`.
    Says {
        what: &'a [u8],
        code: &'a [u8],
        text: &'a [u8],
    },
    /// Something of the letter with this number, or a number of them.
    Of(u32, &'a [u8], Value<'a>),
    /// Anything else, by its name.
    Tells(&'a [u8], Vec<Value<'a>>),
}

/// Reads a whole reply, with the line end that closes it. `None` for what is
/// none.
pub(super) fn reply(bytes: &[u8]) -> Option<Reply<'_>> {
    let line = bytes.strip_suffix(b"\n")?;
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    let (head, rest) = word(line);
    match head {
        b"+" => Some(Reply::Go(rest)),
        b"*" => told(rest),
        tag => {
            let (end, rest) = word(rest);
            let end = match () {
                () if end.eq_ignore_ascii_case(b"OK") => End::Ok,
                () if end.eq_ignore_ascii_case(b"NO") => End::No,
                () if end.eq_ignore_ascii_case(b"BAD") => End::Bad,
                () => return None,
            };
            let (code, text) = coded(rest);
            Some(Reply::Done {
                tag,
                end,
                code,
                text,
            })
        }
    }
}

fn told(line: &[u8]) -> Option<Reply<'_>> {
    let (name, rest) = word(line);
    if [&b"OK"[..], b"NO", b"BAD", b"BYE", b"PREAUTH"]
        .iter()
        .any(|what| name.eq_ignore_ascii_case(what))
    {
        let (code, text) = coded(rest);
        return Some(Reply::Says {
            what: name,
            code,
            text,
        });
    }
    if let Some(of) = number(name) {
        let (what, rest) = word(rest);
        let mut read = Read(rest);
        let value = if rest.is_empty() {
            Value::Nil
        } else {
            read.value(0)?
        };
        return Some(Reply::Of(of, what, value));
    }
    let mut read = Read(rest);
    Some(Reply::Tells(name, read.values(0, None)?))
}

/// The first word, and what follows it.
fn word(line: &[u8]) -> (&[u8], &[u8]) {
    match line.iter().position(|b| *b == b' ') {
        Some(at) => (&line[..at], &line[at + 1..]),
        None => (line, &[]),
    }
}

/// What is between brackets at the start, and the rest.
fn coded(line: &[u8]) -> (&[u8], &[u8]) {
    let inside = line.strip_prefix(b"[").and_then(|rest| {
        let end = rest.iter().position(|b| *b == b']')?;
        Some((&rest[..end], rest[end + 1..].trim_ascii_start()))
    });
    inside.unwrap_or((&[], line))
}

/// What is left to read.
struct Read<'a>(&'a [u8]);

impl<'a> Read<'a> {
    /// The values up to `close`, or to the end.
    fn values(&mut self, depth: usize, close: Option<u8>) -> Option<Vec<Value<'a>>> {
        let mut values = Vec::new();
        loop {
            self.0 = self.0.trim_ascii_start();
            match (self.0.first(), close) {
                (None, None) => return Some(values),
                (Some(byte), Some(close)) if *byte == close => {
                    self.0 = &self.0[1..];
                    return Some(values);
                }
                (None, Some(_)) => return None,
                _ => values.push(self.value(depth)?),
            }
        }
    }

    fn value(&mut self, depth: usize) -> Option<Value<'a>> {
        match self.0.first()? {
            b'(' if depth < DEPTH => {
                self.0 = &self.0[1..];
                self.values(depth + 1, Some(b')')).map(Value::List)
            }
            b'(' | b')' => None,
            b'"' => self.quoted(),
            b'{' => self.counted(),
            _ => self.word(),
        }
    }

    fn quoted(&mut self) -> Option<Value<'a>> {
        let text = &self.0[1..];
        let mut from = 0;
        let mut whole: Option<Vec<u8>> = None;
        let mut at = 0;
        loop {
            match text.get(at)? {
                b'"' => break,
                b'\\' => {
                    // The next one is itself, whatever it is.
                    let so_far = whole.get_or_insert_default();
                    so_far.extend_from_slice(&text[from..at]);
                    from = at + 1;
                    at += 2;
                }
                _ => at += 1,
            }
        }
        self.0 = &text[at + 1..];
        Some(Value::Text(match whole {
            None => Cow::Borrowed(&text[..at]),
            Some(mut whole) => {
                whole.extend_from_slice(&text[from..at]);
                Cow::Owned(whole)
            }
        }))
    }

    /// `{3}`, a line end, and three bytes.
    fn counted(&mut self) -> Option<Value<'a>> {
        let end = self.0.iter().position(|b| *b == b'\n')?;
        let count = usize::try_from(ahead(&self.0[..=end])?).ok()?;
        let (text, rest) = self.0[end + 1..].split_at_checked(count)?;
        self.0 = rest;
        Some(Value::Text(Cow::Borrowed(text)))
    }

    /// A word, which has all that is between its brackets:
    /// `BODY[HEADER.FIELDS (FROM)]` is one.
    fn word(&mut self) -> Option<Value<'a>> {
        let mut inside = false;
        let end = self.0.iter().position(|byte| {
            match byte {
                b'[' => inside = true,
                b']' => inside = false,
                b' ' | b'(' | b')' => return !inside,
                _ => {}
            }
            false
        });
        let (word, rest) = self.0.split_at(end.unwrap_or(self.0.len()));
        self.0 = rest;
        if word.is_empty() {
            return None;
        }
        Some(if word.eq_ignore_ascii_case(b"NIL") {
            Value::Nil
        } else {
            Value::Word(word)
        })
    }
}

/// How many bytes of a text follow `line`, when it ends with `{3}`.
pub(super) fn ahead(line: &[u8]) -> Option<u32> {
    let line = line.strip_suffix(b"\n")?;
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    let line = line.strip_suffix(b"}")?;
    let line = line.strip_suffix(b"+").unwrap_or(line);
    number(&line[line.iter().rposition(|b| *b == b'{')? + 1..])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(word: &str) -> Value<'_> {
        Value::Word(word.as_bytes())
    }

    fn text(text: &str) -> Value<'_> {
        Value::Text(Cow::Borrowed(text.as_bytes()))
    }

    #[test]
    fn a_reply_is_read_with_the_texts_it_counts() {
        let bytes = b"* 12 FETCH (UID 7 FLAGS (\\Seen) BODY[HEADER.FIELDS (FROM TO)] {5}\r\na)\r\nb X \"q\\\"\\\\z\" Y NIL)\r\n";
        let Some(Reply::Of(12, b"FETCH", Value::List(list))) = reply(bytes) else {
            panic!("{:?}", reply(bytes));
        };
        let expected = [
            word("UID"),
            word("7"),
            word("FLAGS"),
            Value::List(vec![word("\\Seen")]),
            word("BODY[HEADER.FIELDS (FROM TO)]"),
            text("a)\r\nb"),
            word("X"),
            text("q\"\\z"),
            word("Y"),
            Value::Nil,
        ];
        assert_eq!(list, expected);
        assert_eq!(list[1].number(), Some(7));
    }

    #[test]
    fn what_ends_an_order_says_how() {
        assert_eq!(
            reply(b"a1 NO [AUTHENTICATIONFAILED] Wrong password\r\n"),
            Some(Reply::Done {
                tag: b"a1",
                end: End::No,
                code: b"AUTHENTICATIONFAILED",
                text: b"Wrong password",
            })
        );
        assert_eq!(
            reply(b"* ok still here\n"),
            Some(Reply::Says {
                what: b"ok",
                code: b"",
                text: b"still here",
            })
        );
        assert_eq!(
            reply(b"* 3 EXISTS\r\n"),
            Some(Reply::Of(3, b"EXISTS", Value::Nil))
        );
        assert_eq!(
            reply(b"* SEARCH 1 2\r\n"),
            Some(Reply::Tells(b"SEARCH", vec![word("1"), word("2")]))
        );
        assert_eq!(reply(b"+ idling\r\n"), Some(Reply::Go(b"idling")));
    }

    #[test]
    fn what_is_no_reply_is_none() {
        for bytes in [
            &b""[..],
            b"* 1 FETCH",
            b"* 1 FETCH (UID 7\r\n",
            b"* 1 FETCH )\r\n",
            b"* 1 FETCH (\"open)\r\n",
            b"* 1 FETCH (\"end\\\r\n",
            b"* 1 FETCH ({9}\r\nshort)\r\n",
            b"a1 MAYBE\r\n",
        ] {
            assert_eq!(reply(bytes), None, "{:?}", String::from_utf8_lossy(bytes));
        }
        let deep = [b"* 1 FETCH ".as_slice(), &[b'('; 200], b"\r\n"].concat();
        assert_eq!(reply(&deep), None);
    }

    #[test]
    fn a_line_says_how_much_text_follows_it() {
        assert_eq!(ahead(b"* 1 FETCH (BODY[] {310}\r\n"), Some(310));
        assert_eq!(ahead(b"x {5+}\n"), Some(5));
        assert_eq!(ahead(b"x {5} y\r\n"), None);
        assert_eq!(ahead(b"x }\r\n"), None);
    }
}
