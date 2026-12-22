//! What each piece of a `.byd` file is, for an editor to colour.
//!
//! Two layers, both read from the compiler's own lexer and parser, never from
//! a pattern over the text:
//!
//! - [`lexical`] colours what the lexer alone can tell: keywords, literals,
//!   comments and operators. It needs no parse, so a file with a syntax error
//!   is still coloured up to and past the error.
//! - [`semantic`] colours what the syntax tree tells: a view's name, an
//!   element, an attribute, an event, a declared variable, a field. It is the
//!   walk the language server sends as semantic tokens.
//!
//! An editor that has both paints the lexical layer first and the semantic
//! one over it, the smaller span winning where two overlap (a name inside a
//! string's interpolation is a name, not string).

mod lexical;
mod semantic;

pub use lexical::lexical;
#[cfg(feature = "code-editor")]
pub(crate) use lexical::token_kind;
pub use semantic::semantic;

use crate::diagnostics::Span;

/// What a highlighted piece of source is.
///
/// The order is the language server's legend (`byld-lsp`), which sends a
/// kind as its position in this list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    /// A word of the language: `View`, `var`, `when`, `on`, `true`.
    Keyword,
    /// The name of a type or an enum.
    Type,
    /// A function's name where it is declared.
    Function,
    /// A variable, a parameter or a `let`.
    Variable,
    /// An attribute, a record field, an enum case or a style class.
    Property,
    /// A text literal.
    String,
    /// A number, an angle or a duration.
    Number,
    /// An operator or a piece of punctuation.
    Operator,
    /// A comment.
    Comment,
    /// A view, an element or a package: the name a call is made by.
    Class,
    /// An event handler's name, `tap` in `tap => …`.
    Event,
}

impl Kind {
    /// Every kind, in legend order.
    pub const ALL: [Self; 11] = [
        Self::Keyword,
        Self::Type,
        Self::Function,
        Self::Variable,
        Self::Property,
        Self::String,
        Self::Number,
        Self::Operator,
        Self::Comment,
        Self::Class,
        Self::Event,
    ];

    /// The kind's position in [`Kind::ALL`], the index a language server
    /// legend gives it.
    #[must_use]
    pub const fn index(self) -> u32 {
        self as u32
    }

    /// The kind's name in lower case, as a stylesheet or a theme would name
    /// it: `keyword`, `string`, `class`.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Keyword => "keyword",
            Self::Type => "type",
            Self::Function => "function",
            Self::Variable => "variable",
            Self::Property => "property",
            Self::String => "string",
            Self::Number => "number",
            Self::Operator => "operator",
            Self::Comment => "comment",
            Self::Class => "class",
            Self::Event => "event",
        }
    }
}

/// What else is known of a highlighted name, as LSP token modifiers: a set of
/// bits, in the language server's legend order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Modifiers(u32);

impl Modifiers {
    /// Nothing more is known.
    pub const NONE: Self = Self(0);
    /// The name is being declared here, not used.
    pub const DECLARATION: Self = Self(1);
    /// The name cannot be written: a `let`, a constant, an enum case.
    pub const READONLY: Self = Self(2);
    /// Declared here, and cannot be written.
    pub const DECLARATION_READONLY: Self = Self(3);

    /// The bits, as LSP sends them.
    #[must_use]
    pub const fn bits(self) -> u32 {
        self.0
    }

    /// Whether every bit of `other` is set in `self`.
    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
}

/// One highlighted piece of a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Highlight {
    /// Where it is, in bytes of the file.
    pub span: Span,
    /// What it is.
    pub kind: Kind,
    /// What else is known of it.
    pub modifiers: Modifiers,
}

/// The length of a name, as a span counts it. No name is anywhere near
/// `u32::MAX` bytes long (a file that size is refused before it is lexed),
/// so the saturation never changes a span.
fn len32(s: &str) -> u32 {
    u32::try_from(s.len()).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests;
