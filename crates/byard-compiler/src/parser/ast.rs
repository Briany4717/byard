//! The typed, fully-owned AST (RFC-0002 §"Data structures"; RFC-0003 attrs/`Fn`).
//!
//! Every node owns all of its data, no borrows into the source text,
//! so hot-reload can re-parse and structurally diff a new tree against the
//! running one without lifetime entanglement, and a `CompiledView` carrying
//! this AST is `Send` for the file-watcher → logic-thread channel.
//!
//! The AST is **immutable after parse**: reactivity/`is_reactive` metadata lives
//! in side-tables (RFC-0002 D3, RFC-0004 §10), never on these nodes.

use crate::diagnostics::Span;
use crate::symbol::Symbol;

/// A type annotation (`type := IDENT ("<" type ("," type)* ">")?`), extended
/// with the function type `Fn(...)` for callback props (RFC-0003 E2).
#[derive(Clone, Debug, PartialEq)]
pub enum Type {
    /// A named (optionally generic) type, e.g. `Str`, `Int`, `List<Str>`.
    Named {
        /// The type's name.
        name: Symbol,
        /// Generic arguments, if any (`List<Str>` ⇒ `[Str]`).
        args: Vec<Type>,
        /// Source span.
        span: Span,
    },
    /// `T?`, a value that may be nothing: a `var`, a `let`, a result written
    /// with it. (A parameter's `T?` is its own flag, [`Param::optional`].)
    Optional {
        /// The type of the value when there is one.
        inner: Box<Type>,
        /// Source span.
        span: Span,
    },
    /// A function type `Fn(P0, P1, ...) -> R` (RFC-0003 E2). `ret` is `None`
    /// for a callback with no declared return.
    Function {
        /// Parameter types.
        params: Vec<Type>,
        /// Optional return type.
        ret: Option<Box<Type>>,
        /// Source span.
        span: Span,
    },
}

impl Type {
    /// The source span of this type.
    #[must_use]
    pub fn span(&self) -> Span {
        match self {
            Self::Named { span, .. }
            | Self::Function { span, .. }
            | Self::Optional { span, .. } => *span,
        }
    }
}

/// What an arm of a `match` is for (RFC: `match`).
#[derive(Clone, Debug, PartialEq)]
pub enum Pattern {
    /// `.case`, or `Enum.case`: one case of an enum.
    Case {
        /// The enum when written (`Load.idle`), `None` for the short `.idle`.
        enum_name: Option<Symbol>,
        /// The case.
        name: Symbol,
        /// The names a case that carries values binds, in the order of its
        /// fields: `.failed(message)`.
        binds: Vec<Symbol>,
        /// Source span.
        span: Span,
    },
    /// A literal (`true`, `3`, `"a"`) a `Bool`, an `Int` or a `Str` is compared with.
    Literal(Expr),
    /// `else`, every case the arms above do not name.
    Else(Span),
}

impl Pattern {
    /// The source span of this pattern.
    #[must_use]
    pub fn span(&self) -> Span {
        match self {
            Self::Case { span, .. } | Self::Else(span) => *span,
            Self::Literal(e) => e.span(),
        }
    }
}

/// One arm of a `match`: `pattern => body`.
#[derive(Clone, Debug, PartialEq)]
pub struct Arm<B> {
    /// What the arm is for.
    pub pattern: Pattern,
    /// What it is: a value for `match` as an expression, members for a view member.
    pub body: B,
    /// Source span.
    pub span: Span,
}

/// A `View`/`fn` parameter (`param := IDENT (":" type)?`). The annotation is
/// optional in the AST; D9's "annotation required here" rule is enforced by the
/// checker (M5), not the parser.
#[derive(Clone, Debug, PartialEq)]
pub struct Param {
    /// Parameter name.
    pub name: Symbol,
    /// Declared type, if written.
    pub ty: Option<Type>,
    /// Default value expression (`= expr`), if written (RFC-0007 D-B). A
    /// defaulted parameter omitted at a user-view call site evaluates this in
    /// the callee scope.
    pub default: Option<Expr>,
    /// Whether the parameter is a binding, declared `bind name: Type`
    /// (RFC-0051): the caller passes a `var`, and the view reads and writes it
    /// as its own.
    pub bind: bool,
    /// Whether the type was written `T?` (RFC-0065): the call may leave the
    /// parameter out (`= none`) or pass `none`, and the view reads it with `??`
    /// or inside a `!= none` branch.
    pub optional: bool,
    /// Source span.
    pub span: Span,
}

/// A top-of-file package import (RFC-0008 Pillar A/B, decisions D-F/D-G).
///
/// Three surface forms, all resolved against the manifest-declared dependency
/// set (never a path string, the two-layer rule, RFC-0001 §1):
///
/// - `use material`, qualified access as `material.Card`;
/// - `use material as m`, qualified access under an explicit alias, `m.Card`;
/// - `use material.{Card, Chip}`, selective bare imports (`Card`, `Chip`),
///   legal only while unambiguous (a collision is a `NameCollision` demanding
///   an alias, D-G).
///
/// `alias` and `symbols` are grammatically exclusive: the selective form has
/// no `as` clause.
#[derive(Clone, Debug, PartialEq)]
pub struct UseDecl {
    /// The imported package name, as declared in `[dependencies]`.
    pub package: Symbol,
    /// The explicit alias (`as m`), if written.
    pub alias: Option<Symbol>,
    /// Selective bare imports (`.{A, B}`), each with its own span for precise
    /// per-symbol diagnostics. `None` for the whole-package forms.
    pub symbols: Option<Vec<(Symbol, Span)>>,
    /// Source span of the whole declaration.
    pub span: Span,
}

/// The view a program renders: the one named `Main` when there is one,
/// otherwise the first.
///
/// Helper views written above `Main` are a natural way to write a file, and
/// the runner used to render whichever came first, so an example with a
/// helper at the top showed that helper alone and nothing said why.
#[must_use]
pub fn root_view(views: &[ViewDecl]) -> Option<&ViewDecl> {
    views
        .iter()
        .find(|v| v.name.as_str() == "Main")
        .or_else(|| views.first())
}

/// A whole `.byd` file is a list of [`ViewDecl`]s (D11: multiple `View`s per
/// file are allowed).
#[derive(Clone, Debug, PartialEq)]
pub struct ViewDecl {
    /// View name.
    pub name: Symbol,
    /// Declared parameters.
    pub params: Vec<Param>,
    /// The view body, declarations, elements, control flow, a style block.
    pub body: Vec<Member>,
    /// Source span.
    pub span: Span,
    /// The program's top-level functions, shared by every view of the
    /// program (one `Arc`, set by `parse` for a lone file and by
    /// `resolve_program` for a project). Carried on each view so that any
    /// path that loads views loads the functions with them, and none can
    /// forget to.
    pub helpers: std::sync::Arc<Vec<FnDecl>>,
    /// The program's record types (`type Place = { … }`), shared like
    /// `helpers` and for the same reason.
    pub records: std::sync::Arc<Vec<RecordDecl>>,
    /// The program's top-level constants (`let gap = 8`), shared like
    /// `helpers` and for the same reason.
    pub consts: std::sync::Arc<Vec<ConstDecl>>,
    /// The program's enums (`enum Variant { … }`), shared like `helpers` and
    /// for the same reason.
    pub enums: std::sync::Arc<Vec<EnumDecl>>,
    /// Written `private View …`: a consumer of the package cannot name it
    /// (RFC-0055). Accepted, and without effect, in an app.
    pub private: bool,
    /// The edition of each file of the program, shared like `helpers`, so
    /// whatever loads the views loads the editions with them. Empty for a lone
    /// file, which is the baseline.
    pub editions: std::sync::Arc<crate::edition::EditionMap>,
}

/// A record type declared at file level: `type Place = { name: Str,
/// latitude: Float }`. A name the type checker knows the fields of, for data
/// that arrives as records (JSON) and has no other declaration.
#[derive(Clone, Debug, PartialEq)]
pub struct RecordDecl {
    /// The type's name.
    pub name: Symbol,
    /// The type's parameters, `T` in `type Page<T> = { items: List<T> }`:
    /// names its fields use for the types a use of it gives
    /// (`Page<Item>`). Empty for a type that takes none, and for a context.
    pub type_params: Vec<Symbol>,
    /// Its fields, in the order written.
    pub fields: Vec<RecordField>,
    /// Written `private type …` (RFC-0055).
    pub private: bool,
    /// Declared `context Name { … }` rather than `type` (RFC-0065): the fields
    /// carry defaults, and a view `provide`s and `inject`s it.
    pub context: bool,
    /// Declared `store Name { … }` (a context with one instance for the whole
    /// program, which any view reads and writes): `context` is set as well.
    pub store: bool,
    /// `store Name persist "key" { … }`: the key the store is kept under
    /// between runs, in the app's `Store`.
    pub persist: Option<String>,
    /// Source span.
    pub span: Span,
}

