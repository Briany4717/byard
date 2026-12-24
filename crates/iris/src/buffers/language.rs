//! The language features of the documents in Code mode, from the project's
//! language server over the channel (RFC-0079 §6): the text of the
//! documents Iris edits itself goes to the server, its diagnostics come
//! back as the editor's marks, and completion, hover, definition, signature
//! help and formatting are asked of it.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use byard_compiler::code::{Buffer, Document, Mark, Pos, Selection, Severity};
use byld_channel::methods;
use lsp_types::{
    CompletionItem, CompletionResponse, CompletionTextEdit, DiagnosticSeverity, Documentation,
    GotoDefinitionResponse, HoverContents, MarkedString, Position, TextEdit,
};
use serde_json::{Value, json};

use super::{Buffers, Shared};
use crate::editor_link::EditorLink;

/// How long a request waits for the server.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(3);

/// The most entries a completion list keeps.
const MAX_COMPLETIONS: usize = 200;

/// One entry of a completion list, as the popup shows it.
#[derive(Debug, Clone, Default, PartialEq, Eq, byard::IntoHostValue)]
pub struct Completion {
    /// What is shown, and matched against what was typed.
    pub label: String,
    /// What it is: its type or its signature.
    pub detail: String,
    /// Its kind's word: `view`, `property`, `keyword`, `function`, `value`.
    pub kind: String,
    /// What goes in.
    pub insert: String,
}

/// The signature of the call the caret is in.
#[derive(Debug, Clone, Default, PartialEq, Eq, byard::IntoHostValue)]
pub struct Signature {
    /// The whole signature, empty when the caret is in no call.
    pub label: String,
    /// The parameter the caret is at, as the signature writes it.
    pub parameter: String,
}

/// The completions at a caret.
#[derive(Debug, Clone, Default, PartialEq, Eq, byard::IntoHostValue)]
pub struct Completions {
    /// The entries, best first.
    pub items: Vec<Completion>,
}

/// A place in a file of the project.
#[derive(Debug, Clone, Default, PartialEq, Eq, byard::IntoHostValue)]
pub struct CodePlace {
    /// The file's id in its project, empty when there is no place or it is
    /// outside the project.
    pub id: String,
    /// Its line, from 1.
    pub line: i64,
    /// Its column, from 1.
    pub column: i64,
}

/// The text of document `key` the server was last given, with its version.
pub(super) type Sent = (u64, Arc<String>);

impl Shared {
    fn language(&self) -> Option<&Arc<EditorLink>> {
        let wanted = self.settings.prefs().language_server;
        self.link.as_ref().filter(|l| wanted && l.status().language)
    }

    /// Whether document `key` is byld, the one language the server speaks.
    fn is_byld(&self, key: &str) -> bool {
        let state = self.lock();
        state.files.get(key).is_some_and(|f| f.language == "byld")
    }
}

/// Gives the server the text of document `key` when it is byld, Iris edits it
/// itself and the server has not got this version yet.
pub(super) fn send(shared: &Shared, key: &Arc<str>) {
    let Some(link) = shared.language() else {
        return;
    };
    let Some(doc) = shared.docs.get(key) else {
        return;
    };
    let mut state = shared.lock();
    let owned = |f: &super::File| f.linked.is_none() && f.language == "byld";
    if !state.files.get(key).is_some_and(owned) {
        return;
    }
    let version = doc.read(Buffer::version);
    let first = match state.sent.get(key) {
        Some((v, _)) if *v == version => return,
        Some(_) => false,
        None => true,
    };
    let text = Arc::new(doc.snapshot().text);
    state
        .sent
        .insert(Arc::clone(key), (version, Arc::clone(&text)));
    drop(state);
    let Some(uri) = byld_channel::text::uri_of(Path::new(&**key)) else {
        return;
    };
    let method = if first {
        methods::IRIS_OPEN
    } else {
        methods::IRIS_CHANGE
    };
    link.notify(
        method,
        json!({
            "uri": uri,
            "version": i32::try_from(version).unwrap_or(i32::MAX),
            "text": &*text,
        }),
    );
}

