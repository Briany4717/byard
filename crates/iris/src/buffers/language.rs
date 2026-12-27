//! The language features of the documents in Code mode (RFC-0079 §6), asked of
//! what answers for each (`speaks`): completion, hover,
//! signature help, formatting, where a name is declared and used, its other
//! names, and what a server offers to change.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use byard_compiler::code::{Buffer, Pos};
use lsp_types::{
    CodeAction, CodeActionOrCommand, CompletionItem, CompletionResponse, CompletionTextEdit,
    Documentation, GotoDefinitionResponse, HoverContents, Location, MarkedString, Position,
    PrepareRenameResponse, TextEdit, WorkspaceEdit,
};
use serde_json::{Value, json};

use super::speaks::{Asked, Speaks};
use super::{Buffers, Shared};
use crate::controller::Failure;
use crate::finder::fuzzy::Matcher;
use crate::words::{self, Language};

/// How long a question that is asked while one types waits for its answer.
const SOON: Duration = Duration::from_secs(3);
/// How long one that a person asked for does: a name is looked for in all of
/// the project.
const LATER: Duration = Duration::from_secs(30);

/// The most entries a completion list keeps.
const MAX_COMPLETIONS: usize = 200;
/// The most uses of a name that are listed.
const MAX_USES: usize = 2000;

/// The entries a server offered last, for the one that is picked.
pub(super) struct Offer {
    key: Arc<str>,
    text: Arc<String>,
    items: Vec<CompletionItem>,
}

/// The changes a server offered last.
pub(super) struct Offered {
    key: Arc<str>,
    fixes: Vec<CodeAction>,
}

/// One entry of a completion list, as the popup shows it.
#[derive(Debug, Clone, Default, PartialEq, Eq, byard::IntoHostValue)]
pub struct Completion {
    /// Which of the entries the server offered it is, or -1.
    pub id: i64,
    /// What is shown, and matched against what was typed.
    pub label: String,
    /// What it is: its type or its signature.
    pub detail: String,
    /// Its kind's word: `view`, `property`, `keyword`, `function`, `value`.
    pub kind: String,
    /// What goes in.
    pub insert: String,
    /// Whether that has places to fill in.
    pub snippet: bool,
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

/// A place in a file.
#[derive(Debug, Clone, Default, PartialEq, Eq, byard::IntoHostValue)]
pub struct CodePlace {
    /// The file's id, empty when there is no place: in its project, or its
    /// whole path when it is of a library, which is opened only to be read.
    pub id: String,
    /// Its line, from 1.
    pub line: i64,
    /// Its column, from 1.
    pub column: i64,
}

/// A place where a name is used, with its line.
#[derive(Debug, Clone, Default, PartialEq, Eq, byard::IntoHostValue)]
pub struct Use {
    /// The file's id, as [`CodePlace::id`].
    pub id: String,
    /// The file as a person reads it.
    pub file: String,
    /// The line, from 1.
    pub line: i64,
    /// The column, from 1.
    pub column: i64,
    /// What the line says before the name.
    pub before: String,
    /// The name as it is there.
    pub name: String,
    /// What the line says after it.
    pub after: String,
}

/// Where a name is used.
#[derive(Debug, Clone, Default, PartialEq, Eq, byard::IntoHostValue)]
pub struct Uses {
    /// The name.
    pub name: String,
    /// The places, by file and by line.
    pub places: Vec<Use>,
}

/// A change a server offers for the code at the caret.
#[derive(Debug, Clone, Default, PartialEq, Eq, byard::IntoHostValue)]
pub struct Fix {
    /// Which of those it offered it is.
    pub id: i64,
    /// What it does.
    pub title: String,
    /// `fix` when it mends something, or else `change`.
    pub kind: String,
}

/// The changes a server offers.
#[derive(Debug, Clone, Default, PartialEq, Eq, byard::IntoHostValue)]
pub struct Fixes {
    /// The best one first.
    pub items: Vec<Fix>,
}

impl Shared {
    /// The id of the file at `path` for the project in `root`, and whether it
    /// is in it. One of a library is let in from here on, to be read.
    pub(super) fn id_in(&self, root: &Path, path: &Path) -> (String, bool) {
        if let Ok(inside) = path.strip_prefix(root) {
            return (crate::tree::slashed(inside), true);
        }
        let id = crate::tree::slashed(path);
        let mut state = self.lock();
        state
            .outside
            .insert(id.as_str().to_owned(), path.to_path_buf());
        (id, false)
    }