/// A top-level constant: `let gap = 8`, or `let gap: Int = 8`. Pure, shared by
/// every file of its project or package, and reached from another package as
/// `m.gap` (RFC-0055).
#[derive(Clone, Debug, PartialEq)]
pub struct ConstDecl {
    /// The name; a package's constants are canonical (`kit.gap`) once
    /// resolved.
    pub name: Symbol,
    /// The declared type, if written (else inferred from `init`).
    pub ty: Option<Type>,
    /// The value, an expression of other constants and functions.
    pub init: Expr,
    /// Written `private let …`.
    pub private: bool,
    /// Source span.
    pub span: Span,
}

/// A top-level enum: `enum Variant { filled, tonal }`. A closed set of named
/// cases, written `Variant.tonal` (RFC-0055).
#[derive(Clone, Debug, PartialEq)]
pub struct EnumDecl {
    /// The name; a package's enums are canonical (`kit.Variant`) once
    /// resolved.
    pub name: Symbol,
    /// The cases, in the order written, each with its span.
    pub cases: Vec<(Symbol, Span)>,
    /// The cases that carry values (`failed(message: Str)`), each with its
    /// fields in the order written. A case not named here is its name alone.
    pub fields: Vec<(Symbol, Vec<(Symbol, Type)>)>,
    /// Written `private enum …`.
    pub private: bool,
    /// Source span.
    pub span: Span,
}

/// The built-in `MemoryPressure` enum (`moderate`, `critical`), available in
/// every program (RFC-0072 §4).
#[must_use]
pub(crate) fn memory_pressure_enum() -> EnumDecl {
    EnumDecl {
        name: Symbol::intern("MemoryPressure"),
        cases: vec![
            (Symbol::intern("moderate"), Span::new(0, 0)),
            (Symbol::intern("critical"), Span::new(0, 0)),
        ],
        fields: Vec::new(),
        private: false,
        span: Span::new(0, 0),
    }
}

/// One field of a [`RecordDecl`]: `name: Type`, or `name: Type?` for one a
/// value may leave out.
#[derive(Clone, Debug, PartialEq)]
pub struct RecordField {
    /// The field's name.
    pub name: Symbol,
    /// Its type.
    pub ty: Type,
    /// Whether a value may leave it out (`?`).
    pub optional: bool,
    /// The default, written `= expr`: every field of a context has one
    /// (RFC-0065). A `type`'s field has none.
    pub default: Option<Expr>,
}

/// A top-level `fn` (RFC-0002, top-level functions): a pure helper visible to
/// every view of its project, and to other projects through its package's
/// name (`b.helper(...)`).
#[derive(Clone, Debug, PartialEq)]
pub struct FnDecl {
    /// The name; a package's functions are canonical (`brand.helper`) once
    /// resolved.
    pub name: Symbol,
    /// The type parameters, `T` in `fn first<T>(…)`: names a call gives a
    /// type to, by the arguments it passes.
    pub type_params: Vec<Symbol>,
    /// Declared parameters.
    pub params: Vec<Param>,
    /// Declared return type, if written.
    pub ret: Option<Type>,
    /// The body, a pure expression of the parameters.
    pub body: Expr,
    /// Written `private fn …` (RFC-0055).
    pub private: bool,
    /// Source span.
    pub span: Span,
}

/// A top-level `preview "name" #[…] { answer …  Call(…) }` (RFC-0077 §7): a
/// named use of a view with sample values, drawn by `byard shot --preview`,
/// `byard test` and Glowjar. Never part of the program an app runs.
#[derive(Clone, Debug, PartialEq)]
pub struct PreviewDecl {
    /// The name, as written between the quotes.
    pub name: String,
    /// Where the name's string literal is, quotes included.
    pub name_span: Span,
    /// The `#[ … ]` options (`size`, `scheme`), checked by the resolver.
    pub attrs: Vec<Attr>,
    /// The `answer` clauses, in written order.
    pub answers: Vec<AnswerDecl>,
    /// The one view call the preview draws.
    pub call: ElementNode,
    /// The `{ … }` body, both braces included.
    pub body_span: Span,
    /// Source span, from `preview` to the closing `}`.
    pub span: Span,
}

/// `answer Controller.method(patterns) after ms => result`: what a controller
/// call made while a preview runs gives back (RFC-0077 §7, Q5).
#[derive(Clone, Debug, PartialEq)]
pub struct AnswerDecl {
    /// The controller's type name, as an `inject` names it.
    pub controller: Symbol,
    /// The method answered.
    pub method: Symbol,
    /// Where `Controller.method` is written.
    pub target_span: Span,
    /// One pattern per argument; a call with another number of arguments is
    /// not answered by this clause.
    pub patterns: Vec<AnswerPattern>,
    /// `after ms`: how long the answer takes, on the preview's clock.
    pub after_ms: Option<u32>,
    /// What the call gives.
    pub result: AnswerResult,
    /// Source span of the whole clause.
    pub span: Span,
}

/// One argument pattern of an [`AnswerDecl`].
#[derive(Clone, Debug, PartialEq)]
pub enum AnswerPattern {
    /// `_`: any value.
    Any(Span),
    /// A literal (a number, a text without `{ }`, `true` or `false`), equal to
    /// the argument.
    Value(Expr),
}

/// What an [`AnswerDecl`] gives the call it answers.
#[derive(Clone, Debug, PartialEq)]
pub enum AnswerResult {
    /// `ok(expr)`: the call succeeds with this value.
    Ok(Expr),
    /// `err(expr)`: the call fails with this value.
    Err(Expr),
    /// `items(list) every ms`: a stream method's items, in order, one per
    /// interval or all at once; the stream then stays open.
    Items {
        /// The items, a list expression.
        list: Expr,
        /// The interval between two items, when written.
        every_ms: Option<u32>,
    },
}

impl AnswerResult {
    /// The expression whose value is given back.
    #[must_use]
    pub const fn value(&self) -> &Expr {
        match self {
            Self::Ok(e) | Self::Err(e) | Self::Items { list: e, .. } => e,
        }
    }

    /// [`Self::value`], to be changed in place.
    pub fn value_mut(&mut self) -> &mut Expr {
        match self {
            Self::Ok(e) | Self::Err(e) | Self::Items { list: e, .. } => e,
        }
    }
}