/// Tells the server Iris no longer edits document `key`.
pub(super) fn closed(shared: &Shared, key: &str) {
    let was = shared.lock().sent.remove(key).is_some();
    if let (true, Some(link)) = (was, shared.language()) {
        if let Some(uri) = byld_channel::text::uri_of(Path::new(key)) {
            link.notify(methods::IRIS_CLOSE, json!({ "uri": uri }));
        }
    }
}

/// The link's status changed: a server newly connected is given every
/// document Iris edits itself.
pub(super) fn status(shared: &Shared) {
    let now = shared.language().is_some();
    let keys: Vec<Arc<str>> = {
        let mut state = shared.lock();
        if state.language == now {
            return;
        }
        state.language = now;
        state.sent.clear();
        if !now {
            return;
        }
        state.files.keys().map(Arc::clone).collect()
    };
    for key in keys {
        send(shared, &key);
    }
}

/// The server's diagnostics of `path` become the marks of its document.
pub(super) fn diagnosed(
    shared: &Shared,
    path: &Path,
    version: Option<i32>,
    diagnostics: &[lsp_types::Diagnostic],
) {
    let key: Arc<str> = Arc::from(Buffers::key_of(path));
    let Some(doc) = shared.docs.get(&key) else {
        return;
    };
    // The text the positions count in, and the version it was.
    let sent = shared.lock().sent.get(&key).cloned();
    let (at, text) = match sent {
        Some((v, text))
            if version.is_none_or(|n| i64::from(n) == i64::try_from(v).unwrap_or(-1)) =>
        {
            (v, text)
        }
        Some(_) => return,
        None => {
            // The editor's document: its text is the one the server read
            // when the editor's version is still the one the link has.
            let editors = shared
                .link
                .as_ref()
                .and_then(|l| l.buffer(path))
                .filter(|(v, _)| version.is_none_or(|n| n == *v));
            let Some((_, text)) = editors else {
                return;
            };
            let snapshot = doc.snapshot();
            if snapshot.text != *text {
                return;
            }
            (snapshot.version, text)
        }
    };
    let marks = diagnostics
        .iter()
        .map(|d| {
            let pos = |p: Position| {
                let offset = byld_channel::text::offset(&text, p);
                pos_in(&text, offset)
            };
            Mark {
                start: pos(d.range.start),
                end: pos(d.range.end),
                severity: match d.severity {
                    Some(DiagnosticSeverity::WARNING) => Severity::Warning,
                    Some(DiagnosticSeverity::INFORMATION | DiagnosticSeverity::HINT) => {
                        Severity::Info
                    }
                    _ => Severity::Error,
                },
                message: d.message.clone(),
            }
        })
        .collect();
    doc.update(|b| {
        b.set_marks(at, marks);
    });
}

/// The line and byte column of byte `offset` of `text`.
fn pos_in(text: &str, offset: usize) -> Pos {
    let offset = offset.min(text.len());
    let before = &text[..offset];
    let line = before.matches('\n').count();
    let start = before.rfind('\n').map_or(0, |n| n + 1);
    Pos::new(line, offset - start)
}

/// The byte offset of `pos` in `text`.
fn offset_in(text: &str, pos: Pos) -> usize {
    let mut start = 0;
    for _ in 0..pos.line {
        match text[start..].find('\n') {
            Some(n) => start += n + 1,
            None => return text.len(),
        }
    }
    (start + pos.col).min(text.len())
}

impl Buffers {
    /// Asks the server `method` with `params` and waits for its answer.
    fn ask(&self, method: &'static str, params: Value) -> Option<Value> {
        let link = self.shared.language()?;
        let (tx, rx) = std::sync::mpsc::channel();
        link.ask(method, params, move |answer| {
            let _ = tx.send(answer);
        });
        rx.recv_timeout(ANSWER_TIMEOUT).ok()?.ok()
    }

