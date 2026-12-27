//! Shared error and span primitives (RFC-0002 §"Data structures", D6).
//!
//! [`CompileError`] lives **only** here. Per D6 (and because `byard-core`
//! never depends on the compiler), `byard-core`'s
//! `ByardError` gains no compiler variant, unifying the two is the job of the
//! application crate one layer up, so the dependency edge stays
//! `byard-compiler → byard-core` and never the reverse.
//!
//! Every error path in the compiler produces a `CompileError` carrying a
//! [`Span`] (no silent failures). The variant set starts small and grows
//! one milestone at a time as later passes need to report new conditions.

use crate::resolve::SourceMap;

/// A byte-offset range into the source text, `[start, end)`.
///
/// `Copy`; every token and AST node carries one for diagnostics and the future
/// LSP. Offsets are byte indices (not char indices), matching `logos`'s spans.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Span {
    /// Start byte offset (inclusive).
    pub start: u32,
    /// End byte offset (exclusive).
    pub end: u32,
}

impl Span {
    /// Creates a span from a start and end byte offset.
    #[must_use]
    pub const fn new(start: u32, end: u32) -> Self {
        Self { start, end }
    }
}

impl From<std::ops::Range<usize>> for Span {
    fn from(range: std::ops::Range<usize>) -> Self {
        Self {
            start: range.start as u32,
            end: range.end as u32,
        }
    }
}

const _: () = {
    assert!(
        std::mem::size_of::<Span>() <= 8,
        "Span exceeded its 8-byte budget"
    );
};

