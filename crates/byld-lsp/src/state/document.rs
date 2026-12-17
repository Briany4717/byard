//! Document state management with cached parsing, type inference, and line indexing.

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use byard_compiler::infer::{Inference, check_views};
use byard_compiler::parser::{ParsedFile, parse};
use dashmap::DashMap;
use lsp_types::{TextDocumentContentChangeEvent, Uri};

use crate::semantic::index::FileIndex;
use crate::semantic::workspace::FileView;
use crate::syntax::line_index::LineIndex;
use crate::syntax::tokens::Tokens;

/// A thread-safe, immutable representation of a parsed `.byd` document.
#[derive(Debug)]
pub struct Document {
    /// Document URI.
    pub uri: Uri,
    /// Document version identifier.
    pub version: Option<i32>,
    /// Full source text content.
    pub content: String,
    /// Line index for position <-> offset mapping.
    pub line_index: LineIndex,
    /// Parsed file AST and imports.
    pub parsed: ParsedFile,
    /// Type inference results for all views.
    pub inference: Inference,
    /// The file the URI names, as the project walk spells it (canonical), so
    /// the document can be matched with the project's files. `None` for a
    /// URI that is not a file.
    pub path: Option<PathBuf>,
    /// The tokens, lexed when first asked for: most keystrokes need only
    /// the diagnostics.
    tokens: OnceLock<Tokens>,
    /// What each name of the file stands for, built when first asked for.
    index: OnceLock<FileIndex>,
}

impl Document {
    /// Constructs a new `Document` by building the `LineIndex`, parsing the source, and running type inference.
    #[must_use]
    pub fn new(uri: Uri, version: Option<i32>, content: String) -> Self {
        let path = file_path_of(&uri);
        Self::at(uri, version, content, path)
    }

    /// Like [`Document::new`], for a caller that already knows the file's
    /// canonical path (the store resolves it once, when the document opens,
    /// not on every keystroke).
    #[must_use]
    pub fn at(uri: Uri, version: Option<i32>, content: String, path: Option<PathBuf>) -> Self {
        let line_index = LineIndex::new(&content);
        Self::with_lines(uri, version, content, path, line_index)
    }

    /// Like [`Document::at`], with the lines of `content` already known: an
    /// edited document keeps its index up to date edit by edit rather than
    /// reading the whole text again.
    #[must_use]
    fn with_lines(
        uri: Uri,
        version: Option<i32>,
        content: String,
        path: Option<PathBuf>,
        line_index: LineIndex,
    ) -> Self {
        let parsed = parse(&content);
        let inference = check_views(&parsed.views);

        Self {
            uri,
            version,
            content,
            line_index,
            parsed,
            inference,
            path,
            tokens: OnceLock::new(),
            index: OnceLock::new(),
        }
    }

    /// The tokens of the text.
    #[must_use]
    pub fn tokens(&self) -> &Tokens {
        self.tokens.get_or_init(|| Tokens::lex(&self.content))
    }

    /// What each name of the text stands for, as far as the file can say.
    #[must_use]
    pub fn index(&self) -> &FileIndex {
        self.index
            .get_or_init(|| FileIndex::build(&self.parsed, self.tokens()))
    }

    /// The document as every capability reads a file.
    #[must_use]
    pub fn view(&self) -> FileView<'_> {
        FileView {
            uri: &self.uri,
            text: &self.content,
            line_index: &self.line_index,
            parsed: &self.parsed,
            tokens: self.tokens(),
            index: self.index(),
        }
    }

    /// Helper to get file path from Uri if available.
    #[must_use]
    pub fn file_path(&self) -> Option<PathBuf> {
        file_path_of(&self.uri)
    }
}

/// The file path a `file:` URI names.
fn file_path_of(uri: &Uri) -> Option<PathBuf> {
    url::Url::parse(uri.as_str())
        .ok()
        .and_then(|u| u.to_file_path().ok())
}

/// An open document's text as the editor last sent it.
#[derive(Debug)]
enum Entry {
    /// Parsed and checked, as the capabilities read it.
    Settled(Arc<Document>),
    /// Edited since it was last read: the text and its lines, kept up to
    /// date by each edit, and parsed only when something asks for the
    /// document. A burst of keystrokes is one parse, not one per key.
    Edited {
        uri: Uri,
        version: Option<i32>,
        text: String,
        lines: LineIndex,
        path: Option<PathBuf>,
    },
}