    /// Document `key`, the text the server has of it and where its caret
    /// is in that text, the server given the latest text first. `None` for one
    /// the server cannot read.
    fn at_caret(&self, key: &str) -> Option<(Arc<Document>, String, Position, Selection)> {
        if !self.shared.is_byld(key) {
            return None;
        }
        let key: Arc<str> = Arc::from(key);
        send(&self.shared, &key);
        let doc = self.shared.docs.get(&key)?;
        let snapshot = doc.snapshot();
        let sel = doc.read(Buffer::selection);
        let offset = offset_in(&snapshot.text, sel.head);
        let position = byld_channel::text::position(&snapshot.text, offset);
        Some((doc, snapshot.text, position, sel))
    }

    /// Whether the server answers the language features now.
    #[must_use]
    pub fn has_language(&self) -> bool {
        self.shared.language().is_some()
    }

    /// The completions at the caret of document `key`, best first, those
    /// that start with the word before the caret kept.
    #[must_use]
    pub fn completions(&self, key: &str) -> Vec<Completion> {
        let mut kept = self.answered(key);
        let language = crate::source::language_of(std::path::Path::new(key));
        let prefs = self.shared.settings.prefs_of(language);
        let words = match &*prefs.completion_words {
            "enabled" => true,
            "disabled" => false,
            _ => kept.is_empty(),
        };
        if let Some(doc) = self.shared.docs.get(key).filter(|_| words) {
            let least = usize::try_from(prefs.completion_words_min).unwrap_or(0);
            doc.read(|b| add_words(b, least, &mut kept));
        }
        kept
    }

    /// The completions the language server has at the caret of document `key`.
    fn answered(&self, key: &str) -> Vec<Completion> {
        let Some((_, text, position, sel)) = self.at_caret(key) else {
            return Vec::new();
        };
        let Some(uri) = byld_channel::text::uri_of(Path::new(key)) else {
            return Vec::new();
        };
        let answer = self.ask(
            "textDocument/completion",
            json!({ "textDocument": { "uri": uri }, "position": position }),
        );
        let items = match answer.and_then(|v| serde_json::from_value::<CompletionResponse>(v).ok())
        {
            Some(CompletionResponse::Array(items)) => items,
            Some(CompletionResponse::List(list)) => list.items,
            None => return Vec::new(),
        };
        let word = word_before(&text, offset_in(&text, sel.head)).to_lowercase();
        let mut kept: Vec<Completion> = items
            .into_iter()
            .map(completion)
            .filter(|c| c.label.to_lowercase().starts_with(&word))
            .take(MAX_COMPLETIONS)
            .collect();
        // What was typed exactly first, then the rest as the server ordered
        // them.
        kept.sort_by_key(|c| {
            !c.label
                .starts_with(word_before(&text, offset_in(&text, sel.head)))
        });
        kept
    }

    /// Puts `insert` in document `key` in place of the word before its
    /// caret, as a picked completion does.
    pub fn complete(&self, key: &str, insert: &str) {
        let Some(doc) = self.shared.docs.get(key) else {
            return;
        };
        doc.update(|b| {
            let head = b.selection().head;
            let line = b.text().line(head.line);
            let word = word_before(&line[..head.col], head.col);
            let start = Pos::new(head.line, head.col - word.len());
            b.edit(&[(start, head, insert)], None);
        });
    }

    /// What the server says of the code at `line` and `column` (from 1) of
    /// document `key`, as plain text; empty when it says nothing.
    #[must_use]
    pub fn hover(&self, key: &str, line: i64, column: i64) -> String {
        let Some((_, text, _, _)) = self.at_caret(key) else {
            return String::new();
        };
        let position = byld_channel::text::position(&text, offset_at(&text, line, column));
        let Some(uri) = byld_channel::text::uri_of(Path::new(key)) else {
            return String::new();
        };
        self.ask(
            "textDocument/hover",
            json!({ "textDocument": { "uri": uri }, "position": position }),
        )
        .and_then(|v| serde_json::from_value::<lsp_types::Hover>(v).ok())
        .map(|h| hover_text(h.contents))
        .unwrap_or_default()
    }

