//! The structural edits a tool asks for.

use super::path::NodeRef;

/// One structural edit of a `.byd` file.
///
/// Elements and blocks are named by [`NodeRef`]s, checked against the file
/// before anything changes. Pieces of source (a value, an attribute, a member)
/// are byld text, checked to be exactly one of what is asked for. Each edit
/// has an inverse, returned with its result
/// ([`Applied::inverse`](super::Applied::inverse)), that gives back the
/// file's bytes when the file was formatted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// Sets the property `name` of an element to `value`: replaces the value
    /// of the one written, or adds `name: value` to its `#[ ]` (adding the
    /// list where it has none).
    SetAttr {
        /// The element.
        element: NodeRef,
        /// The property, `p`, or with an axis, `translate.y`.
        name: String,
        /// The value, as byld: `12`, `t.surface`, `(vertical: 24, horizontal: 28)`.
        value: String,
        /// Where a new property goes among the written attributes; `None` puts
        /// it last. Unused when the property is written already.
        index: Option<usize>,
    },
    /// Takes an attribute out of an element's `#[ ]`, with its comments.
    RemoveAttr {
        /// The element.
        element: NodeRef,
        /// Which attribute.
        attr: AttrKey,
        /// Whether to take the `#[ ]` away too when it is left empty.
        drop_empty_list: bool,
    },
    /// Puts an attribute, written as byld (`p: 8`, `tap => go()`, `..card`,
    /// with comments if it has any), at `index` of an element's `#[ ]`.
    InsertAttr {
        /// The element.
        element: NodeRef,
        /// Its place among the written attributes, from 0 to their number.
        index: usize,
        /// The attribute.
        source: String,
    },
    /// Replaces the value of the positional argument at `index` of an element
    /// (`Text("Products")`'s text), keeping its label if it has one.
    SetContent {
        /// The element.
        element: NodeRef,
        /// Which argument, from 0.
        index: usize,
        /// The new value, as byld.
        value: String,
    },
    /// Puts a member, written as byld, at `index` of a block: an element's
    /// children (adding the `{ }` where it has none), a view's body, the body
    /// of a `for`, a `route`, a `tab`, a branch of a `when`, a braced arm of
    /// a `match`.
    InsertChild {
        /// The block, as [`NodeRef`] to its owner (see [`NodePath`](super::NodePath)).
        container: NodeRef,
        /// Its place among the block's members, from 0 to their number.
        index: usize,
        /// The member, comments above it and at the end of its line included.
        source: String,
        /// Where in the space between its neighbours it goes.
        placement: Placement,
    },
    /// Takes a member out of its block, with the comments that travel with
    /// it (the comment lines right above it, a comment at the end of its
    /// last line).
    Remove {
        /// The member.
        element: NodeRef,
        /// Whether to take an element's `{ }` away too when this was its only
        /// child and the braces were on lines of their own: what a canvas
        /// wants, since `Box {}` and `Box` are the same.
        drop_empty_block: bool,
    },
    /// Moves a member, with the comments that travel with it, to `index` of
    /// another block (or of its own).
    MoveTo {
        /// The member.
        element: NodeRef,
        /// The block it goes to, as the caller saw it before the move.
        container: NodeRef,
        /// Its place in that block once it has left its own.
        index: usize,
        /// Where in the space between its new neighbours it goes.
        placement: Placement,
        /// Whether to take the `{ }` of the element it leaves away when it
        /// was that element's only child, as [`Change::Remove`] does.
        drop_empty_block: bool,
    },
    /// Replaces members that are next to each other in one block with one
    /// element that holds them: `Row { … }`.
    Wrap {
        /// The members, in order.
        elements: Vec<NodeRef>,
        /// What wraps them.
        wrapper: Wrapper,
        /// How the wrapper is laid out around them.
        layout: WrapLayout,
    },
    /// Replaces an element with its children.
    Unwrap {
        /// The element.
        element: NodeRef,
    },
    /// Spreads a style into an element: adds `..style` after the spreads its
    /// `#[ ]` has (or first), so the element's own attributes still win.
    AttachStyle {
        /// The element.
        element: NodeRef,
        /// The style, by its name: `card`, `kit.card`.
        style: String,
    },
    /// Writes a `preview`, given as byld, after the view it draws (and after
    /// the previews already right after it), RFC-0077 §7.
    InsertPreview {
        /// The view, as [`NodeRef`] to its body (a path with no steps).
        view: NodeRef,
        /// The preview: `preview "name" { View(...) }`, calling `view`.
        source: String,
    },
    /// Takes the preview `name` of a view out of the file, with the space
    /// before it. The inverse of [`Change::InsertPreview`].
    RemovePreview {
        /// The view the preview draws, as [`NodeRef`] to its body.
        view: NodeRef,
        /// The preview's name, as written between its quotes.
        name: String,
        /// The span of the whole `preview` the caller saw.
        span: crate::diagnostics::Span,
    },
    /// Writes a `View`, given as byld, after the view `after` (and after the
    /// previews right after it): what extracting a view from a selection
    /// writes (RFC-0078 §4). Its name must be new to the file.
    InsertView {
        /// The view it goes after, as [`NodeRef`] to its body.
        after: NodeRef,
        /// The view: `View Name(params) { ... }`, comments above it included.
        source: String,
    },
    /// Takes the view `name` out of the file, with the space before it. The
    /// inverse of [`Change::InsertView`].
    RemoveView {
        /// The view, as [`NodeRef`] to its body.
        view: NodeRef,
    },
    /// Takes a style's spread `..style` out of an element.
    DetachStyle {
        /// The element.
        element: NodeRef,
        /// The style, by its name.
        style: String,
        /// Whether to take the `#[ ]` away too when it is left empty.
        drop_empty_list: bool,
    },
}