/// A structural compilation error. Each variant carries the [`Span`] of the
/// offending source range so [`CompileError::render`] can anchor a caret under
/// it (no silent failures).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompileError {
    /// An error kind compared with a literal the method cannot produce.
    UnknownErrorKind {
        /// The literal.
        span: Span,
        /// The unrecognised kind.
        name: String,
    },
    /// A contract violation in a file written before edition 2027.
    ControllerWarning {
        /// The diagnostic with its original code and source location.
        diagnostic: Box<Self>,
    },
    /// The lexer could not turn a byte into any token (driver-level fallback
    /// for a `logos` lex error).
    UnexpectedChar {
        /// Source range of the offending byte(s).
        span: Span,
    },
    /// The parser expected one thing and found another.
    UnexpectedToken {
        /// Source range of the unexpected token.
        span: Span,
        /// Human-readable description of what was expected.
        expected: String,
    },
    /// A string literal nested interpolated strings deeper than 3 levels (D12).
    StringNestingTooDeep {
        /// Source range at the point the limit was exceeded.
        span: Span,
    },
    /// Expressions or members nested deeper than
    /// [`crate::parser::MAX_NESTING`]. The parser reads them by recursion, so
    /// without a bound a deep enough file overflowed its stack and crashed
    /// whatever was reading it, `byard check` and the editor included.
    NestingTooDeep {
        /// The first token past the limit.
        span: Span,
    },
    /// A `/*` comment was opened but never closed before end of input.
    UnterminatedComment {
        /// Source range of the `/*` and everything after it.
        span: Span,
    },
    /// A string literal was opened but never closed before end of input.
    UnterminatedString {
        /// Source range of the offending string literal.
        span: Span,
    },
    /// A required type annotation is missing (D9: `View` params and `fn`
    /// signatures must be annotated).
    MissingAnnotation {
        /// Source range of the under-annotated item.
        span: Span,
        /// What needs an annotation (e.g. "view parameter", "function return").
        what: String,
    },
    /// A `var`/`let` initializer cannot be inferred and has no annotation
    /// (D9: the empty array `[]`, or a heterogeneous array).
    CannotInfer {
        /// Source range of the un-inferable initializer.
        span: Span,
    },
    /// `Text` was used where a type is expected; `Text` is the text *view*, the
    /// scalar string type is `Str` (D9).
    TextUsedAsType {
        /// Source range of the offending annotation.
        span: Span,
    },
    /// An `inject T as name` found no ambient `T` in any ancestor scope.
    UnresolvedInject {
        /// Source range of the `inject` statement.
        span: Span,
        /// The injected type name that could not be resolved.
        name: String,
    },
    /// A mutation (`=`, `+=`, `++`, …) targeted something that is not an
    /// assignable `var` l-value (M9; RFC-0003 §6).
    NotAssignable {
        /// Source range of the offending target.
        span: Span,
    },
    /// A `theme.<field>` access named a token the active theme does not declare
    /// in any of its color / typography / shape namespaces (RFC-0022 §1).
    UnknownThemeToken {
        /// Source range of the member access.
        span: Span,
        /// The unknown token name (`camelCase`).
        field: String,
        /// The theme's name, for the message.
        theme: String,
        /// The dependency whose `[theme]` declares the token, when one does
        /// and this theme does not extend it.
        declared_by: Option<String>,
        /// The dependency this theme already extends, if any.
        extends: Option<String>,
    },
    /// An element name is neither a known intrinsic nor a `ViewDecl` in scope
    /// (RFC-0002 D4); `hint` carries a Levenshtein "did you mean …?".
    UnknownView {
        /// Source range of the element name.
        span: Span,
        /// The unknown name.
        name: String,
        /// The closest known name, if any.
        hint: Option<String>,
    },
    /// An intrinsic did not recognize an attribute name (RFC-0002 D4, never
    /// silently ignored).
    UnknownAttribute {
        /// Source range of the attribute.
        span: Span,
        /// The unknown attribute name.
        name: String,
        /// The closest recognized attribute, if any.
        hint: Option<String>,
    },
    /// A `key_down` or `key_up` on an element the keyboard cannot reach, so
    /// the handler could never run (RFC-0063 §1).
    KeyNeedsFocus {
        /// Source range of the attribute.
        span: Span,
        /// The element it was written on.
        element: String,
        /// `key_down` or `key_up`.
        name: String,
    },
    /// A `shortcut` chord names a key or modifier the chord grammar does not
    /// know (RFC-0071 §1); `hint` carries a "did you mean …?".
    UnknownShortcutKey {
        /// Source range of the chord literal.
        span: Span,
        /// The chord as written.
        chord: String,
        /// The word that was not understood.
        word: String,
        /// The closest known key or modifier, if any.
        hint: Option<String>,
    },
    /// A `shortcut` chord is one the platform keeps for itself (RFC-0071 §1),
    /// so the app would never see the key.
    ReservedShortcut {
        /// Source range of the chord literal.
        span: Span,
        /// The chord as written.
        chord: String,
        /// What keeps it, for the message: `the window switcher`.
        owner: String,
    },
    /// Two `shortcut`s with the same chord in one view (RFC-0071 §2): at most
    /// one of them can run, and which is not something a reader can tell from
    /// the source.
    DuplicateShortcut {
        /// Source range of the second chord.
        span: Span,
        /// The chord they share.
        chord: String,
        /// Where the first one is.
        first: Span,
    },
    /// A `MenuBar` written where it is not at the surface level (RFC-0071 §3):
    /// the top of a single-window program, or inside a `Window`.
    MisplacedMenuBar {
        /// Source range of the misplaced `MenuBar`.
        span: Span,
    },
    /// Two `MenuBar`s in one surface (RFC-0071 §3): a window has one bar.
    DuplicateMenuBar {
        /// Source range of the second `MenuBar`.
        span: Span,
        /// Where the first one is.
        first: Span,
    },
    /// A `Menu` outside a `MenuBar`, another `Menu` or a `ContextMenu`
    /// (RFC-0071 §3): nothing would show it.
    MenuOutsideMenuBar {
        /// Source range of the misplaced `Menu`.
        span: Span,
    },
    /// A `MenuItem` or `Separator` outside a `Menu` or `ContextMenu`
    /// (RFC-0071 §3): there is no menu for it to be an item of.
    MenuItemOutsideMenu {
        /// Source range of the misplaced element.
        span: Span,
        /// The element name, `MenuItem` or `Separator`.
        element: String,
    },
    /// `popup: true` on an `Overlay` whose content anchors to nothing
    /// (RFC-0071 §4): a popup is placed against its anchor.
    PopupNeedsAnchor {
        /// Source range of the `popup` attribute.
        span: Span,
    },
    /// A `shortcut` on a chord a focused `TextField` keeps for editing
    /// (RFC-0071 §Q1), so it never fires while the field has focus.
    ShortcutShadowedByTextEditing {
        /// Source range of the chord literal.
        span: Span,
        /// The chord as written.
        chord: String,
        /// What editing does with it, `select all`.
        what: String,
    },
    /// `autofocus` on an element nothing can focus (RFC-0066 §1): focus would
    /// never go there, so the attribute would do nothing.
    AutofocusNeedsFocus {
        /// Source range of the attribute.
        span: Span,
        /// The element it was written on.
        element: String,
    },
    /// A range attribute (`a11y_value_min`, `a11y_value_max`, `a11y_value_step`)
    /// on an element whose role has no value to give a range to (RFC-0066 §4).
    AttributeNeedsRole {
        /// Source range of the attribute.
        span: Span,
        /// The attribute.
        attr: String,
    },
    /// `a11y_label` or `a11y_description` on a layout container that is not in
    /// the accessibility tree, so nothing would read it (RFC-0063 §5).
    A11yNeedsRole {
        /// Source range of the attribute.
        span: Span,
        /// The element it was written on.
        element: String,
        /// The attribute.
        attr: String,
    },
    /// A handler named a value for an event that carries none, `tap(e)`
    /// (RFC-0063 §2): the name would read as empty.
    EventHasNoValue {
        /// Source range of the attribute.
        span: Span,
        /// The event.
        event: String,
        /// What to write instead, if there is something.
        hint: Option<String>,
    },
    /// An attribute used the wrong separator for its kind, a property given
    /// `=>`, or an event given `:` (RFC-0003 D4-bis).
    WrongAttributeSeparator {
        /// Source range of the attribute.
        span: Span,
        /// The attribute name.
        name: String,
        /// Whether the attribute *should* be a property (`:`), else an event.
        expected_property: bool,
        /// The separator that was written: `=>`, `:` or `=`.
        written: String,
    },
    /// An intrinsic received the wrong number of positional `(...)` content
    /// arguments (RFC-0005 §5), or a `fn`, a method or a built-in capability
    /// the wrong number of arguments.
    ArityMismatch {
        /// Source range of the element.
        span: Span,
        /// The intrinsic name.
        name: String,
        /// How many content arguments were expected.
        expected: usize,
        /// How many were supplied.
        found: usize,
    },
    /// An attribute value (or content value) had the wrong scalar type for the
    /// intrinsic's contract (RFC-0005 §5).
    AttributeTypeMismatch {
        /// Source range of the value.
        span: Span,
        /// A short description of what was expected (e.g. "a length", "a color").
        expected: String,
    },
    /// Children were given to a childless intrinsic (`Text`, `Spacer`, `Image`,
    /// `TextField`, `Toggle`, `Slider`), RFC-0005 §5 rule 8.
    UnexpectedChildren {
        /// Source range of the element.
        span: Span,
        /// The intrinsic name.
        name: String,
    },
    /// An attribute that styles a `Button`'s label, written on a `Button` that
    /// shows children instead.
    LabelAttributeWithoutLabel {
        /// Source range of the attribute.
        span: Span,
        /// The attribute.
        attr: String,
    },
    /// A shape command (`arc`, `circle`, `line`, `rect`, `path`, `bezier`,
    /// canvas `text`) was used outside a `Canvas` body (RFC-0020 §3).
    ShapeOutsideCanvas {
        /// Source range of the shape command.
        span: Span,
        /// The shape command name.
        name: String,
    },
    /// A `Grid` `columns:`/`rows:` template string could not be parsed
    /// (RFC-0018). Accepted tracks are `Nfr` (flexible), a bare number (fixed
    /// px), `auto`, and `repeat(N, <track>)`.
    InvalidGridTemplate {
        /// Source range of the template attribute.
        span: Span,
        /// The offending template string.
        template: String,
    },
    /// A `route`/`tab` case was written outside its navigation container
    /// (RFC-0026: `route` belongs to a `NavStack`, `tab` to a `NavHost`).
    MisplacedNavCase {
        /// Source range of the case.
        span: Span,
        /// The keyword written (`route` / `tab`).
        keyword: String,
        /// The container it belongs inside.
        container: String,
    },
    /// A navigation container holds something other than its own cases
    /// (RFC-0026: a `NavStack`'s children are `route` blocks, a `NavHost`'s are
    /// `tab` blocks, nothing else).
    NavCaseRequired {
        /// Source range of the offending child.
        span: Span,
        /// The container's intrinsic name.
        container: String,
        /// The keyword the container accepts.
        keyword: String,
        /// What was found instead.
        found: String,
    },
    /// A route pattern is not a well-formed path (RFC-0026 §"Route matching"):
    /// a `:param` segment must name a parameter, `*` must stand alone as the
    /// final segment, and a pattern may not repeat a parameter name.
    InvalidRoutePattern {
        /// Source range of the pattern literal.
        span: Span,
        /// The offending pattern.
        pattern: String,
        /// Why it was rejected.
        reason: String,
    },
    /// A navigation container was pointed at a path no `route` in its table
    /// matches (RFC-0026 §"Route matching"). A *runtime* condition, the
    /// container keeps showing the last matched route, reported once per
    /// distinct path rather than every frame.
    UnmatchedRoute {
        /// Source range of the navigation container.
        span: Span,
        /// The path that matched nothing.
        path: String,
    },
    /// An overlay's `anchor_to:` names an element that is not tagged `as`
    /// before it in the same view (RFC-0036).
    ///
    /// Reported rather than ignored because the failure is otherwise silent:
    /// a misspelt anchor produces an overlay that simply sits wherever layout
    /// left it, which reads as a placement bug rather than a typo.
    UnknownAnchor {
        /// Source range of the offending `anchor_to:`.
        span: Span,
        /// The name that was written.
        name: String,
        /// The closest anchor declared before this point, if any.
        hint: Option<String>,
    },
    /// An RFC-0036 anchor tail (`width: match(ref)`, `dismiss =>`) written
    /// where there is no anchor to resolve it against, or naming an element
    /// that is not tagged `as`.
    ///
    /// Both tails read the anchor's resolved rect: one to take its width, the
    /// other to know which press to ignore. On an element that anchors to
    /// nothing there is no rect, so the property would quietly do nothing, and
    /// a `width:` or a `dismiss =>` that quietly does nothing reads as a bug
    /// in the panel rather than as the mistake it is.
    MisplacedAnchorTail {
        /// Source range of the offending property.
        span: Span,
        /// The property, as the author would recognise it.
        prop: String,
        /// Why it cannot be resolved here.
        reason: String,
        /// The closest anchor declared before this point, if any.
        hint: Option<String>,
    },
    /// A responsive block (`on width >= md { … }`) names a breakpoint the
    /// project does not declare in `[theme.breakpoints]` (RFC-0016).
    ///
    /// Reported for the same reason an undeclared font is: the alternative is
    /// a block that silently never applies, which looks like a layout that
    /// ignores the window rather than like a typo.
    UnknownBreakpoint {
        /// Source range of the breakpoint name.
        span: Span,
        /// The name that was written.
        name: String,
        /// The closest declared breakpoint, if any.
        hint: Option<String>,
    },
    /// A `font:` names a family the project does not declare in
    /// `[assets.fonts]` (RFC-0034).
    ///
    /// Reported for the same reason a misspelt anchor is: the alternative is
    /// text that renders perfectly in the wrong face, which reads as a design
    /// decision rather than a typo. The fallbacks (a `typo:` token's family,
    /// then the system font) are silent by design; only a name nobody
    /// declared is an error.
    UnknownFontFamily {
        /// Source range of the offending `font:`.
        span: Span,
        /// The name that was written.
        name: String,
        /// The closest declared family, if any.
        hint: Option<String>,
    },
    /// An element sets `weight:` and a `wght` in `variations:` (RFC-0054).
    /// Both drive the one `wght` axis, so one would silently win.
    VariationWeightConflict {
        /// Source range of the element.
        span: Span,
    },
    /// A `Text` in an icon font whose name the check cannot resolve
    /// (RFC-0054). A **warning**: the bundle ships the whole font unless the
    /// manifest lists the names in `icons_include`.
    IconNameNotStatic {
        /// Source range of the `Text`.
        span: Span,
        /// The icon font's family name.
        family: String,
    },
    /// A `Canvas` child is not a recognized shape command (RFC-0020 §1:
    /// `Canvas` children are shape commands only, intrinsics, user views,
    /// declarations, and control flow are all rejected).
    UnknownShapeCommand {
        /// Source range of the offending child.
        span: Span,
        /// The child's name (or a description for a non-element member).
        name: String,
        /// The closest shape-command name, if any.
        hint: Option<String>,
    },
    /// A shape command did not recognize a parameter name (RFC-0020, same
    /// never-silent contract as RFC-0002 D4 for attributes).
    UnknownShapeParam {
        /// Source range of the parameter.
        span: Span,
        /// The shape command name.
        shape: String,
        /// The unknown parameter name.
        name: String,
        /// The closest recognized parameter, if any.
        hint: Option<String>,
    },
    /// A shape command is missing a required geometry parameter (RFC-0020 §
    /// "Shape commands", e.g. an `arc` without `r`).
    MissingShapeParam {
        /// Source range of the shape command.
        span: Span,
        /// The shape command name.
        shape: String,
        /// The missing parameter name.
        name: String,
    },
    /// A `Canvas` was declared without the required `width`/`height` props
    /// (RFC-0020 §1: a canvas is a fixed-size drawing surface).
    CanvasMissingSize {
        /// Source range of the `Canvas` element.
        span: Span,
    },
    /// A shape group carried more than
    /// [`MAX_GROUP_MEMBERS`](byard_core::frame::MAX_GROUP_MEMBERS) shapes
    /// (RFC-0031 §S5/§Q3).
    ///
    /// A hard cap rather than a silent truncation: the per-fragment loop's
    /// bound is what makes a group's cost provable, and drawing eight of nine
    /// shapes would hide the mistake instead of naming it.
    TooManyGroupMembers {
        /// Source range of the shape that exceeded the cap, the ninth one.
        span: Span,
        /// The cap.
        max: usize,
        /// How many shapes the group actually holds.
        found: usize,
    },
    /// Both `fuse:` and `morph:` were set on one `Canvas` (RFC-0031 §Q4).
    ///
    /// Mutually exclusive by construction rather than by preference: morphing
    /// between two *fused* sub-groups needs a member to itself be a group head,
    /// which turns a flat contiguous range into a tree and the unrolled
    /// per-fragment loop into recursion. The flat, bounded, single-level group
    /// is what keeps the fragment cost provable.
    ConflictingGroupMode {
        /// Source range of the second mode attribute.
        span: Span,
    },
    /// A `Canvas` shape has both `gradient:` and `stroke_gradient:`. A shape
    /// carries one ramp, for its fill or for its outline.
    ConflictingGradients {
        /// Source range of the shape's fill ramp.
        span: Span,
    },
    /// Two neighbouring paths in a `morph:` sequence do not have the same
    /// command structure (RFC-0031 §S11).
    ///
    /// Paths morph command by command, so the `k`-th command of one has to be
    /// the same kind as the `k`-th of the next. When they are not there is no
    /// canonical in-between, and falling back to a cut would look like an
    /// easing bug, so it is refused, naming the first command that disagrees.
    MorphPathMismatch {
        /// Source range of the disagreeing command (or of the shorter path).
        span: Span,
        /// Zero-based position of the path in the morph sequence.
        member: usize,
        /// Zero-based index of the first command that disagrees.
        index: usize,
        /// The command the previous path has at `index`.
        expected: String,
        /// The command this path has there.
        found: String,
    },
    /// Two neighbouring paths in a `morph_mode: resample` sequence have a
    /// different number of subpaths (RFC-0031 §S11).
    ///
    /// Resampling finds a correspondence between two outlines, not between a
    /// ring and a hole that one of them lacks: which of three holes becomes
    /// nothing is a guess, and a morph that guesses looks broken.
    MorphSubpathMismatch {
        /// Source range of the path whose count disagrees.
        span: Span,
        /// Zero-based position of the path in the morph sequence.
        member: usize,
        /// How many subpaths the previous path has.
        expected: usize,
        /// How many this one has.
        found: usize,
    },
    /// A `morph:` sequence mixes body paths with other shapes, or holds a
    /// `path(d: …)` (RFC-0031 §S11).
    ///
    /// Body paths morph command by command on the CPU; every other shape
    /// morphs as a distance field on the GPU. One sequence cannot be both.
    MorphMemberKind {
        /// Source range of the member that does not fit.
        span: Span,
        /// Why it does not fit.
        reason: String,
    },
    /// A shape after the first inside a fusion group carried its own stroke
    /// properties (RFC-0031 §Q5), **a warning**.
    ///
    /// The fused outline is the boundary of the union, drawn once; a per-member
    /// stroke would run an outline through the interior of the body the fusion
    /// exists to make seamless. The group's one outline comes from the first
    /// shape's stroke properties, the only place they can come from, so a
    /// later shape's are inert. The shape still renders correctly and only the
    /// property is ignored, and failing a build over an inert attribute is
    /// disproportionate.
    StrokeInFusionGroup {
        /// Source range of the offending stroke parameter.
        span: Span,
        /// The parameter name.
        param: String,
    },
    /// A fused stroke was given a dash pattern (RFC-0031 §Q6).
    ///
    /// There is no closed form for arc length along the union of arbitrary
    /// SDFs, and any approximation makes dash positions shift unpredictably as
    /// the fusion parameter animates, dashes that crawl for no reason the
    /// author can see, which is worse than a clear refusal.
    DashOnFusedStroke {
        /// Source range of the dash parameter.
        span: Span,
    },
    /// A property that has no continuous interpolation was given a `with`
    /// clause (RFC-0031 §Q10).
    ///
    /// Distinct from [`LayoutPropNotAnimatable`](Self::LayoutPropNotAnimatable),
    /// and the distinction is the whole point of the diagnostic: `ngon`'s `n`
    /// is paint-class, it moves no geometry and costs no relayout, it simply
    /// has no meaningful value between 5 and 6. The message therefore names the
    /// construct that *does* change shape over time rather than only refusing.
    NotAnimatable {
        /// Source range of the `with` clause.
        span: Span,
        /// The property name.
        prop: String,
        /// The construct that expresses this intent instead.
        use_instead: String,
    },
    /// A `with` after a conditional of gradients whose leaves cannot be blended
    /// stop for stop (RFC-0057 §4): they differ in kind, or in how many colour
    /// stops they write.
    GradientShapeMismatch {
        /// Source range of the animated gradient.
        span: Span,
        /// What the first gradient is, e.g. `linear, two stops`.
        first: String,
        /// What the differing one is.
        other: String,
    },
    /// A `path(d: …)` command carried stroke properties (RFC-0020 §2: Tier-2
    /// MSDF rasterization is fill-only in v1; stroke a path by using the
    /// Tier-1 commands or an outlined `d`).
    PathStrokeUnsupported {
        /// Source range of the `path` command.
        span: Span,
    },
    /// A `style { }` block read a `var`; Phase 2 styles are static (RFC-0002
    /// D5/D8).
    DynamicStyleForbidden {
        /// Source range of the offending value.
        span: Span,
    },
    /// A `p`/`m` spacing tuple named a side more than once, combined an axis
    /// shorthand (`horizontal`/`vertical`) with one of its component sides, or
    /// mixed named and positional fields (RFC-0005 §1 `Len` erratum).
    ConflictingSpacingField {
        /// Source range of the offending tuple or element.
        span: Span,
        /// Human-readable description of the conflict.
        message: String,
    },
    /// Two attributes of one element that disagree, or one that means nothing
    /// without another: `row_gap` without `wrap`, `overflow` without
    /// `max_lines`, `lines` with `min_lines` (RFC-0064).
    InvalidAttributeCombination {
        /// Source range of the attribute that is out of place.
        span: Span,
        /// What is wrong and what to write instead.
        message: String,
    },
    /// A user-`View` call supplied more positional content arguments than the
    /// callee declares parameters (RFC-0007 §6).
    ViewArityMismatch {
        /// Source range of the call site.
        span: Span,
        /// The callee view name.
        name: String,
        /// How many parameters the callee declares.
        expected: usize,
        /// How many positional arguments were supplied.
        found: usize,
    },
    /// A named argument at a user-`View` call site does not match any declared
    /// parameter (RFC-0007 §6); `hint` carries a Levenshtein "did you mean …?".
    UnknownParam {
        /// Whether the callee is a `fn` rather than a view.
        function: bool,
        /// Source range of the argument.
        span: Span,
        /// The unknown parameter name.
        name: String,
        /// The callee view name.
        callee: String,
        /// The closest declared parameter, if any.
        hint: Option<String>,
    },
    /// A required callee parameter (no default) received no argument at the call
    /// site (RFC-0007 §6, interacts with D-B defaults).
    MissingParam {
        /// Whether the callee is a `fn` rather than a view.
        function: bool,
        /// Source range of the call site.
        span: Span,
        /// The missing parameter name.
        name: String,
        /// The callee view name.
        callee: String,
    },
    /// A record literal given where a declared record is wanted leaves out
    /// fields that are not optional.
    MissingRecordField {
        /// Source range of the literal.
        span: Span,
        /// The record it is written as.
        record: String,
        /// The fields it lacks, in declared order.
        fields: Vec<String>,
    },
    /// A running program took an `Int` past the range of one. A fault, told
    /// while developing: the program goes on with the wrapped or saturated
    /// answer its edition gives.
    IntOverflow {
        /// The operation.
        span: Span,
        /// How it is written.
        op: String,
    },
    /// A running program read a field of nothing. A fault, told while
    /// developing: the field is nothing too.
    ReadOfNothing {
        /// The read.
        span: Span,
        /// The field.
        field: String,
    },
    /// The same callee parameter was bound twice, positional + named, or named
    /// twice (RFC-0007 §6).
    DuplicateParam {
        /// Whether the callee is a `fn` rather than a view.
        function: bool,
        /// Source range of the offending argument, or of the second
        /// parameter when `declared`.
        span: Span,
        /// The doubly-bound parameter name.
        name: String,
        /// The callee view name.
        callee: String,
        /// Whether the view declares the parameter twice, rather than a call
        /// binding it twice.
        declared: bool,
    },
    /// A user-view call carries an action the view cannot receive: a trailing
    /// `=> action`, or an event handler in its `#[...]`. A view's behaviour
    /// comes in through its `Fn(...)` parameters (RFC-0019), so the action
    /// would have been dropped silently.
    ViewCallAction {
        /// Source range of the action or handler.
        span: Span,
        /// The callee view name.
        callee: String,
        /// What was written: `None` for a trailing `=> action`, the event
        /// name for `#[event => action]`.
        event: Option<String>,
        /// The callee's only `Fn()` parameter, when it has exactly one.
        callback: Option<String>,
    },
    /// A `ViewDecl` is named like an RFC-0005 intrinsic; the intrinsic always
    /// wins and the user view is unreachable (RFC-0007 §6).
    IntrinsicShadowed {
        /// Source range of the offending view declaration.
        span: Span,
        /// The shadowing view name (an intrinsic name).
        name: String,
    },
    /// `use pkg.{Button}` would hide the built-in `Button` for the whole file;
    /// the package's view is reached as `pkg.Button` instead.
    ImportShadowsBuiltin {
        /// Source range of the imported name.
        span: Span,
        /// The built-in's name.
        name: String,
        /// The package that declares a view of that name.
        package: String,
    },
    /// A view multiplies as it is drawn: one pass expanded more views than it
    /// may, and the drawing stopped there.
    ViewExpansionLimit {
        /// The call that did not fit.
        span: Span,
        /// The view it calls.
        view: String,
        /// The limit that was reached.
        limit: u32,
    },
    /// A user-`View` call cycle is not guarded by a `when`/`for` structural
    /// boundary, so instantiation would diverge (RFC-0007 §4).
    RecursiveView {
        /// Source range of the offending view declaration.
        span: Span,
        /// The cycle path, e.g. `A → B → A`.
        path: String,
    },
    /// A `with` clause named a curve that is not `anim.linear`/`ease`/`spring`
    /// (RFC-0010); `hint` carries a Levenshtein "did you mean …?".
    UnknownAnimation {
        /// Source range of the offending `anim.*` call.
        span: Span,
        /// The unknown curve name.
        name: String,
        /// The closest known curve name, if any.
        hint: Option<String>,
    },
    /// A `with` clause attached an animation to a layout property that has no
    /// motion: a keyword, a text shaping property, a flex share or a grid
    /// placement. The sizes, the gap, and the padding and margin families do
    /// move (RFC-0061); the message says why this one cannot.
    LayoutPropNotAnimatable {
        /// Source range of the animated attribute.
        span: Span,
        /// The offending layout property name.
        prop: String,
    },
    /// An `anim.keyframes(…)` sequence declared more steps than the RFC-0025
    /// contract allows ([`MAX_KEYFRAME_STEPS`](byard_core::frame::MAX_KEYFRAME_STEPS)).
    TooManyKeyframes {
        /// Source range of the offending `anim.keyframes(…)` call.
        span: Span,
        /// How many steps were written.
        found: usize,
    },
    /// A curve call had a malformed argument list (RFC-0010): a missing
    /// duration, a non-numeric value, or an unknown parameter name.
    InvalidAnimation {
        /// Source range of the offending call or argument.
        span: Span,
        /// Human-readable description of the problem.
        message: String,
    },
    /// A `..` spread's operand did not resolve to a `style { … }` value
    /// (RFC-0016), e.g. `..x` where `x` is not a `let`-bound style.
    NotAStyle {
        /// Source range of the offending spread.
        span: Span,
    },
    /// An `on <state> { … }` block named a state that isn't one of the four
    /// engine-owned interaction states (RFC-0016), `hover`/`pressed`/
    /// `focused`/`disabled`.
    UnknownStyleState {
        /// Source range of the offending state name.
        span: Span,
        /// The name as written.
        name: String,
        /// The closest known state, if one is near (D4-style suggestion).
        hint: Option<String>,
    },
    /// An `on disabled+hover { … }` block (or `pressed`, `focused`,
    /// `focus_visible`, `dragging`): a disabled element never is any of those,
    /// so the block could never apply (RFC-0059).
    DisabledStateNeverMet {
        /// Source range of the block.
        span: Span,
        /// The state that can't be true together with `disabled`.
        state: &'static str,
    },
    /// A `use` declaration appeared after the first `View`, imports are legal
    /// only at file top (RFC-0008 Pillar A).
    ImportAfterView {
        /// Source range of the offending `use` declaration.
        span: Span,
    },
    /// A `use` (or a qualified `alias.View` reference) named a package that is
    /// not in the resolved dependency set (RFC-0008 Pillar A).
    UnknownPackage {
        /// Source range of the reference.
        span: Span,
        /// The unresolved package or alias name.
        name: String,
        /// Why resolution failed (e.g. "not declared in `[dependencies]`").
        detail: String,
    },
    /// A selective import or qualified reference named a `View` the package
    /// does not export (RFC-0008 Pillar B); `hint` carries a Levenshtein
    /// "did you mean …?" over the package's exports.
    UnknownImportSymbol {
        /// Source range of the symbol.
        span: Span,
        /// The package searched.
        package: String,
        /// The missing view name.
        name: String,
        /// The closest exported name, if any.
        hint: Option<String>,
    },
    /// A name became ambiguous, two imports (or an import and a local view)
    /// bind the same bare name. Resolution is deterministic and
    /// order-independent, so ambiguity is an error demanding an explicit
    /// alias (RFC-0008 D-G).
    NameCollision {
        /// Source range of the later binding.
        span: Span,
        /// The colliding name.
        name: String,
        /// Where the two bindings come from (package or "this file").
        first: String,
        /// The second origin.
        second: String,
        /// Whether both bindings are in one view (a `var`, a `let`, a
        /// parameter), rather than two imports.
        local: bool,
    },
    /// The package dependency graph contains a cycle (RFC-0008 Pillar A,
    /// module-graph cycle detection, one level above RFC-0007 §4's intra-file
    /// call cycles).
    PackageCycle {
        /// Source range of the `use` that closed the cycle.
        span: Span,
        /// The cycle path, e.g. `a → b → a`.
        path: String,
    },
    /// The same `View` name is declared twice within one package namespace
    /// (across its files), exports must be unambiguous (RFC-0008 Pillar B).
    DuplicateViewName {
        /// Source range of the second declaration.
        span: Span,
        /// The duplicated view name.
        name: String,
        /// The package whose namespace is ambiguous ("this project" for the
        /// root package).
        package: String,
    },
    /// The same top-level `fn` is declared twice within one package's files.
    DuplicateFunction {
        /// Source range of the second declaration.
        span: Span,
        /// The duplicated function name.
        name: String,
        /// The package whose namespace is ambiguous ("this project" for the
        /// root package).
        package: String,
    },
    /// A top-level `fn` writes state, reaches a controller, or reads a name
    /// that is not one of its parameters. It is shared by every view, so it
    /// must be a pure expression of its parameters.
    ImpureFunction {
        /// Source range of the write or call.
        span: Span,
        /// The function's name.
        name: String,
    },
    /// A function calls itself, directly or through others. Functions are
    /// inlined where they are called, so a cycle would never finish lowering.
    RecursiveFunction {
        /// Source range of the call that closes the cycle.
        span: Span,
        /// The function called again.
        name: String,
    },
    /// A project-level failure outside any single source file, a broken
    /// `byard.toml`, an unreadable dependency, a corrupt lockfile. Carried as
    /// a `CompileError` so the dev overlay and `check` report it through the
    /// same channel as source diagnostics (RFC-0008 Pillar C).
    Project {
        /// Anchor span (typically zero, there is no source to point at).
        span: Span,
        /// The failure, human-readable.
        message: String,
    },
    /// A `VectorIcon`'s SVG paints with a gradient, pattern, or filter, the
    /// MSDF pipeline supports flat monochrome fills only (RFC-0009 §2).
    SvgUnsupportedFeatures {
        /// Anchor span of the `VectorIcon` content argument.
        span: Span,
    },
    /// A `VectorIcon`'s SVG exceeds the path-segment complexity budget for MSDF
    /// generation (RFC-0009 §2; default 500 segments).
    SvgTooComplexForMssdf {
        /// Anchor span of the `VectorIcon` content argument.
        span: Span,
        /// The number of path segments actually found.
        found_nodes: usize,
    },
    /// A `VectorIcon`'s asset argument is not a compile-time-constant handle, so
    /// the AOT (`byard build`) packer cannot close the icon set statically
    /// (RFC-0009 §4). The fix is to make the handle a string literal, or to
    /// declare an explicit `[assets.vectors] include = [...]` list in
    /// `byard.toml`. A partial atlas is never shipped silently.
    VectorAssetNotStatic {
        /// Anchor span of the `VectorIcon` call site.
        span: Span,
    },
    /// A callback prop (`Fn(...)` parameter) was invoked with the wrong number
    /// of arguments (RFC-0019 §4), e.g. `on_change()` where the parameter is
    /// declared `Fn(Str)`.
    CallbackArityMismatch {
        /// Source range of the invocation.
        span: Span,
        /// The callback parameter name.
        name: String,
        /// How many arguments the `Fn(...)` type declares.
        expected: usize,
        /// How many were supplied at the invocation.
        found: usize,
    },
    /// A callback prop (`Fn(...)` parameter) was referenced somewhere other than
    /// an invocation (RFC-0019 §4), callbacks are fire-and-forget action
    /// handlers, not first-class values, so `on_tap` may only appear as
    /// `on_tap(...)` in an event handler.
    CallbackNotInvocable {
        /// Source range of the offending reference.
        span: Span,
        /// The callback parameter name.
        name: String,
    },
    /// A non-callback expression was passed to a `Fn(...)` parameter, or a
    /// callback literal was passed to a scalar parameter (RFC-0019 §4).
    CallbackTypeMismatch {
        /// Source range of the offending argument.
        span: Span,
        /// The callee view name.
        callee: String,
        /// The parameter name.
        name: String,
    },
    /// A binary operator was applied to incompatible operand types (RFC-0027
    /// §1/§5): e.g. `1 < "a"`, ordering (`<`) on a `List`/`Record`, or a `+`
    /// between a `Str` and a `List`.
    TypeMismatch {
        /// Source range of the offending expression.
        span: Span,
        /// The operator's spelling (e.g. `<`, `+`), or what is done with the
        /// value: `as Shelf.rows[].sku` where that field of a reply is another.
        op: String,
        /// The left operand's type. Empty for a field a reply does not have.
        lhs_ty: String,
        /// The right operand's type.
        rhs_ty: String,
    },
    /// A `filter`/`when` predicate did not evaluate to `Bool` (RFC-0027 §4).
    PredicateNotBool {
        /// Source range of the predicate.
        span: Span,
    },
    /// A collection lambda (`map`/`filter` argument) performed a side effect,
    /// an assignment or event action (RFC-0027 §5). Collection lambdas must be
    /// pure so a reactive pull can re-run them safely.
    EffectInPureLambda {
        /// Source range of the offending effect.
        span: Span,
    },
    /// A method call named a method the receiver type does not have (RFC-0027
    /// §5), with a Levenshtein suggestion like the D4 `UnknownAttribute` path.
    UnknownMethod {
        /// Source range of the method name.
        span: Span,
        /// The receiver's type description.
        recv_ty: String,
        /// The unknown method name.
        name: String,
        /// The closest known method, if any.
        hint: Option<String>,
    },
    /// A method named without the parentheses that call it, `xs.sum`: it
    /// would read a field of that name, and a value of the type has none.
    MethodNotCalled {
        /// Source range of the method's name.
        span: Span,
        /// The receiver's type description.
        recv_ty: String,
        /// The method.
        name: String,
    },
    /// A value written into a `var` of a record type does not have that
    /// type's shape: a reply the server sent without a field the type
    /// requires. Raised at runtime, where the value arrives, once per
    /// assignment.
    ShapeMismatch {
        /// The assignment.
        span: Span,
        /// The `var` written.
        var: String,
        /// Its type, as written.
        expected: String,
        /// The first difference, in words.
        problem: String,
    },
    /// A type given a number of type arguments it does not take: `Page`, or
    /// `Page<Int, Str>`, for `type Page<T> = { … }`; `Place<Int>` for a type
    /// that takes none.
    TypeArgumentCount {
        /// The written type.
        span: Span,
        /// The type's name.
        name: String,
        /// The names of its type parameters, in order.
        params: Vec<String>,
        /// How many arguments were written.
        found: usize,
    },
    /// Two record types of one name in a program (`type Place = …` twice).
    DuplicateRecordType {
        /// The second declaration.
        span: Span,
        /// The name.
        name: String,
    },
    /// A declaration tried to use a built-in reserved type name (`MemoryPressure`).
    ReservedTypeName {
        /// Source range of the declaration.
        span: Span,
        /// The reserved name.
        name: String,
    },
    /// A name was used from another package that the package keeps private
    /// (`private View`, `private fn`, `private let`, `private enum`,
    /// `private type`; RFC-0055).
    PrivateName {
        /// Source range of the use.
        span: Span,
        /// The name as written.
        name: String,
        /// The package that declares it.
        package: String,
    },
    /// The same top-level constant is declared twice within one package.
    DuplicateConstant {
        /// Source range of the second declaration.
        span: Span,
        /// The duplicated name.
        name: String,
        /// The package whose namespace is ambiguous ("this project" for the
        /// root package).
        package: String,
    },
    /// The same enum is declared twice within one package.
    DuplicateEnum {
        /// Source range of the second declaration.
        span: Span,
        /// The duplicated name.
        name: String,
        /// The package whose namespace is ambiguous.
        package: String,
    },
    /// An enum lists the same case twice.
    DuplicateEnumCase {
        /// Source range of the second occurrence.
        span: Span,
        /// The enum.
        enum_name: String,
        /// The case.
        name: String,
    },
    /// Top-level constants that read one another in a circle.
    ConstantCycle {
        /// Source range of the first constant of the cycle.
        span: Span,
        /// The cycle, e.g. `gap → pad → gap`.
        path: String,
    },
    /// A top-level constant writes state, reaches a controller, or reads a
    /// name that is none of the constants and functions: it is shared by every
    /// view, so it must be a pure expression.
    ImpureConstant {
        /// Source range of the offending expression.
        span: Span,
        /// The constant.
        name: String,
    },
    /// A constant's value is not of the type written for it.
    ConstantTypeMismatch {
        /// Source range of the value.
        span: Span,
        /// The constant.
        name: String,
        /// The type written.
        expected: String,
        /// The type of the value.
        found: String,
    },
    /// An enum has no case of that name: `Variant.tonl`.
    UnknownEnumCase {
        /// Source range of the case name.
        span: Span,
        /// The enum.
        enum_name: String,
        /// The case as written.
        name: String,
        /// The closest case the enum has, if any.
        hint: Option<String>,
    },
    /// A case written alone (`.tonal`) where nothing says which enum it
    /// belongs to: it is short for `Variant.tonal` only as the argument of a
    /// parameter declared with the enum's type.
    EnumShorthand {
        /// Source range of the case.
        span: Span,
        /// The case as written.
        case: String,
        /// The enum the other side of the comparison is, if it is one.
        enum_name: Option<String>,
    },
    /// A record type has no field of that name: `place.nmae` where `place`
    /// is a `Place`.
    UnknownField {
        /// Source range of the field name.
        span: Span,
        /// The record type.
        record: String,
        /// The field as written.
        name: String,
        /// The closest field the type has, if any.
        hint: Option<String>,
    },
    /// A record literal writes one field twice: `{ a: 1, a: 2 }`.
    DuplicateField {
        /// Source range of the second value.
        span: Span,
        /// The field.
        name: String,
    },
    /// `x / 0` or `x % 0`, with the zero written: the answer is 0, which is
    /// almost never what was meant. A warning: a divisor that is only zero while
    /// the program runs stays 0, as it was.
    DivisionByZero {
        /// Source range of the operation.
        span: Span,
        /// `/` or `%`.
        op: String,
    },
    /// An index past an end of a list or a text, which reads as nothing: one
    /// written as a number that no item of the list written beside it has
    /// (`xs[5]` where `xs` is a `let` of one item), told by the checker, or
    /// any other, told when the program runs into it. A warning.
    IndexOutOfRange {
        /// Source range of the index expression.
        span: Span,
        /// The index.
        index: i64,
        /// How many items the list has, or characters the text.
        len: usize,
        /// Whether it is a text that was indexed.
        text: bool,
    },
    /// A `match` that leaves a case out, or a chain of `when`s over an enum that
    /// does (a warning there). Naming the cases it forgets is the reason to
    /// have `match`.
    NonExhaustive {
        /// Source range of the `match`, or of the first `when` of the chain.
        span: Span,
        /// What no arm is for: the cases, or `else` for a value that is not an enum.
        missing: Vec<String>,
        /// Whether it is a chain of `when`s (a warning) and not a `match`.
        chain: bool,
    },
    /// An element's `#[ … ]` writes one attribute twice: `#[size: 12, size: 14]`.
    DuplicateAttribute {
        /// Source range of the second one.
        span: Span,
        /// The attribute, with its axis when it has one (`translate.y`).
        name: String,
    },
    /// A `var` or `let` that nothing reads. A warning, `unused-variable` in
    /// `[lints]`.
    UnusedVariable {
        /// Source range of the declaration.
        span: Span,
        /// The name.
        name: String,
        /// `var` or `let`.
        keyword: String,
    },
    /// A parameter that its view never reads. A warning, `unused-parameter` in
    /// `[lints]`.
    UnusedParam {
        /// Source range of the parameter.
        span: Span,
        /// The name.
        name: String,
        /// The view it belongs to.
        view: String,
    },
    /// A field read of what a controller replied, whose shape nothing has
    /// checked: `res.json.nmae`. A warning, `untyped-reply` in `[lints]`; the
    /// fix is `res.json as Forecast`, after which a misspelt field is an error.
    UntypedReply {
        /// Source range of the read.
        span: Span,
        /// The name the reply is bound to.
        reply: String,
        /// The field read.
        field: String,
    },
    /// A `private View` that nothing in its package draws. A warning,
    /// `unused-view` in `[lints]`.
    UnusedView {
        /// Source range of the view's name.
        span: Span,
        /// The view.
        name: String,
    },
    /// An expression read a name nothing declares: a misspelt `var`, a
    /// parameter that was renamed. At runtime such a name is its own text,
    /// which is how an enum word like `center` works and why a typo in a
    /// value drew the typo instead of failing.
    UnknownName {
        /// Source range of the name.
        span: Span,
        /// The name as written.
        name: String,
        /// The closest name in scope, if any.
        hint: Option<String>,
    },
    /// A controller call named a method the controller does not expose
    /// (RFC-0028 §9). Raised at **runtime**, when the reply comes back saying
    /// so: the dev interpreter cannot know an app's Rust types ahead of time,
    /// which is precisely why dispatch is a registry lookup.
    UnknownControllerMethod {
        /// Source range of the call.
        span: Span,
        /// The controller's registered type name.
        controller: String,
        /// The nearest declared method.
        hint: Option<String>,
        /// The method name that did not dispatch.
        name: String,
    },
    /// A controller call was passed something with no data form, a `Signal`,
    /// a memo, a callback, a theme or another controller handle (RFC-0028 §1).
    ///
    /// The boundary carries only `Send` data; a handle that crossed
    /// it would be a reference to logic-thread state observed from a pool
    /// worker, which is the one thing the thread model forbids outright.
    NonDataControllerArg {
        /// Source range of the offending argument.
        span: Span,
        /// The controller method being called.
        method: String,
    },
    /// A command call named a command the native view does not expose
    /// (RFC-0070 §4). Checked against the view's declaration, `byard.toml` in
    /// the tools and the Rust type in the app, so it is known before a run.
    UnknownCommand {
        /// Source range of the method name.
        span: Span,
        /// The native view's element name.
        view: String,
        /// The command as written.
        name: String,
        /// The closest declared command, if any.
        hint: Option<String>,
    },
    /// `?.` before a method of something that is never nothing, a controller
    /// handle or an element's `as` name (RFC-0065): the `?` reads as a test
    /// that cannot fail, so it is refused rather than ignored.
    NeverNone {
        /// Source range of the callee, from the receiver to the method.
        span: Span,
        /// The receiver as written.
        name: String,
        /// What it is: "a controller" or "an element's name".
        kind: String,
        /// The method called.
        method: String,
    },
    /// A command was called through an `as` name that is not a native or
    /// platform view (RFC-0070 §4): an intrinsic, or a user view.
    NotACommandTarget {
        /// Source range of the call.
        span: Span,
        /// The `as` name written as the receiver.
        name: String,
        /// The element the name belongs to.
        element: String,
    },
    /// An argument of a command call does not have the type the command
    /// declares (RFC-0070 §4).
    CommandArgumentTypeMismatch {
        /// Source range of the argument.
        span: Span,
        /// The native view's element name.
        view: String,
        /// The command called.
        command: String,
        /// What the command takes there.
        expected: String,
    },
    /// A command was passed something with no data form, a `Signal`, a memo,
    /// a callback, a theme or a controller handle (RFC-0070 §4), the same rule
    /// a controller call follows.
    NonDataCommandArg {
        /// Source range of the offending argument.
        span: Span,
        /// The command being called.
        command: String,
    },
    /// `ok` or `err` arms were written on a platform view command (RFC-0070
    /// §4): a platform view's command runs on the main thread and answers
    /// nothing back.
    PlatformCommandHasNoReply {
        /// Source range of the call.
        span: Span,
        /// The platform view's element name.
        view: String,
        /// The command being called.
        command: String,
    },
    /// A `path { … }` body's first command is not a `move` (RFC-0037).
    ///
    /// A path has to start somewhere. Choosing for the author, the canvas
    /// origin, wherever the previous path ended, produces a shape that is
    /// almost right, which is worse than one that does not compile: a stray
    /// triangle from the corner of a chart is a bug people stare at.
    PathMustStartWithMove {
        /// Source range of the offending first command.
        span: Span,
    },
    /// A native view's prop was given something with no data form, a
    /// `Signal`, a memo, a callback, a theme or a controller handle
    /// (RFC-0039).
    ///
    /// A view receives *values*, re-evaluated each tick, for the same reason a
    /// controller receives values: a handle would be a reference to
    /// interpreter state held by Rust that the interpreter can then rewrite
    /// underneath it. Passing the signal's value is what the author meant, and
    /// it is what an intrinsic's prop does.
    NonDataViewProp {
        /// Source range of the offending prop value.
        span: Span,
        /// The prop's name.
        prop: String,
        /// The view the prop was written on.
        view: String,
    },
    /// A controller call appeared in a pure context, a `let`, a memo, an
    /// attribute value (RFC-0028 §4).
    ///
    /// A call is an effect: it schedules work and returns nothing. Allowing
    /// one where a value is expected would make a projection depend on when it
    /// happened to be re-pulled, which is exactly what a projection must not
    /// do.
    EffectInPureContext {
        /// Source range of the call.
        span: Span,
        /// What the surrounding context is (`let`, `fn`, an attribute value).
        context: String,
    },
    /// `now()` or `nowUtc()` appeared where no action runs: a `let`, an
    /// attribute, a text interpolation, a `var`'s initialiser, a `fn`
    /// (RFC-0049).
    ///
    /// The clock is read when the call runs, and a projection runs when what
    /// it reads changes. The clock is not something it reads, so it would show
    /// the time it was first computed and never move.
    ClockOutsideAction {
        /// Source range of the call.
        span: Span,
        /// Which function: `now` or `nowUtc`.
        name: String,
    },
    /// A controller call failed and its call site wrote no `err` arm
    /// (RFC-0028 §4).
    ///
    /// Distinct from [`UnknownControllerMethod`](Self::UnknownControllerMethod)
    /// on purpose: "this controller has no such method" is a wiring mistake the
    /// developer fixes in the call, while this is the controller's own runtime
    /// failure, reported because a success nobody asked about is fine and an
    /// **error** nobody asked about is a silent failure.
    ControllerCallFailed {
        /// Source range of the call.
        span: Span,
        /// The controller's own message, taken from the error record.
        message: String,
    },
    /// An arm follows a call that is no controller's, so nothing would ever
    /// run it.
    ArmWithoutController {
        /// Source range of the call and its arms.
        span: Span,
        /// The arm's first word: `each`, `done`, `ok` or `err`.
        arm: String,
        /// The method that was called.
        method: String,
    },
    /// `each` or `done` was written on a one-shot controller method that does
    /// not return a stream (RFC-0070 §1).
    NotAStream {
        /// Source range of the call.
        span: Span,
        /// The method name.
        method: String,
    },
    /// `ok` was written on a stream controller method, which has no single
    /// answer (RFC-0070 §1).
    StreamNeedsEach {
        /// Source range of the call.
        span: Span,
        /// The method name.
        method: String,
    },
    /// A reply came back for a continuation that is gone: its view unmounted,
    /// or a hot reload replaced the program (RFC-0028 §5).
    ///
    /// Reported rather than silently dropped, because the alternative reading,
    /// "the controller never answered", sends the developer looking in the
    /// wrong half of the app.
    DiscardedControllerReply {
        /// Source range of the call that was dropped, when it is still known.
        span: Span,
    },
    /// An element declared `on measure` twice (RFC-0038).
    ///
    /// Both would fire and both would write, and which one won would be an
    /// ordering detail invisible in the source, so the second is refused and
    /// pointed at the first.
    DuplicateMeasure {
        /// Source range of the second declaration.
        span: Span,
        /// Source range of the one already declared.
        first: Span,
    },
    /// An element's `on measure` writes a binding its own layout-class
    /// property reads (RFC-0038 "no feedback loop"), the statically visible
    /// half of the cycle rule.
    ///
    /// The safe and common use, a parent measuring itself so a *child* can size
    /// to it, is untouched: the dependency runs one way and settles in a frame.
    /// This diagnostic is only the shape that cannot settle, where the measured
    /// size is an input to the measurement.
    MeasureFeedback {
        /// Source range of the `on measure` declaration.
        span: Span,
        /// The layout property that reads the binding back.
        prop: String,
        /// The binding written by the handler and read by the property.
        binding: String,
    },
    /// An `inject T as x` named a type no ambient provider declares, in a
    /// context that has **no controller registry at all** (`byard check`, a
    /// headless test).
    ///
    /// A warning, not an error, and the distinction is the point: the Rust half
    /// of a two-layer app registers its controllers at run time
    /// (`App::provide`), so a static check of the `.byd` file alone genuinely
    /// cannot know whether `T` exists. Reporting it as an error would make
    /// `byard check` fail on every correct two-layer app; reporting nothing
    /// would let a typo through in silence. Saying exactly what is unknown, and
    /// carrying on, is the only honest third option.
    UncheckableInject {
        /// Source range of the `inject` statement.
        span: Span,
        /// The type that could not be resolved here.
        name: String,
    },
    /// An `inject` names a desktop service the manifest does not give the
    /// package it is in (RFC-0083 §3).
    ServiceNotDeclared {
        /// Source range of the `inject` statement.
        span: Span,
        /// The service.
        name: String,
        /// The package it was not given to, or `None` for the project itself.
        package: Option<String>,
        /// What to write, and where.
        help: String,
    },
    /// `[desktop] services` names a service that the project, or a package it
    /// uses, has a controller of its own by the name of. Told once, at the
    /// manifest.
    ServiceNameTaken {
        /// No place in a view: the start of the program.
        span: Span,
        /// The name both have.
        name: String,
        /// Where the controller is.
        by: String,
    },
    /// A control's `bind:` (or `value:`) names something that cannot be
    /// written: a view parameter, a `let`, a loop variable or a literal. The
    /// control would draw its default and never write, silently.
    ///
    /// The same check covers a view's binding (RFC-0051): `Switch(bind: x)`
    /// with an `x` that is not a `var` or a binding of the calling view.
    BindNotAVar {
        /// Source range of the bound value.
        span: Span,
        /// The control (`TextField`, `Toggle`, …) or the view called.
        control: String,
        /// The attribute written (`bind` or `value`), or for a view `bind`
        /// or `bind name`.
        attr: String,
        /// What it was given: the name, or the literal's source form.
        target: String,
        /// Which kind of thing that is.
        kind: BindTarget,
        /// Whether `control` is a view of the program, called with
        /// `Name(bind: x)`, and not a control written `Name #[bind: x]`.
        view_call: bool,
        /// The type of the parameter that was bound, when it is known: what a
        /// declaration `bind x: T` should say.
        ty: String,
    },
    /// A view call passes a value where the view declares a binding, or
    /// passes `bind name:` for a parameter that is a value (RFC-0051).
    BindArgMismatch {
        /// Source range of the argument.
        span: Span,
        /// The callee view name.
        callee: String,
        /// The parameter.
        name: String,
        /// Whether the parameter is the binding (a value was passed) or the
        /// value (`bind` was written).
        declared_binding: bool,
        /// Whether the parameter is the view's only binding, so that `bind:`
        /// alone is the call to write.
        sole: bool,
        /// What was passed, as a name when it is one.
        passed: String,
    },
    /// `bind: x` for a view with more than one binding: it does not say
    /// which (RFC-0051).
    BindNeedsName {
        /// Source range of the argument.
        span: Span,
        /// The callee view name.
        callee: String,
        /// The view's bindings.
        names: Vec<String>,
    },
    /// `bind name: x` where only a user view can take it: a function call, a
    /// tuple, a control (RFC-0051).
    BindOutsideViewCall {
        /// Source range of the argument.
        span: Span,
        /// The parameter it names.
        name: String,
    },
    /// A value given to a `Slot` parameter, or a block of elements given to a
    /// parameter that is not one, or a block anywhere but a call's arguments
    /// (RFC-0062).
    SlotArgument {
        /// Source range of the argument.
        span: Span,
        /// The parameter, or empty for a block outside a call.
        name: String,
        /// The callee, or empty for a block outside a call.
        callee: String,
        /// Whether the parameter is a slot (a value was given) or not (a block was).
        wants_slot: bool,
    },
    /// A `{ … }` argument that is neither a callback (a list of actions) nor a
    /// block of elements (RFC-0062 §2). Which one it is depends on the
    /// parameter it is given to, so both readings are tried and this says what
    /// each expected.
    BlockFitsNeither {
        /// Source range of the block.
        span: Span,
        /// What reading it as actions expected at the first mistake.
        as_actions: String,
        /// What reading it as elements expected at the first mistake.
        as_elements: String,
    },
    /// A layout attribute in a state block that names another element's
    /// states or `focus_within` (RFC-0062 §5): states change what is painted,
    /// and layout has been computed before them.
    LayoutInStateBlock {
        /// Source range of the attribute.
        span: Span,
        /// The attribute.
        name: String,
        /// The state the block is for, as written.
        state: String,
    },
    /// `none` compared with something that did not declare it (RFC-0062): only
    /// a parameter written `= none`, or `content`, can be absent.
    NoneNeedsOptional {
        /// Source range of the comparison.
        span: Span,
        /// What it was compared to, as written.
        name: String,
    },
    /// `none` written where the type has no `?`.
    NoneForValue {
        /// Source range of the `none`.
        span: Span,
        /// The type that was wanted there.
        expected: String,
    },
    /// A `let` written inside an element's braces, or a `var` written there or
    /// in the body of a `when`, a `for`, a `match` arm or a route. A `let`
    /// goes at the top of the view, or inside one of those bodies; a `var` at
    /// the top of the view.
    LetInElementBody {
        /// Source range of the `let` or `var`.
        span: Span,
        /// `let` or `var`.
        keyword: String,
        /// The name it declares.
        name: String,
        /// The element it is in.
        element: String,
    },
    /// `on name.state` where no element tagged `as name` comes before it
    /// (RFC-0062), or an `anchor_to` or `a11y_described_by` that names one
    /// (RFC-0066 §5).
    UnknownStateTarget {
        /// Source range of `name.state`, or of the name.
        span: Span,
        /// The name.
        name: String,
        /// The closest declared name.
        hint: Option<String>,
        /// The attribute that named it (`anchor_to`, `a11y_described_by`), when
        /// it was not a state block.
        attr: Option<String>,
    },
    /// `anchor_to: "name"`, a text looked up in the whole window, where the name
    /// itself would reach this view's own element (RFC-0066 §5). A warning.
    AnchorToText {
        /// Source range of the text.
        span: Span,
        /// The name it holds.
        name: String,
    },
    /// The `key` of a `for` has a type that cannot be compared for equality
    /// (RFC-0068 §4b): a list, a function, or a record with one inside.
    ForKeyNotComparable {
        /// Source range of the key expression.
        span: Span,
        /// The type the key has, as written in Byld.
        found: String,
    },
    /// A `key` on a `for` inside a `canvas` or a `path` (RFC-0068 §4b): shapes
    /// keep no state, so there is nothing for a key to keep.
    KeyInCanvasFor {
        /// Source range of the key expression.
        span: Span,
    },
    /// Two items of a keyed `for` have the same key (RFC-0068 §4b). Raised at
    /// runtime, where the list arrives; the second item is not drawn.
    DuplicateForKey {
        /// Source range of the key expression.
        span: Span,
        /// The key, as text.
        key: String,
    },
    /// A `Window` written where a surface may not be (RFC-0068 §1): inside
    /// another element rather than at the top of the program.
    MisplacedSurface {
        /// Source range of the element.
        span: Span,
        /// `Window`.
        element: String,
    },
    /// Content at the top of a program that has windows, outside any of them
    /// (RFC-0068 §1): there is no window for it to be drawn in.
    ContentOutsideSurface {
        /// Source range of the element.
        span: Span,
        /// The element's name.
        element: String,
    },
    /// A window's `width` or `height` that reads a value that changes
    /// (RFC-0068 §2): they are only the size the window opens at. A warning.
    OpeningSizeIsStatic {
        /// Source range of the attribute value.
        span: Span,
        /// `width` or `height`.
        attr: String,
    },
    /// A `for` without a `key` whose body makes a window (RFC-0068 §4b): every
    /// change to its list would move windows, with their state, to other
    /// items. A warning.
    SurfaceForNeedsKey {
        /// Source range of the `for`.
        span: Span,
    },
    /// `exclusive: true` on a panel with no `edge` and fewer than three anchors
    /// (RFC-0068 §3): the protocol ignores a zone there.
    ExclusiveNeedsEdge {
        /// Source range of the attribute value.
        span: Span,
    },
    /// A panel's `width` or `height` on an axis its anchors stretch
    /// (RFC-0068 §3): the compositor sizes it, so the value does nothing. A
    /// warning.
    SizeOnStretchedAxis {
        /// Source range of the attribute value.
        span: Span,
        /// `width` or `height`.
        attr: String,
    },
    /// A `TextField` or a `key_down` handler inside a panel that never has the
    /// keyboard (RFC-0068 §3). A warning.
    PanelTakesNoKeys {
        /// Source range of the element.
        span: Span,
        /// What cannot receive keys: `TextField` or `key_down`.
        what: String,
    },
    /// A panel's `namespace` or `screen` reads a value that changes
    /// (RFC-0068 §3): the protocol cannot change them, so a change destroys and
    /// makes the surface again. A warning.
    RecreatesSurface {
        /// Source range of the attribute value.
        span: Span,
        /// `namespace` or `screen`.
        attr: String,
    },
    /// A platform view is inside something the OS view cannot follow exactly
    /// (RFC-0069 §4): a rotation, a scale, a path clip, or on a platform that
    /// cannot set them, a rounded clip or a partial opacity. A warning: the
    /// view is placed by the transformed bounds and the attribute is named.
    PlatformViewApproximated {
        /// Source range of the element.
        span: Span,
        /// The platform view's element name.
        view: String,
        /// The attribute that cannot be followed.
        attribute: String,
        /// The platform it is approximated on.
        platform: String,
    },
    /// Two `on enter` (or two `on leave`) blocks on one element (RFC-0066 §3):
    /// an element has one way of arriving and one of going.
    DuplicateStateBlock {
        /// Source range of the second block.
        span: Span,
        /// `enter` or `leave`.
        state: String,
    },
    /// A binding parameter that cannot be one: it has no type, is a callback,
    /// or is called `bind` (RFC-0051; a default is allowed since RFC-0065).
    BadBindingParam {
        /// Source range of the parameter.
        span: Span,
        /// The parameter name.
        name: String,
        /// What is wrong with it.
        problem: BindingProblem,
    },
    /// An argument of a user-`View` call does not have the type the callee
    /// declares for that parameter.
    ArgumentTypeMismatch {
        /// Source range of the argument.
        span: Span,
        /// The callee view name.
        callee: String,
        /// The parameter name.
        name: String,
        /// The declared type.
        expected: String,
        /// The type of the argument.
        found: String,
    },
    /// A keyword was written where a name goes (a view, function, type,
    /// parameter, `var`/`let` or record field).
    KeywordAsName {
        /// Source range of the keyword.
        span: Span,
        /// The keyword.
        keyword: String,
        /// What it was used to name (`a function`, `a parameter`, …).
        what: String,
    },
    /// `a || b ? x : y`: `?:` binds tighter than `||` and `&&` in Byld, so
    /// this is `a || (b ? x : y)`, which is usually not what the writer meant.
    MixedTernaryPrecedence {
        /// Source range of the whole expression.
        span: Span,
        /// The logical operator (`||` or `&&`).
        op: String,
    },
    /// An app registered a controller under a name the framework reserves for
    /// one of its own capabilities (RFC-0029 §7).
    ReservedControllerName {
        /// Source range, the `inject` that resolved to it.
        span: Span,
        /// The reserved name.
        name: String,
    },
    /// A value that may be none (`color: Color?`) read where a value is wanted,
    /// outside `??` and a `!= none` branch (RFC-0065 §2).
    NoneNotHandled {
        /// Source range of the read.
        span: Span,
        /// The name read, or what gave the value where it has none.
        name: String,
        /// Whether the value is what a call or a lookup gave, which no test of
        /// a name rules out.
        computed: bool,
    },
    /// A view provides one context twice (RFC-0065 §1).
    DuplicateProvide {
        /// Source range of the second `provide`.
        span: Span,
        /// The context.
        name: String,
    },
    /// `provide`, or `inject`, of a name that is no context (RFC-0065 §1).
    UnknownContext {
        /// Source range of the name.
        span: Span,
        /// The name as written.
        name: String,
        /// The closest context the program declares, if any.
        hint: Option<String>,
    },
    /// `provide` of a `store`, which has the one instance the program has.
    StoreProvided {
        /// Source range of the `provide`.
        span: Span,
        /// The store.
        name: String,
    },
    /// A type was written that is not built in and that nothing in the
    /// program declares: `Qux`, or `Map<Str, Int>`.
    UnknownType {
        /// Source range of the type's name.
        span: Span,
        /// The name as written.
        name: String,
        /// The closest type there is, if any.
        hint: Option<String>,
    },
    /// A context field with no default: every field has one, so an `inject`
    /// with no provider above has something to read (RFC-0065 §1).
    ContextFieldNeedsDefault {
        /// Source range of the field.
        span: Span,
        /// The context.
        context: String,
        /// The field.
        name: String,
    },
    /// `provide` written somewhere other than the top of a view's body
    /// (RFC-0065 §1): it gives values to everything the view draws, so it
    /// cannot depend on a `when` or a `for`.
    MisplacedProvide {
        /// Source range of the `provide`.
        span: Span,
        /// The context.
        name: String,
    },
    /// An optional parameter (`T?`) with a default that is not `none`, or
    /// `= none` on a parameter that is not optional (RFC-0065 §2).
    BadOptionalDefault {
        /// Source range of the parameter.
        span: Span,
        /// The parameter.
        name: String,
        /// `= none` was written without the `?`.
        none_needs_question: bool,
    },
    /// A context field of a type a context cannot hold: a `Slot` (RFC-0065 §1).
    BadContextField {
        /// Source range of the field.
        span: Span,
        /// The context.
        context: String,
        /// The field.
        name: String,
    },
    /// A `preview` whose body is not exactly one view call, after its
    /// `answer` clauses (RFC-0077 §7).
    PreviewCallCount {
        /// Source range of the preview's body.
        span: Span,
        /// How many calls it has.
        found: usize,
    },
    /// A preview named with an empty text, or with `{ }` in its name: the
    /// name is an address `byard shot --preview` is given, so it is plain
    /// text.
    InvalidPreviewName {
        /// Source range of the name.
        span: Span,
    },
    /// Two previews of one view with one name (RFC-0077 §7): an address,
    /// `View/name`, picks one preview.
    DuplicatePreview {
        /// Source range of the second preview's name.
        span: Span,
        /// The address they share.
        address: String,
        /// Where the first one's name is.
        first: Span,
    },
    /// An attribute a preview does not take: it takes `size` and `scheme`.
    UnknownPreviewAttribute {
        /// Source range of the attribute.
        span: Span,
        /// The attribute written.
        name: String,
        /// The closest one a preview takes, if any.
        hint: Option<String>,
    },
    /// A preview attribute whose value is not of the form it takes.
    InvalidPreviewAttribute {
        /// Source range of the attribute.
        span: Span,
        /// The attribute.
        name: String,
        /// What it takes, as a person would write it.
        expected: String,
    },
    /// An `answer` pattern that is neither `_` nor a literal.
    InvalidAnswerPattern {
        /// Source range of the pattern.
        span: Span,
    },
    /// An `answer` for a controller nothing in the program injects, and that
    /// is not one of the framework's capabilities.
    UnknownAnswerController {
        /// Source range of `Controller.method`.
        span: Span,
        /// The controller named.
        name: String,
        /// The closest controller the program has, if any.
        hint: Option<String>,
    },
    /// An `answer` for a method the controller does not have, where its
    /// methods are known (a capability's).
    UnknownAnswerMethod {
        /// Source range of `Controller.method`.
        span: Span,
        /// The controller.
        controller: String,
        /// The method named.
        method: String,
        /// The closest method it has, if any.
        hint: Option<String>,
    },
}