    /// Where the name at `line` and `column` (from 1, in characters) of
    /// document `key` is declared.
    #[must_use]
    pub fn definition(&self, key: &str, line: i64, column: i64) -> CodePlace {
        let Some((_, text, _, _)) = self.at_caret(key) else {
            return CodePlace::default();
        };
        let position = byld_channel::text::position(&text, offset_at(&text, line, column));
        let Some(uri) = byld_channel::text::uri_of(Path::new(key)) else {
            return CodePlace::default();
        };
        let found = self
            .ask(
                "textDocument/definition",
                json!({ "textDocument": { "uri": uri }, "position": position }),
            )
            .and_then(|v| serde_json::from_value::<GotoDefinitionResponse>(v).ok());
        let location = match found {
            Some(GotoDefinitionResponse::Scalar(l)) => Some(l),
            Some(GotoDefinitionResponse::Array(ls)) => ls.into_iter().next(),
            Some(GotoDefinitionResponse::Link(ls)) => ls
                .into_iter()
                .next()
                .map(|l| lsp_types::Location::new(l.target_uri, l.target_selection_range)),
            None => None,
        };
        let Some(location) = location else {
            return CodePlace::default();
        };
        let Some(path) = byld_channel::text::path_of(&location.uri) else {
            return CodePlace::default();
        };
        // As the roots and the open files are named, which on Windows is not
        // how a URI names them.
        let path = path.canonicalize().unwrap_or(path);
        let text = self
            .text_of(&path)
            .or_else(|| std::fs::read_to_string(&path).ok());
        let column = text.map_or(i64::from(location.range.start.character) + 1, |t| {
            let offset = byld_channel::text::offset(&t, location.range.start);
            let pos = pos_in(&t, offset);
            let line = t.lines().nth(pos.line).unwrap_or("");
            i64::try_from(line[..pos.col.min(line.len())].chars().count()).unwrap_or(0) + 1
        });
        let id = self
            .shared
            .lock()
            .files
            .get(key)
            .and_then(|f| path.strip_prefix(&f.root).ok().map(id_of))
            .unwrap_or_default();
        CodePlace {
            id,
            line: i64::from(location.range.start.line) + 1,
            column,
        }
    }

    /// The signature of the call the caret of document `key` is in.
    #[must_use]
    pub fn signature(&self, key: &str) -> Signature {
        let Some((_, _, position, _)) = self.at_caret(key) else {
            return Signature::default();
        };
        let Some(uri) = byld_channel::text::uri_of(Path::new(key)) else {
            return Signature::default();
        };
        let help = self
            .ask(
                "textDocument/signatureHelp",
                json!({ "textDocument": { "uri": uri }, "position": position }),
            )
            .and_then(|v| serde_json::from_value::<lsp_types::SignatureHelp>(v).ok());
        let Some(help) = help else {
            return Signature::default();
        };
        let active = help.active_signature.unwrap_or(0) as usize;
        let Some(sig) = help.signatures.into_iter().nth(active) else {
            return Signature::default();
        };
        let parameter = sig
            .active_parameter
            .or(help.active_parameter)
            .and_then(|n| sig.parameters.as_ref()?.get(n as usize).cloned())
            .map(|p| match p.label {
                lsp_types::ParameterLabel::Simple(s) => s,
                lsp_types::ParameterLabel::LabelOffsets([a, b]) => sig
                    .label
                    .chars()
                    .skip(a as usize)
                    .take(b.saturating_sub(a) as usize)
                    .collect(),
            })
            .unwrap_or_default();
        Signature {
            label: sig.label,
            parameter,
        }
    }

    /// Formats document `key` as `byard fmt` does, as one undo step. False
    /// when the server is not there or changed nothing.
    #[must_use]
    pub fn format(&self, key: &str) -> bool {
        let Some((doc, text, _, _)) = self.at_caret(key) else {
            return false;
        };
        let Some(uri) = byld_channel::text::uri_of(Path::new(key)) else {
            return false;
        };
        let edits = self
            .ask(
                "textDocument/formatting",
                json!({ "textDocument": { "uri": uri }, "options": { "tabSize": 4, "insertSpaces": true } }),
            )
            .and_then(|v| serde_json::from_value::<Vec<TextEdit>>(v).ok())
            .unwrap_or_default();
        let after = apply(&text, &edits);
        let Some(edit) = crate::canvas::edits::difference(&text, &after) else {
            return false;
        };
        let mut made = false;
        doc.update(|b| {
            // Typed meanwhile: the server's edit is of an older text.
            if b.to_text() != text {
                return;
            }
            let (a, z) = (b.text().pos_at(edit.start), b.text().pos_at(edit.end));
            made = b.edit(&[(a, z, &edit.text)], None) == byard_compiler::code::Outcome::Edited;
        });
        made
    }
}