/// A member of a `View` body. Replaces the prior draft's flat `Stmt`: a View
/// body holds declarations, elements, control flow, and a style block.
#[derive(Clone, Debug, PartialEq)]
pub enum Member {
    /// `var x = init`, a reactive source (lowers to `Signal::new_in`).
    Var {
        /// Binding name.
        name: Symbol,
        /// Declared type, if written (else inferred from `init`; D9).
        ty: Option<Type>,
        /// Initializer expression.
        init: Expr,
        /// Source span.
        span: Span,
    },
    /// `let y = expr`, a computed/constant binding (lowers to a memo).
    Let {
        /// Binding name.
        name: Symbol,
        /// Declared type, if written.
        ty: Option<Type>,
        /// Initializer expression.
        init: Expr,
        /// Source span.
        span: Span,
    },
    /// `fn f(params) -> ret => body`, a computed helper (memo).
    Fn {
        /// Function name.
        name: Symbol,
        /// The type parameters, `T` in `fn first<T>(…)`.
        type_params: Vec<Symbol>,
        /// Parameters.
        params: Vec<Param>,
        /// Declared return type, if written.
        ret: Option<Type>,
        /// Body expression.
        body: Expr,
        /// Source span.
        span: Span,
    },
    /// `inject T as name`, ambient lookup at the controller boundary.
    Inject {
        /// The injected type.
        ty: Type,
        /// Local binding name.
        name: Symbol,
        /// Source span.
        span: Span,
    },
    /// `provide Name(field: expr, …)`, the values a view gives to everything it
    /// draws, slots included (RFC-0065 §1).
    Provide {
        /// The context provided, a named type.
        ty: Type,
        /// The fields written, `field: value`.
        fields: Vec<Arg>,
        /// Source span.
        span: Span,
    },
    /// An intrinsic or user-`View` element.
    Element(ElementNode),
    /// `match scrutinee { .case => members … }`, one arm's members drawn: the
    /// view-member form of [`Expr::Match`].
    Match {
        /// The value matched.
        scrutinee: Expr,
        /// The arms, in written order.
        arms: Vec<Arm<Vec<Member>>>,
        /// Source span.
        span: Span,
    },
    /// `for item in iter { ... }`, structural reactivity.
    For {
        /// Loop variable.
        var: Symbol,
        /// The optional index variable of the `for i, item in items` form
        /// (RFC-0025 §"Stagger", whose `delay: i * 50ms` needs it). Bound to the
        /// item's zero-based position.
        index: Option<Symbol>,
        /// Iterable expression.
        iter: Expr,
        /// The `key <expr>` of a keyed `for` (RFC-0068 §4b), read over the loop
        /// variable. Items whose key survives a list change keep their mount.
        key: Option<Expr>,
        /// Loop body.
        body: Vec<Member>,
        /// Source span.
        span: Span,
    },
    /// `when cond { ... } else { ... }` or `when let name = expr { ... } else { ... }`,
    /// structural reactivity.
    When {
        /// Optional `let name =` binding: when `Some`, `cond` is the optional
        /// value tested against `none` and bound to `name` inside `then`.
        binding: Option<(Symbol, Span)>,
        /// Condition (or optional expression when `binding` is `Some`).
        cond: Expr,
        /// Then-branch members.
        then: Vec<Member>,
        /// Optional else-branch members.
        els: Option<Vec<Member>>,
        /// Source span.
        span: Span,
    },
    /// `route "/detail/:id" {|params| … }` / `tab "home" { … }`, one case of a
    /// navigation container (RFC-0026). A `tab` is a `route` whose pattern is a
    /// plain literal name and which never binds params, so both share one node;
    /// [`kind`](RouteKind) records which keyword was written, for diagnostics and
    /// for the placement rule (a `route` belongs to a `NavStack`, a `tab` to a
    /// `NavHost`).
    Route {
        /// Which keyword introduced this case.
        kind: RouteKind,
        /// The written pattern (`/detail/:id`, `home`), verbatim. Compiled to
        /// segments at lower time.
        pattern: String,
        /// The optional `{|params| … }` binding, bound to the route's extracted
        /// parameters as a record.
        params: Option<Symbol>,
        /// The case's body.
        body: Vec<Member>,
        /// Source span of the pattern literal alone (for pattern diagnostics).
        pattern_span: Span,
        /// Source span.
        span: Span,
    },
    /// `on mount => action` / `on unmount => action` / `on open(item) =>
    /// action` / `on notification_click(id) => action`, a lifecycle effect
    /// (RFC-0028 §4b, RFC-0073 §5, §6).
    ///
    /// The entry point a data-backed screen needs: something has to ask for
    /// the data when the screen appears, and every other action position in
    /// `byld` is driven by an input the user has to perform first. It is a
    /// structural effect (RFC-0018), so it mounts and unmounts with its
    /// enclosing scope, and a `when` that brings a screen back runs `on mount`
    /// again rather than showing whatever the previous mount had loaded.
    Lifecycle {
        /// Which edge or delivery runs it.
        kind: LifecycleKind,
        /// The name the delivered value binds to: `on open(item)`'s item,
        /// `on notification_click(id)`'s id.
        binding: Option<Symbol>,
        /// The action to run at that edge.
        action: Expr,
        /// Source span.
        span: Span,
    },
    /// `every 5min => action` / `after 2s => action`, a timer effect
    /// (RFC-0029 §5).
    ///
    /// A structural effect like [`Member::Lifecycle`], and for the same
    /// reason: a timer belongs to the scope that declared it, so a screen that
    /// unmounts stops polling instead of leaving a task running against a view
    /// nobody can see.
    ///
    /// Coarse by design. `every 16ms` is not a substitute for the animation
    /// runtime (RFC-0010), which evaluates on the GPU; a timer runs its action
    /// on the logic thread and is for seconds-scale refresh.
    Timer {
        /// `true` for `every` (repeating), `false` for `after` (one-shot).
        every: bool,
        /// The interval or delay, in milliseconds: a literal (`300ms`, `2s`) or
        /// any expression that is a number of them (`wait * 1ms`).
        dur: Expr,
        /// The action to run on each fire.
        action: Expr,
        /// Source span.
        span: Span,
    },
    /// `shortcut "mod+t" #[enabled: …] => action`, an app-level key binding
    /// (RFC-0071 §2).
    ///
    /// Active while its enclosing scope is mounted, in every window of the
    /// program, wherever focus is. A press first goes to a focused text field's
    /// editing keys and to the focused element's `key_down`, and only an
    /// unhandled one reaches the shortcut table.
    Shortcut {
        /// The chord as written, `mod+shift+]`.
        chord: String,
        /// Source span of the chord literal alone.
        chord_span: Span,
        /// The attributes written on it: `enabled:` and `repeat:`.
        attrs: Vec<Attr>,
        /// The action a press runs.
        action: Expr,
        /// Source span.
        span: Span,
    },
    /// `on measure => action`, an element's own laid-out rect delivered back to
    /// it as a reactive value (RFC-0038).
    ///
    /// Written as a member of the element it measures, because that is the
    /// element it is *about*: the enclosing element consumes it at lower time
    /// and it never reaches the child list, so a subtree that declares no
    /// `on measure` carries nothing.
    ///
    /// The action's payload binding is `it`, a `Size { w, h }` record. Unlike
    /// [`Member::Lifecycle`] and [`Member::Timer`], this is not a structural
    /// effect: it fires from a post-layout step, once per frame in which the
    /// element's rect changed, and never on its own schedule.
    Measure {
        /// The action to run when the rect changes, with `it` bound to the
        /// measured size.
        action: Expr,
        /// Source span.
        span: Span,
    },
    /// `on change(a, b) => action`, an action run when a value it names
    /// changes while the scope is mounted.
    ///
    /// A structural effect like [`Member::Lifecycle`]: it belongs to the scope
    /// that declared it and stops with it. It does not run on mount, which is
    /// what `on mount` is for; the two together are "load, and load again when
    /// what was asked for changes".
    Change {
        /// The values watched. The action runs when any of them differs from
        /// what it was the last time the scope settled.
        watched: Vec<Expr>,
        /// The action to run.
        action: Expr,
        /// Source span.
        span: Span,
    },
    /// `on memory_pressure(level) => action`, a lifecycle effect run when
    /// the system reports memory pressure (`MemoryPressure.moderate` or
    /// `MemoryPressure.critical`), after the engine's own trim (RFC-0072 §4).
    MemoryPressure {
        /// The parameter name bound to the `MemoryPressure` enum value.
        param: Symbol,
        /// Source span of the parameter name.
        param_span: Span,
        /// The action to run.
        action: Expr,
        /// Source span.
        span: Span,
    },
    /// `style { .class #[...] ... }`, scoped style rules (static; D5).
    Style {
        /// The style rules.
        rules: Vec<StyleRule>,
        /// Source span.
        span: Span,
    },
    /// A bare expression statement (e.g. a call).
    Expr(Expr),
}

impl Member {
    /// The source span of this member, from its first token to its last.
    #[must_use]
    pub fn span(&self) -> Span {
        match self {
            Self::Var { span, .. }
            | Self::Let { span, .. }
            | Self::Fn { span, .. }
            | Self::Inject { span, .. }
            | Self::Provide { span, .. }
            | Self::Match { span, .. }
            | Self::For { span, .. }
            | Self::When { span, .. }
            | Self::Route { span, .. }
            | Self::Lifecycle { span, .. }
            | Self::Timer { span, .. }
            | Self::Shortcut { span, .. }
            | Self::Measure { span, .. }
            | Self::Change { span, .. }
            | Self::MemoryPressure { span, .. }
            | Self::Style { span, .. } => *span,
            Self::Element(element) => element.span,
            Self::Expr(expr) => expr.span(),
        }
    }
}

/// Which edge or delivery a [`Member::Lifecycle`] runs on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LifecycleKind {
    /// `on mount => action`, once each time the enclosing scope mounts.
    Mount,
    /// `on unmount => action`, once each time it unmounts.
    Unmount,
    /// `on open(item) => action`, when the system hands the app a URL or a
    /// file (RFC-0073 §6).
    Open,
    /// `on notification_click(id) => action`, when the user clicks a system
    /// notification the app posted (RFC-0073 §5).
    NotificationClick,
}

impl LifecycleKind {
    /// The words after `on`, for diagnostics and the language server.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Mount => "mount",
            Self::Unmount => "unmount",
            Self::Open => "open",
            Self::NotificationClick => "notification_click",
        }
    }
}

