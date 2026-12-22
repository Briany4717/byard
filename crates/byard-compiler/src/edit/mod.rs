//! Structural edits of `.byd` source, as a visual editor makes them: set an
//! attribute, insert, move, wrap or remove an element, and get back the few
//! bytes of the file that change.
//!
//! A tool names what it edits by [`NodeRef`]: a [`NodePath`] from a view down
//! to the node, with the name and span it saw there. An edit checks the
//! reference first and refuses with [`EditError::Stale`] when the file has
//! moved on, so it never edits the wrong element.
//!
//! The result is a list of [`Edit`]s on the source, as small as they can be
//! (never the file printed again), and the inverse [`Change`], which undoes
//! it. On a formatted file (`byard fmt`), applying a change and then its
//! inverse gives back the same bytes.
//!
//! What happens, in order:
//!
//! 1. The change is planned against the parsed file: the text to write at
//!    each place, with comments travelling with the node they belong to (the
//!    comment lines right above it, and one at the end of its last line, the
//!    rule [`lex_with_trivia`](crate::lexer::lex_with_trivia) documents).
//! 2. The new text is parsed, and must be the program the change describes,
//!    node for node; if not, the edit is refused with [`EditError::Broke`]
//!    rather than written.
//! 3. The text the caller wrote, and only that, is formatted (as
//!    [`format_range`](crate::fmt::format_range) would, RFC-0044): an
//!    attribute list goes back on one line when it fits in 100 columns, an
//!    inserted element is laid out. Text the edit carries (a moved, wrapped
//!    or unwrapped element) keeps its layout, shifted to its new indent: laid
//!    out again, a line pushed past the width would be broken, and the
//!    inverse could not join it.
//! 4. The stages are composed into changes on the source, which must give
//!    the checked text byte for byte.
//!
//! A tool that edits one file many times a second keeps it in a [`Document`],
//! which holds the parse and the layout of the text between edits. An edit
//! parses the new text once to check it, prints only the views it wrote in,
//! and parses once more only when the formatter changed something. [`edit`]
//! does the same for a source held elsewhere.

mod attrs;
mod blocks;
mod change;
mod compose;
mod error;
mod layout;
mod members;
mod path;
mod plan;
mod previews;
mod snippet;
mod views;

pub use change::{AttrKey, Change, Placement, WrapLayout, Wrapper};
pub use error::{EditError, SourceKind, SourceProblem, UnwrapBlocker, WrapBlocker};
pub use path::{NodePath, NodeRef, Step};

use crate::fmt::{Edit, format_spans, syntax_error};
use crate::parser::ast::Member;
use crate::parser::span_eq::parsed_files_span_eq;
use crate::parser::{ParsedFile, parse};
use layout::Layout;
use plan::Ctx;

/// What an edit did: the changes to the source, and the change that undoes
/// it.
#[derive(Clone, Debug, PartialEq)]
pub struct Applied {
    /// The changes, in order, none overlapping, each on the source as it was
    /// before the edit. Applying them all gives the edited file.
    pub edits: Vec<Edit>,
    /// The change that undoes this one, naming nodes as they are in the
    /// edited file. Its [`NodeRef`]s also say where the edited nodes are now:
    /// the inverse of an insertion names the new member.
    pub inverse: Change,
}

/// A source held for editing: its text, parse and layout.
///
/// [`Document::apply`] changes the text and keeps the three in step, so a
/// tool reads nodes from [`Document::parsed`] and hands them back in the
/// next change.
#[derive(Debug)]
pub struct Document {
    source: String,
    parsed: ParsedFile,
    layout: Layout,
}

impl Document {
    /// Holds `source` for editing.
    ///
    /// # Errors
    ///
    /// [`EditError::Syntax`] when it does not parse: nodes of a broken file
    /// cannot be named.
    pub fn new(source: String) -> Result<Self, EditError> {
        let parsed = parse(&source);
        if let Some(first) = parsed.errors.first() {
            return Err(EditError::Syntax(syntax_error(&source, first)));
        }
        let layout = Layout::new(&source);
        Ok(Self {
            source,
            parsed,
            layout,
        })
    }

    /// The text as it is now.
    #[must_use]
    pub fn source(&self) -> &str {
        &self.source
    }

