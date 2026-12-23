//! The JSON of a controller's file: read with where each value is, so that
//! what is wrong in one can be told by its line, and written in one way only.
//!
//! `serde_json` reads the syntax and says what is wrong with it. Its values
//! say nothing of where they were, and a file a person may edit needs that, so
//! the places are found here, over a text already known to be JSON.

use std::borrow::Cow;
use std::fmt::Write as _;

/// A value and where it starts, in bytes. One that was not read starts at 0.
#[derive(Debug)]
pub struct Node<'a> {
    pub at: usize,
    pub json: Json<'a>,
}

#[derive(Debug)]
pub enum Json<'a> {
    Null,
    Bool(bool),
    Number(Cow<'a, str>),
    Text(Cow<'a, str>),
    List(Vec<Node<'a>>),
    Object(Vec<Member<'a>>),
}

/// A member of an object, and where its name starts.
#[derive(Debug)]
pub struct Member<'a> {
    pub at: usize,
    pub name: Cow<'a, str>,
    pub value: Node<'a>,
}

impl<'a> From<Json<'a>> for Node<'a> {
    fn from(json: Json<'a>) -> Self {
        Self { at: 0, json }
    }
}

impl<'a> Node<'a> {
    pub fn bool(value: bool) -> Self {
        Json::Bool(value).into()
    }

    pub fn text(text: impl Into<Cow<'a, str>>) -> Self {
        Json::Text(text.into()).into()
    }

    pub fn number(n: impl Into<i64>) -> Self {
        Json::Number(Cow::Owned(n.into().to_string())).into()
    }

    pub fn list(items: impl IntoIterator<Item = Self>) -> Self {
        Json::List(items.into_iter().collect()).into()
    }

    pub fn object(members: impl IntoIterator<Item = Member<'a>>) -> Self {
        Json::Object(members.into_iter().collect()).into()
    }

    /// What kind of value it is, for an error.
    pub fn kind(&self) -> &'static str {
        match self.json {
            Json::Null => "null",
            Json::Bool(_) => "a truth value",
            Json::Number(_) => "a number",
            Json::Text(_) => "a text",
            Json::List(_) => "a list",
            Json::Object(_) => "an object",
        }
    }
}

pub fn member<'a>(name: impl Into<Cow<'a, str>>, value: Node<'a>) -> Member<'a> {
    Member {
        at: 0,
        name: name.into(),
        value,
    }
}

/// Reads `text`, or says what is wrong with it and where: the line and the
/// column, from 1.
pub fn read(text: &str) -> Result<Node<'_>, (String, usize, usize)> {
    if let Err(e) = serde_json::from_str::<serde_json::Value>(text) {
        let message = e.to_string();
        let place = format!(" at line {} column {}", e.line(), e.column());
        let message = message.strip_suffix(&place).unwrap_or(&message);
        return Err((message.to_owned(), e.line(), e.column()));
    }
    Ok(Reader { text, at: 0 }.node())
}

/// Goes through a text that is known to be JSON.
struct Reader<'a> {
    text: &'a str,
    at: usize,
}

impl<'a> Reader<'a> {
    fn peek(&mut self) -> Option<u8> {
        let rest = self.text.as_bytes().get(self.at..)?;
        self.at += rest.iter().take_while(|b| b.is_ascii_whitespace()).count();
        self.text.as_bytes().get(self.at).copied()
    }

    /// Whether another value follows in a list or an object that ends with
    /// `end`, whose mark, or the comma, is passed over.
    fn follows(&mut self, end: u8) -> bool {
        match self.peek() {
            None => false,
            Some(b) if b == end => {
                self.at += 1;
                false
            }
            Some(b',') => {
                self.at += 1;
                self.peek();
                true
            }
            Some(_) => true,
        }
    }

