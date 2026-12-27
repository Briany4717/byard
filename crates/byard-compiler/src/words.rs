//! The words of a program in another language.
//!
//! A [`Catalog`] has texts of a program as its source writes them, each with what it is in
//! another language. They are changed in the source before it is parsed, so a program in
//! another language costs nothing more while it runs, and `{count} files` keeps its
//! expression, which goes wherever the other language needs it.

use std::borrow::Cow;
use std::collections::HashMap;

use crate::lexer::{Token, lex};

/// Texts by what the source writes between their quotes, with what goes there instead.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Catalog {
    texts: HashMap<Box<str>, Box<str>>,
}

impl<K: Into<Box<str>>, V: Into<Box<str>>> FromIterator<(K, V)> for Catalog {
    fn from_iter<I: IntoIterator<Item = (K, V)>>(texts: I) -> Self {
        let texts = texts.into_iter().map(|(k, v)| (k.into(), v.into()));
        Self {
            texts: texts.collect(),
        }
    }
}

impl Catalog {
    /// What `text` is in the other language, when that is known.
    #[must_use]
    pub fn get(&self, text: &str) -> Option<&str> {
        self.texts.get(text).map(AsRef::as_ref)
    }

    /// The texts it has, each with what it is in the other language, in no order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.texts.iter().map(|(k, v)| (k.as_ref(), v.as_ref()))
    }

    /// `source` with each text that is known in the other language. One inside the
    /// braces of another is looked for when the whole of that is not known.
    #[must_use]
    pub fn put_in<'a>(&self, source: &'a str) -> Cow<'a, str> {
        let mut out = String::new();
        let mut kept = 0;
        each_text(source, &mut |text| {
            let Some(other) = self.get(&source[text.start..text.end]) else {
                return false;
            };
            out.push_str(&source[kept..text.start]);
            out.push_str(other);
            kept = text.end;
            true
        });
        if kept == 0 {
            return Cow::Borrowed(source);
        }
        out.push_str(&source[kept..]);
        Cow::Owned(out)
    }
}

/// The texts `source` writes, each as it is between its quotes, and after one the texts
/// inside its braces: what a [`Catalog`] can have.
#[must_use]
pub fn texts(source: &str) -> Vec<&str> {
    let mut found = Vec::new();
    each_text(source, &mut |text| {
        found.push(&source[text.start..text.end]);
        false
    });
    found
}

/// Calls `take` with where each text of `source` is, without its quotes, in order. One
/// that is taken is not looked into.
fn each_text(source: &str, take: &mut impl FnMut(std::ops::Range<usize>) -> bool) {
    for (token, span) in lex(source).tokens {
        if token != Token::StrLit {
            continue;
        }
        let (start, end) = (span.start as usize, span.end as usize);
        let quotes = if source[start..end].starts_with("\"\"\"") {
            3
        } else {
            1
        };
        inside(source, start + quotes..end - quotes, take);
    }
}

/// [`each_text`] for one text and those inside its braces.
fn inside(
    source: &str,
    text: std::ops::Range<usize>,
    take: &mut impl FnMut(std::ops::Range<usize>) -> bool,
) {
    let (mut at, end) = (text.start, text.end);
    if take(text) {
        return;
    }
    let bytes = source.as_bytes();
    // How many braces are open. A text inside them has its own.
    let mut open = 0_usize;
    while at < end {
        match bytes[at] {
            b'\\' => at += 1,
            b'{' => open += 1,
            b'}' => open = open.saturating_sub(1),
            b'"' if open > 0 => {
                let close = closing(bytes, at + 1, end);
                inside(source, at + 1..close, take);
                at = close;
            }
            _ => {}
        }
        at += 1;
    }
}

/// Where the quote that closes a text is, for one that begins at `at`.
fn closing(bytes: &[u8], mut at: usize, end: usize) -> usize {
    let mut open = 0_usize;
    while at < end {
        match bytes[at] {
            b'\\' => at += 1,
            b'{' => open += 1,
            b'}' => open = open.saturating_sub(1),
            b'"' if open == 0 => return at,
            b'"' => at = closing(bytes, at + 1, end),
            _ => {}
        }
        at += 1;
    }
    end
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCE: &str = r#"
        // "Save" in a comment is let be.
        View Main() {
            Text("Save")
            Icon(name: "save")
            Text("{files.len} files")
            Text("{n == 1 ? "one {kind("a")}" : "{n} files"}, \"Save\"")
        }
    "#;

    #[test]
    fn the_texts_are_found_and_those_inside_their_braces() {
        let found = [
            "Save",
            "save",
            "{files.len} files",
            r#"{n == 1 ? "one {kind("a")}" : "{n} files"}, \"Save\""#,
            r#"one {kind("a")}"#,
            "a",
            "{n} files",
        ];
        assert_eq!(texts(SOURCE), found);
    }

    #[test]
    fn those_that_are_known_are_changed_and_the_rest_is_as_it_was() {
        let spanish: Catalog = [
            ("Save", "Guardar"),
            ("{files.len} files", "Archivos: {files.len}"),
            ("{n} files", "{n} archivos"),
        ]
        .into_iter()
        .collect();
        let wanted = SOURCE
            .replace("Text(\"Save\")", "Text(\"Guardar\")")
            .replace("{files.len} files", "Archivos: {files.len}")
            .replace("{n} files", "{n} archivos");
        assert_eq!(spanish.put_in(SOURCE), wanted);
        assert!(matches!(
            Catalog::default().put_in(SOURCE),
            Cow::Borrowed(SOURCE)
        ));
    }

    #[test]
    fn a_text_over_lines_and_a_broken_one_are_read_too() {
        let lines = "Text(\"\"\"\n  Two\n  lines\n  \"\"\")";
        assert_eq!(texts(lines), ["\n  Two\n  lines\n  "]);
        assert_eq!(texts("Text(\"not closed"), Vec::<&str>::new());
        assert_eq!(texts(r#"Text("a {b"#), Vec::<&str>::new());
    }

    #[test]
    fn escapes_and_utf8_in_a_text_are_handled_safely() {
        let src = r#"Text("café {x ? "sí \"ok\"" : "no\\"} \{kept\}")"#;
        assert_eq!(
            texts(src),
            [
                r#"café {x ? "sí \"ok\"" : "no\\"} \{kept\}"#,
                r#"sí \"ok\""#,
                r"no\\",
            ]
        );
        let es: Catalog = [(r#"café {x ? "sí \"ok\"" : "no\\"} \{kept\}"#, "thé")]
            .into_iter()
            .collect();
        assert_eq!(es.put_in(src), r#"Text("thé")"#);
        assert_eq!(
            texts(r#"Text("{x ? "a\\" : "b"}")"#),
            [r#"{x ? "a\\" : "b"}"#, r"a\\", "b"]
        );
        assert_eq!(
            texts(r#"Text("{x ? "é" : "à"}")"#),
            [r#"{x ? "é" : "à"}"#, "é", "à"]
        );
    }
}