/// One result arm of an async controller call (RFC-0028 §4):
/// `ok report => { … }`.
///
/// The binding is exactly RFC-0019's callback-prop shape, one parameter bound
/// over an action body, which is why an arm needs no new evaluation machinery:
/// the reply is delivered as the arm's payload, the same way an event payload
/// reaches an `#[pointer_move(e) => …]` handler.
#[derive(Clone, Debug, PartialEq)]
pub struct ResultArm {
    /// The name the reply (or error record) binds to inside the body.
    pub binding: Symbol,
    /// The arm's action body.
    pub action: Box<Expr>,
    /// Source span.
    pub span: Span,
}

/// Which navigation keyword introduced a [`Member::Route`] (RFC-0026).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteKind {
    /// `route "/detail/:id" { … }`, a `NavStack` case; the pattern may carry
    /// `:param` and `*` segments.
    Route,
    /// `tab "home" { … }`, a `NavHost` case; the pattern is a plain name.
    Tab,
}

impl RouteKind {
    /// The keyword as written, for diagnostics.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Route => "route",
            Self::Tab => "tab",
        }
    }

    /// The navigation container this case belongs inside.
    #[must_use]
    pub const fn container(self) -> &'static str {
        match self {
            Self::Route => "NavStack",
            Self::Tab => "NavHost",
        }
    }
}

/// An element: `IDENT ("(" content ")")? attr_block? ("{" children "}" | "=>" action)`.
#[derive(Clone, Debug, PartialEq)]
pub struct ElementNode {
    /// The manifest contract when no Rust implementation is linked.
    pub declaration: Option<crate::resolve::ViewDeclaration>,
    /// Intrinsic (`Column`, `Text`, …) or user-`View` name.
    pub name: Symbol,
    /// Positional `(...)` content (a `Text`'s string, a `Button`'s label).
    pub content: Vec<Arg>,
    /// `#[...]` properties / config / events.
    pub attrs: Vec<Attr>,
    /// The `=> action` shorthand (the hoisted primary `tap` event), if present.
    pub action: Option<Expr>,
    /// The `{ ... }` children block.
    pub children: Vec<Member>,
    /// `as <name>`, tagging this element as an anchor an overlay can be placed
    /// against (RFC-0036).
    ///
    /// Scoped to the view it is written in and resolved lexically: an overlay
    /// may only anchor to a name declared *before* it. That is what makes an
    /// anchor cycle impossible to write rather than something to detect at
    /// runtime, and it is the order a reader follows anyway.
    pub anchor_name: Option<Symbol>,
    /// Where each delimited part of the call was written, for tools that edit
    /// the text at those places (`edit`).
    pub spans: ElementSpans,
    /// Source span.
    pub span: Span,
}

/// Where the parts of an [`ElementNode`] were written: the name, and each
/// bracketed part from its opening bracket to its closing one, both included.
/// A part that was not written is `None`.
///
/// An editor inserts into these places (an attribute into `#[ ]`, a child
/// into `{ }`) without reading the tokens again, and adds the part where it is
/// missing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ElementSpans {
    /// The name, a qualified one (`m.Card`) whole.
    pub name: Span,
    /// The `( … )` of the positional content.
    pub content: Option<Span>,
    /// The `#[ … ]` attribute list. Attributes the body adds (an `on hover`
    /// block's) are in [`ElementNode::attrs`] but not inside it.
    pub attrs: Option<Span>,
    /// The `{ … }` children block, `on <state>` blocks in it included.
    pub children: Option<Span>,
}

impl ElementSpans {
    /// An element with only its name, which is also how an element the
    /// compiler makes (a menu's overlay) is described: at the span it stands
    /// for, with no bracketed part.
    #[must_use]
    pub const fn bare(name: Span) -> Self {
        Self {
            name,
            content: None,
            attrs: None,
            children: None,
        }
    }
}

impl ElementNode {
    /// A change handler supplies the write side of a controlled value.
    pub(crate) fn controlled(&self, edition: crate::edition::Edition) -> bool {
        edition >= crate::edition::Edition::E2027
            && matches!(self.name.as_str(), "Slider" | "Toggle" | "Checkbox")
            && self.attrs.iter().any(|a| a.name.as_str() == "value")
            && !self.attrs.iter().any(|a| a.name.as_str() == "bind")
            && self.attrs.iter().any(|a| {
                a.name.as_str() == "change"
                    && matches!(
                        a.kind,
                        AttrKind::Event {
                            payload: Some(_),
                            ..
                        }
                    )
            })
    }

    /// The members of every slot block written as an argument of this call
    /// (RFC-0062), in written order: elements in them are part of this view's
    /// body as much as its children are.
    pub fn slot_members(&self) -> impl Iterator<Item = &[Member]> {
        let attrs = self.attrs.iter().filter_map(|a| match &a.kind {
            AttrKind::Prop { value } => Some(value),
            _ => None,
        });
        self.content
            .iter()
            .map(|a| &a.value)
            .chain(attrs)
            .filter_map(|v| match v {
                Expr::SlotBlock { members, .. }
                | Expr::Lambda {
                    slot: Some(members),
                    ..
                } => Some(members.as_slice()),
                _ => None,
            })
    }

    /// This call with each `{ … }` argument that reads both ways settled by
    /// the callee's parameters (RFC-0062 §2): the actions for a name `is_callback`
    /// says is an `Fn`, the elements for any other. `None` when no argument
    /// was ambiguous, which is nearly every call.
    #[must_use]
    pub fn with_blocks_settled(
        &self,
        is_slot: impl Fn(&Symbol) -> bool,
        is_callback: impl Fn(&Symbol) -> bool,
    ) -> Option<ElementNode> {
        let ambiguous = |v: &Expr| matches!(v, Expr::Lambda { slot: Some(_), .. });
        let any = self.content.iter().any(|a| ambiguous(&a.value))
            || self
                .attrs
                .iter()
                .any(|a| matches!(&a.kind, AttrKind::Prop { value } if ambiguous(value)));
        if !any {
            return None;
        }
        let settle = |name: Option<&Symbol>, value: &Expr| -> Option<Expr> {
            let Expr::Lambda {
                slot: Some(members),
                params,
                types,
                body,
                span,
            } = value
            else {
                return None;
            };
            // Elements for a `Slot`, and for a parameter that is no callback
            // either, so that the checker can say it wanted a `Slot`.
            Some(if name.is_some_and(|n| is_slot(n) || !is_callback(n)) {
                Expr::SlotBlock {
                    members: members.clone(),
                    span: *span,
                }
            } else {
                Expr::Lambda {
                    params: params.clone(),
                    types: types.clone(),
                    body: body.clone(),
                    slot: None,
                    span: *span,
                }
            })
        };
        let mut node = self.clone();
        for arg in &mut node.content {
            if let Some(settled) = settle(arg.name.as_ref(), &arg.value) {
                arg.value = settled;
            }
        }
        for attr in &mut node.attrs {
            let name = attr.name.clone();
            if let AttrKind::Prop { value } = &mut attr.kind {
                if let Some(settled) = settle(Some(&name), value) {
                    *value = settled;
                }
            }
        }
        Some(node)
    }
}

/// One `#[...]` attribute: either a property (`name: expr`) or an engine event
/// (`name(payload)? => expr`), RFC-0003 D4-bis. The kind is decided
/// syntactically by the separator; a mismatch against the intrinsic's contract
/// is a *checker* error, not a parse error.
#[derive(Clone, Debug, PartialEq)]
pub struct Attr {
    /// Attribute name.
    pub name: Symbol,
    /// The sub-property axis, if written as `name.axis: value` (RFC-0011
    /// §"Dual surface", e.g. `translate.y: 2`). `None` for the ordinary
    /// `name: value` / `name(payload)? => action` forms.
    pub axis: Option<Symbol>,
    /// Whether this is a property binding or an engine event.
    pub kind: AttrKind,
    /// Source span.
    pub span: Span,
}

/// The two attribute flavors distinguished by the `:` vs `=>` separator.
#[derive(Clone, Debug, PartialEq)]
pub enum AttrKind {
    /// `name: value`, binds a value (including reactive props and callback
    /// props, since a function *value* is still a value).
    Prop {
        /// The bound value expression.
        value: Expr,
    },
    /// `name(payload)? => action`, maps an engine event to an action; the
    /// optional `payload` binds the event record (e.g. `pointer_move(e)`).
    Event {
        /// The optional payload binding.
        payload: Option<Symbol>,
        /// The action expression.
        action: Expr,
    },
    /// `..expr`, a style spread (RFC-0016): splice the attributes of the
    /// [`StyleValue`](Expr::StyleValue) `expr` resolves to into this list, in
    /// written order, before any inline attributes override them. The owning
    /// [`Attr`]'s `name` is empty for a spread.
    Spread {
        /// The style expression being spread (an identifier bound to a style,
        /// or an inline `style { … }`).
        value: Expr,
    },
}

