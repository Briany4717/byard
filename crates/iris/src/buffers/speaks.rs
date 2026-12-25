//! Who answers for the language of a document, kept in step with its text.
//!
//! Byld is read by the project's `byld-lsp`, over the channel it shares with
//! the user's editor. Any other language is read by a server Iris starts
//! ([`Servers`]), which is given the texts as an editor gives them.

use std::path::Path;
use std::sync::{Arc, Weak};
use std::time::Duration;

use byard_compiler::code::{Buffer, Mark, Pos, Severity};
use byld_channel::methods;
use byld_channel::text::{offset, path_of, position, uri_of};
use lsp_types::{Diagnostic, DiagnosticSeverity, SemanticTokensServerCapabilities, Uri};
use serde_json::{Value, json};

use super::language::pos_in;
use super::{Buffers, Shared, outline};
use crate::editor_link::EditorLink;
use crate::lsp::client::{Client, Told};
use crate::lsp::colours;

/// The text of a document its server was last given, with its version.
pub(super) type Sent = (u64, Arc<String>);

/// What answers for a document.
pub(super) enum Speaks {
    /// The project's `byld-lsp`, over the channel.
    Channel(Arc<EditorLink>),
    /// A server Iris started.
    Server(Arc<Client>),
}

impl Speaks {
    /// Asks it `method` with `params` and waits for its answer for `most`.
    pub(super) fn ask(
        &self,
        method: &'static str,
        params: Value,
        most: Duration,
    ) -> Result<Value, String> {
        let (tx, rx) = std::sync::mpsc::channel();
        let answer = move |answer| {
            let _ = tx.send(answer);
        };
        let asked = match self {
            Self::Channel(link) => {
                link.ask(method, params, answer);
                None
            }
            Self::Server(client) => Some((client, client.ask(method, params, answer))),
        };
        rx.recv_timeout(most).unwrap_or_else(|_| {
            // It need not go on with what nobody waits for.
            if let Some((client, id)) = asked {
                client.cancel(&id);
            }
            Err("the language server did not answer in time".to_owned())
        })
    }
}

impl Shared {
    fn channel(&self) -> Option<&Arc<EditorLink>> {
        let wanted = self.settings.prefs().language_server;
        self.link.as_ref().filter(|l| wanted && l.status().language)
    }

    /// What answers for document `key` now, if anything does.
    pub(super) fn speaks(&self, key: &str) -> Option<Speaks> {
        let language = {
            let state = self.lock();
            let file = state.files.get(key)?;
            if file.language.is_byld() {
                None
            } else {
                Some(Arc::clone(&file.language))
            }
        };
        match language {
            None => self.channel().map(|link| Speaks::Channel(Arc::clone(link))),
            Some(language) => {
                let client = self.servers.of(&language.name)?;
                client.is_ready().then_some(Speaks::Server(client))
            }
        }
    }

    /// Whether anything answers the language features now.
    pub(super) fn has_language(&self) -> bool {
        self.channel().is_some()
    }
}

/// Gives document `key`'s server its text, when Iris edits it itself and the
/// server has not got this version yet. Starts the server when it is the first
/// document of its language.
pub(super) fn send(shared: &Shared, key: &Arc<str>) {
    let Some(speaks) = shared.speaks(key) else {
        return;
    };
    let (Some(doc), Some(uri)) = (shared.docs.get(key), uri_of(Path::new(&**key))) else {
        return;
    };
    let mut state = shared.lock();
    let Some(file) = state.files.get(key).filter(|f| f.linked.is_none()) else {
        return;
    };
    let language = file.language.name.to_lowercase();
    let version = doc.read(Buffer::version);
    if state.sent.get(key).is_some_and(|(v, _)| *v == version) {
        return;
    }
    let text = Arc::new(doc.snapshot().text);
    let was = state
        .sent
        .insert(Arc::clone(key), (version, Arc::clone(&text)));
    // Told while the state is held: two threads that send the same document
    // would tell its versions in another order than the server is to know them.
    let version = i32::try_from(version).unwrap_or(i32::MAX);
    match (speaks, was) {
        (Speaks::Channel(link), was) => link.notify(
            if was.is_none() {
                methods::IRIS_OPEN
            } else {
                methods::IRIS_CHANGE
            },
            json!({ "uri": uri, "version": version, "text": &*text }),
        ),
        (Speaks::Server(client), None) => client.notify(
            "textDocument/didOpen",
            json!({ "textDocument": {
                "uri": uri, "languageId": language, "version": version, "text": &*text,
            } }),
        ),
        (Speaks::Server(client), Some((_, before))) => {
            let change = match crate::canvas::edits::difference(&before, &text) {
                Some(edit) => json!({
                    "range": {
                        "start": position(&before, edit.start),
                        "end": position(&before, edit.end),
                    },
                    "text": edit.text,
                }),
                None => return,
            };
            client.notify(
                "textDocument/didChange",
                json!({
                    "textDocument": { "uri": uri, "version": version },
                    "contentChanges": [change],
                }),
            );
        }
    }
}

