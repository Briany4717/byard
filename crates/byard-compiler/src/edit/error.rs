//! Why an edit was refused. Every refusal leaves the file as it was.

use std::fmt;

use super::path::NodePath;
use crate::fmt::FmtError;
use crate::symbol::Symbol;

/// What a piece of source handed to an edit had to be, and was not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceKind {
    /// A value: an attribute's or an argument's.
    Value,
    /// One attribute, as written in `#[ ]`.
    Attr,
    /// One member of a block: an element, a declaration, a `when`.
    Member,
    /// An element written without children or action, as in `Row #[gap: 8]`.
    Wrapper,
    /// An attribute's name, `p` or `translate.y`.
    AttrName,
    /// A style to spread, `card` or `kit.card`.
    Style,
    /// One `preview` declaration, of the view it goes after.
    Preview,
    /// One `View` declaration, of a name the file does not have yet.
    View,
}

impl SourceKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Value => "a value",
            Self::Attr => "one attribute",
            Self::Member => "one member (an element, a declaration, a `when`, ...)",
            Self::Wrapper => "an element with no children and no action, as in `Row #[gap: 8]`",
            Self::AttrName => "an attribute name, as in `p` or `translate.y`",
            Self::Style => "a style's name, as in `card`",
            Self::Preview => "one `preview` of the view, as in `preview \"name\" { View() }`",
            Self::View => "one `View` of a new name, as in `View Badge() { Text(\"new\") }`",
        }
    }
}

/// Why a piece of source was not what an edit needed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SourceProblem {
    /// It is empty, or only spaces and comments.
    Empty,
    /// It does not parse there: the first diagnostic, as `byard check` words
    /// it.
    DoesNotParse(String),
    /// It parses, but as something else, or as more than one.
    NotOne,
    /// It ends with a `//` comment, and the edit puts something after it on
    /// its line.
    EndsInComment,
}

/// Why [`Change::Unwrap`](super::Change::Unwrap) cannot take an element away.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnwrapBlocker {
    /// It has no children to put in its place.
    NoChildren,
    /// It has an `=> action`, which would be lost.
    Action,
    /// Its body has `on <state>` blocks, which style it and would be lost.
    StateBlocks,
    /// A comment belongs to no child (one between its `{` and its first
    /// child, between its last child and its `}`, or at the end of its own
    /// last line), and would have nowhere to go.
    Comments,
}

/// Why [`Change::Wrap`](super::Change::Wrap) cannot wrap the members given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WrapBlocker {
    /// No member was given.
    Nothing,
    /// The members are not next to each other, in order, in one block.
    NotSiblings,
}

/// Why an edit was refused. The file is unchanged.
#[derive(Clone, Debug, PartialEq)]
pub enum EditError {
    /// The file does not parse, so its nodes cannot be named. Edits wait
    /// until it parses again.
    Syntax(FmtError),
    /// The node is no longer where the caller saw it: nothing is at its path,
    /// or something with another span or name is. The file changed since the
    /// caller read it; it should read the node again.
    Stale {
        /// The name the caller saw.
        node: Symbol,
        /// Where the caller saw it.
        path: NodePath,
    },
    /// The node is not the kind this edit works on: an element was wanted
    /// and a declaration is there, or a block and the member has none.
    WrongKind {
        /// The node's name.
        node: Symbol,
        /// Its path.
        path: NodePath,
        /// What the edit needed there.
        expected: &'static str,
    },
    /// The element has no attribute by that name, or none at that index.
    NoSuchAttr {
        /// The element's name.
        element: Symbol,
        /// Its path.
        path: NodePath,
        /// The attribute asked for.
        attr: String,
    },
    /// The element has two attributes by that name, so which one is meant is
    /// not known.
    AmbiguousAttr {
        /// The element's name.
        element: Symbol,
        /// Its path.
        path: NodePath,
        /// The attribute asked for.
        attr: String,
    },
    /// An index past the end of what it indexes.
    IndexOutOfRange {
        /// The node's name.
        node: Symbol,
        /// Its path.
        path: NodePath,
        /// The index asked for.
        index: usize,
        /// How many there are.
        len: usize,
    },
    /// A piece of source handed to the edit is not what it had to be.
    Source {
        /// What it had to be.
        kind: SourceKind,
        /// What was wrong.
        problem: SourceProblem,
    },
    /// The block holds one member without braces (`.a => Text("a")` in a
    /// `match`, an `else when`), so it cannot take another or lose its one.
    Unbraced {
        /// The block's owner.
        node: Symbol,
        /// Its path.
        path: NodePath,
    },
    /// The placement asked for cannot be made there: lines of its own where
    /// the neighbours share a line, a line already ended by a comment, or a
    /// gap line past the gap.
    Placement {
        /// The block's owner.
        node: Symbol,
        /// Its path.
        path: NodePath,
    },
    /// The element cannot be unwrapped.
    CannotUnwrap {
        /// The element's name.
        element: Symbol,
        /// Its path.
        path: NodePath,
        /// Why.
        why: UnwrapBlocker,
    },
    /// The members cannot be wrapped together.
    CannotWrap {
        /// Why.
        why: WrapBlocker,
    },
    /// An element cannot be moved into itself or into one of its children.
    IntoItself {
        /// The element's name.
        element: Symbol,
        /// Its path.
        path: NodePath,
    },
    /// The edit made a file that does not parse, or not the program the
    /// edit describes. A bug in this module, refused rather than written:
    /// please report it with the file.
    Broke {
        /// The node edited.
        node: Symbol,
        /// Its path.
        path: NodePath,
    },
    /// Formatting the edited lines failed (a bug in the formatter; see
    /// [`FmtError::ChangedMeaning`]).
    Format(FmtError),
}

