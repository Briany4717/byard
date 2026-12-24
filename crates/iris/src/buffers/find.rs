//! Find and replace in a document, as the IDE's find bar does: the matches
//! are marked in the code, the current one is selected and shown, and a
//! replacement is one undo step (RFC-0079 §7).

use std::borrow::Cow;
use std::sync::Arc;

use byard_compiler::code::motion::word_at;
use byard_compiler::code::{Buffer, Document, Pos, Selection};
use regex::{Regex, RegexBuilder};

use super::Buffers;
use crate::settings::Prefs;

/// The most matches marked in a document.
const MAX_MATCHES: usize = 10_000;

/// What the find bar says of its query.
#[derive(Debug, Clone, Default, PartialEq, Eq, byard::IntoHostValue)]
pub struct Matches {
    /// How many matches there are.
    pub count: i64,
    /// Which is current, from 1; 0 when none is.
    pub current: i64,
    /// What is wrong with the expression that is looked for, or the empty text.
    pub problem: String,
}

/// What a query looks for.
#[derive(Debug, Clone, Copy)]
pub struct Query<'a> {
    /// The text.
    pub text: &'a str,
    /// Whether the case must match.
    pub case: bool,
    /// Whether only whole words match.
    pub words: bool,
    /// Whether the text is a regular expression, looked for in each line.
    pub regex: bool,
}

/// A query ready to be looked for.
enum Look<'a> {
    Text(Query<'a>),
    Expression(Regex),
}

impl<'a> Look<'a> {
    /// `query` as `prefs` have it looked for, or what is wrong with it.
    fn new(mut query: Query<'a>, prefs: &Prefs) -> Result<Self, String> {
        let capital = query.text.chars().any(char::is_uppercase);
        query.case |= prefs.search_smartcase && capital;
        if !query.regex || query.text.is_empty() {
            return Ok(Self::Text(query));
        }
        let written = if query.words {
            Cow::Owned(format!(r"\b(?:{})\b", query.text))
        } else {
            Cow::Borrowed(query.text)
        };
        RegexBuilder::new(&written)
            .case_insensitive(!query.case)
            .build()
            .map(Self::Expression)
            .map_err(|e| {
                // The last line says what is wrong; the others draw where.
                let says = e.to_string();
                let says = says.lines().last().unwrap_or_default();
                says.trim_start_matches("error: ").to_string()
            })
    }

    /// Its matches in `b`, in order, at most `limit`.
    fn matches(&self, b: &Buffer, limit: usize) -> Vec<(Pos, Pos)> {
        match self {
            Self::Text(q) => b.find(q.text, q.case, q.words, limit),
            Self::Expression(regex) => {
                let lines = b.text().lines().enumerate();
                lines
                    .flat_map(|(i, line)| {
                        let found = regex.find_iter(line).filter(|m| !m.is_empty());
                        found.map(move |m| (Pos::new(i, m.start()), Pos::new(i, m.end())))
                    })
                    .take(limit)
                    .collect()
            }
        }
    }

    /// What goes in place of the match from `a` to `z` of `b`: `with`, in which
    /// `$1` is what the first group of an expression matched.
    fn instead<'w>(&self, b: &Buffer, a: Pos, z: Pos, with: &'w str) -> Cow<'w, str> {
        let Self::Expression(regex) = self else {
            return Cow::Borrowed(with);
        };
        let groups = regex.captures_at(b.text().line(a.line), a.col);
        let groups = groups.filter(|g| g.get(0).is_some_and(|m| m.range() == (a.col..z.col)));
        groups.map_or(Cow::Borrowed(with), |groups| {
            let mut out = String::new();
            groups.expand(with, &mut out);
            Cow::Owned(out)
        })
    }
}

fn count(n: usize) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

