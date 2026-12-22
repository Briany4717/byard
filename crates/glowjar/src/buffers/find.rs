//! Find and replace in a document, as the IDE's find bar does: the matches
//! are marked in the code, the current one is selected and shown, and a
//! replacement is one undo step (RFC-0079 §7).

use std::sync::Arc;

use byard_compiler::code::{Buffer, Document, Pos, Selection};

use super::Buffers;

/// The most matches marked in a document.
const MAX_MATCHES: usize = 10_000;

/// What the find bar says of its query.
#[derive(Debug, Clone, Default, PartialEq, Eq, byard::IntoHostValue)]
pub struct Matches {
    /// How many matches there are.
    pub count: i64,
    /// Which is current, from 1; 0 when none is.
    pub current: i64,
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
}

fn count(n: usize) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

/// Marks the matches of `query` in `b`, the one at or after `from` current
/// and selected.
fn mark(b: &mut Buffer, query: Query<'_>, from: Pos) -> Matches {
    let found = b.find(query.text, query.case, query.words, MAX_MATCHES);
    if found.is_empty() {
        b.set_found(Vec::new(), None);
        return Matches::default();
    }
    let current = found.iter().position(|(a, _)| *a >= from).unwrap_or(0);
    let (a, z) = found[current];
    let total = found.len();
    b.set_found(found, Some(current));
    b.set_selection(Selection::new(a, z));
    Matches {
        count: count(total),
        current: count(current + 1),
    }
}

impl Buffers {
    fn doc(&self, key: &str) -> Option<Arc<Document>> {
        self.shared.docs.get(key)
    }

    /// Marks the matches of `query` in document `key`, the first at or
    /// after the start of its selection current.
    #[must_use]
    pub fn find(&self, key: &str, query: Query<'_>) -> Matches {
        let Some(doc) = self.doc(key) else {
            return Matches::default();
        };
        let mut out = Matches::default();
        doc.update(|b| {
            let from = b.selection().range().0;
            out = mark(b, query, from);
        });
        out
    }

    /// Makes the next match current (the previous one when `forward` is
    /// false), round to the first after the last, and selects it.
    #[must_use]
    pub fn find_step(&self, key: &str, forward: bool) -> Matches {
        let Some(doc) = self.doc(key) else {
            return Matches::default();
        };
        let mut out = Matches::default();
        doc.update(|b| {
            let found = b.found().to_vec();
            if found.is_empty() {
                return;
            }
            let n = found.len();
            let at = b.found_current().unwrap_or(0);
            let next = if forward {
                (at + 1) % n
            } else {
                (at + n - 1) % n
            };
            let (a, z) = found[next];
            b.set_found(found, Some(next));
            b.set_selection(Selection::new(a, z));
            out = Matches {
                count: count(n),
                current: count(next + 1),
            };
        });
        out
    }

    /// Replaces the current match with `with`, as one undo step, and makes
    /// the next one current.
    #[must_use]
    pub fn replace(&self, key: &str, query: Query<'_>, with: &str) -> Matches {
        let Some(doc) = self.doc(key) else {
            return Matches::default();
        };
        let mut out = Matches::default();
        doc.update(|b| {
            let current = b.found_current().and_then(|c| b.found().get(c).copied());
            let Some((a, z)) = current else {
                out = mark(b, query, b.selection().range().0);
                return;
            };
            b.edit(&[(a, z, with.to_string())], None);
            let after = b.selection().head;
            out = mark(b, query, after);
        });
        out
    }

    /// Replaces every match of `query` with `with`, as one undo step, and
    /// says how many were replaced.
    #[must_use]
    pub fn replace_all(&self, key: &str, query: Query<'_>, with: &str) -> i64 {
        let Some(doc) = self.doc(key) else {
            return 0;
        };
        let mut replaced = 0;
        doc.update(|b| {
            let found = b.find(query.text, query.case, query.words, usize::MAX);
            replaced = found.len();
            let edits: Vec<(Pos, Pos, String)> = found
                .into_iter()
                .map(|(a, z)| (a, z, with.to_string()))
                .collect();
            b.edit(&edits, None);
            b.set_found(Vec::new(), None);
        });
        count(replaced)
    }

    /// Takes the find bar's marks off document `key`.
    pub fn end_find(&self, key: &str) {
        if let Some(doc) = self.doc(key) {
            doc.update(|b| b.set_found(Vec::new(), None));
        }
    }

    /// The selected text of document `key`, when it is on one line: what
    /// the find bar starts with.
    #[must_use]
    pub fn selected_line_text(&self, key: &str) -> String {
        self.doc(key)
            .map(|d| d.read(Buffer::selected_text))
            .filter(|t| !t.contains('\n'))
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opened(tag: &str, text: &str) -> (Buffers, String) {
        let dir = std::env::temp_dir().join(format!("glowjar-find-{tag}-{}", std::process::id()));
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
        };
        assert_eq!(
            buffers.find(&key, q),
            Matches {
                count: 2,
                current: 1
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
        };
        let _ = buffers.find(&key, q);
        let after = buffers.replace(&key, q, "Label");
        assert_eq!(
            after,
            Matches {
                count: 1,
                current: 1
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