/// What a control's `bind:` was given in place of a `var`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BindTarget {
    /// A parameter of the view: a copy of what the caller passed.
    Parameter,
    /// A `let`: computed, never written.
    Let,
    /// A number, text or list written in place.
    Literal,
    /// Anything else that is not a `var`: a loop variable, a lambda parameter,
    /// the value an event hands over.
    Other,
    /// An expression, or a field of one: `a + b`, `row.done`.
    Expression,
}

/// What is wrong with the declaration of a binding parameter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BindingProblem {
    /// It has no type.
    NoType,
    /// Its type is `Fn(...)`.
    Callback,
    /// A parameter named `bind`.
    Reserved,
    /// A `bind` on something that is not a view's parameter (a `fn`'s).
    NotAView,
}

impl CompileError {
    /// The source span this error points at.
    #[must_use]
    pub fn span(&self) -> Span {
        match self {
            Self::ControllerWarning { diagnostic } => diagnostic.span(),
            Self::UnknownErrorKind { span, .. }
            | Self::UnexpectedChar { span }
            | Self::DuplicateShortcut { span, .. }
            | Self::PreviewCallCount { span, .. }
            | Self::InvalidPreviewName { span }
            | Self::DuplicatePreview { span, .. }
            | Self::UnknownPreviewAttribute { span, .. }
            | Self::InvalidPreviewAttribute { span, .. }
            | Self::InvalidAnswerPattern { span }
            | Self::UnknownAnswerController { span, .. }
            | Self::UnknownAnswerMethod { span, .. }
            | Self::MisplacedMenuBar { span }
            | Self::DuplicateMenuBar { span, .. }
            | Self::MenuOutsideMenuBar { span }
            | Self::MenuItemOutsideMenu { span, .. }
            | Self::PopupNeedsAnchor { span }
            | Self::UnexpectedToken { span, .. }
            | Self::StringNestingTooDeep { span }
            | Self::NestingTooDeep { span }
            | Self::UnterminatedString { span }
            | Self::UnterminatedComment { span }
            | Self::MissingAnnotation { span, .. }
            | Self::CannotInfer { span }
            | Self::TextUsedAsType { span }
            | Self::UnresolvedInject { span, .. }
            | Self::UnknownControllerMethod { span, .. }
            | Self::ControllerCallFailed { span, .. }
            | Self::NotAStream { span, .. }
            | Self::StreamNeedsEach { span, .. }
            | Self::ArmWithoutController { span, .. }
            | Self::NonDataControllerArg { span, .. }
            | Self::UnknownCommand { span, .. }
            | Self::NeverNone { span, .. }
            | Self::NotACommandTarget { span, .. }
            | Self::CommandArgumentTypeMismatch { span, .. }
            | Self::NonDataCommandArg { span, .. }
            | Self::PlatformCommandHasNoReply { span, .. }
            | Self::NonDataViewProp { span, .. }
            | Self::PathMustStartWithMove { span }
            | Self::EffectInPureContext { span, .. }
            | Self::ClockOutsideAction { span, .. }
            | Self::DiscardedControllerReply { span }
            | Self::UncheckableInject { span, .. }
            | Self::ServiceNotDeclared { span, .. }
            | Self::ServiceNameTaken { span, .. }
            | Self::ReservedControllerName { span, .. }
            | Self::NotAssignable { span }
            | Self::UnknownThemeToken { span, .. }
            | Self::UnknownView { span, .. }
            | Self::UnknownAttribute { span, .. }
            | Self::UnknownShortcutKey { span, .. }
            | Self::ReservedShortcut { span, .. }
            | Self::ShortcutShadowedByTextEditing { span, .. }
            | Self::KeyNeedsFocus { span, .. }
            | Self::A11yNeedsRole { span, .. }
            | Self::AutofocusNeedsFocus { span, .. }
            | Self::AttributeNeedsRole { span, .. }
            | Self::DuplicateStateBlock { span, .. }
            | Self::AnchorToText { span, .. }
            | Self::ForKeyNotComparable { span, .. }
            | Self::KeyInCanvasFor { span, .. }
            | Self::MisplacedSurface { span, .. }
            | Self::ContentOutsideSurface { span, .. }
            | Self::OpeningSizeIsStatic { span, .. }
            | Self::SurfaceForNeedsKey { span, .. }
            | Self::ExclusiveNeedsEdge { span, .. }
            | Self::SizeOnStretchedAxis { span, .. }
            | Self::PanelTakesNoKeys { span, .. }
            | Self::PlatformViewApproximated { span, .. }
            | Self::RecreatesSurface { span, .. }
            | Self::DuplicateForKey { span, .. }
            | Self::EventHasNoValue { span, .. }
            | Self::WrongAttributeSeparator { span, .. }
            | Self::ArityMismatch { span, .. }
            | Self::AttributeTypeMismatch { span, .. }
            | Self::UnexpectedChildren { span, .. }
            | Self::LabelAttributeWithoutLabel { span, .. }
            | Self::ShapeOutsideCanvas { span, .. }
            | Self::InvalidGridTemplate { span, .. }
            | Self::MisplacedNavCase { span, .. }
            | Self::NavCaseRequired { span, .. }
            | Self::InvalidRoutePattern { span, .. }
            | Self::UnmatchedRoute { span, .. }
            | Self::UnknownAnchor { span, .. }
            | Self::UnknownFontFamily { span, .. }
            | Self::VariationWeightConflict { span }
            | Self::IconNameNotStatic { span, .. }
            | Self::UnknownBreakpoint { span, .. }
            | Self::MisplacedAnchorTail { span, .. }
            | Self::UnknownShapeCommand { span, .. }
            | Self::UnknownShapeParam { span, .. }
            | Self::MissingShapeParam { span, .. }
            | Self::CanvasMissingSize { span }
            | Self::TooManyGroupMembers { span, .. }
            | Self::ConflictingGroupMode { span }
            | Self::ConflictingGradients { span }
            | Self::MorphPathMismatch { span, .. }
            | Self::MorphMemberKind { span, .. }
            | Self::MorphSubpathMismatch { span, .. }
            | Self::StrokeInFusionGroup { span, .. }
            | Self::DashOnFusedStroke { span }
            | Self::NotAnimatable { span, .. }
            | Self::GradientShapeMismatch { span, .. }
            | Self::DuplicateMeasure { span, .. }
            | Self::MeasureFeedback { span, .. }
            | Self::PathStrokeUnsupported { span }
            | Self::DynamicStyleForbidden { span }
            | Self::ConflictingSpacingField { span, .. }
            | Self::InvalidAttributeCombination { span, .. }
            | Self::ViewArityMismatch { span, .. }
            | Self::UnknownParam { span, .. }
            | Self::MissingParam { span, .. }
            | Self::MissingRecordField { span, .. }
            | Self::IntOverflow { span, .. }
            | Self::ReadOfNothing { span, .. }
            | Self::DuplicateParam { span, .. }
            | Self::ViewCallAction { span, .. }
            | Self::IntrinsicShadowed { span, .. }
            | Self::ImportShadowsBuiltin { span, .. }
            | Self::RecursiveView { span, .. }
            | Self::ViewExpansionLimit { span, .. }
            | Self::UnknownAnimation { span, .. }
            | Self::LayoutPropNotAnimatable { span, .. }
            | Self::TooManyKeyframes { span, .. }
            | Self::InvalidAnimation { span, .. }
            | Self::NotAStyle { span }
            | Self::UnknownStyleState { span, .. }
            | Self::DisabledStateNeverMet { span, .. }
            | Self::ImportAfterView { span }
            | Self::UnknownPackage { span, .. }
            | Self::UnknownImportSymbol { span, .. }
            | Self::NameCollision { span, .. }
            | Self::PackageCycle { span, .. }
            | Self::DuplicateViewName { span, .. }
            | Self::DuplicateFunction { span, .. }
            | Self::ImpureFunction { span, .. }
            | Self::RecursiveFunction { span, .. }
            | Self::Project { span, .. }
            | Self::SvgUnsupportedFeatures { span }
            | Self::SvgTooComplexForMssdf { span, .. }
            | Self::VectorAssetNotStatic { span }
            | Self::CallbackArityMismatch { span, .. }
            | Self::CallbackNotInvocable { span, .. }
            | Self::CallbackTypeMismatch { span, .. }
            | Self::BindNotAVar { span, .. }
            | Self::BindArgMismatch { span, .. }
            | Self::BindNeedsName { span, .. }
            | Self::BindOutsideViewCall { span, .. }
            | Self::BadBindingParam { span, .. }
            | Self::BadContextField { span, .. }
            | Self::NoneNotHandled { span, .. }
            | Self::DuplicateProvide { span, .. }
            | Self::UnknownContext { span, .. }
            | Self::StoreProvided { span, .. }
            | Self::UnknownType { span, .. }
            | Self::ContextFieldNeedsDefault { span, .. }
            | Self::MisplacedProvide { span, .. }
            | Self::BadOptionalDefault { span, .. }
            | Self::SlotArgument { span, .. }
            | Self::NoneNeedsOptional { span, .. }
            | Self::NoneForValue { span, .. }
            | Self::BlockFitsNeither { span, .. }
            | Self::LayoutInStateBlock { span, .. }
            | Self::LetInElementBody { span, .. }
            | Self::UnknownStateTarget { span, .. }
            | Self::ArgumentTypeMismatch { span, .. }
            | Self::KeywordAsName { span, .. }
            | Self::MixedTernaryPrecedence { span, .. }
            | Self::TypeMismatch { span, .. }
            | Self::PredicateNotBool { span }
            | Self::EffectInPureLambda { span }
            | Self::UnknownMethod { span, .. }
            | Self::MethodNotCalled { span, .. }
            | Self::UnknownName { span, .. }
            | Self::DuplicateRecordType { span, .. }
            | Self::ReservedTypeName { span, .. }
            | Self::TypeArgumentCount { span, .. }
            | Self::PrivateName { span, .. }
            | Self::DuplicateConstant { span, .. }
            | Self::DuplicateEnum { span, .. }
            | Self::DuplicateEnumCase { span, .. }
            | Self::ConstantCycle { span, .. }
            | Self::ImpureConstant { span, .. }
            | Self::ConstantTypeMismatch { span, .. }
            | Self::UnknownEnumCase { span, .. }
            | Self::EnumShorthand { span, .. }
            | Self::UnknownField { span, .. }
            | Self::DuplicateField { span, .. }
            | Self::DuplicateAttribute { span, .. }
            | Self::NonExhaustive { span, .. }
            | Self::DivisionByZero { span, .. }
            | Self::IndexOutOfRange { span, .. }
            | Self::UnusedVariable { span, .. }
            | Self::UnusedParam { span, .. }
            | Self::UnusedView { span, .. }
            | Self::UntypedReply { span, .. }
            | Self::ShapeMismatch { span, .. } => *span,
        }
    }