    /// The text, given back.
    #[must_use]
    pub fn into_source(self) -> String {
        self.source
    }

    /// The parse of the text as it is now.
    #[must_use]
    pub fn parsed(&self) -> &ParsedFile {
        &self.parsed
    }

    /// A reference to the node at `path` as it is now: a member, or with a
    /// path that names a block (a view's body, an `else` branch, an arm), the
    /// block. `None` when nothing is there.
    #[must_use]
    pub fn node(&self, path: &NodePath) -> Option<NodeRef> {
        let (name, span) = blocks::identity(&self.parsed, path)?;
        Some(NodeRef {
            path: path.clone(),
            name,
            span,
        })
    }

    /// The member at `path` as it is now. `None` when the path names a block
    /// or nothing.
    #[must_use]
    pub fn member(&self, path: &NodePath) -> Option<&Member> {
        blocks::member(&self.parsed, path)
    }

    /// The path of every member of every view, depth first, in the order
    /// they are written.
    #[must_use]
    pub fn members(&self) -> Vec<NodePath> {
        blocks::all_members(&self.parsed)
    }

    /// Makes `change`, and returns what changed in the text and the inverse.
    ///
    /// # Errors
    ///
    /// When the change cannot be made: see [`EditError`]. The document is
    /// then as it was.
    pub fn apply(&mut self, change: &Change) -> Result<Applied, EditError> {
        let cx = Ctx {
            text: &self.source,
            file: &self.parsed,
            layout: &self.layout,
        };
        let plan = plan::plan(&cx, change)?;
        match finish(plan, change, &mut self.parsed) {
            Ok(done) => {
                self.layout = Layout::new(&done.text);
                self.source = done.text;
                self.parsed = done.parsed;
                Ok(done.applied)
            }
            Err(error) => {
                // Checking the edit reshapes the old tree into the expected
                // one; read it again.
                self.parsed = parse(&self.source);
                Err(error)
            }
        }
    }
}

/// Makes `change` on `source`: the changes to its text, and the inverse.
///
/// For one edit of a source held elsewhere (a language server's buffer). A
/// tool that edits the same file again and again should hold a [`Document`],
/// which keeps the parse between edits.
///
/// # Errors
///
/// When `source` does not parse ([`EditError::Syntax`]) or the change cannot
/// be made: see [`EditError`].
pub fn edit(source: &str, change: &Change) -> Result<Applied, EditError> {
    let mut parsed = parse(source);
    if let Some(first) = parsed.errors.first() {
        return Err(EditError::Syntax(syntax_error(source, first)));
    }
    let layout = Layout::new(source);
    let cx = Ctx {
        text: source,
        file: &parsed,
        layout: &layout,
    };
    let plan = plan::plan(&cx, change)?;
    finish(plan, change, &mut parsed).map(|done| done.applied)
}

/// An edit made: the result, and the new text and its parse.
struct Done {
    applied: Applied,
    text: String,
    parsed: ParsedFile,
}

/// Writes a planned edit, checks it, formats its lines and composes the
/// changes. `old` is the parse of the source; it is reshaped into the
/// program the edit must give.
fn finish(plan: plan::Plan<'_>, change: &Change, old: &mut ParsedFile) -> Result<Done, EditError> {
    let subject = plan::subject(change).ok_or(EditError::CannotWrap {
        why: WrapBlocker::Nothing,
    })?;
    let broke = || plan::broke(subject);
    let plan::Plan {
        stages,
        expect,
        mut inverse,
    } = plan;
    let text = stages.text();
    let written = parse(text);
    if !written.errors.is_empty() {
        return Err(broke());
    }
    expect(old).ok_or_else(broke)?;
    if !parsed_files_span_eq(old, &written) {
        return Err(broke());
    }
    let formatted = format_spans(text, written, stages.touched()).map_err(EditError::Format)?;
    plan::settle(&mut inverse, &formatted.parsed).ok_or_else(broke)?;
    let edits = stages.compose(&formatted.edits);
    // The caller makes these on its copy of the source: they must give the
    // text checked here, byte for byte.
    if !compose::gives(stages.source(), &edits, &formatted.text) {
        return Err(broke());
    }
    Ok(Done {
        applied: Applied { edits, inverse },
        text: formatted.text,
        parsed: formatted.parsed,
    })
}