/// One engine-owned interaction state an `on <state> { }` block (RFC-0016/
/// RFC-0024) can target. The engine reports these via `StyleState`; several
/// combined with `+` form a compound selector (RFC-0024), and matching blocks
/// apply by specificity (state count) then declaration order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StyleStateKind {
    /// The pointer is over the element.
    Hover,
    /// The element is being pressed (pointer down inside it).
    Pressed,
    /// The element holds keyboard focus.
    Focused,
    /// The element is disabled (also gates event dispatch, RFC-0012 §S5).
    Disabled,
    /// A value-widget's value is true (`Checkbox`/`Toggle`), RFC-0024.
    Checked,
    /// The element is the active selection (`selected:`, or a `RadioButton`
    /// whose `bind == value`), RFC-0024.
    Selected,
    /// The element's `invalid:` prop is true (form validation), RFC-0024.
    Invalid,
    /// A `Checkbox`'s `indeterminate:` mixed state, RFC-0024.
    Indeterminate,
    /// The element is being dragged past the drag threshold, RFC-0024.
    Dragging,
    /// The element holds keyboard focus *and* focus got there by the
    /// keyboard (or into a text field), so a ring is wanted (RFC-0052).
    FocusVisible,
    /// The element, or an element inside it, holds keyboard focus (RFC-0062).
    FocusWithin,
    /// The element's first frame: the values it arrives from (RFC-0066 §3).
    Enter,
    /// The element is leaving, kept drawn until its motion ends: the values it
    /// goes to (RFC-0066 §3).
    Leave,
    /// An accepted drop is hovering the element (RFC-0073 §2).
    DropTarget,
}

impl StyleStateKind {
    /// Parses a state name; `None` for an unrecognized state (a compile error,
    /// [`CompileError::UnknownStyleState`]).
    ///
    /// [`CompileError::UnknownStyleState`]: crate::diagnostics::CompileError::UnknownStyleState
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "hover" => Some(Self::Hover),
            "pressed" => Some(Self::Pressed),
            "focused" => Some(Self::Focused),
            "disabled" => Some(Self::Disabled),
            "checked" => Some(Self::Checked),
            "selected" => Some(Self::Selected),
            "invalid" => Some(Self::Invalid),
            "indeterminate" => Some(Self::Indeterminate),
            "dragging" => Some(Self::Dragging),
            "focus_visible" => Some(Self::FocusVisible),
            "focus_within" => Some(Self::FocusWithin),
            "enter" => Some(Self::Enter),
            "leave" => Some(Self::Leave),
            "drop_target" => Some(Self::DropTarget),
            _ => None,
        }
    }

    /// The canonical spelling of this state, for diagnostics.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Hover => "hover",
            Self::Pressed => "pressed",
            Self::Focused => "focused",
            Self::Disabled => "disabled",
            Self::Checked => "checked",
            Self::Selected => "selected",
            Self::Invalid => "invalid",
            Self::Indeterminate => "indeterminate",
            Self::Dragging => "dragging",
            Self::FocusVisible => "focus_visible",
            Self::FocusWithin => "focus_within",
            Self::Enter => "enter",
            Self::Leave => "leave",
            Self::DropTarget => "drop_target",
        }
    }

    /// Every state name, for `closest_match` suggestions.
    pub const NAMES: [&'static str; 14] = [
        "hover",
        "pressed",
        "focused",
        "disabled",
        "checked",
        "selected",
        "invalid",
        "indeterminate",
        "dragging",
        "focus_visible",
        "focus_within",
        "enter",
        "leave",
        "drop_target",
    ];
}

/// An `on <state> { attr* }` block inside a `style { }` value (RFC-0016): the
/// attributes that apply only while the element is in the engine-owned `state`.
/// Resolved at render time against the live `StyleState` mask, the *only*
/// sanctioned dynamism in an otherwise-static style (D8).
#[derive(Clone, Debug, PartialEq)]
pub struct StateBlock {
    /// The interaction states that must **all** be active for this block to
    /// apply (RFC-0024 combined selectors: `on focused+hover { … }`). A single
    /// state is the common case; the block's *specificity* is `states.len()`.
    pub states: Vec<StyleStateKind>,
    /// States of *other* elements, named with `as` (RFC-0062): `on field.focused`.
    /// Every one must hold, together with `states`, for the block to apply.
    pub remote: Vec<RemoteState>,
    /// The attributes overlaid onto the base while every `states` entry is active.
    pub attrs: Vec<Attr>,
    /// A viewport condition that must also hold (RFC-0016 responsive
    /// variants): `on width >= md { … }`. `None` for an interaction-state
    /// block, which is every block written before this existed.
    pub viewport: Option<ViewportCond>,
    /// Source span.
    pub span: Span,
}

/// One `name.state` condition of a state block (RFC-0062): a state of the
/// element tagged `as name`.
#[derive(Clone, Debug, PartialEq)]
pub struct RemoteState {
    /// The name the element was tagged with.
    pub name: Symbol,
    /// The state that must hold on it.
    pub kind: StyleStateKind,
    /// Source span of `name.state`.
    pub span: Span,
    /// The identity of the named element, set when the block is lowered; `None`
    /// before, and for a name that was not declared (which is an error).
    pub target: Option<u32>,
}

/// Which viewport extent a responsive block compares (RFC-0016).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewportAxis {
    /// The viewport's width in logical pixels.
    Width,
    /// The viewport's height in logical pixels.
    Height,
}

/// The comparison a responsive block makes. Two operators, not five: `>=`
/// ("from this breakpoint up") and `<` ("below it") partition the axis with
/// no gap and no overlap at the breakpoint itself, which `>` and `<=` would
/// also do and a mix of them would not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewportOp {
    /// `>=`
    AtLeast,
    /// `<`
    Below,
}

/// What a responsive block compares against: a breakpoint declared in
/// `[theme.breakpoints]`, or a literal number of logical pixels.
#[derive(Clone, Debug, PartialEq)]
pub enum Breakpoint {
    /// A named breakpoint, resolved against the theme; an undeclared one is a
    /// compile error with a hint.
    Named(Symbol, Span),
    /// A literal width in logical pixels.
    Px(f32),
}

/// `width >= md`: one viewport condition (RFC-0016 responsive variants).
#[derive(Clone, Debug, PartialEq)]
pub struct ViewportCond {
    /// The extent compared.
    pub axis: ViewportAxis,
    /// The comparison.
    pub op: ViewportOp,
    /// What it is compared against.
    pub breakpoint: Breakpoint,
}

/// A style rule: `. IDENT #[ attrs ]` (D5).
#[derive(Clone, Debug, PartialEq)]
pub struct StyleRule {
    /// The class name (after the `.`).
    pub class: Symbol,
    /// The class's attributes.
    pub attrs: Vec<Attr>,
    /// Source span.
    pub span: Span,
}

/// A call / content argument: `(IDENT ":")? expr`, or `bind IDENT ":" expr`
/// (RFC-0051) for a view's binding.
#[derive(Clone, Debug, PartialEq)]
pub struct Arg {
    /// The optional `name:` label.
    pub name: Option<Symbol>,
    /// The argument value.
    pub value: Expr,
    /// Whether it was written `bind name: value`, naming a binding of the
    /// view called. `name` is then the binding's name.
    pub bind: bool,
    /// Source span of the whole argument, from its `bind` or name to the end
    /// of its value. For an argument the compiler made, its value's span.
    pub span: Span,
}

/// Binary operators. Arithmetic (`+ - * /`) is the original minimal surface
/// (RFC-0020 reactive shape params); RFC-0027 §1/§2 adds comparison
/// (`== != < <= > >=`) and logic (`&& ||`). Note `&&`/`||` are still lowered as
/// short-circuiting control flow (RFC-0027 §2), not through the eager
/// binary-op tables, the variants exist so the parser can name the node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinOp {
    /// `+`
    Add,
    /// `-`
    Sub,
    /// `*`
    Mul,
    /// `/`
    Div,
    /// `%`, remainder (RFC-0047)
    Rem,
    /// `==`
    Eq,
    /// `!=`
    Ne,
    /// `<`
    Lt,
    /// `<=`
    Le,
    /// `>`
    Gt,
    /// `>=`
    Ge,
    /// `&&` (short-circuit)
    And,
    /// `||` (short-circuit)
    Or,
    /// `??`: the left value, or the right one when the left is nothing (a
    /// missing JSON field, an empty `find`). Short-circuit.
    Otherwise,
    /// `a..b`: the whole numbers from `a` up to, not including, `b`, as a
    /// list. Nothing when `b` is not above `a`.
    Range,
}