    /// Shifts this error's span by `delta` bytes (may be negative), used by
    /// the module resolver to rebase per-file spans into the program-wide
    /// source map and back (RFC-0008).
    #[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
    pub fn shift_span(&mut self, delta: i64) {
        match self {
            Self::ControllerWarning { diagnostic } => diagnostic.shift_span(delta),
            Self::DuplicateShortcut { span, first, .. }
            | Self::DuplicatePreview { span, first, .. }
            | Self::DuplicateMenuBar { span, first } => {
                for s in [span, first] {
                    s.start = (i64::from(s.start) + delta).max(0) as u32;
                    s.end = (i64::from(s.end) + delta).max(0) as u32;
                }
            }
            Self::UnknownErrorKind { span, .. }
            | Self::UnexpectedChar { span }
            | Self::UnexpectedToken { span, .. }
            | Self::StringNestingTooDeep { span }
            | Self::NestingTooDeep { span }
            | Self::UnterminatedString { span }
            | Self::UnterminatedComment { span }
            | Self::MissingAnnotation { span, .. }
            | Self::CannotInfer { span }
            | Self::TextUsedAsType { span }
            | Self::UnresolvedInject { span, .. }
            | Self::UnknownControllerMethod { span, .. }
            | Self::ControllerCallFailed { span, .. }
            | Self::NotAStream { span, .. }
            | Self::StreamNeedsEach { span, .. }
            | Self::ArmWithoutController { span, .. }
            | Self::NonDataControllerArg { span, .. }
            | Self::UnknownCommand { span, .. }
            | Self::NeverNone { span, .. }
            | Self::NotACommandTarget { span, .. }
            | Self::CommandArgumentTypeMismatch { span, .. }
            | Self::NonDataCommandArg { span, .. }
            | Self::PlatformCommandHasNoReply { span, .. }
            | Self::NonDataViewProp { span, .. }
            | Self::PathMustStartWithMove { span }
            | Self::EffectInPureContext { span, .. }
            | Self::ClockOutsideAction { span, .. }
            | Self::DiscardedControllerReply { span }
            | Self::UncheckableInject { span, .. }
            | Self::ServiceNotDeclared { span, .. }
            | Self::ServiceNameTaken { span, .. }
            | Self::ReservedControllerName { span, .. }
            | Self::NotAssignable { span }
            | Self::UnknownThemeToken { span, .. }
            | Self::UnknownView { span, .. }
            | Self::UnknownAttribute { span, .. }
            | Self::UnknownShortcutKey { span, .. }
            | Self::ReservedShortcut { span, .. }
            | Self::ShortcutShadowedByTextEditing { span, .. }
            | Self::KeyNeedsFocus { span, .. }
            | Self::A11yNeedsRole { span, .. }
            | Self::AutofocusNeedsFocus { span, .. }
            | Self::AttributeNeedsRole { span, .. }
            | Self::DuplicateStateBlock { span, .. }
            | Self::AnchorToText { span, .. }
            | Self::ForKeyNotComparable { span, .. }
            | Self::KeyInCanvasFor { span, .. }
            | Self::MisplacedSurface { span, .. }
            | Self::ContentOutsideSurface { span, .. }
            | Self::OpeningSizeIsStatic { span, .. }
            | Self::SurfaceForNeedsKey { span, .. }
            | Self::ExclusiveNeedsEdge { span, .. }
            | Self::SizeOnStretchedAxis { span, .. }
            | Self::PanelTakesNoKeys { span, .. }
            | Self::PlatformViewApproximated { span, .. }
            | Self::RecreatesSurface { span, .. }
            | Self::DuplicateForKey { span, .. }
            | Self::EventHasNoValue { span, .. }
            | Self::WrongAttributeSeparator { span, .. }
            | Self::ArityMismatch { span, .. }
            | Self::AttributeTypeMismatch { span, .. }
            | Self::UnexpectedChildren { span, .. }
            | Self::LabelAttributeWithoutLabel { span, .. }
            | Self::ShapeOutsideCanvas { span, .. }
            | Self::InvalidGridTemplate { span, .. }
            | Self::MisplacedNavCase { span, .. }
            | Self::NavCaseRequired { span, .. }
            | Self::InvalidRoutePattern { span, .. }
            | Self::UnmatchedRoute { span, .. }
            | Self::UnknownAnchor { span, .. }
            | Self::UnknownFontFamily { span, .. }
            | Self::VariationWeightConflict { span }
            | Self::IconNameNotStatic { span, .. }
            | Self::UnknownBreakpoint { span, .. }
            | Self::MisplacedAnchorTail { span, .. }
            | Self::UnknownShapeCommand { span, .. }
            | Self::UnknownShapeParam { span, .. }
            | Self::MissingShapeParam { span, .. }
            | Self::CanvasMissingSize { span }
            | Self::TooManyGroupMembers { span, .. }
            | Self::ConflictingGroupMode { span }
            | Self::ConflictingGradients { span }
            | Self::MorphPathMismatch { span, .. }
            | Self::MorphMemberKind { span, .. }
            | Self::MorphSubpathMismatch { span, .. }
            | Self::StrokeInFusionGroup { span, .. }
            | Self::DashOnFusedStroke { span }
            | Self::NotAnimatable { span, .. }
            | Self::GradientShapeMismatch { span, .. }
            | Self::DuplicateMeasure { span, .. }
            | Self::MeasureFeedback { span, .. }
            | Self::PathStrokeUnsupported { span }
            | Self::DynamicStyleForbidden { span }
            | Self::ConflictingSpacingField { span, .. }
            | Self::InvalidAttributeCombination { span, .. }
            | Self::ViewArityMismatch { span, .. }
            | Self::UnknownParam { span, .. }
            | Self::MissingParam { span, .. }
            | Self::MissingRecordField { span, .. }
            | Self::IntOverflow { span, .. }
            | Self::ReadOfNothing { span, .. }
            | Self::DuplicateParam { span, .. }
            | Self::ViewCallAction { span, .. }
            | Self::IntrinsicShadowed { span, .. }
            | Self::ImportShadowsBuiltin { span, .. }
            | Self::RecursiveView { span, .. }
            | Self::ViewExpansionLimit { span, .. }
            | Self::UnknownAnimation { span, .. }
            | Self::LayoutPropNotAnimatable { span, .. }
            | Self::TooManyKeyframes { span, .. }
            | Self::InvalidAnimation { span, .. }
            | Self::NotAStyle { span }
            | Self::UnknownStyleState { span, .. }
            | Self::DisabledStateNeverMet { span, .. }
            | Self::ImportAfterView { span }
            | Self::UnknownPackage { span, .. }
            | Self::UnknownImportSymbol { span, .. }
            | Self::NameCollision { span, .. }
            | Self::PackageCycle { span, .. }
            | Self::DuplicateViewName { span, .. }
            | Self::DuplicateFunction { span, .. }
            | Self::ImpureFunction { span, .. }
            | Self::RecursiveFunction { span, .. }
            | Self::Project { span, .. }
            | Self::SvgUnsupportedFeatures { span }
            | Self::SvgTooComplexForMssdf { span, .. }
            | Self::VectorAssetNotStatic { span }
            | Self::CallbackArityMismatch { span, .. }
            | Self::CallbackNotInvocable { span, .. }
            | Self::CallbackTypeMismatch { span, .. }
            | Self::BindNotAVar { span, .. }
            | Self::BindArgMismatch { span, .. }
            | Self::BindNeedsName { span, .. }
            | Self::BindOutsideViewCall { span, .. }
            | Self::BadBindingParam { span, .. }
            | Self::BadContextField { span, .. }
            | Self::NoneNotHandled { span, .. }
            | Self::DuplicateProvide { span, .. }
            | Self::UnknownContext { span, .. }
            | Self::StoreProvided { span, .. }
            | Self::UnknownType { span, .. }
            | Self::ContextFieldNeedsDefault { span, .. }
            | Self::MisplacedProvide { span, .. }
            | Self::BadOptionalDefault { span, .. }
            | Self::SlotArgument { span, .. }
            | Self::NoneNeedsOptional { span, .. }
            | Self::NoneForValue { span, .. }
            | Self::BlockFitsNeither { span, .. }
            | Self::LayoutInStateBlock { span, .. }
            | Self::LetInElementBody { span, .. }
            | Self::UnknownStateTarget { span, .. }
            | Self::ArgumentTypeMismatch { span, .. }
            | Self::KeywordAsName { span, .. }
            | Self::MixedTernaryPrecedence { span, .. }
            | Self::TypeMismatch { span, .. }
            | Self::PredicateNotBool { span }
            | Self::EffectInPureLambda { span }
            | Self::UnknownMethod { span, .. }
            | Self::MethodNotCalled { span, .. }
            | Self::UnknownName { span, .. }
            | Self::DuplicateRecordType { span, .. }
            | Self::ReservedTypeName { span, .. }
            | Self::TypeArgumentCount { span, .. }
            | Self::PrivateName { span, .. }
            | Self::DuplicateConstant { span, .. }
            | Self::DuplicateEnum { span, .. }
            | Self::DuplicateEnumCase { span, .. }
            | Self::ConstantCycle { span, .. }
            | Self::ImpureConstant { span, .. }
            | Self::ConstantTypeMismatch { span, .. }
            | Self::UnknownEnumCase { span, .. }
            | Self::EnumShorthand { span, .. }
            | Self::UnknownField { span, .. }
            | Self::DuplicateField { span, .. }
            | Self::DuplicateAttribute { span, .. }
            | Self::NonExhaustive { span, .. }
            | Self::DivisionByZero { span, .. }
            | Self::IndexOutOfRange { span, .. }
            | Self::UnusedVariable { span, .. }
            | Self::UnusedParam { span, .. }
            | Self::UnusedView { span, .. }
            | Self::UntypedReply { span, .. }
            | Self::ShapeMismatch { span, .. }
            | Self::MisplacedMenuBar { span }
            | Self::MenuOutsideMenuBar { span }
            | Self::MenuItemOutsideMenu { span, .. }
            | Self::PreviewCallCount { span, .. }
            | Self::InvalidPreviewName { span }
            | Self::UnknownPreviewAttribute { span, .. }
            | Self::InvalidPreviewAttribute { span, .. }
            | Self::InvalidAnswerPattern { span }
            | Self::UnknownAnswerController { span, .. }
            | Self::UnknownAnswerMethod { span, .. }
            | Self::PopupNeedsAnchor { span } => {
                span.start = (i64::from(span.start) + delta).max(0) as u32;
                span.end = (i64::from(span.end) + delta).max(0) as u32;
            }
        }
    }