impl Entry {
    /// The document, parsed now if it was edited since it last was.
    fn settle(&mut self) -> Arc<Document> {
        match self {
            Self::Settled(doc) => Arc::clone(doc),
            Self::Edited {
                uri,
                version,
                text,
                lines,
                path,
            } => {
                let doc = Arc::new(Document::with_lines(
                    uri.clone(),
                    *version,
                    std::mem::take(text),
                    path.take(),
                    std::mem::replace(lines, LineIndex::new("")),
                ));
                *self = Self::Settled(Arc::clone(&doc));
                doc
            }
        }
    }

    fn path(&self) -> Option<&Path> {
        match self {
            Self::Settled(doc) => doc.path.as_deref(),
            Self::Edited { path, .. } => path.as_deref(),
        }
    }
}

/// Why an edit the editor sent could not be applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditError {
    /// The document was never opened, or has been closed.
    NotOpen,
}

impl std::fmt::Display for EditError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotOpen => f.write_str("an edit of a document that is not open"),
        }
    }
}

impl std::error::Error for EditError {}

/// Concurrent store for open LSP documents.
///
/// The editor sends each change as the edits that made it
/// (`TextDocumentSyncKind::INCREMENTAL`): a range of the text as it stood,
/// in UTF-16 positions, and what replaces it. The store applies them to its
/// copy of the text and its lines as they come, and parses the result when a
/// capability next asks for the document.
#[derive(Default, Debug)]
pub struct DocumentStore {
    docs: DashMap<Uri, Entry>,
}

impl DocumentStore {
    /// Creates a new empty `DocumentStore`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            docs: DashMap::new(),
        }
    }

    /// Upserts a document in the store and returns an `Arc<Document>`.
    ///
    /// The file's canonical path is looked up when the document opens and kept
    /// across its edits: a path is what ties a buffer to the project file it
    /// stands for, and a syscall per keystroke to learn it again is waste.
    pub fn insert(&self, uri: Uri, version: Option<i32>, text: String) -> Arc<Document> {
        let path = match self.docs.get(&uri) {
            Some(previous) => previous.path().map(Path::to_path_buf),
            None => file_path_of(&uri).map(|p| p.canonicalize().unwrap_or(p)),
        };
        let doc = Arc::new(Document::at(uri.clone(), version, text, path));
        self.docs.insert(uri, Entry::Settled(Arc::clone(&doc)));
        doc
    }

    /// Applies the editor's `changes` to the open document `uri`, in order,
    /// each to the text the one before it left. A change without a range
    /// replaces the whole text. The document is parsed again when it is next
    /// asked for.
    ///
    /// # Errors
    ///
    /// [`EditError::NotOpen`] when `uri` is not open: there is no text the
    /// edits could apply to.
    pub fn apply_changes(
        &self,
        uri: &Uri,
        version: Option<i32>,
        changes: Vec<TextDocumentContentChangeEvent>,
    ) -> Result<(), EditError> {
        let mut entry = self.docs.get_mut(uri).ok_or(EditError::NotOpen)?;
        if let Entry::Settled(doc) = &*entry {
            // The first edit after a parse copies the text once; the edits
            // after it change that copy in place.
            let edited = Entry::Edited {
                uri: doc.uri.clone(),
                version: doc.version,
                text: doc.content.clone(),
                lines: doc.line_index.clone(),
                path: doc.path.clone(),
            };
            *entry = edited;
        }
        // A settled entry was made an edited one just above.
        let Entry::Edited {
            version: at,
            text,
            lines,
            ..
        } = &mut *entry
        else {
            return Ok(());
        };
        for change in changes {
            if let Some(range) = change.range {
                let start = lines
                    .position_to_offset(text, range.start)
                    .unwrap_or(text.len());
                let end = lines
                    .position_to_offset(text, range.end)
                    .unwrap_or(text.len());
                // A range given end first is the same bytes.
                let (start, end) = (start.min(end), start.max(end));
                text.replace_range(start..end, &change.text);
                lines.apply_edit(start, end, &change.text);
            } else {
                *lines = LineIndex::new(&change.text);
                *text = change.text;
            }
        }
        *at = version;
        Ok(())
    }

    /// The open document that stands for `path`, if there is one: its text
    /// is what the file means, whatever the disk holds.
    #[must_use]
    pub fn get_by_path(&self, path: &Path) -> Option<Arc<Document>> {
        self.docs
            .iter_mut()
            .find(|entry| entry.value().path() == Some(path))
            .map(|mut entry| entry.value_mut().settle())
    }

    /// Every open document.
    #[must_use]
    pub fn all(&self) -> Vec<Arc<Document>> {
        self.docs
            .iter_mut()
            .map(|mut e| e.value_mut().settle())
            .collect()
    }

    /// Gets a document from the store.
    #[must_use]
    pub fn get(&self, uri: &Uri) -> Option<Arc<Document>> {
        self.docs.get_mut(uri).map(|mut e| e.value_mut().settle())
    }

    /// Removes a document from the store. Whether it was open.
    pub fn remove(&self, uri: &Uri) -> bool {
        self.docs.remove(uri).is_some()
    }
}