impl fmt::Display for EditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Syntax(e) => write!(f, "the file does not parse ({e}), so it cannot be edited"),
            Self::Stale { node, path } => write!(
                f,
                "`{node}` at {path} is not where it was: the file changed, read it again"
            ),
            Self::WrongKind {
                node,
                path,
                expected,
            } => write!(f, "`{node}` at {path} is not {expected}"),
            Self::NoSuchAttr {
                element,
                path,
                attr,
            } => write!(f, "`{element}` at {path} has no attribute `{attr}`"),
            Self::AmbiguousAttr {
                element,
                path,
                attr,
            } => write!(
                f,
                "`{element}` at {path} has more than one attribute `{attr}`"
            ),
            Self::IndexOutOfRange {
                node,
                path,
                index,
                len,
            } => write!(
                f,
                "`{node}` at {path} has {len}, so there is no index {index}"
            ),
            Self::Source { kind, problem } => {
                let kind = kind.as_str();
                match problem {
                    SourceProblem::Empty => write!(f, "expected {kind}, the text is empty"),
                    SourceProblem::DoesNotParse(why) => {
                        write!(f, "expected {kind}, the text does not parse: {why}")
                    }
                    SourceProblem::NotOne => {
                        write!(f, "expected {kind}, the text is something else")
                    }
                    SourceProblem::EndsInComment => write!(
                        f,
                        "expected {kind}, the text ends with a `//` comment where more follows on its line"
                    ),
                }
            }
            Self::Unbraced { node, path } => write!(
                f,
                "the block of `{node}` at {path} has no braces, so it holds exactly one member"
            ),
            Self::Placement { node, path } => write!(
                f,
                "the placement asked for cannot be made in the block of `{node}` at {path}"
            ),
            Self::CannotUnwrap { element, path, why } => {
                let why = match why {
                    UnwrapBlocker::NoChildren => "it has no children",
                    UnwrapBlocker::Action => "its `=> action` would be lost",
                    UnwrapBlocker::StateBlocks => "its `on` state blocks would be lost",
                    UnwrapBlocker::Comments => "a comment in it belongs to no child",
                };
                write!(f, "`{element}` at {path} cannot be unwrapped: {why}")
            }
            Self::CannotWrap { why } => f.write_str(match why {
                WrapBlocker::Nothing => "nothing to wrap",
                WrapBlocker::NotSiblings => {
                    "only members next to each other, in order, in one block can be wrapped"
                }
            }),
            Self::IntoItself { element, path } => {
                write!(f, "`{element}` at {path} cannot be moved into itself")
            }
            Self::Broke { node, path } => write!(
                f,
                "editing `{node}` at {path} would not give the program asked for, so the file \
                 was left alone (this is a bug, please report it with the file)"
            ),
            Self::Format(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for EditError {}