    /// True for [`Self::NestingTooDeep`], which a file reports once.
    #[must_use]
    pub fn is_too_deep(&self) -> bool {
        matches!(self, Self::NestingTooDeep { .. })
    }

    /// A short, stable slug naming this error class, used for the rustc-style
    /// `error[kind]:` prefix in `byard check` output (RFC-0006 §5, C7).
    #[must_use]
    pub fn kind(&self) -> &'static str {
        match self {
            Self::ControllerWarning { diagnostic } => diagnostic.kind(),
            Self::UnknownErrorKind { .. } => "UnknownErrorKind",
            Self::UnexpectedChar { .. } => "UnexpectedChar",
            Self::UnexpectedToken { .. } => "UnexpectedToken",
            Self::StringNestingTooDeep { .. } => "StringNestingTooDeep",
            Self::NestingTooDeep { .. } => "NestingTooDeep",
            Self::UnterminatedString { .. } => "UnterminatedString",
            Self::UnterminatedComment { .. } => "UnterminatedComment",
            Self::MissingAnnotation { .. } => "MissingAnnotation",
            Self::CannotInfer { .. } => "CannotInfer",
            Self::TextUsedAsType { .. } => "TextUsedAsType",
            Self::UnresolvedInject { .. } => "UnresolvedInject",
            Self::UnknownControllerMethod { .. } => "UnknownControllerMethod",
            Self::ControllerCallFailed { .. } => "ControllerCallFailed",
            Self::NotAStream { .. } => "NotAStream",
            Self::StreamNeedsEach { .. } => "StreamNeedsEach",
            Self::ArmWithoutController { .. } => "ArmWithoutController",
            Self::NonDataControllerArg { .. } => "NonDataControllerArg",
            Self::UnknownCommand { .. } => "UnknownCommand",
            Self::NeverNone { .. } => "NeverNone",
            Self::NotACommandTarget { .. } => "NotACommandTarget",
            Self::CommandArgumentTypeMismatch { .. } => "CommandArgumentTypeMismatch",
            Self::NonDataCommandArg { .. } => "NonDataCommandArg",
            Self::PlatformCommandHasNoReply { .. } => "PlatformCommandHasNoReply",
            Self::NonDataViewProp { .. } => "NonDataViewProp",
            Self::PathMustStartWithMove { .. } => "PathMustStartWithMove",
            Self::EffectInPureContext { .. } => "EffectInPureContext",
            Self::ClockOutsideAction { .. } => "ClockOutsideAction",
            Self::DiscardedControllerReply { .. } => "DiscardedControllerReply",
            Self::UncheckableInject { .. } => "UncheckableInject",
            Self::ServiceNotDeclared { .. } => "ServiceNotDeclared",
            Self::ServiceNameTaken { .. } => "ServiceNameTaken",
            Self::ReservedControllerName { .. } => "ReservedControllerName",
            Self::NotAssignable { .. } => "NotAssignable",
            Self::UnknownThemeToken { .. } => "UnknownThemeToken",
            Self::UnknownView { .. } => "UnknownView",
            Self::UnknownAttribute { .. } => "UnknownAttribute",
            Self::UnknownShortcutKey { .. } => "UnknownShortcutKey",
            Self::ReservedShortcut { .. } => "ReservedShortcut",
            Self::DuplicateShortcut { .. } => "DuplicateShortcut",
            Self::PreviewCallCount { .. } => "PreviewCallCount",
            Self::InvalidPreviewName { .. } => "InvalidPreviewName",
            Self::DuplicatePreview { .. } => "DuplicatePreview",
            Self::UnknownPreviewAttribute { .. } => "UnknownPreviewAttribute",
            Self::InvalidPreviewAttribute { .. } => "InvalidPreviewAttribute",
            Self::InvalidAnswerPattern { .. } => "InvalidAnswerPattern",
            Self::UnknownAnswerController { .. } => "UnknownAnswerController",
            Self::UnknownAnswerMethod { .. } => "UnknownAnswerMethod",
            Self::ShortcutShadowedByTextEditing { .. } => "ShortcutShadowedByTextEditing",
            Self::MisplacedMenuBar { .. } => "MisplacedMenuBar",
            Self::DuplicateMenuBar { .. } => "DuplicateMenuBar",
            Self::MenuOutsideMenuBar { .. } => "MenuOutsideMenuBar",
            Self::MenuItemOutsideMenu { .. } => "MenuItemOutsideMenu",
            Self::PopupNeedsAnchor { .. } => "PopupNeedsAnchor",
            Self::KeyNeedsFocus { .. } => "KeyNeedsFocus",
            Self::A11yNeedsRole { .. } => "A11yNeedsRole",
            Self::AutofocusNeedsFocus { .. } => "AutofocusNeedsFocus",
            Self::AttributeNeedsRole { .. } => "AttributeNeedsRole",
            Self::DuplicateStateBlock { .. } => "DuplicateStateBlock",
            Self::AnchorToText { .. } => "AnchorToText",
            Self::ForKeyNotComparable { .. } => "ForKeyNotComparable",
            Self::DuplicateForKey { .. } => "DuplicateForKey",
            Self::KeyInCanvasFor { .. } => "KeyInCanvasFor",
            Self::MisplacedSurface { .. } => "MisplacedSurface",
            Self::ContentOutsideSurface { .. } => "ContentOutsideSurface",
            Self::OpeningSizeIsStatic { .. } => "OpeningSizeIsStatic",
            Self::SurfaceForNeedsKey { .. } => "SurfaceForNeedsKey",
            Self::ExclusiveNeedsEdge { .. } => "ExclusiveNeedsEdge",
            Self::SizeOnStretchedAxis { .. } => "SizeOnStretchedAxis",
            Self::PanelTakesNoKeys { .. } => "PanelTakesNoKeys",
            Self::RecreatesSurface { .. } => "RecreatesSurface",
            Self::PlatformViewApproximated { .. } => "PlatformViewApproximated",
            Self::EventHasNoValue { .. } => "EventHasNoValue",
            Self::WrongAttributeSeparator { .. } => "WrongAttributeSeparator",
            Self::ArityMismatch { .. } => "ArityMismatch",
            Self::AttributeTypeMismatch { .. } => "AttributeTypeMismatch",
            Self::UnexpectedChildren { .. } => "UnexpectedChildren",
            Self::LabelAttributeWithoutLabel { .. } => "LabelAttributeWithoutLabel",
            Self::ShapeOutsideCanvas { .. } => "ShapeOutsideCanvas",
            Self::InvalidGridTemplate { .. } => "InvalidGridTemplate",
            Self::MisplacedNavCase { .. } => "MisplacedNavCase",
            Self::NavCaseRequired { .. } => "NavCaseRequired",
            Self::InvalidRoutePattern { .. } => "InvalidRoutePattern",
            Self::UnmatchedRoute { .. } => "UnmatchedRoute",
            Self::UnknownAnchor { .. } => "UnknownAnchor",
            Self::UnknownFontFamily { .. } => "UnknownFontFamily",
            Self::VariationWeightConflict { .. } => "VariationWeightConflict",
            Self::IconNameNotStatic { .. } => "IconNameNotStatic",
            Self::UnknownBreakpoint { .. } => "UnknownBreakpoint",
            Self::MisplacedAnchorTail { .. } => "MisplacedAnchorTail",
            Self::UnknownShapeCommand { .. } => "UnknownShapeCommand",
            Self::UnknownShapeParam { .. } => "UnknownShapeParam",
            Self::MissingShapeParam { .. } => "MissingShapeParam",
            Self::CanvasMissingSize { .. } => "CanvasMissingSize",
            Self::TooManyGroupMembers { .. } => "TooManyGroupMembers",
            Self::ConflictingGroupMode { .. } => "ConflictingGroupMode",
            Self::ConflictingGradients { .. } => "ConflictingGradients",
            Self::MorphPathMismatch { .. } => "MorphPathMismatch",
            Self::MorphMemberKind { .. } => "MorphMemberKind",
            Self::MorphSubpathMismatch { .. } => "MorphSubpathMismatch",
            Self::StrokeInFusionGroup { .. } => "StrokeInFusionGroup",
            Self::DashOnFusedStroke { .. } => "DashOnFusedStroke",
            Self::NotAnimatable { .. } => "NotAnimatable",
            Self::GradientShapeMismatch { .. } => "GradientShapeMismatch",
            Self::DuplicateMeasure { .. } => "DuplicateMeasure",
            Self::MeasureFeedback { .. } => "MeasureFeedback",
            Self::PathStrokeUnsupported { .. } => "PathStrokeUnsupported",
            Self::DynamicStyleForbidden { .. } => "DynamicStyleForbidden",
            Self::ConflictingSpacingField { .. } => "ConflictingSpacingField",
            Self::InvalidAttributeCombination { .. } => "InvalidAttributeCombination",
            Self::ViewArityMismatch { .. } => "ViewArityMismatch",
            Self::UnknownParam { .. } => "UnknownParam",
            Self::MissingParam { .. } => "MissingParam",
            Self::MissingRecordField { .. } => "MissingRecordField",
            Self::IntOverflow { .. } => "IntOverflow",
            Self::ReadOfNothing { .. } => "ReadOfNothing",
            Self::DuplicateParam { .. } => "DuplicateParam",
            Self::ViewCallAction { .. } => "ViewCallAction",
            Self::IntrinsicShadowed { .. } => "IntrinsicShadowed",
            Self::ImportShadowsBuiltin { .. } => "ImportShadowsBuiltin",
            Self::RecursiveView { .. } => "RecursiveView",
            Self::ViewExpansionLimit { .. } => "ViewExpansionLimit",
            Self::UnknownAnimation { .. } => "UnknownAnimation",
            Self::LayoutPropNotAnimatable { .. } => "LayoutPropNotAnimatable",
            Self::TooManyKeyframes { .. } => "TooManyKeyframes",
            Self::InvalidAnimation { .. } => "InvalidAnimation",
            Self::NotAStyle { .. } => "NotAStyle",
            Self::UnknownStyleState { .. } => "UnknownStyleState",
            Self::DisabledStateNeverMet { .. } => "DisabledStateNeverMet",
            Self::ImportAfterView { .. } => "ImportAfterView",
            Self::UnknownPackage { .. } => "UnknownPackage",
            Self::UnknownImportSymbol { .. } => "UnknownImportSymbol",
            Self::NameCollision { .. } => "NameCollision",
            Self::PackageCycle { .. } => "PackageCycle",
            Self::DuplicateViewName { .. } => "DuplicateViewName",
            Self::DuplicateFunction { .. } => "DuplicateFunction",
            Self::ImpureFunction { .. } => "ImpureFunction",
            Self::RecursiveFunction { .. } => "RecursiveFunction",
            Self::Project { .. } => "Project",
            Self::SvgUnsupportedFeatures { .. } => "SvgUnsupportedFeatures",
            Self::SvgTooComplexForMssdf { .. } => "SvgTooComplexForMssdf",
            Self::VectorAssetNotStatic { .. } => "VectorAssetNotStatic",
            Self::CallbackArityMismatch { .. } => "CallbackArityMismatch",
            Self::CallbackNotInvocable { .. } => "CallbackNotInvocable",
            Self::CallbackTypeMismatch { .. } => "CallbackTypeMismatch",
            Self::BindNotAVar { .. } => "BindNotAVar",
            Self::BindArgMismatch { .. } => "BindArgMismatch",
            Self::BindNeedsName { .. } => "BindNeedsName",
            Self::BindOutsideViewCall { .. } => "BindOutsideViewCall",
            Self::BadBindingParam { .. } => "BadBindingParam",
            Self::BadContextField { .. } => "BadContextField",
            Self::NoneNotHandled { .. } => "NoneNotHandled",
            Self::DuplicateProvide { .. } => "DuplicateProvide",
            Self::UnknownContext { .. } => "UnknownContext",
            Self::StoreProvided { .. } => "StoreProvided",
            Self::DuplicateField { .. } => "DuplicateField",
            Self::UnknownType { .. } => "UnknownType",
            Self::ContextFieldNeedsDefault { .. } => "ContextFieldNeedsDefault",
            Self::MisplacedProvide { .. } => "MisplacedProvide",
            Self::BadOptionalDefault { .. } => "BadOptionalDefault",
            Self::SlotArgument { .. } => "SlotArgument",
            Self::NoneNeedsOptional { .. } => "NoneNeedsOptional",
            Self::NoneForValue { .. } => "NoneForValue",
            Self::BlockFitsNeither { .. } => "BlockFitsNeither",
            Self::LayoutInStateBlock { .. } => "LayoutInStateBlock",
            Self::LetInElementBody { .. } => "LetInElementBody",
            Self::UnknownStateTarget { .. } => "UnknownStateTarget",
            Self::ArgumentTypeMismatch { .. } => "ArgumentTypeMismatch",
            Self::KeywordAsName { .. } => "KeywordAsName",
            Self::MixedTernaryPrecedence { .. } => "MixedTernaryPrecedence",
            Self::TypeMismatch { .. } => "TypeMismatch",
            Self::PredicateNotBool { .. } => "PredicateNotBool",
            Self::EffectInPureLambda { .. } => "EffectInPureLambda",
            Self::UnknownMethod { .. } => "UnknownMethod",
            Self::MethodNotCalled { .. } => "MethodNotCalled",
            Self::UnknownName { .. } => "UnknownName",
            Self::DuplicateRecordType { .. } => "DuplicateRecordType",
            Self::ReservedTypeName { .. } => "ReservedTypeName",
            Self::TypeArgumentCount { .. } => "TypeArgumentCount",
            Self::PrivateName { .. } => "PrivateName",
            Self::DuplicateConstant { .. } => "DuplicateConstant",
            Self::DuplicateEnum { .. } => "DuplicateEnum",
            Self::DuplicateEnumCase { .. } => "DuplicateEnumCase",
            Self::ConstantCycle { .. } => "ConstantCycle",
            Self::ImpureConstant { .. } => "ImpureConstant",
            Self::ConstantTypeMismatch { .. } => "ConstantTypeMismatch",
            Self::UnknownEnumCase { .. } => "UnknownEnumCase",
            Self::EnumShorthand { .. } => "EnumShorthand",
            Self::ShapeMismatch { .. } => "ShapeMismatch",
            Self::UnknownField { .. } => "UnknownField",
            Self::DuplicateAttribute { .. } => "DuplicateAttribute",
            Self::NonExhaustive { .. } => "NonExhaustive",
            Self::DivisionByZero { .. } => "DivisionByZero",
            Self::IndexOutOfRange { .. } => "IndexOutOfRange",
            Self::UnusedVariable { .. } => "UnusedVariable",
            Self::UnusedParam { .. } => "UnusedParam",
            Self::UnusedView { .. } => "UnusedView",
            Self::UntypedReply { .. } => "UntypedReply",
        }
    }

    /// Whether this diagnostic is advisory rather than fatal.
    ///
    /// Byard's diagnostics have been uniformly fatal until now, and one of them
    /// should not be: RFC-0031 §Q5 asks for a *warning* on a per-member stroke
    /// inside a fusion group, because the shape still renders correctly and the
    /// property is merely inert. Failing a build over an inert attribute is
    /// disproportionate; saying nothing at all is how a developer spends an
    /// afternoon on an outline that was never going to appear.
    ///
    /// The default is `false`, so a diagnostic added without a thought about
    /// severity stays fatal, which is the safe direction.
    #[must_use]
    pub const fn is_warning(&self) -> bool {
        matches!(
            self,
            Self::StrokeInFusionGroup { .. }
                | Self::UnknownErrorKind { .. }
                | Self::ControllerWarning { .. }
                | Self::UncheckableInject { .. }
                | Self::MixedTernaryPrecedence { .. }
                | Self::IconNameNotStatic { .. }
                | Self::AnchorToText { .. }
                | Self::OpeningSizeIsStatic { .. }
                | Self::SurfaceForNeedsKey { .. }
                | Self::PanelTakesNoKeys { .. }
                | Self::PlatformViewApproximated { .. }
                | Self::SizeOnStretchedAxis { .. }
                | Self::RecreatesSurface { .. }
                | Self::DuplicateShortcut { .. }
                | Self::ShortcutShadowedByTextEditing { .. }
                | Self::NonExhaustive { chain: true, .. }
                | Self::DivisionByZero { .. }
                | Self::IndexOutOfRange { .. }
                | Self::IntOverflow { .. }
                | Self::ReadOfNothing { .. }
                | Self::UnusedVariable { .. }
                | Self::UnusedParam { .. }
                | Self::UnusedView { .. }
                | Self::UntypedReply { .. }
        )
    }

    /// The one-line headline for this error (no source context).
    #[must_use]
    pub fn headline(&self) -> String {
        match self {
            Self::ControllerWarning { diagnostic } => diagnostic.headline(),
            Self::UnknownErrorKind { name, .. } => {
                format!("this method has no error kind `{name}`")
            }
            Self::UnexpectedChar { .. } => "unexpected character".to_string(),
            Self::UnexpectedToken { expected, .. } => {
                format!("unexpected token, expected {expected}")
            }
            Self::StringNestingTooDeep { .. } => {
                "string interpolation nested deeper than 3 levels".to_string()
            }
            Self::NestingTooDeep { .. } => format!(
                "nested more than {} levels deep: move the inner part into a `let`, a `fn` or a view of its own",
                crate::parser::MAX_NESTING
            ),
            Self::UnterminatedString { .. } => "unterminated string literal".to_string(),
            Self::UnterminatedComment { .. } => {
                "this `/*` comment is never closed: end it with `*/`".to_string()
            }
            Self::MissingAnnotation { what, .. } => {
                format!("missing type annotation on {what}")
            }
            Self::CannotInfer { .. } => {
                "cannot infer a type; add an explicit annotation".to_string()
            }
            Self::TextUsedAsType { .. } => {
                "`Text` is a view, not a type; use `Str` for strings".to_string()
            }
            Self::UnresolvedInject { name, .. } => {
                format!("no ambient `{name}` is provided by any ancestor view")
            }
            Self::UnknownControllerMethod {
                controller,
                name,
                hint,
                ..
            } => format!(
                "controller `{controller}` has no method `{name}`{}",
                hint.as_ref()
                    .map_or_else(String::new, |h| format!(". Did you mean `{h}`?"))
            ),
            Self::ControllerCallFailed { message, .. } => {
                format!("this controller call failed and has no `err` arm: {message}")
            }
            Self::NotAStream { method, .. } => format!(
                "`{method}` is not a stream, so `each`/`done` have nothing to run; use `ok`/`err`"
            ),
            Self::ArmWithoutController { arm, method, .. } => format!(
                "`{arm}` is an arm of the call right before it, and `{method}` is no controller's \
                 method: when it belongs to an earlier call, put braces around the arm between \
                 them, as in `ok r => {{ … }}`"
            ),
            Self::StreamNeedsEach { method, .. } => {
                format!("`{method}` is a stream and has no single answer; use `each`/`done`")
            }
            Self::NonDataControllerArg { method, .. } => format!(
                "`{method}` was passed a value with no data form; only data \
                 (numbers, strings, lists, records) crosses the controller boundary"
            ),
            Self::UnknownCommand {
                view, name, hint, ..
            } => with_hint(format!("`{view}` has no command `{name}`"), hint.as_deref()),
            Self::NeverNone {
                name, kind, method, ..
            } => format!(
                "`{name}` is {kind} and is never nothing: drop the `?` and write \
                 `{name}.{method}(…)`"
            ),
            Self::NotACommandTarget { name, element, .. } => format!(
                "`{name}` names a `{element}`, which is not a native or platform view: only a \
                 native or platform view has commands"
            ),
            Self::CommandArgumentTypeMismatch {
                view,
                command,
                expected,
                ..
            } => {
                format!("`{view}.{command}`: {expected}")
            }
            Self::NonDataCommandArg { command, .. } => format!(
                "`{command}` was passed a value with no data form; a command takes data \
                 (numbers, strings, lists, records)"
            ),
            Self::PlatformCommandHasNoReply { view, command, .. } => format!(
                "`{view}.{command}` is a platform view command and answers nothing; remove the \
                 `ok`/`err` arms, and raise an event from the view if it needs to report back"
            ),
            Self::PathMustStartWithMove { .. } => {
                "a `path` body starts with `move(x, y)`: the first command says where the \
                 path begins, and every command after it draws from there"
                    .to_string()
            }
            Self::NonDataViewProp { prop, view, .. } => format!(
                "`{view}`'s `{prop}` was given a value with no data form; a view prop \
                 takes data (numbers, strings, lists, records), so pass the value \
                 rather than the signal holding it"
            ),
            Self::EffectInPureContext { context, .. } => format!(
                "an effect (a controller call, an assignment, `++`) cannot appear in {context}; \
                 do it from an action, and write what it gives to a `var`"
            ),
            Self::ClockOutsideAction { name, .. } => format!(
                "`{name}()` reads the clock once, when an action runs; to show the time, \
                 write it to a `var` in an action, such as `every 1s => time = now()`"
            ),
            Self::UncheckableInject { name, .. } => format!(
                "`{name}` is not an ambient value here; it must be a controller the Rust \
                 half registers with `App::provide`, which this check cannot see until \
                 `byard controllers` describes it"
            ),
            Self::ServiceNotDeclared {
                name,
                package: None,
                help,
                ..
            } => format!("`{name}` is a desktop service this project does not declare: {help}"),
            Self::ServiceNotDeclared {
                name,
                package: Some(package),
                help,
                ..
            } => format!("the package `{package}` was not given the service `{name}`: {help}"),
            Self::ServiceNameTaken { name, by, .. } => format!(
                "byard.toml: `[desktop] services` names `{name}`, and so does {by}: a view that \
                 injects `{name}` could mean either. Rename the controller, or take the service \
                 out of the list"
            ),
            Self::DiscardedControllerReply { .. } => {
                "a controller reply arrived after its view was gone, and was discarded".to_string()
            }
            Self::ReservedControllerName { name, .. } => {
                format!("`{name}` is a built-in capability and cannot be provided by an app")
            }
            Self::NotAssignable { .. } => "this cannot be written to: only a `var`, or a `bind` \
                 parameter, can be assigned, not a `let`, a parameter, a loop variable or a \
                 literal"
                .to_string(),
            Self::UnknownThemeToken {
                field,
                declared_by: Some(package),
                extends: Some(other),
                ..
            } => format!(
                "`{field}` is declared by package `{package}`'s theme, but this theme extends \
                 `{other}`; declare `{field}` yourself, or extend `{package}` instead"
            ),
            Self::UnknownThemeToken {
                field,
                declared_by: Some(package),
                ..
            } => format!(
                "`{field}` is declared by package `{package}`'s theme; \
                 add `[theme] extends = \"{package}\"`, or declare it yourself"
            ),
            Self::UnknownThemeToken { field, theme, .. } => format!(
                "theme `{theme}` declares no token `{field}` \
                 (checked color, typography, shape, and motion namespaces)"
            ),
            Self::UnknownView { name, hint, .. } => {
                with_hint(format!("unknown view `{name}`"), hint.as_deref())
            }
            Self::UnknownAttribute { name, hint, .. } => {
                with_hint(format!("unknown attribute `{name}`"), hint.as_deref())
            }
            Self::UnknownShortcutKey {
                word, hint, chord, ..
            } => with_hint(
                format!("`{word}` is not part of the chord `{chord}`"),
                hint.as_deref(),
            ),
            Self::ReservedShortcut { chord, owner, .. } => format!(
                "`{chord}` is reserved by {owner}; the app would never see it, \
                 so it cannot be a shortcut"
            ),
            Self::DuplicateShortcut { chord, .. } => format!(
                "another `shortcut` in this view is already `{chord}`; \
                 only one of them can ever run"
            ),
            Self::ShortcutShadowedByTextEditing { chord, what, .. } => format!(
                "`{chord}` is what a focused `TextField` does for {what}; \
                 the shortcut does not fire while the field has focus"
            ),
            Self::MisplacedMenuBar { .. } => "a `MenuBar` goes at the surface level: the top of \
                 a single-window program, or inside a `Window`; it is the bar of a window, not \
                 content drawn inside one"
                .to_string(),
            Self::DuplicateMenuBar { .. } => "another `MenuBar` is already in this surface; a \
                 window has one menu bar, and two would draw over each other"
                .to_string(),
            Self::MenuOutsideMenuBar { .. } => "a `Menu` is shown by a `MenuBar` (or is a \
                 submenu of another `Menu`, or inside a `ContextMenu`); outside one nothing \
                 would ever show it"
                .to_string(),
            Self::MenuItemOutsideMenu { element, .. } => format!(
                "a `{element}` is an entry of a menu: put it inside a `Menu` or a `ContextMenu`"
            ),
            Self::PopupNeedsAnchor { .. } => "`popup: true` makes an `Overlay` a surface of its \
                 own, placed against the element its content anchors to; add `anchor_to:` to \
                 the content, or drop `popup` and draw it inside the window"
                .to_string(),
            Self::KeyNeedsFocus { element, name, .. } => format!(
                "`{name}` needs an element the keyboard can reach, and a `{element}` written \
                 like this is not one; give it a `focus => …` handler, or an `a11y_role` that \
                 takes focus (button, toggle_button, switch, checkbox, radio, tab, menu_item, \
                 link) together with a `tap`"
            ),
            Self::AutofocusNeedsFocus { element, .. } => format!(
                "`autofocus` names the element focus goes to, and a `{element}` written \
                 like this cannot take focus; give it a `focus => …` handler, a `focused:` \
                 binding, or an `a11y_role` that takes focus (button, toggle_button, switch, \
                 checkbox, radio, tab, menu_item, link) together with a `tap`"
            ),
            Self::AttributeNeedsRole { attr, .. } => format!(
                "`{attr}` is the range of a value, and only a `slider`, a `spin_button` or a \
                 `progress_bar` has one: add `a11y_role: slider` (or `spin_button`, \
                 `progress_bar`) to this element, or drop the attribute"
            ),
            Self::AnchorToText { name, .. } => format!(
                "`anchor_to: \"{name}\"` is looked up among every `as` in the window, so two \
                 copies of a view share one name; write `anchor_to: {name}` to point at the \
                 element tagged `as {name}` in this view"
            ),
            Self::ForKeyNotComparable { found, .. } => format!(
                "a `for` key has to be something two values can be compared by, and `{found}` \
                 is not: key by a `Str`, an `Int`, a `Bool`, an enum or a record of those, \
                 for example `key item.id`"
            ),
            Self::MisplacedSurface { element, .. } => format!(
                "a `{element}` goes at the top of the program, not inside another element; \
                 to show a panel from inside one, use an `Overlay`"
            ),
            Self::ContentOutsideSurface { element, .. } => format!(
                "this `{element}` is outside every window: a program that writes `Window` says \
                 where each window is, so what is shown has to be inside one; move it into a \
                 `Window`"
            ),
            Self::OpeningSizeIsStatic { attr, .. } => format!(
                "`{attr}` is only the size the window opens at, because after that the size is \
                 the user's: writing it later does not resize the window"
            ),
            Self::ExclusiveNeedsEdge { .. } => {
                "`exclusive: true` reserves the panel's thickness along an \
                 edge, and this panel has no `edge` (or three anchors): the compositor ignores \
                 it. Write `edge: top` (or `bottom`, `left`, `right`), or give a number of \
                 pixels with `anchor`"
                    .to_string()
            }
            Self::SizeOnStretchedAxis { attr, .. } => {
                let (ends, edges) = if attr == "width" {
                    ("left and right", "`left` or `right`")
                } else {
                    ("top and bottom", "`top` or `bottom`")
                };
                format!(
                    "this panel is anchored to {ends}, so it spans that axis and the compositor \
                     sets its {attr}: the value does nothing. Drop it, or anchor fewer edges \
                     (without {edges})"
                )
            }
            Self::PanelTakesNoKeys { what, .. } => format!(
                "a `{what}` in a panel that has `keyboard: none` (the default) can never receive \
                 a key: write `keyboard: on_demand` on the panel"
            ),
            Self::RecreatesSurface { attr, .. } => format!(
                "`{attr}` is fixed when a panel is made, so when this value changes the panel is \
                 destroyed and made again, with its state: that is rarely meant"
            ),
            Self::PlatformViewApproximated {
                view,
                attribute,
                platform,
                ..
            } => format!(
                "`{view}` is inside `{attribute}`, which an OS view cannot follow exactly on \
                 {platform}: it is placed by the transformed bounds instead"
            ),
            Self::SurfaceForNeedsKey { .. } => {
                "this `for` makes a window per item and has no `key`, so every change to its \
                 list moves windows, with their state, to other items: write `key` after the \
                 list, for example `for t in tabs key t.id`"
                    .to_string()
            }
            Self::KeyInCanvasFor { .. } => {
                "a `key` keeps a row's state, and the shapes of a canvas or a path keep none, \
                 so here it would change nothing: remove `key`"
                    .to_string()
            }
            Self::DuplicateForKey { key, .. } => format!(
                "two items of this `for` have the key `{key}`, so there is no telling which is \
                 which: the second one is not drawn; make the key unique, for example `key item.id`"
            ),
            Self::DuplicateStateBlock { state, .. } => format!(
                "an element has one `on {state}` block: write the values together in the \
                 first one"
            ),
            Self::A11yNeedsRole { element, attr, .. } => format!(
                "`{attr}` on a `{element}` is read by nothing: a layout container is in \
                 the accessibility tree only with a role; give it an `a11y_role` (button, \
                 group, list_item, …), or put the {} on the control or `Text` inside",
                if attr == "a11y_label" {
                    "label"
                } else {
                    "description"
                }
            ),
            Self::EventHasNoValue { event, hint, .. } => {
                let base =
                    format!("`{event}` carries no value to name; write `{event} => …` without one");
                match hint {
                    Some(h) => format!("{base} (for a position, use `{h}`)"),
                    None => base,
                }
            }
            Self::WrongAttributeSeparator {
                name,
                expected_property,
                written,
                ..
            } => {
                if *expected_property {
                    format!("`{name}` is a property; use `:` not `{written}`")
                } else {
                    format!("`{name}` is an event; use `=>` not `{written}`")
                }
            }
            Self::ArityMismatch {
                name,
                expected,
                found,
                ..
            } => format!("`{name}` takes {expected} argument(s), found {found}"),
            Self::AttributeTypeMismatch { expected, .. } => {
                format!("expected {expected}")
            }
            Self::UnexpectedChildren { name, .. } if name == "Button" => {
                "a `Button` takes a label or children, not both; write the label as a `Text` \
                 among the children"
                    .to_string()
            }
            Self::UnexpectedChildren { name, .. } => {
                format!("`{name}` takes no children")
            }
            Self::LabelAttributeWithoutLabel { attr, .. } => format!(
                "`{attr}` styles a `Button`'s label, and this one has children instead; write \
                 it on the `Text` inside"
            ),
            Self::ShapeOutsideCanvas { name, .. } => {
                format!("shape command `{name}` is only valid inside a `Canvas` body")
            }
            Self::InvalidGridTemplate { template, .. } => {
                format!(
                    "`{template}` is not a valid grid template; use `Nfr`, a number \
                     (px), `auto`, or `repeat(N, <track>)` separated by spaces"
                )
            }
            Self::MisplacedNavCase {
                keyword, container, ..
            } => {
                format!("`{keyword}` is only valid directly inside a `{container}`")
            }
            Self::NavCaseRequired {
                container,
                keyword,
                found,
                ..
            } => {
                format!("a `{container}` holds `{keyword}` blocks only; found {found}")
            }
            Self::InvalidRoutePattern {
                pattern, reason, ..
            } => {
                format!("`{pattern}` is not a valid route pattern: {reason}")
            }
            Self::UnmatchedRoute { path, .. } => {
                format!("no route matches `{path}`; the navigation stays where it is")
            }
            Self::MisplacedAnchorTail {
                prop, reason, hint, ..
            } => with_hint(format!("`{prop}` {reason}"), hint.as_deref()),
            Self::UnknownBreakpoint { name, hint, .. } => with_hint(
                format!(
                    "no breakpoint `{name}` is declared; add it to `[theme.breakpoints]` \
                     in byard.toml, or write a width in logical pixels"
                ),
                hint.as_deref(),
            ),
            Self::VariationWeightConflict { .. } => {
                "`weight:` and `variations: (wght: ..)` both set \
                the weight axis; keep one of them"
                    .to_string()
            }
            Self::IconNameNotStatic { family, .. } => format!(
                "this icon name cannot be resolved at build time, so `byard bundle` ships the whole \
                 `{family}` font; use a string literal, or list the names in `byard.toml` under \
                 `[assets.fonts] {family} = {{ icons_include = [..] }}`"
            ),
            Self::UnknownFontFamily {
                name,
                hint: Some(family),
                ..
            } if family.contains('/') => {
                format!("no font family `{name}` is declared; did you mean \"{family}\"?")
            }
            Self::UnknownFontFamily { name, hint, .. } => with_hint(
                format!(
                    "no font family `{name}` is declared; add it to \
                     `[assets.fonts]` in byard.toml"
                ),
                hint.as_deref(),
            ),
            Self::UnknownAnchor { name, hint, .. } => with_hint(
                format!(
                    "no element tagged `as {name}` before this overlay; an \
                     overlay may only anchor to a name declared earlier in the \
                     same view"
                ),
                hint.as_deref(),
            ),
            Self::UnknownShapeCommand { name, hint, .. } => with_hint(
                format!(
                    "`{name}` is not a shape command; `Canvas` children are shape commands only"
                ),
                hint.as_deref(),
            ),
            Self::UnknownShapeParam {
                shape, name, hint, ..
            } => with_hint(
                format!("`{shape}` does not recognize parameter `{name}`"),
                hint.as_deref(),
            ),
            Self::MissingShapeParam { shape, name, .. } => {
                format!("`{shape}` is missing its required `{name}` parameter")
            }
            Self::CanvasMissingSize { .. } => {
                "`Canvas` requires explicit `width` and `height` props".to_string()
            }
            Self::ConflictingGroupMode { .. } => {
                "`fuse` and `morph` are mutually exclusive on one `Canvas`; a \
                 morph between fused sub-groups would need nested groups"
                    .to_string()
            }
            Self::ConflictingGradients { .. } => {
                "a shape has one ramp, `gradient` or `stroke_gradient`; draw the outline as \
                 a second shape"
                    .to_string()
            }
            Self::MorphPathMismatch {
                member,
                index,
                expected,
                found,
                ..
            } => format!(
                "path {member} of this morph cannot follow the one before it: command {index} \
                 is `{found}` here and `{expected}` there; paths morph command by command, \
                 so each needs the same commands in the same order, or set \
                 `morph_mode: resample` on the `Canvas` to morph outlines of any structure"
            ),
            Self::MorphSubpathMismatch {
                member,
                expected,
                found,
                ..
            } => format!(
                "path {member} of this morph has {found} subpaths and the one before it has \
                 {expected}; a resampled morph pairs outline with outline, so each path \
                 needs the same number of `move`s"
            ),
            Self::MorphMemberKind { reason, .. } => reason.clone(),
            Self::StrokeInFusionGroup { param, .. } => {
                format!(
                    "`{param}` is ignored here: a fused `Canvas` has one outline, \
                     drawn from the first shape's stroke, not one per shape"
                )
            }
            Self::DashOnFusedStroke { .. } => {
                "a fused stroke cannot be dashed: there is no arc length along \
                 the union of two shapes, and an approximation would make the \
                 dashes crawl as the fusion changes"
                    .to_string()
            }
            Self::TooManyGroupMembers { max, found, .. } => {
                format!(
                    "a shape group holds at most {max} shapes; this one holds {found}. \
                     Split it into several groups, or drop a shape"
                )
            }
            Self::NotAnimatable {
                prop, use_instead, ..
            } if use_instead.is_empty() => format!(
                "a `with` curve only moves an attribute's value, so on `{prop}` it does nothing: \
                 write it on the attribute that shows it, as in `#[opacity: {prop} with anim.spring()]`"
            ),
            Self::NotAnimatable {
                prop, use_instead, ..
            } => {
                format!(
                    "`{prop}` has no value between one step and the next, so it                      cannot be animated; use `{use_instead}` to change shape over time"
                )
            }
            Self::GradientShapeMismatch { first, other, .. } => format!(
                "these gradients cannot be animated into each other: one is {first} and \
                 another is {other}. Animate between gradients of the same kind and the \
                 same number of stops, or fade the opacity of two boxes"
            ),
            Self::DuplicateMeasure { .. } => {
                "this element already declares `on measure`; one element has one \
                 measured rect, so a second handler would only race the first"
                    .to_string()
            }
            Self::MeasureFeedback { prop, binding, .. } => format!(
                "`on measure` writes `{binding}`, which this element's own `{prop}` \
                 reads: measuring a size that depends on the measurement cannot \
                 settle. Move the consumer into a child, which is what the \
                 measured size is for"
            ),
            Self::PathStrokeUnsupported { .. } => {
                "a `path(d: …)` renders fills only, and no path takes `dash`: write the \
                 path as a body (`path(stroke: …) { move(…) … }`) to stroke it, or use \
                 `arc`/`line`/`bezier` for a dashed line"
                    .to_string()
            }
            Self::DynamicStyleForbidden { .. } => {
                "a `style` block cannot read a `var` (styles are static in Phase 2)".to_string()
            }
            Self::ConflictingSpacingField { message, .. }
            | Self::InvalidAttributeCombination { message, .. }
            | Self::InvalidAnimation { message, .. }
            | Self::Project { message, .. } => message.clone(),
            Self::ViewArityMismatch {
                name,
                expected,
                found,
                ..
            } => format!(
                "view `{name}` declares {expected} parameter(s), found {found} positional argument(s)"
            ),
            Self::UnknownParam {
                name,
                callee,
                hint,
                function: true,
                ..
            } => with_hint(
                format!("function `{callee}` has no parameter `{name}`"),
                hint.as_deref(),
            ),
            Self::UnknownParam {
                name, callee, hint, ..
            } if crate::interp::intrinsics::lookup_shared(callee).is_some() => with_hint(
                format!(
                    "`{callee}` has no argument `{name}`: its attributes go in `#[ … ]`, as in \
                     `{callee}(…) #[{name}: …]`"
                ),
                hint.as_deref(),
            ),
            Self::UnknownParam {
                name, callee, hint, ..
            } => format!(
                "{}; a view call also takes the layout attributes {}",
                with_hint(
                    format!("`{callee}` has no parameter `{name}`"),
                    hint.as_deref()
                ),
                crate::interp::intrinsics::VIEW_CALL_LAYOUT.join(", ")
            ),
            Self::MissingParam {
                name,
                callee,
                function: true,
                ..
            } => format!("missing argument `{name}` for function `{callee}`"),
            Self::MissingParam { name, callee, .. } => {
                format!("missing required argument `{name}` for view `{callee}`")
            }
            Self::MissingRecordField { record, fields, .. } => {
                let named: Vec<String> = fields.iter().map(|f| format!("`{f}`")).collect();
                let named = named.join(", ");
                let them = if fields.len() == 1 { "it" } else { "them" };
                // What an enum's case carries is written by name too.
                if record.contains('.') {
                    return format!("`{record}` carries {named}: give {them} here");
                }
                format!(
                    "this `{record}` is missing {named}: write {them} here, or declare {them} `?` if \
                     a `{record}` may lack {them}"
                )
            }
            Self::DuplicateParam {
                name,
                callee,
                declared: true,
                ..
            } => {
                format!(
                    "view `{callee}` declares the parameter `{name}` more than once: rename or \
                     remove one of them"
                )
            }
            Self::DuplicateParam {
                name,
                callee,
                function: true,
                ..
            } => format!("parameter `{name}` of function `{callee}` is given more than once"),
            Self::DuplicateParam { name, callee, .. } => {
                format!("parameter `{name}` of view `{callee}` is bound more than once")
            }
            Self::ViewCallAction {
                callee,
                event,
                callback,
                ..
            } => {
                let what = match event {
                    Some(e) => format!("takes no `{e}` handler"),
                    None => "takes no trailing action".to_string(),
                };
                if crate::interp::intrinsics::lookup_shared(callee).is_some() {
                    return format!(
                        "`{callee}` cannot be pressed, so `=> action` after it would never run: \
                         use a `Button`, or put the action on a `Box` or `Row` as `#[tap => …]`"
                    );
                }
                match callback {
                    Some(cb) => format!("`{callee}` {what}; pass it as `{cb}: {{ … }}`"),
                    None => format!(
                        "`{callee}` {what}; give it a parameter like `on_tap: Fn() = {{}}`, run \
                         that where the view should react (`tap => on_tap()`), and pass \
                         `on_tap: {{ … }}`"
                    ),
                }
            }
            Self::IntrinsicShadowed { name, .. } => {
                format!("view `{name}` shadows the built-in intrinsic of the same name")
            }
            Self::ImportShadowsBuiltin { name, package, .. } => format!(
                "importing `{name}` from `{package}` would hide the built-in `{name}` in this file; \
                 write `{package}.{name}` (or `use {package} as m` and `m.{name}`)"
            ),
            Self::RecursiveView { path, .. } => {
                format!("recursive view cycle without a `when`/`for` guard: {path}")
            }
            Self::ViewExpansionLimit { view, limit, .. } => format!(
                "`{view}` multiplies as it is drawn: more than {limit} views in one pass, so no more \
                 are drawn; draw it, or the block it is given, once on each level, or stop it sooner"
            ),
            Self::UnknownAnimation { name, hint, .. } => {
                with_hint(format!("unknown animation curve `{name}`"), hint.as_deref())
            }
            Self::LayoutPropNotAnimatable { prop, .. } => format!(
                "`{prop}` is a layout property and cannot be animated with `with`: {}",
                layout_prop_reason(prop)
            ),
            Self::NotAStyle { .. } => "`..` can only spread a `style { … }` value".to_string(),
            Self::UnknownStyleState { name, hint, .. } => with_hint(
                format!(
                    "unknown interaction state `{name}` (expected hover/pressed/focused/disabled)"
                ),
                hint.as_deref(),
            ),
            Self::DisabledStateNeverMet { state, .. } => format!(
                "`on disabled+{state}` never applies: a disabled element is never \
                 {}; write `on disabled` for how it looks",
                match *state {
                    "focus_visible" => "focused",
                    "hover" => "hovered",
                    other => other,
                }
            ),
            Self::TooManyKeyframes { found, .. } => format!(
                "`anim.keyframes` takes at most {} steps, found {found}",
                byard_core::frame::MAX_KEYFRAME_STEPS
            ),
            Self::ImportAfterView { .. } => {
                "`use` imports must appear at the top of the file, before any `View`".to_string()
            }
            Self::UnknownPackage { name, detail, .. } => {
                format!("unknown package `{name}`: {detail}")
            }
            Self::UnknownImportSymbol {
                package,
                name,
                hint,
                ..
            } => with_hint(
                format!("package `{package}` does not export a view `{name}`"),
                hint.as_deref(),
            ),
            Self::NameCollision {
                name,
                first,
                second,
                local: true,
                ..
            } => format!(
                "`{name}` is declared twice in this view, as {first} and as {second}: the \
                 second would hide the first, so give one of them another name"
            ),
            Self::NameCollision {
                name,
                first,
                second,
                ..
            } => format!(
                "`{name}` is ambiguous, bound by both {first} and {second}; \
                 disambiguate with an explicit alias (`use <pkg> as <alias>`)"
            ),
            Self::PackageCycle { path, .. } => {
                format!("package dependency cycle: {path}")
            }
            Self::DuplicateViewName { name, package, .. } => {
                format!("view `{name}` is declared more than once in {package}")
            }
            Self::DuplicateFunction { name, package, .. } => {
                format!("function `{name}` is declared more than once in {package}")
            }
            Self::ImpureFunction { name, .. } => format!(
                "function `{name}` must be pure: it may read only its parameters (and call \
                 other functions), and may not assign or reach a controller, because it \
                 is shared by every view"
            ),
            Self::RecursiveFunction { name, .. } => format!(
                "function `{name}` calls itself; functions are inlined where they are \
                 called, so recursion is not supported"
            ),
            Self::SvgUnsupportedFeatures { .. } => {
                "SVG uses a gradient, pattern, or filter; the MSDF vector pipeline only \
                 supports flat monochrome fills, use `Image` instead"
                    .to_string()
            }
            Self::SvgTooComplexForMssdf { found_nodes, .. } => format!(
                "SVG has {found_nodes} path segments, exceeding the MSDF complexity budget \
                 (500), simplify the artwork or use `Image` instead"
            ),
            Self::VectorAssetNotStatic { .. } => {
                "VectorIcon asset is not a compile-time-constant path; `byard build` cannot \
                 statically close the icon set, use a string literal, or list the assets in \
                 `byard.toml` under `[assets.vectors] include`"
                    .to_string()
            }
            Self::CallbackArityMismatch {
                name,
                expected,
                found,
                ..
            } => format!(
                "callback `{name}` expects {expected} argument(s), but was invoked with {found}"
            ),
            Self::CallbackNotInvocable { name, .. } => format!(
                "callback prop `{name}` can only be invoked (`{name}(...)`) inside an event \
                 handler; it is not a first-class value"
            ),
            Self::CallbackTypeMismatch { callee, name, .. } => format!(
                "parameter `{name}` of view `{callee}` is a callback (`Fn(...)`); pass an action \
                 block like `{name}: {{ … }}`"
            ),
            Self::BindNotAVar {
                control,
                attr,
                target,
                kind,
                view_call,
                ty,
                ..
            } => {
                let site = if *view_call {
                    format!("`{control}({attr}: {target})`")
                } else {
                    format!("`{control} #[{attr}: {target}]`")
                };
                let nothing = if *view_call {
                    "so the view could not write it, and its changes would go nowhere"
                } else {
                    "so the control would draw its default and change nothing"
                };
                match kind {
                    BindTarget::Parameter => {
                        let ty = if ty.is_empty() { "Type" } else { ty.as_str() };
                        format!(
                            "{site} cannot change `{target}`: a parameter is a copy of what the \
                             caller passed, so a change would be lost. Declare it a binding, \
                             `bind {target}: {ty}`, and the caller passes a `var` with \
                             `bind: …`; or keep a `var` of your own, bind to it, and hand each \
                             change up through a callback parameter"
                        )
                    }
                    BindTarget::Let => format!(
                        "{site}: `{target}` is a `let`, which is computed and cannot be \
                         written, {nothing}. Bind a `var`"
                    ),
                    BindTarget::Literal => {
                        format!("{site}: {target} cannot be written, {nothing}. Bind a `var`")
                    }
                    BindTarget::Other => {
                        format!("{site}: `{target}` is not a `var`, {nothing}. Bind a `var`")
                    }
                    BindTarget::Expression => format!(
                        "{site}: {target} is a value worked out where it is written, not a \
                         place that can be written, {nothing}. Bind a `var`"
                    ),
                }
            }
            Self::BindArgMismatch {
                callee,
                name,
                declared_binding,
                sole,
                passed,
                ..
            } => {
                if *declared_binding {
                    let how = if *sole {
                        "bind".to_string()
                    } else {
                        format!("bind {name}")
                    };
                    let var = if passed.is_empty() {
                        "…"
                    } else {
                        passed.as_str()
                    };
                    format!(
                        "parameter `{name}` of view `{callee}` is a binding, so the caller \
                         passes a `var` of its own: write `{how}: {var}`, not `{name}: {var}`"
                    )
                } else {
                    format!(
                        "parameter `{name}` of view `{callee}` is a value, not a binding: write \
                         `{name}: …`, without `bind`"
                    )
                }
            }
            Self::BindNeedsName { callee, names, .. } => {
                let list = names
                    .iter()
                    .map(|n| format!("`bind {n}: …`"))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!(
                    "view `{callee}` has {} bindings, so `bind:` does not say which; name the \
                     one you pass: {list}",
                    names.len()
                )
            }
            Self::BindOutsideViewCall { name, .. } => format!(
                "`bind {name}: …` passes a binding to a view of the program; a function, a \
                 tuple or a built-in takes a plain `{name}: …`"
            ),
            Self::SlotArgument {
                name,
                callee,
                wants_slot,
                ..
            } => {
                if callee.is_empty() {
                    "a block of elements `{ … }` is the argument of a `Slot` parameter; \
                     it means nothing anywhere else"
                        .to_string()
                } else if *wants_slot {
                    format!(
                        "`{name}` of `{callee}` is a `Slot`: give it a block of elements, \
                         `{name}: {{ … }}`, not a value"
                    )
                } else {
                    format!(
                        "`{name}` of `{callee}` is not a `Slot`: a block of elements goes to \
                         a parameter declared `{name}: Slot`"
                    )
                }
            }
            Self::BlockFitsNeither {
                as_actions,
                as_elements,
                ..
            } => format!(
                "this block is neither actions nor elements. As the actions of an `Fn` \
                 parameter it expected {as_actions}; as the elements of a `Slot` parameter \
                 it expected {as_elements}"
            ),
            Self::LayoutInStateBlock { name, state, .. } => format!(
                "`{name}` is a layout attribute, and layout is computed before states: a \
                 block on `{state}` only changes what is painted. Use `translate` or \
                 `scale` to move or resize it on screen, or a `var` to change the layout"
            ),
            Self::NoneNeedsOptional { name, .. } => format!(
                "`{name}` cannot be compared with `none`: it is never absent. What can be \
                 is a value of a `T?`, a parameter declared with `= none` \
                 (`on_tap: Fn() = none`, `icon: Slot = none`), and `content`"
            ),
            Self::NoneForValue { expected, .. } => format!(
                "`none` is not a `{expected}`: write a value, or write the type `{expected}?` if \
                 there may be none"
            ),
            Self::UnknownStateTarget {
                name,
                hint,
                attr: Some(attr),
                ..
            } => with_hint(
                format!(
                    "`{attr}: {name}` names no element: tag the element with `as {name}` \
                     in this view (or give a text, for the window-wide name of an `as`)"
                ),
                hint.as_deref(),
            ),
            Self::LetInElementBody {
                keyword,
                name,
                element,
                ..
            } => {
                if keyword == "var" {
                    format!(
                        "`var {name}` is written inside `{element}`, where it would not be a \
                         variable: put it at the top of the view"
                    )
                } else {
                    format!(
                        "`let {name}` is written inside `{element}`, where it would be ignored: \
                         put it at the top of the view, or inside a `when` or `for` body"
                    )
                }
            }
            Self::UnknownStateTarget { name, hint, .. } => with_hint(
                format!(
                    "no element in this view is tagged `as {name}`: tag the element \
                     whose states this block follows with `as {name}`"
                ),
                hint.as_deref(),
            ),
            Self::NoneNotHandled {
                name,
                computed: true,
                ..
            } => format!(
                "what `{name}` gives may be none. Give it a value for when it is: `… ?? \
                 fallback`, or name it and test the name: `let x = …`, then `when x != none {{ … }}`"
            ),
            Self::NoneNotHandled { name, .. } => format!(
                "`{name}` may be none here. Give it a value for when it is: `{name} ?? fallback`, \
                 or read it where it is known, inside `when {name} != none {{ … }}` or \
                 `{name} != none ? a : b`"
            ),
            Self::DuplicateProvide { name, .. } => format!(
                "this view already provides `{name}`: write one `provide {name}(…)` with every \
                 field you set"
            ),
            Self::StoreProvided { name, .. } => format!(
                "`{name}` is a `store`: the program has one of it, which a view reads and writes \
                 with `inject {name} as …`, so there is nothing to provide: delete the `provide`"
            ),
            Self::UnknownContext { name, hint, .. } => with_hint(
                format!(
                    "`{name}` is not a context: declare it with `context {name} {{ … }}`, or \
                     name a capability, a controller or `Theme`"
                ),
                hint.as_deref(),
            ),
            Self::UnknownType { name, hint, .. } => with_hint(
                format!(
                    "`{name}` is not a type: the types are `Int`, `Float`, `Str`, `Bool`, `List<T>`, \
                     `Fn(…)`, and the `type`s and `enum`s the program declares"
                ),
                hint.as_deref(),
            ),
            Self::ContextFieldNeedsDefault { context, name, .. } => format!(
                "field `{name}` of context `{context}` needs a default: write \
                 `{name}: Type = value`, so a view with no provider above it has something to read"
            ),
            Self::MisplacedProvide { name, .. } => format!(
                "`provide {name}` goes at the top of a view's body, not inside a `when`, a `for` \
                 or an element: it gives values to everything the view draws"
            ),
            Self::BadOptionalDefault {
                name,
                none_needs_question,
                ..
            } => {
                if *none_needs_question {
                    format!(
                        "`{name}` defaults to `none`, so its type has to allow it: write \
                         `{name}: T? = none`. (`none` stands in for a callback or a slot only \
                         with `Fn(…)` and `Slot`)"
                    )
                } else {
                    format!(
                        "the default of `{name}` can only be `none`: a `T?` parameter may be \
                         left out. For a default value, drop the `?` and write \
                         `{name}: T = value`"
                    )
                }
            }
            Self::BadContextField { context, name, .. } => format!(
                "field `{name}` of context `{context}` is a `Slot`: a context holds values and \
                 `Fn` callbacks. A block of elements goes to a parameter declared `: Slot`"
            ),
            Self::BadBindingParam { name, problem, .. } => match problem {
                BindingProblem::NoType => {
                    format!("binding `{name}` needs a type: write `bind {name}: Type`")
                }
                BindingProblem::Callback => format!(
                    "`bind {name}` cannot be a callback: a binding holds a value. A callback is \
                     a plain `{name}: Fn(…)` parameter"
                ),
                BindingProblem::NotAView => format!(
                    "`bind {name}` is a binding, and only a view's parameter can be one; a \
                     function takes a plain `{name}: Type`"
                ),
                BindingProblem::Reserved => {
                    "`bind` introduces a binding, so it cannot name a parameter; at a call, \
                     `bind:` is the short form of `bind name:`. Pick another name"
                        .to_string()
                }
            },
            Self::ArgumentTypeMismatch {
                callee,
                name,
                expected,
                found,
                ..
            } if callee.contains('.') => {
                format!("parameter `{name}` of `{callee}` expects `{expected}`, found {found}")
            }
            Self::ArgumentTypeMismatch {
                callee,
                name,
                expected,
                found,
                ..
            } => format!(
                "parameter `{name}` of view `{callee}` is a `{expected}`, but this is a `{found}`"
            ),
            Self::KeywordAsName { keyword, what, .. } => {
                format!("`{keyword}` is a keyword and cannot name {what}")
            }
            Self::MixedTernaryPrecedence { op, .. } => format!(
                "`?:` binds tighter than `{op}`, so this reads `a {op} (b ? x : y)`; \
                 write the parentheses you mean"
            ),
            Self::TypeMismatch {
                op, lhs_ty, rhs_ty, ..
            } => match op.as_str() {
                "=" => format!(
                    "a `{rhs_ty}` is not a `{lhs_ty}`: write a `{lhs_ty}` here, or change the type that was written"
                ),
                "+=" | "-=" => format!(
                    "`{op}` takes a number and keeps it in a number, and a `{rhs_ty}` does not fit a `{lhs_ty}`"
                ),
                "++" | "--" => format!("`{op}` needs a number, and this is a `{lhs_ty}`"),
                "cond" => format!(
                    "a condition is a `Bool`, and this is a `{lhs_ty}`: compare it, as in `x != 0`"
                ),
                "for" => format!(
                    "`for` goes over a list, and this is a `{lhs_ty}`: write a list, or `List<…>` of what it holds"
                ),
                "?:" => format!(
                    "the two arms of `? :` are of one type, and these are a `{lhs_ty}` and a `{rhs_ty}`"
                ),
                "&&" | "||" | "!" if lhs_ty == rhs_ty => format!(
                    "`{op}` takes `Bool`s, and this is a `{lhs_ty}`: compare it, as in `x != 0`"
                ),
                "()" => format!(
                    "this is a `{lhs_ty}`, not a function: only a `fn`, a named action or a callback can be called"
                ),
                "[]" => format!(
                    "an item of a `{lhs_ty}` is found by a whole number, and this is a `{rhs_ty}`"
                ),
                "[]=" => format!(
                    "an item is written into a list or a map, and this is a `{lhs_ty}`: give it a new value as a whole"
                ),
                "[]~" => format!(
                    "a key of a `{lhs_ty}` may not be there, so only `m[k] = v` writes it: take the value with `if let` or `??`, and write the new one whole"
                ),
                "??" => format!("`??` needs a fallback of `{lhs_ty}`, and this is a `{rhs_ty}`"),
                "answer" => format!("the preview must answer with `{lhs_ty}`, found `{rhs_ty}`"),
                _ if op.starts_with("as ") => {
                    let at = &op[3..];
                    if at.is_empty() {
                        format!("a reply of type `{lhs_ty}` cannot be read as `{rhs_ty}`")
                    } else if lhs_ty.is_empty() {
                        format!("`{at}` is a `{rhs_ty}`, and the reply does not have it")
                    } else {
                        format!("`{at}` is a `{rhs_ty}`, and in the reply it is a `{lhs_ty}`")
                    }
                }
                "match" => format!("`match` expects `{lhs_ty}`, and this is a `{rhs_ty}`"),
                "Set" => format!("`Set(…)` takes a list of items, and this is a `{lhs_ty}`"),
                "sum" => format!("`sum()` needs {rhs_ty}, and this is a `{lhs_ty}`"),
                "+" | "-" | "*" | "/" | "%" => {
                    format!("operator `{op}` cannot combine `{lhs_ty}` with `{rhs_ty}`")
                }
                _ => format!("operator `{op}` cannot compare `{lhs_ty}` with `{rhs_ty}`"),
            },
            Self::PredicateNotBool { .. } => "this predicate must evaluate to `Bool`".to_string(),
            Self::EffectInPureLambda { .. } => {
                "a `map`/`filter` lambda must be a pure expression, no assignment or action \
                 (it may re-run during a reactive pull)"
                    .to_string()
            }
            Self::UnknownMethod {
                recv_ty,
                name,
                hint,
                ..
            } => with_hint(
                format!("`{recv_ty}` has no method `{name}`"),
                hint.as_deref(),
            ),
            Self::MethodNotCalled { recv_ty, name, .. } => {
                format!("`{name}` is a method of `{recv_ty}`: call it, `{name}()`")
            }
            Self::ShapeMismatch {
                var,
                expected,
                problem,
                ..
            } => format!("the value written into `{var}` is not a `{expected}`: {problem}"),
            Self::DuplicateRecordType { name, .. } => {
                format!("the type `{name}` is declared twice in this program")
            }
            Self::ReservedTypeName { name, .. } => {
                format!("`{name}` is a built-in type name and cannot be declared")
            }
            Self::TypeArgumentCount {
                name,
                params,
                found,
                ..
            } => {
                if params.is_empty() {
                    format!("`{name}` takes no type arguments: write `{name}`")
                } else {
                    let list = params
                        .iter()
                        .map(|p| format!("`{p}`"))
                        .collect::<Vec<_>>()
                        .join(", ");
                    let wanted = params.len();
                    let s = if wanted == 1 { "" } else { "s" };
                    let holes = vec!["…"; wanted].join(", ");
                    format!(
                        "`{name}` takes {wanted} type argument{s} ({list}), and this gives {found}: write `{name}<{holes}>`, a type for each"
                    )
                }
            }
            Self::PrivateName { name, package, .. } => {
                format!("`{name}` is private to {package}: only the package's own files can use it")
            }
            Self::DuplicateConstant { name, package, .. } => {
                format!("constant `{name}` is declared more than once in {package}")
            }
            Self::DuplicateEnum { name, package, .. } => {
                format!("enum `{name}` is declared more than once in {package}")
            }
            Self::DuplicateEnumCase {
                enum_name, name, ..
            } => {
                format!("enum `{enum_name}` lists the case `{name}` more than once")
            }
            Self::ConstantCycle { path, .. } => {
                format!("constants and `let`s cannot read each other in a circle: {path}")
            }
            Self::ImpureConstant { name, .. } => format!(
                "constant `{name}` must be pure: it may read only other constants and call \
                 functions, and may not assign or reach a controller, because it is \
                 shared by every view"
            ),
            Self::ConstantTypeMismatch {
                name,
                expected,
                found,
                ..
            } => format!("constant `{name}` is declared `{expected}` but its value is `{found}`"),
            Self::UnknownEnumCase {
                enum_name,
                name,
                hint,
                ..
            } => with_hint(
                format!("enum `{enum_name}` has no case `{name}`"),
                hint.as_deref(),
            ),
            Self::EnumShorthand {
                case, enum_name, ..
            } => match enum_name {
                Some(e) => format!(
                    "`.{case}` is short for `{e}.{case}` only as the argument of a parameter \
                     typed `{e}`; write `{e}.{case}` here"
                ),
                None => format!(
                    "`.{case}` is short for an enum case only as the argument of a parameter \
                     typed with that enum; write the enum's name before the case"
                ),
            },
            Self::UnknownField {
                record, name, hint, ..
            } => with_hint(
                format!("a `{record}` has no field `{name}`"),
                hint.as_deref(),
            ),
            Self::DuplicateField { name, .. } => format!(
                "this record writes `{name}` twice: the last one wins, so remove the one that does not count"
            ),
            Self::NonExhaustive { missing, chain, .. } => {
                let names = missing
                    .iter()
                    .map(|m| {
                        if m == "else" {
                            "`else =>`".to_string()
                        } else {
                            format!("`.{m}`")
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                if *chain {
                    format!(
                        "this chain of `when`s leaves out {names}, and so draws nothing for \
                         them: write them, end with `else {{ … }}`, or use `match`, which names \
                         what is missing"
                    )
                } else {
                    format!(
                        "this `match` leaves out {names}: write an arm for each, or end with \
                         `else => …` for the rest"
                    )
                }
            }
            Self::DuplicateAttribute { name, .. } => format!(
                "`{name}` is written twice in this `#[ … ]`: the last one wins, so remove the one \
                 that does not count"
            ),
            Self::DivisionByZero { op, .. } => format!(
                "`{op} 0` answers 0, since a number cannot be divided by nothing: check the divisor \
                 before dividing, as in `d != 0 ? n / d : 0`"
            ),
            Self::IntOverflow { op, .. } => format!(
                "`{op}` went past the range of an `Int`: keep the numbers smaller, or compute with \
                 a `Float`"
            ),
            Self::ReadOfNothing { field, .. } => format!(
                "`.{field}` was read from nothing, so it is nothing too: read it as `x?.{field} ?? \
                 fallback`, or check that there is a value first"
            ),
            Self::IndexOutOfRange {
                index, len, text, ..
            } => {
                let (of, units, name) = if *text {
                    ("text", "character(s)", "s")
                } else {
                    ("list", "item(s)", "xs")
                };
                format!(
                    "index {index} is not in a {of} of {len} {units}, so this reads as nothing: \
                     use `{name}[i] ?? fallback`, or check `{name}.len` first"
                )
            }
            Self::UnusedVariable { name, keyword, .. } if keyword == "pattern" => format!(
                "`{name}`, which this pattern binds, is never read: use it, or write `_{name}` to \
                 say it is meant to be unused"
            ),
            Self::UnusedVariable { name, keyword, .. } => format!(
                "`{keyword} {name}` is never read: use it, delete it, or start its name with `_` \
                 to say it is meant to be unused"
            ),
            Self::UnusedParam { name, view, .. } => format!(
                "parameter `{name}` of view `{view}` is never read: use it, delete it, or start \
                 its name with `_` to say it is meant to be unused"
            ),
            Self::UnusedView { name, .. } => {
                format!("`private View {name}` is never drawn: use it, or delete it")
            }
            Self::UntypedReply { reply, field, .. } => format!(
                "`{field}` is read from `{reply}`, whose shape nothing checks: write \
                 `{reply} as Type` with the `type` the reply should have, and a field it lacks \
                 is an error here and not a nothing later"
            ),
            Self::UnknownName { name, hint, .. } => {
                with_hint(format!("nothing here is named `{name}`"), hint.as_deref())
            }
            Self::PreviewCallCount { found: 0, .. } => {
                "this preview draws nothing: write one view call after its `answer` clauses"
                    .to_string()
            }
            Self::PreviewCallCount { found, .. } => format!(
                "a preview draws one view call, and this one has {found}: write a preview \
                 for each, or put them in a view and preview that"
            ),
            Self::InvalidPreviewName { .. } => "a preview's name is plain text that is not \
                 empty, with no `{ }` in it, because `byard shot --preview` finds it by it"
                .to_string(),
            Self::DuplicatePreview { address, .. } => {
                format!("two previews are named `{address}`: give one of them another name")
            }
            Self::UnknownPreviewAttribute { name, hint, .. } => with_hint(
                format!("a preview has no attribute `{name}`; it takes `size` and `scheme`"),
                hint.as_deref(),
            ),
            Self::InvalidPreviewAttribute { name, expected, .. } => {
                format!("a preview's `{name}` is written {expected}")
            }
            Self::InvalidAnswerPattern { .. } => "an `answer` matches an argument with `_` or \
                 a literal (a number, a text without `{ }`, `true` or `false`)"
                .to_string(),
            Self::UnknownAnswerController { name, hint, .. } => with_hint(
                format!(
                    "`answer` names `{name}`, which no view of this program injects and \
                     which is not a capability"
                ),
                hint.as_deref(),
            ),
            Self::UnknownAnswerMethod {
                controller,
                method,
                hint,
                ..
            } => with_hint(
                format!("`{controller}` has no method `{method}` to answer"),
                hint.as_deref(),
            ),
        }
    }

    /// Renders a caret-anchored, human-readable diagnostic against `source`.
    ///
    /// The caret line underlines exactly the byte range `self.span()` covers
    /// (at least one `^`), with `line`/`column` reported 1-based.
    #[must_use]
    pub fn render(&self, source: &str) -> String {
        let span = self.span();
        let start = (span.start as usize).min(source.len());
        let end = (span.end as usize).min(source.len()).max(start);

        // Locate the line containing `start`.
        let line_start = source[..start].rfind('\n').map_or(0, |i| i + 1);
        let line_end = source[start..]
            .find('\n')
            .map_or(source.len(), |i| start + i);
        let line_no = source[..start].bytes().filter(|&b| b == b'\n').count() + 1;
        let col = start - line_start; // byte column, 0-based

        // Without the `\r` of a CRLF ending, as `SourceMap::caret` does.
        let line_text = source[line_start..line_end].trim_end_matches('\r');

        // The caret underlines the span, clamped to this line's end.
        let caret_len = (end.min(line_end) - start).max(1);
        let pad: String = line_text[..col].chars().map(|_| ' ').collect();
        let carets: String = std::iter::repeat_n('^', caret_len).collect();

        format!(
            "error: {headline}\n --> line {line_no}, column {col1}\n  |\n{line_no} | {line_text}\n  | {pad}{carets}",
            headline = self.headline(),
            col1 = col + 1,
        )
    }
}
/// Why a layout property has no motion, for `LayoutPropNotAnimatable`
/// (RFC-0061), and what to animate instead.
fn layout_prop_reason(prop: &str) -> &'static str {
    match prop {
        "align" | "justify" | "align_self" | "alignment" | "direction" | "anchor" | "axis"
        | "anchor_edge" | "anchor_align" => {
            "it is a keyword, and there is nothing between two keywords to move through; \
             animate `width`, `height`, `gap`, a padding or a margin instead"
        }
        "size" | "typo" | "weight" | "font" | "wrap" => {
            "it changes how the text is shaped, which would be redone every frame; \
             animate a `scale` transform instead"
        }
        "grow" | "shrink" | "basis" => {
            "it is a share of the free space among siblings; animate the `width` or \
             `height` it divides instead"
        }
        "col" | "row" | "col_span" | "row_span" | "col_gap" | "row_gap" | "columns" | "rows"
        | "at" => "it names a grid cell, track or position, not a length that can move",
        _ => {
            "it has no motion defined; animate `width`, `height`, `gap`, a padding or a \
              margin, or a `scale` transform instead"
        }
    }
}

/// Appends a "did you mean …?" suffix to a headline if a hint is present.
fn with_hint(message: String, hint: Option<&str>) -> String {
    match hint {
        Some(h) => format!("{message} (did you mean `{h}`?)"),
        None => message,
    }
}

// ── Rendering ─────────────────────────────────────────────────────────────────

/// The colours of a caret block (RFC-0043 §2): which escape dims the gutter,
/// which paints the carets, and which ends either.
///
/// Fields rather than an on/off flag so a caller with a palette of its own,
/// as the CLI has, hands over exactly the escapes it already prints and the
/// bytes cannot drift from what that tool printed before.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Style {
    /// Starts the gutter (`7 |`): dim.
    pub dim: &'static str,
    /// Starts the carets: red.
    pub err: &'static str,
    /// Ends either.
    pub reset: &'static str,
}