/// Which written attribute of an element an edit means.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum AttrKey {
    /// The property or event with this name (`p`, `translate.y`, `tap`).
    Name(String),
    /// The attribute at this index of the `#[ ]`.
    Index(usize),
}

/// What [`Change::Wrap`] wraps members in.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Wrapper {
    /// `Row { … }`
    Row,
    /// `Column { … }`
    Column,
    /// `Box { … }`
    Box,
    /// Any element written with no children and no action, as in
    /// `Row #[gap: 8]` or `Card("Title")`. The inverse of an unwrap carries
    /// the element it took away this way.
    Element(String),
}

impl Wrapper {
    /// The element as written before its `{`.
    pub(super) fn header(&self) -> &str {
        match self {
            Self::Row => "Row",
            Self::Column => "Column",
            Self::Box => "Box",
            Self::Element(header) => header,
        }
    }
}

/// How [`Change::Wrap`] lays the wrapper out around what it wraps.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum WrapLayout {
    /// [`WrapLayout::Lines`] when the members start and end their lines and
    /// are one member or on lines of their own; otherwise
    /// [`WrapLayout::OneLine`].
    #[default]
    Auto,
    /// `Row { a b }`, where the members were.
    OneLine,
    /// `Row {` on a line of its own above them and `}` below them. The
    /// members must start and end their lines.
    Lines,
}

/// Where a member goes in the space between the members around its place.
///
/// [`Placement::Auto`] is what a tool wants; the others are how an inverse
/// puts a member back exactly where it was.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Placement {
    /// On lines of its own, right above the member after it (below any
    /// comments that belong to no member), when the members around are on
    /// lines of their own; otherwise on their line, after the member before.
    /// At the end of a block that is all on the line of its `{`, a member
    /// with a comment or of more than one line goes on lines of its own, as
    /// [`Placement::Lines`] puts it there.
    #[default]
    Auto,
    /// On the line of the member before it (or of the `{`), after it.
    AfterPrevious,
    /// On the line of the member after it (or of the `}`), before it.
    BeforeNext,
    /// On lines of its own. At the end of a block that is all on the line
    /// of its `{` (`{ a }`, `{}`), that line is broken: the member goes on
    /// lines of its own and the `}` on the next, with no gap lines and no
    /// blank ones.
    Lines {
        /// How many of the lines between the members around (blank lines and
        /// comments that belong to no member) stay above it.
        gap_lines_above: u32,
        /// Whether a blank line goes right above it.
        blank_before: bool,
        /// Whether a blank line goes right below it.
        blank_after: bool,
    },
}
