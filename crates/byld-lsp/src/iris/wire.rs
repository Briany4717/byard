//! The channel's messages as the server writes them: borrowing what it
//! already holds (a document's text, the editor's changes) rather than
//! copying it into the owned types of `byld_channel::methods`, which read
//! the same JSON back (the tests below hold the two to one shape).

use byld_channel::Version;
use byld_channel::methods::EditorInfo;
use lsp_types::{TextDocumentContentChangeEvent, Uri};
use serde::Serialize;

use crate::state::document::Document;

/// A [`byld_channel::methods::Document`], borrowed.
#[derive(Serialize)]
pub struct DocumentRef<'a> {
    pub uri: &'a Uri,
    pub version: i32,
    pub text: &'a str,
}

impl<'a> DocumentRef<'a> {
    /// `doc` as the channel sends it.
    pub fn of(doc: &'a Document) -> Self {
        Self {
            uri: &doc.uri,
            version: doc.version.unwrap_or(0),
            text: &doc.content,
        }
    }
}

/// A [`byld_channel::methods::Changed`], borrowed.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangedRef<'a> {
    pub uri: &'a Uri,
    pub version: i32,
    pub content_changes: &'a [TextDocumentContentChangeEvent],
}

/// A [`byld_channel::methods::Closed`], borrowed.
#[derive(Serialize)]
pub struct ClosedRef<'a> {
    pub uri: &'a Uri,
}

/// A [`byld_channel::methods::Welcome`], borrowed.
#[derive(Serialize)]
pub struct WelcomeRef<'a> {
    pub channel: Version,
    pub server: &'a str,
    pub version: &'a str,
    pub roots: &'a [String],
    pub editor: &'a EditorInfo,
    pub documents: Vec<DocumentRef<'a>>,
}

#[cfg(test)]
mod tests {
    use byld_channel::methods::{Changed, Closed, Welcome};
    use lsp_types::{Position, Range};

    use super::*;

    #[test]
    fn what_the_server_writes_reads_as_the_channels_own_types() {
        let doc = Document::new(
            "file:///p/a.byd".parse().unwrap(),
            Some(3),
            "View A {}".into(),
        );
        let editor = EditorInfo {
            name: "Code".into(),
            apply_edit: true,
            ..EditorInfo::default()
        };
        let roots = vec!["/p".to_string()];
        let welcome = WelcomeRef {
            channel: byld_channel::CHANNEL,
            server: "byld-lsp",
            version: "0.2.0",
            roots: &roots,
            editor: &editor,
            documents: vec![DocumentRef::of(&doc)],
        };
        let read: Welcome =
            serde_json::from_value(serde_json::to_value(&welcome).unwrap()).unwrap();
        assert_eq!(read.documents[0].text, "View A {}");
        assert_eq!(read.documents[0].version, 3);
        assert_eq!(read.editor, editor);
        assert_eq!(read.roots, roots);

        let changes = [TextDocumentContentChangeEvent {
            range: Some(Range::new(Position::new(0, 5), Position::new(0, 6))),
            range_length: None,
            text: "B".into(),
        }];
        let edited = ChangedRef {
            uri: &doc.uri,
            version: 4,
            content_changes: &changes,
        };
        let read: Changed = serde_json::from_value(serde_json::to_value(&edited).unwrap()).unwrap();
        assert_eq!(
            (read.version, read.content_changes.as_slice()),
            (4, &changes[..])
        );
        let read: Closed =
            serde_json::from_value(serde_json::to_value(ClosedRef { uri: &doc.uri }).unwrap())
                .unwrap();
        assert_eq!(read.uri, doc.uri);
    }
}
