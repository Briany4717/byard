//! Shared token legend and editor vocabulary (RFC-0079 and RFC-0087).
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

/// The words of a `CodeEditor`'s `caret_shape`.
pub const CARET_SHAPES: &[&str] = &["bar", "block", "underline", "hollow"];
/// The words of its `whitespace`.
pub const WHITESPACE: &[&str] = &["none", "selection", "trailing", "boundary", "all"];
/// The words of its `scroll_past`.
pub const SCROLL_PAST: &[&str] = &["none", "margin", "page"];
/// The words of its `scrollbar_shown`.
pub const SCROLLBAR_SHOWN: &[&str] = &["always", "auto", "never"];
/// The words of its `wrap_lines`.
pub const WRAP_LINES: &[&str] = &["none", "edge", "column", "bounded"];
/// The words of its `wrap_indent`.
pub const WRAP_INDENT: &[&str] = &["none", "same", "more"];
/// The words of its `marks`.
pub const MARKS: &[&str] = &["none", "error", "warning", "info"];

/// The names a `CodeEditor`'s `syntax:` gives colours to: the kinds of
/// [`Kind`], in its order (RFC-0079).
pub const SYNTAX_KINDS: &[&str] = &[
    "keyword", "type", "function", "variable", "property", "string", "number", "operator",
    "comment", "class", "event",
];