#[cfg(test)]
mod tests {
    use lsp_types::{Position, Range};

    use super::*;

    /// What an editor holds: the text, and where its cursor is in the
    /// protocol's terms. It computes positions on its own, from its own text,
    /// as an editor does, and never asks the store.
    struct Editor {
        text: String,
        line: u32,
        column: u32,
        /// The cursor's byte offset, kept as it moves so typing is not a
        /// walk over the whole text per key.
        at: usize,
    }

    impl Editor {
        fn new() -> Self {
            Self {
                text: String::new(),
                line: 0,
                column: 0,
                at: 0,
            }
        }

        fn cursor(&self) -> Position {
            Position::new(self.line, self.column)
        }

        /// The byte offset of `pos` in the editor's text.
        fn offset(&self, pos: Position) -> usize {
            let mut line = 0;
            let mut column = 0;
            for (at, c) in self.text.char_indices() {
                if line == pos.line && column >= pos.character {
                    return at;
                }
                if c == '\n' {
                    if line == pos.line {
                        return at;
                    }
                    line += 1;
                    column = 0;
                } else {
                    column += c.len_utf16() as u32;
                }
            }
            self.text.len()
        }

        /// Types `c` at the cursor: the change an editor sends for it.
        fn type_char(&mut self, c: char) -> TextDocumentContentChangeEvent {
            let at = self.cursor();
            self.text.insert(self.at, c);
            self.at += c.len_utf8();
            if c == '\n' {
                self.line += 1;
                self.column = 0;
            } else {
                self.column += c.len_utf16() as u32;
            }
            change(at, at, &c.to_string())
        }

        /// Replaces `from..to` with `text`, leaving the cursor where it was.
        fn replace(
            &mut self,
            from: Position,
            to: Position,
            text: &str,
        ) -> TextDocumentContentChangeEvent {
            let (start, end) = (self.offset(from), self.offset(to));
            self.text.replace_range(start..end, text);
            change(from, to, text)
        }
    }

    fn change(from: Position, to: Position, text: &str) -> TextDocumentContentChangeEvent {
        TextDocumentContentChangeEvent {
            range: Some(Range::new(from, to)),
            range_length: None,
            text: text.to_string(),
        }
    }

    fn uri() -> Uri {
        let path = std::env::temp_dir().join("typed.byd");
        crate::semantic::workspace::uri_of(&path).unwrap()
    }

    /// A file of 2,000 lines, with characters of one, two, three and four
    /// bytes (the last two UTF-16 units), CRLF line ends in a stretch of it,
    /// and blank lines.
    fn long_file() -> String {
        let mut text = String::new();
        for n in 0..2000 {
            match n % 7 {
                0 => text.push_str(&format!("View V{n}(label: Str = \"caf\u{e9} {n}\") {{")),
                1 => text.push_str(
                    "    Text(\"\u{4e2d}\u{6587} \u{1F600} {label}\") #[color: 0x3B82F6]",
                ),
                2 => text.push_str("    // a comment with \u{1F680} in it"),
                3 => {}
                4 => text.push_str("    Row #[gap: 8] { Spacer #[grow: 1] }"),
                5 => text.push_str("    Text(\"\\u{e9}\") #[typo: body]"),
                _ => text.push('}'),
            }
            if (700..760).contains(&n) {
                text.push('\r');
            }
            text.push('\n');
        }
        text
    }