/// Adds to `kept` the words of `b` that begin as the one before its caret does,
/// those of `least` letters and more, once that many are typed.
fn add_words(b: &Buffer, least: usize, kept: &mut Vec<Completion>) {
    let head = b.selection().head;
    let typed = word_before(b.text().line(head.line), head.col);
    if typed.is_empty() || typed.chars().count() < least {
        return;
    }
    let mut words: std::collections::BTreeSet<&str> = b
        .text()
        .lines()
        .flat_map(|line| line.split(|c: char| !(c.is_alphanumeric() || c == '_')))
        .filter(|word| word.len() > typed.len() && word.starts_with(typed))
        .collect();
    for known in kept.iter() {
        words.remove(known.label.as_str());
    }
    let words = words.into_iter().map(|word| Completion {
        label: word.to_string(),
        detail: String::new(),
        kind: "word".to_string(),
        insert: word.to_string(),
    });
    let room = MAX_COMPLETIONS.saturating_sub(kept.len());
    kept.extend(words.take(room).collect::<Vec<_>>());
}

/// `text` with `edits` made, each counted in `text`.
fn apply(text: &str, edits: &[TextEdit]) -> String {
    let mut spans: Vec<(usize, usize, &str)> = edits
        .iter()
        .map(|e| {
            (
                byld_channel::text::offset(text, e.range.start),
                byld_channel::text::offset(text, e.range.end),
                e.new_text.as_str(),
            )
        })
        .collect();
    spans.sort_by_key(|s| std::cmp::Reverse(s.0));
    let mut out = text.to_string();
    for (a, z, t) in spans {
        if a <= z && z <= out.len() && out.is_char_boundary(a) && out.is_char_boundary(z) {
            out.replace_range(a..z, t);
        }
    }
    out
}

/// The identifier that ends at byte `end` of `text`.
fn word_before(text: &str, end: usize) -> &str {
    let head = &text[..end.min(text.len())];
    let start = head
        .char_indices()
        .rev()
        .take_while(|(_, c)| c.is_alphanumeric() || *c == '_')
        .last()
        .map_or(head.len(), |(i, _)| i);
    &head[start..]
}

fn completion(item: CompletionItem) -> Completion {
    let insert = match &item.text_edit {
        Some(CompletionTextEdit::Edit(e)) => e.new_text.clone(),
        Some(CompletionTextEdit::InsertAndReplace(e)) => e.new_text.clone(),
        None => item
            .insert_text
            .clone()
            .unwrap_or_else(|| item.label.clone()),
    };
    // Snippet placeholders are left out: the popup puts in plain text.
    let insert = plain_snippet(&insert);
    let kind = match item.kind {
        Some(lsp_types::CompletionItemKind::CLASS | lsp_types::CompletionItemKind::STRUCT) => {
            "view"
        }
        Some(lsp_types::CompletionItemKind::PROPERTY | lsp_types::CompletionItemKind::FIELD) => {
            "property"
        }
        Some(lsp_types::CompletionItemKind::KEYWORD) => "keyword",
        Some(lsp_types::CompletionItemKind::FUNCTION | lsp_types::CompletionItemKind::METHOD) => {
            "function"
        }
        _ => "value",
    };
    let detail = item
        .detail
        .clone()
        .unwrap_or_else(|| match &item.documentation {
            Some(Documentation::String(s)) => s.lines().next().unwrap_or("").to_string(),
            Some(Documentation::MarkupContent(m)) => {
                m.value.lines().next().unwrap_or("").to_string()
            }
            None => String::new(),
        });
    Completion {
        label: item.label,
        detail,
        kind: kind.to_string(),
        insert,
    }
}