impl Style {
    /// No escapes at all: for a file, a pipe, a test, or a `String` that is
    /// going to be searched.
    pub const PLAIN: Self = Self {
        dim: "",
        err: "",
        reset: "",
    };

    /// The 16-colour ANSI escapes: dim gutter, red carets.
    pub const ANSI: Self = Self {
        dim: "\x1b[2m",
        err: "\x1b[31m",
        reset: "\x1b[0m",
    };

    /// The style for text that will be written to this process's stderr:
    /// coloured when stderr is a terminal, plain otherwise.
    ///
    /// Precedence, following the de-facto standard and `byard`'s own
    /// command-line tool: `CLICOLOR_FORCE` (set, and not `0`), then
    /// `NO_COLOR` (set to anything), then `TERM=dumb`, then whether stderr
    /// is a terminal.
    #[must_use]
    pub fn for_stderr() -> Self {
        use std::io::IsTerminal as _;
        Self::resolve(
            |key| std::env::var(key).ok(),
            std::io::stderr().is_terminal(),
        )
    }

    /// [`for_stderr`](Self::for_stderr) with the environment and the terminal
    /// test passed in, so the order above can be tested without touching the
    /// process's own environment.
    fn resolve(var: impl Fn(&str) -> Option<String>, is_terminal: bool) -> Self {
        if var("CLICOLOR_FORCE").is_some_and(|v| v != "0") {
            return Self::ANSI;
        }
        if var("NO_COLOR").is_some() || var("TERM").is_some_and(|t| t == "dumb") {
            return Self::PLAIN;
        }
        if is_terminal { Self::ANSI } else { Self::PLAIN }
    }
}