    #[test]
    fn typing_a_long_file_a_character_at_a_time_keeps_the_editors_text() {
        let store = DocumentStore::new();
        let uri = uri();
        store.insert(uri.clone(), Some(0), String::new());
        let mut editor = Editor::new();
        let target = long_file();
        assert_eq!(target.lines().count(), 2000);
        for (n, c) in target.chars().enumerate() {
            let change = editor.type_char(c);
            let version = i32::try_from(n + 1).unwrap();
            store
                .apply_changes(&uri, Some(version), vec![change])
                .unwrap();
            // Now and then a capability reads the document in between,
            // which parses it, and the next keystroke starts from that.
            if n % 4093 == 0 {
                let doc = store.get(&uri).unwrap();
                assert_eq!(doc.content, editor.text);
                assert_eq!(doc.version, Some(version));
            }
        }
        let doc = store.get(&uri).unwrap();
        assert_eq!(doc.content, target);
        assert_eq!(doc.content, editor.text);
        let fresh = LineIndex::new(&target);
        for offset in (0..target.len())
            .filter(|o| target.is_char_boundary(*o))
            .step_by(97)
        {
            let pos = fresh.offset_to_position(&target, offset);
            assert_eq!(doc.line_index.offset_to_position(&doc.content, offset), pos);
        }
        let fresh = Document::new(uri, None, target);
        assert_eq!(doc.parsed.views, fresh.parsed.views);
        assert_eq!(doc.parsed.errors.len(), fresh.parsed.errors.len());
    }

    #[test]
    fn edits_in_the_middle_deletes_and_several_changes_at_once_keep_the_text() {
        let store = DocumentStore::new();
        let uri = uri();
        let mut editor = Editor::new();
        editor.text = long_file();
        store.insert(uri.clone(), Some(0), editor.text.clone());

        // An auto-closed pair, then typing inside it, in the middle of the
        // file on a CRLF line.
        let at = Position::new(722, 4);
        let pair = editor.replace(at, at, "()");
        let inside = Position::new(722, 5);
        let typed = editor.replace(inside, inside, "\u{1F600}x");
        store
            .apply_changes(&uri, Some(1), vec![pair, typed])
            .unwrap();

        // Backspace over a surrogate pair: two UTF-16 units, one character.
        let emoji = editor
            .text
            .lines()
            .nth(1)
            .unwrap()
            .find('\u{1F600}')
            .unwrap();
        let column = editor.text.lines().nth(1).unwrap()[..emoji]
            .encode_utf16()
            .count() as u32;
        let back = editor.replace(Position::new(1, column), Position::new(1, column + 2), "");
        store.apply_changes(&uri, Some(2), vec![back]).unwrap();

        // A deletion across lines, a range past a line's end, and an
        // insertion of several lines, sent together.
        let joined = editor.replace(Position::new(10, 2), Position::new(40, 0), "");
        let past = editor.replace(Position::new(5, 999), Position::new(5, 999), " // end");
        let lines = editor.replace(Position::new(0, 0), Position::new(0, 0), "a\nb\r\nc\n");
        store
            .apply_changes(&uri, Some(3), vec![joined, past, lines])
            .unwrap();
        assert_eq!(store.get(&uri).unwrap().content, editor.text);

        // A change without a range is the whole text.
        let whole = TextDocumentContentChangeEvent {
            range: None,
            range_length: None,
            text: "View Main() {}\n".to_string(),
        };
        store.apply_changes(&uri, Some(4), vec![whole]).unwrap();
        let doc = store.get(&uri).unwrap();
        assert_eq!(doc.content, "View Main() {}\n");
        assert_eq!(
            doc.line_index
                .position_to_offset(&doc.content, Position::new(1, 0)),
            Some(15)
        );
    }

    #[test]
    fn an_edit_of_a_closed_document_is_refused() {
        let store = DocumentStore::new();
        let change = change(Position::new(0, 0), Position::new(0, 0), "x");
        assert_eq!(
            store.apply_changes(&uri(), Some(1), vec![change]),
            Err(EditError::NotOpen)
        );
    }
}