/// Prefix unary operators (RFC-0027 §2): boolean `!` and numeric negation `-`.
/// `Neg` unifies with the leading-`-` sign form for non-literal operands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnOp {
    /// `!`, boolean negation.
    Not,
    /// `-`, numeric negation of a non-literal operand.
    Neg,
}

/// Assignment operators (`= += -=`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssignOp {
    /// `=`
    Assign,
    /// `+=`
    Add,
    /// `-=`
    Sub,
}

/// Postfix mutation operators (`++ --`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PostfixOp {
    /// `++`
    Inc,
    /// `--`
    Dec,
}

/// A piece of an interpolated string literal.
#[derive(Clone, Debug, PartialEq)]
pub enum StrPart {
    /// A literal text run.
    Text(String),
    /// An interpolated `{ expr }`, or `{ expr:.N }` with a fixed number of
    /// decimals (RFC-0027): `{21.46:.1}` reads `21.5`; `{n:,}` and `{n:,.2}`
    /// group the integer part by thousands (RFC-0048).
    Interp(Box<Expr>, Option<NumFormat>),
}

/// The spec after the colon of an interpolation: `:.2`, `:,` or `:,.2`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NumFormat {
    /// A comma between every three digits of the integer part (`,`).
    pub group: bool,
    /// A fixed number of decimals (`.N`), or the number as `{x}` writes it.
    pub decimals: Option<u8>,
    /// The least width the text takes (`N`): it is padded to it.
    pub width: Option<u16>,
    /// A number padded with zeros after its sign and not with spaces (`0N`).
    pub zero: bool,
    /// Where the text sits in its width: `<` left, `>` right, `^` centred.
    /// Numbers are right and everything else left, when none is written.
    pub align: Option<char>,
    /// What the width is filled with, written before the alignment
    /// (`{x:*>8}`): a space when none is written.
    pub fill: Option<char>,
    /// The number times a hundred, and a `%` after it (`%`).
    pub percent: bool,
}