    fn root_of(&self, key: &str) -> PathBuf {
        let state = self.lock();
        let root = state.files.get(key).map(|f| f.root.as_path().to_owned());
        root.unwrap_or_default()
    }
}

/// The name of `line` that byte `at` is in, with what is before it that it is a
/// part of.
fn expression_in(line: &str, at: usize) -> &str {
    let is_name = |c: char| c.is_alphanumeric() || c == '_';
    let end = line[at..]
        .find(|c| !is_name(c))
        .map_or(line.len(), |n| at + n);
    let before = line[..at].trim_end_matches(|c| is_name(c) || c == '.');
    let found = line[before.len()..end].trim_start_matches('.');
    // A number, or a range's two points, is no name.
    let is_one = found
        .chars()
        .next()
        .is_some_and(|c| c.is_alphabetic() || c == '_');
    if is_one && !found.contains("..") {
        found
    } else {
        ""
    }
}

/// The one a server takes to be the place, of those it gave.
fn first_place(answer: Value) -> Option<Location> {
    match serde_json::from_value::<Option<GotoDefinitionResponse>>(answer).ok()?? {
        GotoDefinitionResponse::Scalar(l) => Some(l),
        GotoDefinitionResponse::Array(ls) => ls.into_iter().next(),
        GotoDefinitionResponse::Link(ls) => ls
            .into_iter()
            .next()
            .map(|l| Location::new(l.target_uri, l.target_selection_range)),
    }
}

/// The line and byte column of byte `offset` of `text`.
pub(super) fn pos_in(text: &str, offset: usize) -> Pos {
    let offset = offset.min(text.len());
    let before = &text[..offset];
    let line = before.matches('\n').count();
    let start = before.rfind('\n').map_or(0, |n| n + 1);
    Pos::new(line, offset - start)
}

/// The byte offset of `pos` in `text`.
pub(super) fn offset_in(text: &str, pos: Pos) -> usize {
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
    /// Document `key` as its server is asked about it, and the byte its caret
    /// is at. `None` for one nobody answers for.
    fn at_caret(&self, key: &str) -> Option<(Asked, usize)> {
        let asked = Asked::of(&self.shared, key)?;
        let head = self.shared.docs.get(key)?.read(Buffer::selection).head;
        let at = offset_in(&asked.text, head);
        Some((asked, at))
    }

    /// Whether the server of byld answers now.
    #[must_use]
    pub fn has_language(&self) -> bool {
        self.shared.has_language()
    }

    /// The completions at the caret of document `key`, best first, those
    /// that go with the word before the caret kept.
    #[must_use]
    pub fn completions(&self, key: &str) -> Vec<Completion> {
        let mut kept = self.answered(key);
        let prefs = self.shared.prefs_of(key);
        let words = match &*prefs.completion_words {
            "enabled" => true,
            "disabled" => false,
            _ => kept.is_empty(),
        };
        if let Some(doc) = self.shared.docs.get(key).filter(|_| words) {
            let least = usize::try_from(prefs.completion_words_min).unwrap_or(0);
            doc.read(|b| add_words(b, least, &mut kept));
        }
        self.add_snippets(key, &mut kept);
        kept
    }

    /// The completions the language server has at the caret of document `key`.
    fn answered(&self, key: &str) -> Vec<Completion> {
        let Some((asked, at)) = self.at_caret(key) else {
            return Vec::new();
        };
        let answer = asked.speaks.ask(
            self.shared.lang(),
            "textDocument/completion",
            asked.place(at),
            SOON,
        );
        let items = match answer
            .ok()
            .and_then(|v| serde_json::from_value::<Option<CompletionResponse>>(v).ok())
            .flatten()
        {
            Some(CompletionResponse::Array(items)) => items,
            Some(CompletionResponse::List(list)) => list.items,
            None => return Vec::new(),
        };
        let kept = best(items, word_before(&asked.text, at));
        let shown = kept
            .iter()
            .zip(0..)
            .map(|(item, id)| completion(item, id))
            .collect();
        self.shared.lock().offer = Some(Offer {
            key: Arc::from(key),
            text: Arc::clone(&asked.text),
            items: kept,
        });
        shown
    }

    /// Puts in document `key`, at its caret, the completion `id` of those its
    /// server offered last, with what it needs elsewhere (a `use` it was
    /// without). With an `id` of -1, `insert` goes in place of the word before
    /// the caret. A `snippet` has places to fill in.
    pub fn complete(&self, key: &str, id: i64, insert: &str, snippet: bool) {
        let Some(doc) = self.shared.docs.get(key) else {
            return;
        };
        let (start, more) = self.offered(key, id).unwrap_or_default();
        doc.update(|b| {
            let head = b.selection().head;
            let line = b.text().line(head.line);
            let word = word_before(&line[..head.col], head.col);
            // What was typed since it was offered is a part of it.
            let start = start
                .filter(|s| s.line == head.line && s.col <= head.col)
                .unwrap_or(Pos::new(head.line, head.col - word.len()));
            if snippet {
                let snippet = super::plugged::snippet(insert, key, b, start, head);
                b.insert_snippet(start, head, &snippet);
            } else {
                b.edit(&[(start, head, insert)], None);
            }
            if !more.is_empty() {
                b.edit(&more, None);
            }
        });
    }

    /// Where the completion `id` offered last for document `key` begins, and
    /// what else it changes.
    #[allow(clippy::type_complexity)]
    fn offered(&self, key: &str, id: i64) -> Option<(Option<Pos>, Vec<(Pos, Pos, String)>)> {
        let offer = self.shared.lock().offer.take()?;
        let at = usize::try_from(id).ok().filter(|_| *offer.key == *key)?;
        let mut item = offer.items.into_iter().nth(at)?;
        if item.additional_text_edits.is_none() && item.data.is_some() {
            if let Some(Speaks::Server(client)) = self.shared.speaks(key) {
                let speaks = Speaks::Server(client);
                let whole = serde_json::to_value(&item).ok()?;
                let whole = speaks
                    .ask(self.shared.lang(), "completionItem/resolve", whole, SOON)
                    .ok();
                let whole = whole.and_then(|v| serde_json::from_value::<CompletionItem>(v).ok());
                item.additional_text_edits = whole.and_then(|w| w.additional_text_edits);
            }
        }
        let at = |p| pos_in(&offer.text, byld_channel::text::offset(&offer.text, p));
        let start = item.text_edit.as_ref().map(|edit| {
            at(match edit {
                CompletionTextEdit::Edit(e) => e.range.start,
                CompletionTextEdit::InsertAndReplace(e) => e.insert.start,
            })
        });
        let more = item.additional_text_edits.into_iter().flatten();
        let more = more.map(|e| (at(e.range.start), at(e.range.end), e.new_text));
        Some((start, more.collect()))
    }

    /// What the server says of the code at `line` and `column` (from 1) of
    /// document `key`, as plain text; empty when it says nothing.
    #[must_use]
    pub fn hover(&self, key: &str, line: i64, column: i64) -> String {
        let Some(asked) = Asked::of(&self.shared, key) else {
            return String::new();
        };
        let place = asked.place(offset_at(&asked.text, line, column));
        asked
            .speaks
            .ask(self.shared.lang(), "textDocument/hover", place, SOON)
            .ok()
            .and_then(|v| serde_json::from_value::<Option<lsp_types::Hover>>(v).ok()?)
            .map(|h| hover_text(h.contents))
            .unwrap_or_default()
    }

    /// What a debugger is asked for at `line` and `column` (from 1) of document
    /// `key`: the name there with what it is a part of, `self.deck.cards`, or
    /// the empty text.
    #[must_use]
    pub fn expression(&self, key: &str, line: i64, column: i64) -> String {
        let Some(doc) = self.shared.docs.get(key) else {
            return String::new();
        };
        let line = usize::try_from(line - 1).unwrap_or(0);
        doc.read(|b| {
            if line >= b.text().len_lines() {
                return String::new();
            }
            expression_in(
                b.text().line(line),
                offset_at(b.text().line(line), 1, column),
            )
            .to_owned()
        })
    }

    /// Where the name at `line` and `column` (from 1, in characters) of
    /// document `key` is declared; with `of` `type`, where its type is, and
    /// with `made`, where it is made: the function of a trait's.
    #[must_use]
    pub fn definition(&self, key: &str, line: i64, column: i64, of: &str) -> CodePlace {
        let Some(asked) = Asked::of(&self.shared, key) else {
            return CodePlace::default();
        };
        let method = match of {
            "type" => "textDocument/typeDefinition",
            "made" => "textDocument/implementation",
            _ => "textDocument/definition",
        };
        let place = asked.place(offset_at(&asked.text, line, column));
        let found = asked
            .speaks
            .ask(self.shared.lang(), method, place, LATER)
            .ok();
        let Some(location) = found.and_then(first_place) else {
            return CodePlace::default();
        };
        let Some(path) = super::file_of(&location.uri) else {
            return CodePlace::default();
        };
        let text = self
            .text_of(&path)
            .or_else(|| std::fs::read_to_string(&path).ok());
        let column = text.map_or(i64::from(location.range.start.character) + 1, |t| {
            column_of(&t, location.range.start)
        });
        CodePlace {
            id: self.shared.id_in(&self.shared.root_of(key), &path).0,
            line: i64::from(location.range.start.line) + 1,
            column,
        }
    }

    /// Where the name at the caret of document `key` is used, and declared.
    ///
    /// # Errors
    ///
    /// [`Failure`] when no server answers.
    pub fn uses(&self, key: &str) -> Result<Uses, Failure> {
        let (asked, at) = self
            .at_caret(key)
            .ok_or_else(|| nobody(self.shared.lang()))?;
        let mut params = asked.place(at);
        params["context"] = json!({ "includeDeclaration": true });
        let found = asked
            .speaks
            .ask(self.shared.lang(), "textDocument/references", params, LATER)
            .map_err(Failure::edit)?;
        let found = serde_json::from_value::<Option<Vec<Location>>>(found).ok();
        let mut found = found.flatten().unwrap_or_default();
        found.sort_by(|a, b| {
            let of = |l: &Location| (l.range.start.line, l.range.start.character);
            (a.uri.as_str(), of(a)).cmp(&(b.uri.as_str(), of(b)))
        });
        found.dedup();
        found.truncate(MAX_USES);
        let root = self.shared.root_of(key);
        let mut uses = Uses {
            name: name_at(&asked.text, at).to_owned(),
            places: Vec::with_capacity(found.len()),
        };
        // They come file by file, so each is read once.
        let mut read: Option<(PathBuf, String)> = None;
        for location in &found {
            let Some(path) = super::file_of(&location.uri) else {
                continue;
            };
            if read.as_ref().is_none_or(|(p, _)| *p != path) {
                let text = self
                    .text_of(&path)
                    .or_else(|| std::fs::read_to_string(&path).ok())
                    .unwrap_or_default();
                read = Some((path, text));
            }
            let Some((path, text)) = &read else {
                continue;
            };
            let (id, inside) = self.shared.id_in(&root, path);
            uses.places.push(Use {
                file: if inside {
                    id.as_str().to_owned()
                } else {
                    crate::tree::home_relative(path)
                },
                id,
                ..used(text, location)
            });
        }
        Ok(uses)
    }

    /// The name at the caret of document `key`, when it can have another.
    ///
    /// # Errors
    ///
    /// [`Failure`] with why it cannot.
    pub fn name_to_change(&self, key: &str) -> Result<String, Failure> {
        let (asked, at) = self
            .at_caret(key)
            .ok_or_else(|| nobody(self.shared.lang()))?;
        let answer = asked
            .speaks
            .ask(
                self.shared.lang(),
                "textDocument/prepareRename",
                asked.place(at),
                LATER,
            )
            .map_err(Failure::edit)?;
        let own = || name_at(&asked.text, at).to_owned();
        let name = match serde_json::from_value::<Option<PrepareRenameResponse>>(answer) {
            Ok(Some(PrepareRenameResponse::RangeWithPlaceholder { placeholder, .. })) => {
                placeholder
            }
            Ok(Some(PrepareRenameResponse::Range(range))) => {
                let at = |p| byld_channel::text::offset(&asked.text, p);
                let name = asked.text.get(at(range.start)..at(range.end));
                name.map_or_else(own, ToOwned::to_owned)
            }
            Ok(Some(PrepareRenameResponse::DefaultBehavior { .. })) => own(),
            _ => String::new(),
        };
        if name.is_empty() {
            return Err(Failure::edit(words::tr(
                self.shared.lang(),
                "there is no name here that can be changed",
            )));
        }
        Ok(name)
    }

    /// Changes the name at the caret of document `key` to `name` everywhere it
    /// is used, and gives in how many files.
    ///
    /// # Errors
    ///
    /// [`Failure`] with why it was not.
    pub fn change_name(&self, key: &str, name: &str) -> Result<i64, Failure> {
        let (asked, at) = self
            .at_caret(key)
            .ok_or_else(|| nobody(self.shared.lang()))?;
        let mut params = asked.place(at);
        params["newName"] = json!(name);
        let edit = asked
            .speaks
            .ask(self.shared.lang(), "textDocument/rename", params, LATER)
            .map_err(Failure::edit)?;
        let edit = serde_json::from_value::<Option<WorkspaceEdit>>(edit).ok();
        let edit = edit.flatten().ok_or_else(|| {
            Failure::edit(words::tr(self.shared.lang(), "there is nothing to change"))
        })?;
        super::changes::made(&self.shared, edit)
    }

    /// What the server offers to change where the caret of document `key` is,
    /// or in what is selected.
    #[must_use]
    pub fn fixes(&self, key: &str) -> Vec<Fix> {
        let Some((asked, _)) = self.at_caret(key) else {
            return Vec::new();
        };
        let Some(doc) = self.shared.docs.get(key) else {
            return Vec::new();
        };
        let (start, end) = doc.read(Buffer::selection).range();
        let place = |p| byld_channel::text::position(&asked.text, offset_in(&asked.text, p));
        let range = lsp_types::Range::new(place(start), place(end));
        let there = self.shared.servers.diagnostics(Path::new(key), &range);
        let params = json!({
            "textDocument": { "uri": asked.uri },
            "range": range,
            "context": { "diagnostics": there, "triggerKind": 1 },
        });
        let answer = asked
            .speaks
            .ask(self.shared.lang(), "textDocument/codeAction", params, SOON);
        let found = answer
            .ok()
            .and_then(|v| serde_json::from_value::<Option<Vec<CodeActionOrCommand>>>(v).ok())
            .flatten()
            .unwrap_or_default();
        let mut found: Vec<CodeAction> = found
            .into_iter()
            .filter_map(|f| match f {
                // A command of the server's is one that its own editors have.
                CodeActionOrCommand::Command(_) => None,
                CodeActionOrCommand::CodeAction(a) => {
                    let changes = a.edit.is_some() || a.data.is_some();
                    (changes && a.disabled.is_none()).then_some(a)
                }
            })
            .collect();
        let mends = |a: &CodeAction| {
            let kind = a.kind.as_ref().map_or("", |k| k.as_str());
            kind.starts_with("quickfix")
        };
        found.sort_by_key(|a| (a.is_preferred != Some(true), !mends(a)));
        let shown = found.iter().zip(0..).map(|(a, id)| Fix {
            id,
            title: a.title.as_str().to_owned(),
            kind: if mends(a) { "fix" } else { "change" }.to_owned(),
        });
        let shown = shown.collect();
        self.shared.lock().offered = Some(Offered {
            key: Arc::from(key),
            fixes: found,
        });
        shown
    }

    /// Makes the change `id` of those offered last for document `key`.
    ///
    /// # Errors
    ///
    /// [`Failure`] with why it was not made.
    pub fn make_fix(&self, key: &str, id: i64) -> Result<i64, Failure> {
        let offered = self.shared.lock().offered.take();
        let fix = offered
            .filter(|o| *o.key == *key)
            .and_then(|o| o.fixes.into_iter().nth(usize::try_from(id).ok()?))
            .ok_or_else(|| {
                Failure::edit(words::tr(self.shared.lang(), "that is no longer offered"))
            })?;
        let edit = if let Some(edit) = fix.edit {
            edit
        } else {
            let speaks = self
                .shared
                .speaks(key)
                .ok_or_else(|| nobody(self.shared.lang()))?;
            let whole = serde_json::to_value(&fix).map_err(|e| Failure::edit(e.to_string()))?;
            let whole = speaks
                .ask(self.shared.lang(), "codeAction/resolve", whole, LATER)
                .map_err(Failure::edit)?;
            serde_json::from_value::<CodeAction>(whole)
                .ok()
                .and_then(|a| a.edit)
                .ok_or_else(|| {
                    Failure::edit(words::tr(
                        self.shared.lang(),
                        "the language server did not say what to change",
                    ))
                })?
        };
        super::changes::made(&self.shared, edit)
    }

    /// The signature of the call the caret of document `key` is in.
    #[must_use]
    pub fn signature(&self, key: &str) -> Signature {
        let Some((asked, at)) = self.at_caret(key) else {
            return Signature::default();
        };
        let help = asked
            .speaks
            .ask(
                self.shared.lang(),
                "textDocument/signatureHelp",
                asked.place(at),
                SOON,
            )
            .ok()
            .and_then(|v| serde_json::from_value::<Option<lsp_types::SignatureHelp>>(v).ok()?);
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
            .and_then(|n| sig.parameters.as_ref()?.get(n as usize))
            .map(|p| match &p.label {
                lsp_types::ParameterLabel::Simple(s) => s.as_str().to_owned(),
                lsp_types::ParameterLabel::LabelOffsets([a, b]) => sig
                    .label
                    .chars()
                    .skip(*a as usize)
                    .take(b.saturating_sub(*a) as usize)
                    .collect(),
            })
            .unwrap_or_default();
        Signature {
            label: sig.label,
            parameter,
        }
    }

    /// Formats document `key` as its language is (`byard fmt`, `rustfmt`), as
    /// one undo step. False when the server is not there or changed nothing.
    #[must_use]
    pub fn format(&self, key: &str) -> bool {
        let Some(asked) = Asked::of(&self.shared, key) else {
            return false;
        };
        let Some(doc) = self.shared.docs.get(key) else {
            return false;
        };
        let width = doc.read(|b| b.settings().tab_width);
        let params = json!({
            "textDocument": { "uri": asked.uri },
            "options": { "tabSize": width, "insertSpaces": true },
        });
        let edits = asked
            .speaks
            .ask(self.shared.lang(), "textDocument/formatting", params, LATER)
            .ok()
            .and_then(|v| serde_json::from_value::<Option<Vec<TextEdit>>>(v).ok()?)
            .unwrap_or_default();
        let after = apply(&asked.text, &edits);
        let Some(edit) = crate::canvas::edits::difference(&asked.text, &after) else {
            return false;
        };
        let mut made = false;
        doc.update(|b| {
            // Typed meanwhile: the server's edit is of an older text.
            if b.version() != asked.version {
                return;
            }
            let (a, z) = (b.text().pos_at(edit.start), b.text().pos_at(edit.end));
            made = b.edit(&[(a, z, &edit.text)], None) == byard_compiler::code::Outcome::Edited;
        });
        made
    }
}

fn nobody(lang: Language) -> Failure {
    Failure::edit(words::tr(lang, "no language server answers for this file"))
}

/// The name byte `at` of `text` is in, or at the end of.
fn name_at(text: &str, at: usize) -> &str {
    let start = at - word_before(text, at).len();
    let rest = &text[start..];
    let end = rest.find(|c: char| !(c.is_alphanumeric() || c == '_'));
    &rest[..end.unwrap_or(rest.len())]
}

/// The column, from 1 and in characters, of `position` in `text`.
fn column_of(text: &str, position: Position) -> i64 {
    let at = pos_in(text, byld_channel::text::offset(text, position));
    let line = text.lines().nth(at.line).unwrap_or("");
    i64::try_from(line[..at.col.min(line.len())].chars().count()).unwrap_or(0) + 1
}

/// The line of `text` that `location` is on, apart at the name, with its place
/// in it.
fn used(text: &str, location: &Location) -> Use {
    let at = |p| pos_in(text, byld_channel::text::offset(text, p));
    let (start, end) = (at(location.range.start), at(location.range.end));
    let line = text.lines().nth(start.line).unwrap_or("");
    let from = start.col.min(line.len());
    let to = if end.line == start.line {
        end.col.clamp(from, line.len())
    } else {
        line.len()
    };
    Use {
        line: i64::try_from(start.line).unwrap_or(0) + 1,
        column: column_of(text, location.range.start),
        before: line[..from].trim_start().to_owned(),
        name: line[from..to].to_owned(),
        after: line[to..].trim_end().to_owned(),
        ..Use::default()
    }
}

/// The entries that begin with `word`, one written with the same capitals
/// first, in the order the server gives them. With none, those that have its
/// letters in that order.
fn best(items: Vec<CompletionItem>, word: &str) -> Vec<CompletionItem> {
    let small = word.to_lowercase();
    let mut matcher = Matcher::new(word);
    let mut ranked: Vec<(u8, i32, CompletionItem)> = items
        .into_iter()
        .filter_map(|item| {
            let name = item.filter_text.as_deref().unwrap_or(&item.label);
            let (group, score) = if name.starts_with(word) {
                (0, 0)
            } else if name.to_lowercase().starts_with(&small) {
                (1, 0)
            } else {
                (2, matcher.score(name, None)?)
            };
            Some((group, -score, item))
        })
        .collect();
    ranked.sort_by(|a, b| (a.0, a.1, &a.2.sort_text).cmp(&(b.0, b.1, &b.2.sort_text)));
    // Those that only have its letters are for when nothing begins with it.
    if ranked.first().is_some_and(|r| r.0 < 2) {
        ranked.retain(|r| r.0 < 2);
    }
    ranked.truncate(MAX_COMPLETIONS);
    ranked.into_iter().map(|(_, _, item)| item).collect()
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
        id: -1,
        label: word.to_string(),
        detail: String::new(),
        kind: "word".to_string(),
        insert: word.to_string(),
        snippet: false,
    });
    let room = MAX_COMPLETIONS.saturating_sub(kept.len());
    kept.extend(words.take(room).collect::<Vec<_>>());
}