/// Tells the server that document `key` was written to its file, which is when
/// it has the project checked.
pub(super) fn saved(shared: &Shared, key: &str) {
    let key: Arc<str> = Arc::from(key);
    send(shared, &key);
    if let (Some(Speaks::Server(client)), Some(uri)) =
        (shared.speaks(&key), uri_of(Path::new(&*key)))
    {
        client.notify(
            "textDocument/didSave",
            json!({ "textDocument": { "uri": uri } }),
        );
    }
}

/// Tells the server Iris no longer edits document `key`, before it is
/// forgotten.
pub(super) fn closed(shared: &Shared, key: &str) {
    let speaks = shared.speaks(key);
    if shared.lock().sent.remove(key).is_none() {
        return;
    }
    let Some(uri) = uri_of(Path::new(key)) else {
        return;
    };
    match speaks {
        Some(Speaks::Channel(link)) => link.notify(methods::IRIS_CLOSE, json!({ "uri": uri })),
        Some(Speaks::Server(client)) => client.notify(
            "textDocument/didClose",
            json!({ "textDocument": { "uri": uri } }),
        ),
        None => {}
    }
}

/// The channel's status changed: a `byld-lsp` newly connected is given every
/// document in byld Iris edits itself.
pub(super) fn status(shared: &Shared) {
    let now = shared.channel().is_some();
    {
        let mut state = shared.lock();
        if state.language == now {
            return;
        }
        state.language = now;
    }
    give_all(shared, "byld");
}

/// Gives the server of `language` every document of it from the beginning, as
/// to one that has none.
fn give_all(shared: &Shared, language: &str) {
    let keys: Vec<Arc<str>> = {
        let mut state = shared.lock();
        let files = state.files.iter();
        let keys: Vec<Arc<str>> = files
            .filter(|(_, f)| f.language.name == language)
            .map(|(key, _)| Arc::clone(key))
            .collect();
        for key in &keys {
            state.sent.remove(key);
        }
        keys
    };
    for key in keys {
        send(shared, &key);
        look(shared, &key);
    }
}

/// Gives every document to the server that reads it, starting the ones that do
/// not run: the project is trusted now, or they were ended.
pub(super) fn begin(shared: &Shared) {
    let mut languages: Vec<String> = {
        let state = shared.lock();
        let files = state.files.values().filter(|f| !f.language.is_byld());
        files.map(|f| f.language.name.as_str().to_owned()).collect()
    };
    languages.sort_unstable();
    languages.dedup();
    for language in languages {
        give_all(shared, &language);
    }
}

/// Hears what the servers say, for as long as there are documents.
pub(super) fn hear(shared: &Arc<Shared>) {
    let weak: Weak<Shared> = Arc::downgrade(shared);
    shared.servers.heard_by(Arc::new(move |client, told| {
        let Some(shared) = weak.upgrade() else {
            return;
        };
        if !shared.servers.is_heard(client, &told) {
            return;
        }
        match told {
            Told::Diagnostics(told) => {
                let Some(path) = path_of(&told.uri) else {
                    return;
                };
                diagnosed(&shared, &path, told.version, &told.diagnostics);
                shared.servers.found(&path, told.diagnostics);
            }
            Told::Edit(edit) => {
                let _ = super::changes::make(&shared, edit);
            }
            Told::Refresh => {
                let keys: Vec<Arc<str>> = shared.lock().sent.keys().map(Arc::clone).collect();
                for key in keys {
                    look(&shared, &key);
                }
            }
            Told::Status => {
                shared.servers.changed();
                let first = client.is_ready() && {
                    let mut state = shared.lock();
                    let known = state
                        .ready
                        .as_ref()
                        .is_some_and(|c| c.ptr_eq(&Arc::downgrade(client)));
                    if !known {
                        state.ready = Some(Arc::downgrade(client));
                    }
                    !known
                };
                if first {
                    begin(&shared);
                }
            }
        }
    }));
}

