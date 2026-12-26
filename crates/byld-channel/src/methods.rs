//! The methods of the channel and of the editor plugins, and what each
//! carries (RFC-0077 §8).
//!
//! | Method | Kind | From, to | Carries |
//! |---|---|---|---|
//! | `byld/hello` | request | Iris, server | [`Hello`], answered with [`Welcome`] |
//! | `byld/didOpen` | notification | server, Iris | [`Document`] |
//! | `byld/didChange` | notification | server, Iris | [`Changed`] |
//! | `byld/didClose` | notification | server, Iris | [`Closed`] |
//! | `byld/applyEdit` | request | Iris, server | `ApplyWorkspaceEditParams`, answered with `ApplyWorkspaceEditResponse` |
//! | `byld/documentText` | request | Iris, server | [`Closed`] (a document), answered with a [`Document`] or null |
//! | `byld/reveal` | request | Iris, server | [`Reveal`], answered with [`Revealed`] |
//! | `byld/reveal` | notification | server, editor plugin | [`Reveal`] |
//! | `byld/cursor` | notification | editor plugin, server, Iris | [`Cursor`] |
//! | `byld/show` | notification | server, Iris | [`Show`] |
//! | `byld/irisOpen` | notification | Iris, server | [`Document`] (1.1) |
//! | `byld/irisChange` | notification | Iris, server | [`Document`] (1.1) |
//! | `byld/irisClose` | notification | Iris, server | [`Closed`] (1.1) |
//! | `byld/diagnostics` | notification | server, Iris | `PublishDiagnosticsParams` (1.1) |
//! | `textDocument/completion`, `textDocument/hover`, `textDocument/definition`, `textDocument/signatureHelp`, `textDocument/formatting` | request | Iris, server | as the language server protocol has them (1.1) |
//!
//! Since 1.1 Iris edits the files the editor does not have open itself
//! (RFC-0079 §6): it hands the server their text with `byld/irisOpen`
//! and `byld/irisChange`, and asks the server's language features of
//! them, and of the editor's documents, with the protocol's own requests.
//! The server answers diagnostics of every document it knows with
//! `byld/diagnostics`.
//!
//! The server also offers the command [`SHOW_COMMAND`] through
//! `workspace/executeCommand`, with one [`Show`] as its argument: the code
//! lens "Open in Iris" runs it, and so do the plugins' commands.

use lsp_types::{Position, Range, TextDocumentContentChangeEvent, TextDocumentIdentifier, Uri};
use serde::{Deserialize, Serialize};

use crate::Version;

/// Iris's first request on a connection.
pub const HELLO: &str = "byld/hello";
/// A document the editor has open, sent once for each when Iris connects
/// and again when the editor opens one.
pub const DID_OPEN: &str = "byld/didOpen";
/// Changes the editor made to an open document, in the order the server
/// applied them.
pub const DID_CHANGE: &str = "byld/didChange";
/// A document the editor closed: the file on disk speaks for it again.
pub const DID_CLOSE: &str = "byld/didClose";
/// An edit for the editor to make in its buffers.
pub const APPLY_EDIT: &str = "byld/applyEdit";
/// The whole text of an open document, asked for when a change was missed.
pub const DOCUMENT_TEXT: &str = "byld/documentText";
/// A place for the editor to show.
pub const REVEAL: &str = "byld/reveal";
/// Where the editor's cursor is.
pub const CURSOR: &str = "byld/cursor";
/// A file, view or preview for Iris to show.
pub const SHOW: &str = "byld/show";
/// A document Iris edits itself, with its whole text: one the editor
/// does not have open (1.1).
pub const IRIS_OPEN: &str = "byld/irisOpen";
/// The whole text of a document Iris edits, after a change (1.1).
pub const IRIS_CHANGE: &str = "byld/irisChange";
/// A document Iris stopped editing: the file on disk speaks for it
/// again (1.1).
pub const IRIS_CLOSE: &str = "byld/irisClose";
/// The diagnostics of a document, as `textDocument/publishDiagnostics`
/// carries them (1.1).
pub const DIAGNOSTICS: &str = "byld/diagnostics";
/// The language server protocol's requests Iris may send since 1.1.
pub const LANGUAGE_REQUESTS: [&str; 5] = [
    "textDocument/completion",
    "textDocument/hover",
    "textDocument/definition",
    "textDocument/signatureHelp",
    "textDocument/formatting",
];
/// The command that opens Iris on a file, a view or a preview.
pub const SHOW_COMMAND: &str = "byld.iris.show";

/// The error code of a `byld/hello` from a client whose channel major
/// version differs from the server's. Its data is a [`Mismatch`].
pub const VERSION_MISMATCH: i32 = -32_100;
/// The error code of a request made before `byld/hello`.
pub const NOT_INTRODUCED: i32 = -32_101;
/// The error code of `byld.iris.show` when no Iris is connected and
/// none can be started; its message names the command that installs one.
pub const IRIS_MISSING: i32 = -32_102;

/// What Iris says first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    /// The channel version it speaks.
    pub channel: Version,
    /// Its name, `iris`.
    pub client: String,
    /// Its version.
    pub version: String,
    /// The folder of the project it has open, so a server that two windows of Iris
    /// reach shows a file in the one whose project holds it.
    pub project: String,
}