/// A snippet's text with its tab stops and placeholders taken out: `$1`,
/// `${1:name}` gives `name`, `$0` nothing.
fn plain_snippet(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('$') {
        out.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        if let Some(inner) = after.strip_prefix('{') {
            let end = inner.find('}').unwrap_or(inner.len());
            let body = &inner[..end];
            out.push_str(body.split_once(':').map_or("", |(_, name)| name));
            rest = inner.get(end + 1..).unwrap_or("");
        } else {
            let digits = after.chars().take_while(char::is_ascii_digit).count();
            if digits == 0 {
                out.push('$');
            }
            rest = &after[digits..];
        }
    }
    out.push_str(rest);
    out
}

fn hover_text(contents: HoverContents) -> String {
    let marked = |m: MarkedString| match m {
        MarkedString::String(s) => s,
        MarkedString::LanguageString(l) => l.value,
    };
    let text = match contents {
        HoverContents::Scalar(m) => marked(m),
        HoverContents::Array(all) => all.into_iter().map(marked).collect::<Vec<_>>().join("\n\n"),
        HoverContents::Markup(m) => m.value,
    };
    // The fences of the code blocks are dropped: the tip shows plain text.
    text.lines()
        .filter(|l| !l.trim_start().starts_with("```"))
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

/// A path inside a project as its file id: its parts joined with `/`.
fn id_of(relative: &Path) -> String {
    relative
        .components()
        .filter_map(|c| c.as_os_str().to_str())
        .collect::<Vec<_>>()
        .join("/")
}

/// The byte offset of `line` and `column` (from 1, the column in
/// characters) of `text`.
fn offset_at(text: &str, line: i64, column: i64) -> usize {
    let line = usize::try_from(line - 1).unwrap_or(0);
    let column = usize::try_from(column - 1).unwrap_or(0);
    let start = offset_in(text, Pos::new(line, 0));
    let rest = &text[start..];
    let end = rest.find('\n').unwrap_or(rest.len());
    let col = rest[..end]
        .char_indices()
        .nth(column)
        .map_or(end, |(i, _)| i);
    start + col
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_snippet_goes_in_as_plain_text() {
        assert_eq!(plain_snippet("Text(${1:value})$0"), "Text(value)");
        assert_eq!(plain_snippet("p: $1"), "p: ");
        assert_eq!(plain_snippet("cost $"), "cost $");
    }

    #[test]
    fn the_word_before_the_caret_is_its_identifier() {
        assert_eq!(word_before("    Tex", 7), "Tex");
        assert_eq!(word_before("t.ink_2", 7), "ink_2");
        assert_eq!(word_before("(", 1), "");
    }

    #[test]
    fn edits_counted_in_the_text_are_made_last_first() {
        let text = "ab\ncd\n";
        let edit = |l1, c1, l2, c2, t: &str| TextEdit {
            range: lsp_types::Range::new(Position::new(l1, c1), Position::new(l2, c2)),
            new_text: t.to_string(),
        };
        let out = apply(text, &[edit(0, 0, 0, 1, "A"), edit(1, 1, 1, 2, "D")]);
        assert_eq!(out, "Ab\ncD\n");
        assert_eq!(pos_in(text, 4), Pos::new(1, 1));
        assert_eq!(offset_in(text, Pos::new(1, 1)), 4);
        assert_eq!(offset_at("añb\ncd", 1, 3), 3);
        assert_eq!(offset_at("añb\ncd", 2, 9), 7);
        assert_eq!(id_of(Path::new("src/main.byd")), "src/main.byd");
    }

    #[test]
    fn hover_text_drops_the_fences() {
        let contents = HoverContents::Markup(lsp_types::MarkupContent {
            kind: lsp_types::MarkupKind::Markdown,
            value: "```byld\nText(value: Str)\n```\nShows a text.".to_string(),
        });
        assert_eq!(hover_text(contents), "Text(value: Str)\nShows a text.");
    }
}