    fn node(&mut self) -> Node<'a> {
        let first = self.peek();
        let at = self.at;
        let json = match first {
            Some(b'{') => {
                self.at += 1;
                let mut members = Vec::new();
                while self.follows(b'}') {
                    let at = self.at;
                    let name = self.string();
                    // The colon.
                    self.peek();
                    self.at += 1;
                    let value = self.node();
                    members.push(Member { at, name, value });
                }
                Json::Object(members)
            }
            Some(b'[') => {
                self.at += 1;
                let mut items = Vec::new();
                while self.follows(b']') {
                    items.push(self.node());
                }
                Json::List(items)
            }
            Some(b'"') => Json::Text(self.string()),
            _ => match self.word() {
                "null" => Json::Null,
                "true" => Json::Bool(true),
                "false" => Json::Bool(false),
                number => Json::Number(Cow::Borrowed(number)),
            },
        };
        Node { at, json }
    }

    /// A number, or one of JSON's three words.
    fn word(&mut self) -> &'a str {
        let rest = &self.text[self.at..];
        let ends = |c: char| matches!(c, ',' | ']' | '}') || c.is_ascii_whitespace();
        let word = &rest[..rest.find(ends).unwrap_or(rest.len())];
        self.at += word.len();
        word
    }

    fn string(&mut self) -> Cow<'a, str> {
        let rest = &self.text[self.at..];
        let mut escaped = false;
        let end = rest.bytes().skip(1).position(|b| {
            let ends = b == b'"' && !escaped;
            escaped = b == b'\\' && !escaped;
            ends
        });
        // Both quotes too.
        let whole = &rest[..end.map_or(rest.len(), |end| end + 2)];
        self.at += whole.len();
        let inside = whole.trim_matches('"');
        if whole.contains('\\') {
            serde_json::from_str(whole).map_or(Cow::Borrowed(inside), Cow::Owned)
        } else {
            Cow::Borrowed(inside)
        }
    }
}

/// How wide a line may be before what it holds is written over several.
const WIDTH: usize = 92;

/// How deep an object is always written over several lines: the file, its
/// `types` and `methods`, and each method. A method that changes then touches
/// no line of another.
const OPEN: [&str; 2] = ["types", "methods"];

/// `node` as a file.
pub fn file(node: &Node<'_>) -> String {
    let mut out = String::new();
    write(node, 0, 0, Lines::File, &mut out);
    out.push('\n');
    out
}

/// What is being written, for whether it goes over several lines.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Lines {
    /// The whole file.
    File,
    /// `types`, which is open, and whose own members need not be.
    Types,
    /// `methods`, which is open, and so are its own.
    Methods,
    /// One method.
    Method,
    /// Anything else: on one line when it fits.
    Fitting,
}

impl Lines {
    fn of_member(self, name: &str) -> Self {
        match self {
            Self::File if name == OPEN[0] => Self::Types,
            Self::File if name == OPEN[1] => Self::Methods,
            Self::Methods => Self::Method,
            _ => Self::Fitting,
        }
    }
}

/// Writes `node` where `used` characters of the line are taken, in lines
/// indented by `depth`.
fn write(node: &Node<'_>, depth: usize, used: usize, lines: Lines, out: &mut String) {
    if lines == Lines::Fitting {
        let start = out.len();
        write_on_one_line(node, out);
        // A comma may follow.
        if used + out[start..].chars().count() < WIDTH {
            return;
        }
        out.truncate(start);
    }
    let indent = "  ".repeat(depth + 1);
    match &node.json {
        Json::Object(members) if !members.is_empty() => {
            out.push('{');
            for (at, member) in members.iter().enumerate() {
                out.push_str(if at == 0 { "\n" } else { ",\n" });
                out.push_str(&indent);
                let start = out.len();
                write_text(&member.name, out);
                out.push_str(": ");
                let used = indent.len() + out[start..].chars().count();
                let lines = lines.of_member(&member.name);
                write(&member.value, depth + 1, used, lines, out);
            }
            let _ = write!(out, "\n{}}}", "  ".repeat(depth));
        }
        Json::List(items) if !items.is_empty() => {
            out.push('[');
            for (at, item) in items.iter().enumerate() {
                out.push_str(if at == 0 { "\n" } else { ",\n" });
                out.push_str(&indent);
                write(item, depth + 1, indent.len(), Lines::Fitting, out);
            }
            let _ = write!(out, "\n{}]", "  ".repeat(depth));
        }
        _ => write_on_one_line(node, out),
    }
}