/// The server's answer to [`Hello`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Welcome {
    /// The channel version the session runs at.
    pub channel: Version,
    /// The server's name, `byld-lsp`.
    pub server: String,
    /// Its version.
    pub version: String,
    /// The folders of the editor's workspace.
    pub roots: Vec<String>,
    /// The editor, and what it can do.
    pub editor: EditorInfo,
    /// Every document the editor has open now. Changes after this answer come
    /// as `byld/didChange`, so none is missed between the two.
    pub documents: Vec<Document>,
}

/// The editor the server serves, as its `initialize` described it.
// One flag for each thing the editor may or may not do, as they go on the
// wire: grouping them would only add a level to the JSON.
#[allow(clippy::struct_excessive_bools)]
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditorInfo {
    /// Its name (`Visual Studio Code`), or the empty text when it gave none.
    pub name: String,
    /// Its version, or the empty text.
    pub version: String,
    /// Whether it takes `workspace/applyEdit`. Without it Iris cannot
    /// edit a document the editor has open, and says so.
    pub apply_edit: bool,
    /// Whether it takes `window/showDocument`.
    pub show_document: bool,
    /// Whether its plugin sends `byld/cursor`.
    pub cursor: bool,
    /// Whether its plugin handles the `byld/reveal` notification.
    pub reveal: bool,
}

/// What the major versions of the two sides were, when they differ.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mismatch {
    /// The server's channel version.
    pub server: Version,
    /// The client's.
    pub client: Version,
}

impl std::fmt::Display for Mismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "byld-lsp speaks channel {} and Iris speaks {}",
            self.server, self.client
        )
    }
}

/// An open document and its text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Document {
    /// Its URI.
    pub uri: Uri,
    /// The editor's version of it.
    pub version: i32,
    /// Its whole text.
    pub text: String,
}

/// Changes to an open document.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Changed {
    /// Its URI.
    pub uri: Uri,
    /// Its version after the changes.
    pub version: i32,
    /// The changes, in order: each a range and its new text, or a whole text.
    pub content_changes: Vec<TextDocumentContentChangeEvent>,
}

/// A document, named by its URI.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Closed {
    /// Its URI.
    pub uri: Uri,
}

/// A place in a document to show.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Reveal {
    /// The document.
    pub uri: Uri,
    /// What to select in it.
    pub range: Range,
    /// Whether the editor's window should take the focus: yes for "Open in
    /// editor", no for a selection made on the canvas, which leaves the
    /// pointer where it is.
    pub take_focus: bool,
}

/// How the server passed a [`Reveal`] on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Revealed {
    /// As `window/showDocument`, which the editor took.
    ShowDocument,
    /// As the `byld/reveal` notification, which the editor's plugin handles.
    Notification,
    /// Not at all: the editor takes neither, or refused. Iris opens the
    /// place its own way.
    Unsupported,
}

/// Where the editor's cursor is, as the plugins send it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Cursor {
    /// The document.
    pub text_document: TextDocumentIdentifier,
    /// The cursor.
    pub position: Position,
}

/// A file, and in it a view or a preview, for Iris to show.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Show {
    /// The file.
    pub uri: Uri,
    /// The view, by name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<String>,
    /// The preview, by its address (`View/name`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
    /// The line (from 0) the view or preview is declared on.
    #[serde(default)]
    pub line: u32,
}

/// The answer to [`SHOW_COMMAND`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Shown {
    /// A connected Iris was asked to show it.
    Connected,
    /// Iris was started, with it open.
    Started,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn uri(text: &str) -> Uri {
        text.parse().unwrap()
    }

    #[test]
    fn messages_read_as_the_plugins_and_the_rfc_write_them() {
        let cursor: Cursor = serde_json::from_str(
            r#"{"textDocument":{"uri":"file:///p/a.byd"},"position":{"line":3,"character":9}}"#,
        )
        .unwrap();
        assert_eq!(cursor.position, Position::new(3, 9));
        let reveal = Reveal {
            uri: uri("file:///p/a.byd"),
            range: Range::new(Position::new(1, 2), Position::new(1, 6)),
            take_focus: false,
        };
        let text = serde_json::to_string(&reveal).unwrap();
        assert!(text.contains(r#""takeFocus":false"#), "{text}");
        assert_eq!(serde_json::from_str::<Reveal>(&text).unwrap(), reveal);
        assert_eq!(
            serde_json::to_string(&Revealed::ShowDocument).unwrap(),
            r#""showDocument""#
        );
    }

    #[test]
    fn a_show_without_a_view_leaves_it_out() {
        let show = Show {
            uri: uri("file:///p/a.byd"),
            view: None,
            preview: Some("Tile/empty".into()),
            line: 4,
        };
        let text = serde_json::to_string(&show).unwrap();
        assert_eq!(
            text,
            r#"{"uri":"file:///p/a.byd","preview":"Tile/empty","line":4}"#
        );
        let bare: Show = serde_json::from_str(r#"{"uri":"file:///p/a.byd"}"#).unwrap();
        assert_eq!((bare.view, bare.preview, bare.line), (None, None, 0));
    }

    #[test]
    fn a_mismatch_names_both_versions() {
        let m = Mismatch {
            server: Version::new(2, 0),
            client: Version::new(1, 0),
        };
        assert_eq!(
            m.to_string(),
            "byld-lsp speaks channel 2.0 and Iris speaks 1.0"
        );
    }
}