/// Asks the server for what it knows of document `key` as a whole: the colours
/// of its names and its structure. They are put in the document as they come.
pub(super) fn look(shared: &Shared, key: &Arc<str>) {
    let Some(Speaks::Server(client)) = shared.speaks(key) else {
        return;
    };
    let Some(can) = client.can() else {
        return;
    };
    let (Some(uri), Some((version, text))) = (
        uri_of(Path::new(&**key)),
        shared
            .lock()
            .sent
            .get(key)
            .map(|(version, text)| (*version, Arc::clone(text))),
    ) else {
        return;
    };
    let of = json!({ "textDocument": { "uri": uri } });
    if let Some(legend) = can.semantic_tokens_provider.as_ref().map(legend) {
        let (docs, key, text) = (Arc::clone(&shared.docs), Arc::clone(key), Arc::clone(&text));
        client.ask(
            "textDocument/semanticTokens/full",
            of.to_owned(),
            move |answer| {
                let tokens = answer
                    .ok()
                    .and_then(|mut v| v.get_mut("data").map(Value::take));
                let tokens = tokens.and_then(|v| serde_json::from_value::<Vec<u32>>(v).ok());
                // With none, it has not read the project yet: those of before are
                // better.
                let tokens = tokens.filter(|t| !t.is_empty());
                if let (Some(tokens), Some(doc)) = (tokens, docs.get(&key)) {
                    let lines = colours::lines(&text, &tokens, &legend);
                    doc.update(|b| b.set_semantic(version, lines));
                }
            },
        );
    }
    if can.document_symbol_provider.is_some() {
        let weak = Weak::clone(&shared.own);
        let key = Arc::clone(key);
        client.ask("textDocument/documentSymbol", of, move |answer| {
            let symbols = answer.ok().and_then(|v| serde_json::from_value(v).ok());
            if let (Some(shared), Some(symbols)) = (weak.upgrade(), symbols) {
                super::outlined(&shared, &key, version, outline::rows(symbols));
            }
        });
    }
}

fn legend(
    can: &SemanticTokensServerCapabilities,
) -> Vec<Option<byard_compiler::code::highlight::Style>> {
    let legend = match can {
        SemanticTokensServerCapabilities::SemanticTokensOptions(o) => &o.legend,
        SemanticTokensServerCapabilities::SemanticTokensRegistrationOptions(o) => {
            &o.semantic_tokens_options.legend
        }
    };
    colours::legend(
        legend
            .token_types
            .iter()
            .map(lsp_types::SemanticTokenType::as_str),
    )
}

/// The server's diagnostics of `path` become the marks of its document.
pub(super) fn diagnosed(
    shared: &Shared,
    path: &Path,
    version: Option<i32>,
    diagnostics: &[Diagnostic],
) {
    let key: Arc<str> = Arc::from(Buffers::key_of(path));
    let Some(doc) = shared.docs.get(&key) else {
        return;
    };
    // The text the positions count in, and the version it was.
    let sent = shared
        .lock()
        .sent
        .get(&key)
        .map(|(version, text)| (*version, Arc::clone(text)));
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
    let marks = marks(&text, diagnostics);
    doc.update(|b| {
        b.set_marks(at, marks);
    });
}

/// `diagnostics` as the editor's marks of `text`.
fn marks(text: &str, diagnostics: &[Diagnostic]) -> Vec<Mark> {
    let pos = |p| pos_in(text, offset(text, p));
    diagnostics
        .iter()
        .map(|d| {
            let (start, end) = (pos(d.range.start), pos(d.range.end));
            Mark {
                start,
                // What is said of a place with nothing in it is still seen.
                end: if start == end {
                    Pos::new(end.line, end.col + 1)
                } else {
                    end
                },
                severity: match d.severity {
                    Some(DiagnosticSeverity::WARNING) => Severity::Warning,
                    Some(DiagnosticSeverity::INFORMATION | DiagnosticSeverity::HINT) => {
                        Severity::Info
                    }
                    _ => Severity::Error,
                },
                message: d.message.as_str().to_owned(),
            }
        })
        .collect()
}

/// A document as a server is asked about it: what answers, its text as the
/// server has it, and its name there.
pub(super) struct Asked {
    pub(super) speaks: Speaks,
    pub(super) uri: Uri,
    pub(super) version: u64,
    pub(super) text: Arc<String>,
}

impl Asked {
    /// Document `key`, its server given the latest text first. `None` for one
    /// nobody answers for.
    pub(super) fn of(shared: &Shared, key: &str) -> Option<Self> {
        let key: Arc<str> = Arc::from(key);
        send(shared, &key);
        let speaks = shared.speaks(&key)?;
        let uri = uri_of(Path::new(&*key))?;
        let sent = shared
            .lock()
            .sent
            .get(&key)
            .map(|(version, text)| (*version, Arc::clone(text)));
        let (version, text) = match sent {
            Some(sent) => sent,
            // The user's editor gives it its text.
            None => {
                let snapshot = shared.docs.get(&key)?.snapshot();
                (snapshot.version, Arc::new(snapshot.text))
            }
        };
        Some(Self {
            speaks,
            uri,
            version,
            text,
        })
    }

    /// What names the place at byte `at` of it.
    pub(super) fn place(&self, at: usize) -> Value {
        json!({
            "textDocument": { "uri": self.uri },
            "position": position(&self.text, at),
        })
    }
}
