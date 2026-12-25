//! What `cargo` and the program it runs write, as a document.

use std::sync::Arc;

use byard_compiler::code::highlight::{Highlighter, Style, style_of};
use byard_compiler::code::{Buffer, Documents, Pos, Selection, Span};
use byard_compiler::highlight::Kind;

/// The key of the document.
pub const KEY: &str = "iris:output";

/// The most lines that are kept, and how many go when there are more: one by
/// one would move all of them for each line.
const MOST: usize = 20_000;
const FEWER: usize = 4_000;

/// The document the output goes to.
pub struct Output {
    documents: Arc<Documents>,
}

impl Output {
    /// The one of `documents`, open from now on.
    #[must_use]
    pub fn new(documents: Arc<Documents>) -> Self {
        documents.open(KEY, "", Some(Arc::new(Colours)));
        Self { documents }
    }

    /// Empties it for the command `shown`.
    pub fn begin(&self, shown: &str) {
        self.change(|b| {
            let end = b.text().end();
            b.replay(&[(Pos::new(0, 0), end, format!("$ {shown}\n"))]);
            b.set_selection(Selection::caret(b.text().end()));
        });
    }

    /// Empties it.
    pub fn clear(&self) {
        self.change(|b| {
            let end = b.text().end();
            b.replay(&[(Pos::new(0, 0), end, "")]);
        });
    }

    /// Its line `number`, from 1.
    #[must_use]
    pub fn line(&self, number: i64) -> Option<String> {
        let at = usize::try_from(number - 1).ok()?;
        let line = |b: &Buffer| (at < b.text().len_lines()).then(|| b.text().line(at).to_owned());
        self.documents.get(KEY)?.read(line)
    }

    /// Writes `text` at its end, which stays in sight while the caret is there.
    pub fn add(&self, text: &str) {
        self.change(|b| {
            let end = b.text().end();
            let follows = b.selection().head == end;
            b.replay(&[(end, end, text)]);
            let lines = b.text().len_lines();
            if lines > MOST {
                b.replay(&[(Pos::new(0, 0), Pos::new(lines - MOST + FEWER, 0), "")]);
            }
            if follows {
                b.set_selection(Selection::caret(b.text().end()));
            }
        });
    }

    fn change(&self, change: impl FnOnce(&mut Buffer)) {
        if let Some(doc) = self.documents.get(KEY) {
            doc.update(change);
        }
    }
}

/// The colours of the output: what a line begins with says what it is.
struct Colours;

impl Highlighter for Colours {
    fn line(&self, _state: u32, line: &str, out: &mut Vec<Span>) -> u32 {
        let first = line.trim_start();
        let at = line.len() - first.len();
        let word = first.split([' ', ':', '[']).next().unwrap_or_default();
        let whole = |kind| Some((at, line.len(), style_of(kind)));
        let only = |kind: Kind| Some((at, at + word.len(), style_of(kind)));
        let span: Option<(usize, usize, Style)> = match word {
            "$" => whole(Kind::Comment),
            "error" | "panicked" => whole(Kind::Keyword),
            "warning" => whole(Kind::Number),
            "-->" => Some((at + 4, line.len(), style_of(Kind::Class))),
            "note" | "help" | "=" => only(Kind::Property),
            "test" => match line.rsplit(' ').next() {
                Some(end @ ("ok" | "FAILED" | "ignored")) => {
                    let kind = match end {
                        "ok" => Kind::String,
                        "FAILED" => Kind::Keyword,
                        _ => Kind::Comment,
                    };
                    Some((line.len() - end.len(), line.len(), style_of(kind)))
                }
                _ => None,
            },
            // What cargo does is written at the right of twelve letters.
            _ if (at + word.len() == 12) && word.starts_with(char::is_uppercase) => {
                only(Kind::Function)
            }
            _ => None,
        };
        if let Some((start, end, style)) = span.filter(|s| s.0 < s.1 && s.1 <= line.len()) {
            out.push(Span::new(start, end, style));
        }
        0
    }
}

/// `text` without what colours a terminal, and with only what is left of a line
/// that was written over.
#[must_use]
pub fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.trim_end_matches(['\n', '\r']).chars();
    while let Some(c) = chars.next() {
        match c {
            // A colour is `ESC [ … m`: everything up to its letter.
            '\u{1b}' => {
                chars.by_ref().find(char::is_ascii_alphabetic);
            }
            '\r' => out.clear(),
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_follows_its_end_until_the_caret_is_put_elsewhere() {
        let documents = Arc::new(Documents::new());
        let output = Output::new(Arc::clone(&documents));
        output.begin("cargo check");
        output.add("one\n");
        let doc = documents.get(KEY).unwrap();
        let caret = || doc.read(Buffer::selection).head;
        assert_eq!(doc.snapshot().text, "$ cargo check\none\n");
        assert_eq!(caret(), Pos::new(2, 0));
        doc.update(|b| b.set_selection(Selection::caret(Pos::new(0, 1))));
        output.add("two\n");
        assert_eq!(caret(), Pos::new(0, 1));
        // Nothing of it is a step to undo.
        assert_eq!(doc.read(Buffer::can_undo_redo), (false, false));
        output.begin("cargo test");
        assert_eq!(doc.snapshot().text, "$ cargo test\n");
    }

    #[test]
    fn the_oldest_lines_go() {
        let documents = Arc::new(Documents::new());
        let output = Output::new(Arc::clone(&documents));
        output.add(&"a line\n".repeat(MOST));
        output.add("the last\n");
        let doc = documents.get(KEY).unwrap();
        let lines = doc.read(|b| b.text().len_lines());
        assert!((MOST - FEWER - 2..MOST).contains(&lines), "{lines}");
        assert!(doc.snapshot().text.ends_with("a line\nthe last\n"));
    }

    #[test]
    fn what_a_line_says_colours_it() {
        let colour = |line: &str| {
            let mut out = Vec::new();
            Colours.line(0, line, &mut out);
            out.first()
                .map(|s| line[s.start as usize..s.end as usize].to_owned())
        };
        assert_eq!(
            colour("   Compiling iris v0.2.0").as_deref(),
            Some("Compiling")
        );
        assert_eq!(
            colour("error[E0308]: no").as_deref(),
            Some("error[E0308]: no")
        );
        assert_eq!(
            colour("  --> src/a.rs:1:2").as_deref(),
            Some("src/a.rs:1:2")
        );
        assert_eq!(colour("test a::b ... FAILED").as_deref(), Some("FAILED"));
        assert_eq!(colour("hello"), None);
        assert_eq!(plain("\u{1b}[1;31merror\u{1b}[0m: no\r\n"), "error: no");
        assert_eq!(plain("10%\r50%\rdone\n"), "done");
    }
}