/// `text` with `edits` made, each counted in `text`.
pub(super) fn apply(text: &str, edits: &[TextEdit]) -> String {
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
pub(super) fn word_before(text: &str, end: usize) -> &str {
    let head = &text[..end.min(text.len())];
    let start = head
        .char_indices()
        .rev()
        .take_while(|(_, c)| c.is_alphanumeric() || *c == '_')
        .last()
        .map_or(head.len(), |(i, _)| i);
    &head[start..]
}

fn completion(item: &CompletionItem, id: i64) -> Completion {
    let insert = match &item.text_edit {
        Some(CompletionTextEdit::Edit(e)) => &e.new_text,
        Some(CompletionTextEdit::InsertAndReplace(e)) => &e.new_text,
        None => item.insert_text.as_ref().unwrap_or(&item.label),
    };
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
    let beside = item.label_details.as_ref();
    let beside = beside.and_then(|d| d.description.as_deref().or(d.detail.as_deref()));
    let detail = item.detail.as_deref().or(beside).unwrap_or_else(|| {
        let says = match &item.documentation {
            Some(Documentation::String(s)) => s,
            Some(Documentation::MarkupContent(m)) => &m.value,
            None => "",
        };
        says.lines().next().unwrap_or("")
    });
    Completion {
        id,
        label: item.label.as_str().to_owned(),
        detail: detail.to_owned(),
        kind: kind.to_string(),
        insert: insert.as_str().to_owned(),
        snippet: item.insert_text_format == Some(lsp_types::InsertTextFormat::SNIPPET),
    }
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

/// The byte offset of `line` and `column` (from 1, the column in
/// characters) of `text`.
pub(super) fn offset_at(text: &str, line: i64, column: i64) -> usize {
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
    fn the_expression_under_the_pointer_has_what_it_is_part_of() {
        let line = "    let n = self.deck.cards + 0..len;";
        let at = |piece: &str| expression_in(line, line.find(piece).unwrap() + 1);
        assert_eq!(at("cards"), "self.deck.cards");
        assert_eq!(at("deck"), "self.deck");
        assert_eq!(at("n ="), "n");
        assert_eq!(at("= self"), "");
        assert_eq!(at("0.."), "");
        assert_eq!(expression_in(line, line.len()), "");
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
        assert_eq!(name_at("let ab_c = 1", 6), "ab_c");
        assert_eq!(name_at("let ab_c = 1", 8), "ab_c");
        assert_eq!(name_at("a = 1", 2), "");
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