/// Selects the match `at` of `found`, marks them all and says so.
fn choose(b: &mut Buffer, found: Vec<(Pos, Pos)>, at: usize, prefs: &Prefs) -> Matches {
    let (a, z) = found[at];
    let total = found.len();
    b.set_found(found, Some(at));
    b.set_selection(Selection::new(a, z));
    if prefs.search_center {
        b.reveal_in_the_middle();
    }
    Matches {
        count: count(total),
        current: count(at + 1),
        problem: String::new(),
    }
}

/// Marks the matches of `look` in `b`, the one at or after `from` current
/// and selected.
fn mark(b: &mut Buffer, look: &Look<'_>, from: Pos, prefs: &Prefs) -> Matches {
    let found = look.matches(b, MAX_MATCHES);
    if found.is_empty() {
        b.set_found(Vec::new(), None);
        return Matches::default();
    }
    let at = found.iter().position(|(a, _)| *a >= from).unwrap_or(0);
    choose(b, found, at, prefs)
}

impl Buffers {
    fn doc(&self, key: &str) -> Option<Arc<Document>> {
        self.shared.docs.get(key)
    }

    /// Looks for `query` in document `key` with `act`, which is given the
    /// document, the query made ready and the settings.
    fn search(
        &self,
        key: &str,
        query: Query<'_>,
        act: impl FnOnce(&mut Buffer, &Look<'_>, &Prefs) -> Matches,
    ) -> Matches {
        let Some(doc) = self.doc(key) else {
            return Matches::default();
        };
        let prefs = self.shared.settings.prefs();
        doc.update(|b| match Look::new(query, &prefs) {
            Ok(look) => act(b, &look, &prefs),
            Err(problem) => {
                b.set_found(Vec::new(), None);
                Matches {
                    problem,
                    ..Matches::default()
                }
            }
        })
    }

    /// Marks the matches of `query` in document `key`, the first at or
    /// after the start of its selection current.
    #[must_use]
    pub fn find(&self, key: &str, query: Query<'_>) -> Matches {
        self.search(key, query, |b, look, prefs| {
            let from = b.selection().range().0;
            mark(b, look, from, prefs)
        })
    }

    /// Makes the next match current (the previous one when `forward` is
    /// false) and selects it. Past the last comes the first, unless the
    /// settings say it stops there.
    #[must_use]
    pub fn find_step(&self, key: &str, forward: bool) -> Matches {
        let Some(doc) = self.doc(key) else {
            return Matches::default();
        };
        let prefs = self.shared.settings.prefs();
        doc.update(|b| {
            let found = b.found().to_vec();
            let Some(last) = found.len().checked_sub(1) else {
                return Matches::default();
            };
            let at = b.found_current().unwrap_or(0);
            let next = match (forward, prefs.search_wrap) {
                (true, true) if at == last => 0,
                (true, _) => (at + 1).min(last),
                (false, true) if at == 0 => last,
                (false, _) => at.saturating_sub(1),
            };
            choose(b, found, next, &prefs)
        })
    }

    /// Replaces the current match with `with`, as one undo step, and makes
    /// the next one current.
    #[must_use]
    pub fn replace(&self, key: &str, query: Query<'_>, with: &str) -> Matches {
        self.search(key, query, |b, look, prefs| {
            let current = b.found_current().and_then(|c| b.found().get(c).copied());
            let Some((a, z)) = current else {
                let from = b.selection().range().0;
                return mark(b, look, from, prefs);
            };
            let with = look.instead(b, a, z, with);
            b.edit(&[(a, z, with)], None);
            let after = b.selection().head;
            mark(b, look, after, prefs)
        })
    }

    /// Replaces every match of `query` with `with`, as one undo step, and
    /// says how many were replaced.
    #[must_use]
    pub fn replace_all(&self, key: &str, query: Query<'_>, with: &str) -> i64 {
        let replaced = self.search(key, query, |b, look, _| {
            let found = look.matches(b, usize::MAX);
            let edits: Vec<_> = found
                .into_iter()
                .map(|(a, z)| (a, z, look.instead(b, a, z, with)))
                .collect();
            b.edit(&edits, None);
            b.set_found(Vec::new(), None);
            Matches {
                count: count(edits.len()),
                ..Matches::default()
            }
        });
        replaced.count
    }

    /// Takes the find bar's marks off document `key`.
    pub fn end_find(&self, key: &str) {
        if let Some(doc) = self.doc(key) {
            doc.update(|b| b.set_found(Vec::new(), None));
        }
    }

    /// What the find bar starts with in document `key`: what is selected, when
    /// it is on one line, or the word at the caret, as the settings say.
    #[must_use]
    pub fn selected_line_text(&self, key: &str) -> String {
        let prefs = self.shared.settings.prefs();
        let word = match &*prefs.search_seed {
            "never" => return String::new(),
            seed => seed == "always",
        };
        let read = |b: &Buffer| {
            if b.selection().is_empty() && word {
                let at = b.selection().head;
                let line = b.text().line(at.line);
                let (from, to) = word_at(line, at.col);
                return line[from..to].trim().to_string();
            }
            b.selected_text()
        };
        self.doc(key)
            .map(|d| d.read(read))
            .filter(|t| !t.contains('\n'))
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opened(tag: &str, text: &str) -> (Buffers, String) {
        let dir = std::env::temp_dir().join(format!("iris-find-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.byd"), text).unwrap();
        let buffers = Buffers::new(None);
        let root = dir.canonicalize().unwrap();
        let info = buffers.open(root.to_str().unwrap(), "a.byd", 1, 1).unwrap();
        (buffers, info.key)
    }

    const TEXT: &str = "Text(\"a\")\ntext\nText(\"b\")\nTexts\n";

    #[test]
    fn matches_are_marked_and_stepped_through_round_the_end() {
        let (buffers, key) = opened("step", TEXT);
        let q = Query {
            text: "Text",
            case: true,
            words: true,
            regex: false,
        };
        assert_eq!(
            buffers.find(&key, q),
            Matches {
                count: 2,
                current: 1,
                ..Matches::default()
            }
        );
        assert_eq!(buffers.find_step(&key, true).current, 2);
        assert_eq!(buffers.find_step(&key, true).current, 1);
        assert_eq!(buffers.find_step(&key, false).current, 2);
        let doc = buffers.documents().get(&key).unwrap();
        assert_eq!(doc.read(Buffer::selected_text), "Text");
        assert_eq!(doc.read(Buffer::selection).head, Pos::new(2, 4));
        let any = Query {
            text: "text",
            case: false,
            words: false,
            regex: false,
        };
        assert_eq!(buffers.find(&key, any).count, 4);
        buffers.end_find(&key);
        assert!(doc.read(|b| b.found().is_empty()));
    }

    #[test]
    fn a_replacement_is_one_step_and_moves_on() {
        let (buffers, key) = opened("replace", TEXT);
        let q = Query {
            text: "Text",
            case: true,
            words: true,
            regex: false,
        };
        let _ = buffers.find(&key, q);
        let after = buffers.replace(&key, q, "Label");
        assert_eq!(
            after,
            Matches {
                count: 1,
                current: 1,
                ..Matches::default()
            }
        );
        let doc = buffers.documents().get(&key).unwrap();
        assert!(doc.snapshot().text.starts_with("Label(\"a\")"));
        assert_eq!(buffers.replace_all(&key, q, "Label"), 1);
        assert_eq!(
            doc.snapshot().text,
            "Label(\"a\")\ntext\nLabel(\"b\")\nTexts\n"
        );
        doc.update(Buffer::undo);
        assert_eq!(
            doc.snapshot().text,
            "Label(\"a\")\ntext\nText(\"b\")\nTexts\n"
        );
        // Undo selects again what it gave back.
        assert_eq!(buffers.selected_line_text(&key), "Text");
    }
}