/// An expression. Every variant carries its own [`Span`].
#[derive(Clone, Debug, PartialEq)]
pub enum Expr {
    /// An integer literal (`i64`; D9).
    IntLit(i64, Span),
    /// A float literal (`f64`; D9).
    FloatLit(f64, Span),
    /// An angle literal (`360deg`/`1.5rad`, RFC-0011 T1), already
    /// canonicalized to radians by the lexer.
    AngleLit(f64, Span),
    /// A string literal, possibly interpolated.
    StrLit(Vec<StrPart>, Span),
    /// An identifier reference.
    Ident(Symbol, Span),
    /// An array literal `[a, b, ...]`.
    Array(Vec<Expr>, Span),
    /// A parenthesized tuple `(a, b, ...)`, used for `Len` pairs/quads such as
    /// `p: (8, 16)` (RFC-0005 §1). A single parenthesized expression is *not* a
    /// tuple; it parses to the inner expression directly.
    Tuple(Vec<Arg>, Span),
    /// A leading-dot class reference, e.g. the `.title` in `#[style: .title]`
    /// (RFC-0002 §"Grammar" `style_rule`; resolved against the View's style map
    /// by the checker).
    ClassRef(Symbol, Span),
    /// Member access `base.field`.
    Member {
        /// The receiver expression.
        base: Box<Expr>,
        /// The field name.
        field: Symbol,
        /// Source span.
        span: Span,
    },
    /// `match scrutinee { .case => value, … }`: the value of the arm for the
    /// case `scrutinee` is. An expression, and an action statement when its arms
    /// are actions.
    Match {
        /// The value matched.
        scrutinee: Box<Expr>,
        /// The arms, in written order.
        arms: Vec<Arm<Expr>>,
        /// Source span.
        span: Span,
    },
    /// `a?.b`: the field `b` of `a`, or nothing when `a` is nothing.
    OptionalMember {
        /// The receiver, which may be nothing.
        base: Box<Expr>,
        /// The field name.
        field: Symbol,
        /// Source span.
        span: Span,
    },
    /// A call `callee(args)`.
    Call {
        /// The callee.
        callee: Box<Expr>,
        /// The arguments.
        args: Vec<Arg>,
        /// Source span.
        span: Span,
    },
    /// An async controller call with result arms (RFC-0028 §4):
    /// `api.forecast("Tokyo") ok r => { … } err e => { … }`.
    ///
    /// A **statement**, not a value: evaluating it packages the arguments,
    /// schedules the method on the async pool and returns immediately, so it
    /// is legal only in action position. In a `let`/memo or any other pure
    /// context it is
    /// [`EffectInPureContext`](crate::diagnostics::CompileError::EffectInPureContext),
    /// which is what keeps a projection a pure function of its reads.
    ///
    /// The no-arm form (`api.ping()`, fire-and-forget) is *not* parsed as this
    /// node: it is an ordinary [`Expr::Call`] whose callee resolves to a
    /// controller handle at lower time, so one lowering path serves both and a
    /// call cannot mean different things depending on whether anyone read its
    /// answer.
    ControllerCall {
        /// The call itself (`api.forecast("Tokyo")`), an [`Expr::Call`] whose
        /// callee is a [`Expr::Member`] on the injected handle.
        call: Box<Expr>,
        /// `each name => action`: one run per stream item, the item bound to
        /// `name` (RFC-0070 §1).
        each: Option<ResultArm>,
        /// `done => action`: once when the stream ends.
        done: Option<ResultArm>,
        /// `ok name => action`: the success arm and the name its payload binds
        /// to.
        ok: Option<ResultArm>,
        /// `err name => action`: the failure arm.
        err: Option<ResultArm>,
        /// `latest <call>` (RFC-0070 §2): cancel any earlier in-flight call
        /// from the same call site in this instance before starting this one.
        latest: bool,
        /// Source span.
        span: Span,
    },
    /// A lambda `|p| e` or `(p) => e`.
    Lambda {
        /// Parameter names.
        params: Vec<Symbol>,
        /// The type written for each parameter, if one was (`(asked: Str) =>
        /// …`). Parallel to `params`; an unwritten one is inferred from the
        /// use site (E2).
        types: Vec<Option<Type>>,
        /// The body expression.
        body: Box<Expr>,
        /// A `{ … }` argument of a view call that reads both as actions and as
        /// elements (`{ Text("x") }`, `{ Api.save() }`): the elements. The
        /// callee's parameter says which it was meant to be (RFC-0062 §2), and
        /// a call resolves it before anything else reads the argument.
        slot: Option<Vec<Member>>,
        /// Source span.
        span: Span,
    },
    /// A brace-delimited action block `{ stmt* }` (RFC-0019): the body of a
    /// callback-prop literal (`on_tap: { count++ }`). Holds zero or more action
    /// statements evaluated in order; the value is the last statement's (or
    /// [`Value::Unit`] for the empty no-op default `{}`). Distinct from a
    /// `style { … }` value and from a View/`when`/`for` body, those consume
    /// their braces structurally and never reach expression position.
    ///
    /// [`Value::Unit`]: crate::interp::env::Value::Unit
    Block(Vec<Expr>, Span),
    /// A block of elements handed to a `Slot` parameter at a view call
    /// (RFC-0062): `leading: { Icon("wifi") }`. Written in the caller, lowered
    /// there, and placed by the callee by name. Only meaningful as a call's
    /// argument; anywhere else the checker says so.
    SlotBlock {
        /// The elements, `when`s and `for`s the block holds.
        members: Vec<Member>,
        /// Source span.
        span: Span,
    },
    /// An assignment `target op value` (`= += -=`).
    Assign {
        /// The l-value target.
        target: Box<Expr>,
        /// The operator.
        op: AssignOp,
        /// The new value.
        value: Box<Expr>,
        /// Source span.
        span: Span,
    },
    /// A postfix mutation `target++` / `target--`.
    Postfix {
        /// The l-value target.
        target: Box<Expr>,
        /// The operator.
        op: PostfixOp,
        /// Source span.
        span: Span,
    },
    /// A prefix unary expression `op rhs` (`!b`, `-x`), RFC-0027 §2.
    Unary {
        /// The operator.
        op: UnOp,
        /// The operand.
        rhs: Box<Expr>,
        /// Source span.
        span: Span,
    },
    /// An index expression `base[index]` (RFC-0027 §4). Out-of-range access
    /// degrades to [`Value::Unit`](crate::interp::env::Value::Unit) with a
    /// logic-thread diagnostic, never a panic.
    Index {
        /// The indexed receiver.
        base: Box<Expr>,
        /// The index expression.
        index: Box<Expr>,
        /// Source span.
        span: Span,
    },
    /// A record literal `{ k: v, .., ..spread }` (RFC-0027 §6): a name-keyed,
    /// ordered, immutable data aggregate. Distinct from [`Expr::Tuple`]
    /// (positional layout data) and from a callback [`Expr::Block`]; the parser
    /// disambiguates on a leading `IDENT :` or `..spread`.
    Record {
        /// The declared fields, in written order.
        fields: Vec<(Symbol, Expr)>,
        /// An optional `..spread` base whose fields seed the record before the
        /// written fields override them (`{ ..r, done: true }`).
        spread: Option<Box<Expr>>,
        /// Source span.
        span: Span,
    },
    /// A binary arithmetic expression `lhs op rhs` (`+ - * /`). Standard
    /// precedence (`* /` over `+ -`), left-associative, both tighter than the
    /// ternary/`with`/`merge` band, so `p * 360 with anim.spring()` animates
    /// the product (RFC-0010 × RFC-0020).
    Binary {
        /// The operator.
        op: BinOp,
        /// Left operand.
        lhs: Box<Expr>,
        /// Right operand.
        rhs: Box<Expr>,
        /// Source span.
        span: Span,
    },
    /// A ternary `cond ? then : els`.
    Ternary {
        /// The condition.
        cond: Box<Expr>,
        /// The then-branch.
        then: Box<Expr>,
        /// The else-branch.
        els: Box<Expr>,
        /// Source span.
        span: Span,
    },
    /// An action statement `if cond { stmt* } (else if … | else { stmt* })?`.
    /// `then` is an [`Expr::Block`]; `els` is an [`Expr::Block`] or, for an
    /// `else if` chain, another [`Expr::If`]. Runs only inside actions: the
    /// structural counterpart in a view body is `when`.
    If {
        /// The condition.
        cond: Box<Expr>,
        /// The then-branch block.
        then: Box<Expr>,
        /// The optional else branch.
        els: Option<Box<Expr>>,
        /// Source span.
        span: Span,
    },
    /// `value as Type`: what arrived, compared with a type at the place it
    /// arrives, and from there a value of that type. A reply of another shape
    /// goes to the `err` arm of the call that brought it, with the path of the
    /// first field that does not fit.
    Cast {
        /// What is compared.
        value: Box<Expr>,
        /// The type it is compared with.
        ty: Type,
        /// Source span.
        span: Span,
    },
    /// `200ms`, from edition 2027: a length of time, in milliseconds, which is
    /// not a whole number. Before it, and once the checks are done, it is the
    /// [`Expr::IntLit`] of its milliseconds.
    DurationLit(i64, Span),
    /// `["ada": 36, "bo": 1]`, a map: each key with its value, in the order
    /// written. `[:]` is the one with none.
    MapLit(Vec<(Expr, Expr)>, Span),
    /// `for item in items { stmt* }` as an action statement: the block runs
    /// once for each item, in order, with `item` bound (and `i` for the
    /// `for i, item in items` form). Its structural counterpart in a view
    /// body is [`Member::For`]. It ends: a list has an end.
    ForEach {
        /// The name each item is bound to.
        var: Symbol,
        /// The name the position is bound to, in `for i, item in …`.
        index: Option<Symbol>,
        /// The list.
        iter: Box<Expr>,
        /// The statements run for each item, an [`Expr::Block`].
        body: Box<Expr>,
        /// Source span.
        span: Span,
    },
    /// `return`, an action statement: the action stops here, and what comes
    /// after it in the action does not run.
    Return(Span),
    /// `let name: Type = value`, a statement of an action block: `name` holds
    /// `value` for the statements after it in the same block, and for the
    /// arms of any call placed there. A record `Type` makes `byard check`
    /// know its fields and compares what arrives with it.
    Let {
        /// The name bound.
        name: Symbol,
        /// The written type, if any.
        ty: Option<Type>,
        /// The value it holds.
        value: Box<Expr>,
        /// Source span.
        span: Span,
    },
    /// An animated attribute value `value with anim.*(…)` (RFC-0010): `value`
    /// is the (usually ternary) target and `anim` is the `anim.*` curve call,
    /// resolved to a typed `Curve` at lowering. `with` binds below the ternary,
    /// so `a ? b : c with k` parses as `(a ? b : c) with k`.
    Animated {
        /// The target value expression (scalar/ternary).
        value: Box<Expr>,
        /// The `anim.*` curve call, resolved to a typed `Curve` at lower time.
        anim: Box<Expr>,
        /// Source span.
        span: Span,
    },
    /// One timed step of a keyframe sequence, `50%: 200 easeOut` (RFC-0025
    /// §4). Appears only as an argument, and the parser assigns it no meaning
    /// beyond its shape (D6): `anim.keyframes(…)` is the one call that reads
    /// these, resolved with everything else at lower time.
    KeyframeStep {
        /// Position in the sequence as a `0..=1` fraction (`50%` → `0.5`),
        /// canonicalized by the lexer.
        percent: f64,
        /// The value this step animates to.
        value: Box<Expr>,
        /// The optional easing name governing the segment that *arrives* at this
        /// step (`easeOut`); absent means linear.
        easing: Option<(Symbol, Span)>,
        /// Source span.
        span: Span,
    },
    /// A first-class style value `style { name: value, … }` (RFC-0016): an
    /// ordered bundle of attributes, `let`-bound and applied to an element with
    /// the `..` spread. Static and composable; no cascade.
    StyleValue {
        /// The style's base attributes, in written order.
        attrs: Vec<Attr>,
        /// `on <state> { … }` interaction-state blocks (RFC-0016), applied at
        /// render time over the base when their state is active.
        states: Vec<StateBlock>,
        /// Source span.
        span: Span,
    },
    /// `left merge right` (RFC-0016 M3): composes two style values into one; on
    /// a conflicting attribute the right operand wins. Both operands resolve to
    /// styles at lower time.
    Merge {
        /// The base style.
        left: Box<Expr>,
        /// The overriding style.
        right: Box<Expr>,
        /// Source span.
        span: Span,
    },
    /// A parse-error placeholder, so recovery can continue and collect more
    /// diagnostics (RFC-0002 §"Parser").
    Error(Span),
}

/// The method `xs[i] = v` and `m[k] = v` are rewritten to: the item of a list
/// replaced, or the key of a map set. No program can write its name.
pub(crate) const PUT_ITEM: &str = "[]=";
/// The one a write that goes further than the item, `xs[i].n = v` or
/// `xs[i] += 1`, is rewritten to. It needs the item to be there, which a key of
/// a map need not be, so a map is not written to this way.
pub(crate) const CHANGE_ITEM: &str = "[]~";

/// One step of the path an assignment writes through.
enum Step {
    /// `.name`
    Field(Symbol),
    /// `[index]`
    Item(Expr),
}

impl Expr {
    /// This expression where it is run and not handed on: as a lambda's body, a
    /// `match` arm or a statement. Braces read as a callback (`on_tap: {
    /// count++ }`), which nothing would call there, so what they hold is run.
    pub(super) fn run_in_place(self) -> Self {
        match self {
            Self::Lambda { params, body, .. }
                if params.is_empty() && matches!(*body, Self::Block(..)) =>
            {
                *body
            }
            other => other,
        }
    }