/// Renders every diagnostic as `byard check` prints them: the
/// machine-readable first line, then a caret-anchored block beneath it
/// (RFC-0006 **C3**, **C7**; RFC-0043 §2).
///
/// # The first line is not negotiable
///
/// `file:line:col: error[kind]: message` is RFC-0006 **C7** and is parsed by
/// editor problem matchers. It is emitted **unstyled and byte-identical** to
/// what `byard check` has always printed. Colouring or reformatting it would
/// break integrations that then go *quiet* rather than failing, which nobody
/// notices for a long time.
///
/// The caret block goes **beneath** it, and that is where `style` applies:
///
/// ```text
/// main.byd:7:14: error[UnknownAttribute]: unknown attribute `colour` on `Column`
///   |
/// 7 |     Column #[colour: 0xFF0000] {
///   |              ^^^^^^
/// ```
///
/// A diagnostic whose span belongs to no file (a project-level error) has a
/// first line and no block: an empty gutter would suggest the context was
/// lost rather than never existing. Lines are joined with `\n`, and the last
/// has none, so the caller chooses how to end the text.
///
/// This is the one renderer. `byard check` calls it and so does an app that
/// does not compile, so the two cannot disagree about what an error looks
/// like.
#[must_use]
pub fn render(errors: &[CompileError], map: &SourceMap, style: Style) -> String {
    use std::fmt::Write as _;

    let Style {
        dim,
        err: red,
        reset,
    } = style;
    let mut out = String::new();
    for (i, err) in errors.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        out.push_str(&map.render_line(err));
        let Some(caret) = map.caret(err) else {
            continue;
        };
        // Built line by line rather than as one continued literal: a `\`
        // continuation in a formatted string is exactly the kind of thing
        // `cargo fmt` rewrites into baked-in indentation, and the gutter's
        // alignment is the only thing holding the block together.
        let gutter = caret.line.to_string();
        let pad = " ".repeat(gutter.len());
        let _ = write!(out, "\n{dim}{pad} |{reset}");
        let _ = write!(out, "\n{dim}{gutter} |{reset} {}", caret.text);
        let _ = write!(out, "\n{dim}{pad} |{reset} ");
        out.extend(std::iter::repeat_n(' ', caret.caret_start));
        out.push_str(red);
        out.extend(std::iter::repeat_n('^', caret.caret_len));
        out.push_str(reset);
    }
    out
}

