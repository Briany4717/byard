//! A code editor's model (RFC-0079): the text of a document, the caret and
//! the selection, undo, what each key does, the colours and the marks, and
//! the documents an app shares with its `CodeEditor` elements.
//!
//! The `CodeEditor` intrinsic draws a document and hands it its keys and
//! presses; an app's Rust opens, reads, edits and saves the same document
//! through [`Documents`]. Nothing here knows the interpreter, the router or
//! a font, so every behaviour is tested with a string and a key.
//!
//! Behind the `code-editor` feature: an app that shows no code does not
//! carry it.

pub mod buffer;
pub mod document;
#[doc(hidden)]
pub mod events;
pub mod highlight;
pub mod history;
pub mod motion;
#[doc(hidden)]
pub mod render;
pub mod rows;
pub mod snippet;
pub mod text;

pub use crate::interp::edit::Keymap;
pub use buffer::{Buffer, Indent, Mark, NewLine, Outcome, Pin, Selection, Settings, Severity};
pub use document::{Document, Documents, Snapshot};
pub use highlight::{Byld, Highlighter, Span, Style};
pub use rows::{Hang, RowMap, Wrapping};
pub use snippet::Snippet;
pub use text::{Change, LineEnding, Pos, Text};