fn write_on_one_line(node: &Node<'_>, out: &mut String) {
    match &node.json {
        Json::Object(members) if !members.is_empty() => {
            for (at, member) in members.iter().enumerate() {
                out.push_str(if at == 0 { "{ " } else { ", " });
                write_text(&member.name, out);
                out.push_str(": ");
                write_on_one_line(&member.value, out);
            }
            out.push_str(" }");
        }
        Json::List(items) if !items.is_empty() => {
            for (at, item) in items.iter().enumerate() {
                out.push_str(if at == 0 { "[" } else { ", " });
                write_on_one_line(item, out);
            }
            out.push(']');
        }
        _ => write_plain(node, out),
    }
}

/// `node` with no spaces and the names of every object sorted.
pub fn canonical(node: &Node<'_>, out: &mut String) {
    match &node.json {
        Json::Object(members) => {
            let mut sorted: Vec<&Member<'_>> = members.iter().collect();
            sorted.sort_unstable_by(|a, b| a.name.cmp(&b.name));
            out.push('{');
            for (at, member) in sorted.into_iter().enumerate() {
                if at > 0 {
                    out.push(',');
                }
                write_text(&member.name, out);
                out.push(':');
                canonical(&member.value, out);
            }
            out.push('}');
        }
        Json::List(items) => {
            out.push('[');
            for (at, item) in items.iter().enumerate() {
                if at > 0 {
                    out.push(',');
                }
                canonical(item, out);
            }
            out.push(']');
        }
        _ => write_plain(node, out),
    }
}

/// A value that holds no others.
fn write_plain(node: &Node<'_>, out: &mut String) {
    match &node.json {
        Json::Null => out.push_str("null"),
        Json::Bool(value) => out.push_str(if *value { "true" } else { "false" }),
        Json::Number(number) => out.push_str(number),
        Json::Text(text) => write_text(text, out),
        Json::List(_) => out.push_str("[]"),
        Json::Object(_) => out.push_str("{}"),
    }
}

/// `text` between quotes, with only what JSON has to escape escaped.
fn write_text(text: &str, out: &mut String) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if c < ' ' => {
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_is_read_with_its_place() {
        let text = "{ \"a\\n\": [1, -2.5e3 ,{\"b\":null}],\n  \"c\" : \"d\\\\\" , \"e\":true}";
        let Ok(Node {
            json: Json::Object(members),
            ..
        }) = read(text)
        else {
            panic!("it is an object");
        };
        let names: Vec<(&str, usize)> = members.iter().map(|m| (&*m.name, m.at)).collect();
        let place = |written| text.find(written).unwrap_or_default();
        assert_eq!(
            names,
            [("a\n", 2), ("c", place("\"c\"")), ("e", place("\"e\""))]
        );
        assert!(matches!(&members[1].value.json, Json::Text(t) if t == "d\\"));
        assert!(matches!(members[2].value.json, Json::Bool(true)));
        let mut out = String::new();
        canonical(&members[0].value, &mut out);
        assert_eq!(out, "[1,-2.5e3,{\"b\":null}]");
        let mut out = String::new();
        write_on_one_line(&members[0].value, &mut out);
        assert_eq!(out, "[1, -2.5e3, { \"b\": null }]");
    }

    #[test]
    fn what_is_not_json_says_where() {
        let Err((message, line, column)) = read("{\n  \"a\": 1,,\n}") else {
            panic!("two commas are not JSON");
        };
        assert_eq!((line, column), (2, 10));
        assert!(!message.contains("line"), "{message}");
    }

    #[test]
    fn a_text_is_escaped_as_json_reads_it() {
        let text = "\u{1}\"\\\n\r\t\u{8}\u{c}é/";
        let mut out = String::new();
        write_text(text, &mut out);
        assert_eq!(out, "\"\\u0001\\\"\\\\\\n\\r\\t\\b\\fé/\"");
        assert_eq!(
            serde_json::from_str::<String>(&out).ok().as_deref(),
            Some(text)
        );
    }
}