    /// `u.score = 10`, `u.a.b += 1`, `u.n++`, `xs[i] = v` and `m[k] = v` as the
    /// write to the whole value they mean: `u = { ..u, score: 10 }`,
    /// `xs = xs.[]=(i, v)` (see `PUT_ITEM`), one level down for each field or
    /// item of the path. `None` for anything else.
    #[must_use]
    pub fn field_write(&self) -> Option<Expr> {
        let (target, op, value, span) = match self {
            Self::Assign {
                target,
                op,
                value,
                span,
            } => (target, *op, (**value).clone(), *span),
            Self::Postfix { target, op, span } => {
                let one = Self::IntLit(1, *span);
                let op = match op {
                    PostfixOp::Inc => AssignOp::Add,
                    PostfixOp::Dec => AssignOp::Sub,
                };
                (target, op, one, *span)
            }
            _ => return None,
        };
        // The path from the root: `u.a[i]` is `u` and [`.a`, `[i]`].
        let mut steps: Vec<Step> = Vec::new();
        let mut at: &Self = target;
        loop {
            match at {
                Self::Member { base, field, .. } => {
                    steps.push(Step::Field(field.clone()));
                    at = base;
                }
                Self::Index { base, index, .. } => {
                    steps.push(Step::Item((**index).clone()));
                    at = base;
                }
                _ => break,
            }
        }
        let Self::Ident(root, root_span) = at else {
            return None;
        };
        if steps.is_empty() {
            return None;
        }
        steps.reverse();
        // The value at the end of the first `depth` steps of the path.
        let read = |depth: usize| {
            let mut e = Self::Ident(root.clone(), *root_span);
            for step in &steps[..depth] {
                e = match step {
                    Step::Field(f) => Self::Member {
                        base: Box::new(e),
                        field: f.clone(),
                        span,
                    },
                    Step::Item(i) => Self::Index {
                        base: Box::new(e),
                        index: Box::new(i.clone()),
                        span,
                    },
                };
            }
            e
        };
        let plain = op == AssignOp::Assign;
        // What the innermost field becomes.
        let mut new = match op {
            AssignOp::Assign => value,
            AssignOp::Add | AssignOp::Sub => Self::Binary {
                op: if op == AssignOp::Add {
                    BinOp::Add
                } else {
                    BinOp::Sub
                },
                lhs: Box::new(read(steps.len())),
                rhs: Box::new(value),
                span,
            },
        };
        for depth in (0..steps.len()).rev() {
            new = match &steps[depth] {
                Step::Field(f) => Self::Record {
                    fields: vec![(f.clone(), new)],
                    spread: Some(Box::new(read(depth))),
                    span,
                },
                Step::Item(i) => Self::Call {
                    callee: Box::new(Self::Member {
                        base: Box::new(read(depth)),
                        field: Symbol::intern(if plain && depth + 1 == steps.len() {
                            PUT_ITEM
                        } else {
                            CHANGE_ITEM
                        }),
                        span,
                    }),
                    args: vec![
                        Arg {
                            name: None,
                            span: i.span(),
                            value: i.clone(),
                            bind: false,
                        },
                        Arg {
                            name: None,
                            span: new.span(),
                            value: new,
                            bind: false,
                        },
                    ],
                    span,
                },
            };
        }
        Some(Self::Assign {
            target: Box::new(Self::Ident(root.clone(), *root_span)),
            op: AssignOp::Assign,
            value: Box::new(new),
            span,
        })
    }

    /// The source span of this expression.
    #[must_use]
    pub fn span(&self) -> Span {
        match self {
            Self::IntLit(_, span)
            | Self::FloatLit(_, span)
            | Self::AngleLit(_, span)
            | Self::StrLit(_, span)
            | Self::Ident(_, span)
            | Self::Array(_, span)
            | Self::Tuple(_, span)
            | Self::ClassRef(_, span)
            | Self::Member { span, .. }
            | Self::Call { span, .. }
            | Self::OptionalMember { span, .. }
            | Self::Match { span, .. }
            | Self::ControllerCall { span, .. }
            | Self::Lambda { span, .. }
            | Self::Block(_, span)
            | Self::SlotBlock { span, .. }
            | Self::Assign { span, .. }
            | Self::Postfix { span, .. }
            | Self::Unary { span, .. }
            | Self::Index { span, .. }
            | Self::Record { span, .. }
            | Self::Binary { span, .. }
            | Self::Ternary { span, .. }
            | Self::If { span, .. }
            | Self::Let { span, .. }
            | Self::Animated { span, .. }
            | Self::KeyframeStep { span, .. }
            | Self::StyleValue { span, .. }
            | Self::Merge { span, .. }
            | Self::ForEach { span, .. }
            | Self::MapLit(_, span)
            | Self::DurationLit(_, span)
            | Self::Cast { span, .. }
            | Self::Return(span)
            | Self::Error(span) => *span,
        }
    }
}

// The AST must be `Send` so a `CompiledView` built from it can cross the
// file-watcher → logic-thread channel. If any node grew a non-`Send` field
// (e.g. an `Rc`), this would stop compiling.
const _: () = {
    const fn assert_send<T: Send>() {}
    assert_send::<ViewDecl>();
    assert_send::<Member>();
    assert_send::<Expr>();
    assert_send::<Type>();
    assert_send::<UseDecl>();
};

/// Visits every [`ElementNode`] in `members`, descending through elements and
/// the members that can contain further elements.
pub fn walk_elements<'a>(members: &'a [Member], visit: &mut impl FnMut(&'a ElementNode)) {
    for m in members {
        match m {
            Member::Element(el) => {
                visit(el);
                walk_elements(&el.children, visit);
                for slot in el.slot_members() {
                    walk_elements(slot, visit);
                }
            }
            Member::For { body, .. } | Member::Route { body, .. } => walk_elements(body, visit),
            Member::Match { arms, .. } => {
                for arm in arms {
                    walk_elements(&arm.body, visit);
                }
            }
            Member::When { then, els, .. } => {
                walk_elements(then, visit);
                if let Some(els) = els {
                    walk_elements(els, visit);
                }
            }
            Member::Var { .. }
            | Member::Let { .. }
            | Member::Fn { .. }
            | Member::Inject { .. }
            | Member::Provide { .. }
            | Member::Lifecycle { .. }
            | Member::Timer { .. }
            | Member::Shortcut { .. }
            | Member::Measure { .. }
            | Member::Change { .. }
            | Member::MemoryPressure { .. }
            | Member::Style { .. }
            | Member::Expr(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sp() -> Span {
        Span::new(0, 1)
    }

    /// Build a small tree by hand, exercises every owning node and proves the
    /// AST can represent `Button("+") #[bg: 1] => count++`.
    #[test]
    fn hand_built_tree_round_trips() {
        let count = Symbol::intern("count");
        let element = ElementNode {
            declaration: None,
            name: Symbol::intern("Button"),
            content: vec![Arg {
                name: None,
                value: Expr::StrLit(vec![StrPart::Text("+".to_string())], sp()),
                bind: false,
                span: sp(),
            }],
            attrs: vec![Attr {
                name: Symbol::intern("bg"),
                axis: None,
                kind: AttrKind::Prop {
                    value: Expr::IntLit(1, sp()),
                },
                span: sp(),
            }],
            action: Some(Expr::Postfix {
                target: Box::new(Expr::Ident(count.clone(), sp())),
                op: PostfixOp::Inc,
                span: sp(),
            }),
            children: Vec::new(),
            span: sp(),
            anchor_name: None,
            spans: ElementSpans::bare(sp()),
        };
        let view = ViewDecl {
            editions: std::sync::Arc::default(),
            helpers: std::sync::Arc::default(),
            records: std::sync::Arc::default(),
            consts: std::sync::Arc::default(),
            enums: std::sync::Arc::default(),
            private: false,
            name: Symbol::intern("Counter"),
            params: Vec::new(),
            body: vec![
                Member::Var {
                    name: count,
                    ty: None,
                    init: Expr::IntLit(0, sp()),
                    span: sp(),
                },
                Member::Element(element),
            ],
            span: sp(),
        };

        assert_eq!(view.body.len(), 2);
        let Member::Element(el) = &view.body[1] else {
            panic!("expected element");
        };
        assert!(matches!(el.action, Some(Expr::Postfix { .. })));
        assert_eq!(el.attrs[0].name, Symbol::intern("bg"));
    }

    #[test]
    fn event_attr_carries_optional_payload() {
        let attr = Attr {
            name: Symbol::intern("pointer_move"),
            axis: None,
            kind: AttrKind::Event {
                payload: Some(Symbol::intern("e")),
                action: Expr::Error(sp()),
            },
            span: sp(),
        };
        let AttrKind::Event { payload, .. } = &attr.kind else {
            panic!("expected event");
        };
        assert_eq!(*payload, Some(Symbol::intern("e")));
    }

    #[test]
    fn function_type_is_representable() {
        let ty = Type::Function {
            params: vec![Type::Named {
                name: Symbol::intern("ChangeEvent"),
                args: vec![Type::Named {
                    name: Symbol::intern("Str"),
                    args: Vec::new(),
                    span: sp(),
                }],
                span: sp(),
            }],
            ret: None,
            span: sp(),
        };
        assert_eq!(ty.span(), sp());
    }

    /// Runtime echo of the compile-time `assert_send` above (keeps the
    /// intent visible in the test report).
    #[test]
    fn ast_is_send() {
        fn assert_send<T: Send>() {}
        assert_send::<ViewDecl>();
    }
}