/// As [`render`], with the first line of each diagnostic and nothing else:
/// what `byard check --short` prints, for scripts that want one line per
/// error.
#[must_use]
pub fn render_short(errors: &[CompileError], map: &SourceMap) -> String {
    errors
        .iter()
        .map(|e| map.render_line(e))
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `CompileError` must be `Send` so a failed parse can be shipped
    /// from the watcher thread to the logic thread (RFC-0002 §"Hot-reload").
    #[test]
    fn compile_error_is_send() {
        fn assert_send<T: Send>() {}
        assert_send::<CompileError>();
    }

    #[test]
    fn render_points_at_the_right_byte_range() {
        // The '@' is at byte offset 2..3.
        let source = "ab@cd";
        let err = CompileError::UnexpectedChar {
            span: Span::new(2, 3),
        };
        let out = err.render(source);

        // The caret line is the last line; its '^' must sit under column 3.
        let caret_line = out.lines().next_back().unwrap();
        let caret_col = caret_line.find('^').unwrap();
        // "  | " prefix is 4 chars, then 2 spaces of padding for cols 0..2.
        assert_eq!(caret_col, 4 + 2, "caret must align under the '@'");
        assert_eq!(caret_line.matches('^').count(), 1);
        assert!(out.contains("line 1, column 3"));
    }

    #[test]
    fn render_underlines_a_multi_byte_span() {
        let source = "View Bad(";
        let err = CompileError::UnexpectedToken {
            span: Span::new(5, 8), // "Bad"
            expected: "a known token".to_string(),
        };
        let out = err.render(source);
        let caret_line = out.lines().next_back().unwrap();
        assert_eq!(caret_line.matches('^').count(), 3, "underline all of 'Bad'");
        assert!(out.contains("expected a known token"));
    }

    #[test]
    fn render_reports_line_number_on_later_lines() {
        let source = "View A() {}\nView B@\n";
        // '@' is on line 2.
        let at = source.find('@').unwrap() as u32;
        let err = CompileError::UnexpectedChar {
            span: Span::new(at, at + 1),
        };
        let out = err.render(source);
        assert!(out.contains("line 2"), "got: {out}");
    }

    #[test]
    fn span_from_range() {
        let s: Span = (3usize..7usize).into();
        assert_eq!(s, Span::new(3, 7));
    }

    // ── render (RFC-0043 §2) ──────────────────────────────────────────────

    /// A program with the one error a misspelt name makes, resolved the way
    /// `byard check` resolves it.
    fn misspelt_program() -> crate::resolve::ResolvedProgram {
        program_from("View Main() {\n    var count = 1\n    Text(\"{cuont}\")\n}\n")
    }

    /// `source`, as `main.byd`, resolved the way `byard check` resolves it.
    fn program_from(source: &str) -> crate::resolve::ResolvedProgram {
        struct NoPackages;
        impl crate::resolve::PackageProvider for NoPackages {
            fn package_files(
                &mut self,
                _dependent: &str,
                _package: &str,
            ) -> Result<Vec<crate::resolve::SourceFile>, String> {
                Ok(Vec::new())
            }
        }
        crate::resolve::resolve_program(
            vec![crate::resolve::SourceFile {
                name: "main.byd".to_string(),
                source: source.to_string(),
            }],
            &mut NoPackages,
        )
    }

    /// A file with CRLF endings draws the same block as one with LF: the
    /// `\r` would otherwise be printed into the source line.
    #[test]
    fn render_drops_the_carriage_return_of_a_crlf_line() {
        let lf = misspelt_program();
        let crlf =
            program_from("View Main() {\r\n    var count = 1\r\n    Text(\"{cuont}\")\r\n}\r\n");
        let crlf_text = render(&crlf.errors, &crlf.source_map, Style::PLAIN);
        assert!(!crlf_text.contains('\r'), "{crlf_text:?}");
        assert_eq!(crlf_text, render(&lf.errors, &lf.source_map, Style::PLAIN));
        let single = CompileError::UnexpectedChar {
            span: Span::new(2, 3),
        }
        .render("ab@cd\r\nxy");
        assert!(!single.contains('\r'), "{single:?}");
    }

    /// The block is the file, the line, the source and a caret run exactly
    /// as long as the name, with the suggestion in the headline.
    #[test]
    fn render_draws_the_first_line_and_a_caret_block() {
        let program = misspelt_program();
        assert!(!program.errors.is_empty(), "the fixture must not compile");
        let text = render(&program.errors, &program.source_map, Style::PLAIN);
        let lines: Vec<&str> = text.lines().collect();
        assert!(
            lines[0].starts_with("main.byd:3:12:"),
            "file, line and column lead: {text}"
        );
        assert!(lines[0].contains("error[UnknownName]"), "{text}");
        assert!(lines[0].contains("did you mean `count`?"), "{text}");
        assert_eq!(lines[1], "  |", "{text}");
        assert_eq!(lines[2], "3 |     Text(\"{cuont}\")", "{text}");
        // `    Text("{` is eleven characters; the caret starts under `cuont`.
        assert_eq!(lines[3], format!("  | {}^^^^^", " ".repeat(11)), "{text}");
        assert!(!text.ends_with('\n'), "the caller ends the text");
    }

    /// RFC-0006 C7: colour never reaches the line editors parse.
    #[test]
    fn render_never_styles_the_first_line() {
        let program = misspelt_program();
        let plain = render(&program.errors, &program.source_map, Style::PLAIN);
        let ansi = render(&program.errors, &program.source_map, Style::ANSI);
        assert!(!plain.contains('\x1b'));
        assert!(ansi.contains("\x1b[31m^^^^^\x1b[0m"), "{ansi:?}");
        assert!(ansi.contains("\x1b[2m3 |\x1b[0m"), "{ansi:?}");
        assert_eq!(plain.lines().next(), ansi.lines().next());
        assert!(!ansi.lines().next().unwrap().contains('\x1b'));
    }

    /// `--short` is the first lines and nothing else.
    #[test]
    fn render_short_is_the_first_lines_only() {
        let program = misspelt_program();
        let short = render_short(&program.errors, &program.source_map);
        assert_eq!(short.lines().count(), program.errors.len());
        assert!(short.lines().all(|l| l.starts_with("main.byd:")), "{short}");
        assert!(!short.contains(" |"), "{short}");
    }

    /// A diagnostic anchored to no file has a headline and no block, and
    /// several are separated by a newline each.
    #[test]
    fn render_gives_a_project_error_no_block_and_joins_with_newlines() {
        let map = SourceMap::default();
        let errors = [
            CompileError::Project {
                span: Span::new(0, 0),
                message: "no byard.toml".to_string(),
            },
            CompileError::Project {
                span: Span::new(0, 0),
                message: "second".to_string(),
            },
        ];
        assert_eq!(
            render(&errors, &map, Style::PLAIN),
            "error[Project]: no byard.toml\nerror[Project]: second"
        );
        assert_eq!(render(&[], &map, Style::PLAIN), "");
    }

    /// The order the doc comment promises, tested without touching the real
    /// environment.
    #[test]
    fn colour_follows_the_documented_precedence() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |key: &str| {
                pairs
                    .iter()
                    .find(|(k, _)| *k == key)
                    .map(|(_, v)| (*v).to_string())
            }
        };
        assert_eq!(Style::resolve(env(&[]), true), Style::ANSI);
        assert_eq!(Style::resolve(env(&[]), false), Style::PLAIN);
        assert_eq!(
            Style::resolve(env(&[("NO_COLOR", "1")]), true),
            Style::PLAIN
        );
        assert_eq!(Style::resolve(env(&[("TERM", "dumb")]), true), Style::PLAIN);
        assert_eq!(
            Style::resolve(env(&[("CLICOLOR_FORCE", "1"), ("NO_COLOR", "1")]), false),
            Style::ANSI
        );
        assert_eq!(
            Style::resolve(env(&[("CLICOLOR_FORCE", "0")]), false),
            Style::PLAIN
        );
    }

    #[test]
    fn type_mismatch_wording_matches_the_operator_kind() {
        let msg = |op: &str, lhs: &str, rhs: &str| {
            let err = CompileError::TypeMismatch {
                span: Span::new(0, 1),
                op: op.to_string(),
                lhs_ty: lhs.to_string(),
                rhs_ty: rhs.to_string(),
            };
            render(&[err], &SourceMap::default(), Style::PLAIN)
        };
        assert!(msg("-", "Str", "Int").contains("cannot combine"));
        assert!(!msg("-", "Str", "Int").contains("compare"));
        assert!(msg("==", "Str", "Int").contains("cannot compare"));
        assert!(msg("??", "Int", "Str").contains("fallback"));
        assert!(msg("Set", "Int", "List").contains("list of items"));
        assert!(msg("sum", "List<Str>", "a list of numbers").contains("sum()"));
        assert!(msg("match", "Int", "Str").contains("match"));
    }
}
