//! What every name in one file stands for, as far as the file alone can say.
//!
//! The walk follows the language's scopes: a view's parameters and the `var`,
//! `let`, `fn` and `inject` of its body are seen from anywhere in that body
//! (a `let` may read one written below it); a `when`, a `for`, a route, a
//! `match` arm, a slot block, a lambda and an action block each open a scope
//! of their own whose names are seen from where they are written on. A name
//! found in one of those scopes is a [`Target::Binding`], resolved here and
//! for good.
//!
//! A name no scope of the file binds is one of the program's: a view, a
//! function, a constant, a type, an enum or one of its cases, of this package
//! or of one it imports. Which one depends on the other files, so it is kept
//! as a [`Name`], what was written and where, and resolved against the
//! project by [`crate::semantic::workspace`].
//!
//! Nothing here compares text: two names that are spelled alike in two
//! scopes are two bindings, and a `var` named like a view is not the view.

use byard_compiler::Symbol;
use byard_compiler::Token;
use byard_compiler::diagnostics::Span;
use byard_compiler::parser::ParsedFile;
use byard_compiler::parser::ast::{
    AnswerPattern, Arg, Arm, Attr, AttrKind, ConstDecl, ElementNode, EnumDecl, Expr, FnDecl,
    Member, Param, Pattern, PreviewDecl, RecordDecl, ResultArm, StrPart, Type, ViewDecl,
};

use crate::syntax::tokens::Tokens;

/// The name of the type a view injects to read the theme (`inject Theme as t`).
const THEME: &str = "Theme";

/// A binding of the file, by its place in [`FileIndex::binding`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BindingId(u32);

/// What declared a binding, where that matters to a caller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BindingKind {
    /// A parameter of the view named. A call of the view names it too
    /// (`Tile(tone: 1)`), in any file.
    ViewParam(Symbol),
    /// A parameter of the top-level function named, which a call can name.
    FnParam(Symbol),
    /// A function declared in a view's body, with its parameters.
    LocalFn(Vec<BindingId>),
    /// `inject Type as name`, with the type's name.
    Inject(Symbol),
    /// A class of a view's `style { }` block, written `.name` where it is used.
    StyleClass,
    /// Any other name a body, a pattern or an expression binds.
    Local,
}

/// A name some scope of the file binds.
#[derive(Debug, Clone)]
pub struct Binding {
    /// The name.
    pub name: Symbol,
    /// Where it is declared, or `None` for one the language binds without it
    /// being written (`it` in `on measure`, the default of `on open`).
    pub decl: Option<Span>,
    /// What declared it.
    pub kind: BindingKind,
}

/// A name written in the file that no scope of the file binds, as it was
/// written: which of the program's declarations it names depends on the rest
/// of the project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Name {
    /// An element name that is not a slot: a view, or an intrinsic.
    View {
        /// The package name or alias before the dot (`m` of `m.Card`).
        qualifier: Option<Symbol>,
        /// The view.
        name: Symbol,
    },
    /// A bare identifier in an expression: a function, a constant or an enum.
    Value {
        /// The name.
        name: Symbol,
    },
    /// The name of a type in an annotation: a `type`, a `context`, a `store`
    /// or an enum.
    Type {
        /// The package name or alias before the dot.
        qualifier: Option<Symbol>,
        /// The type.
        name: Symbol,
    },
    /// The last name of a dotted path whose first name no scope binds:
    /// `m.gap`, `Variant.tonal`, `m.Variant.tonal`.
    Path {
        /// The names before this one.
        path: Vec<Symbol>,
        /// This one.
        name: Symbol,
    },
    /// A case of an enum written as a case: in a pattern (`.idle`,
    /// `Load.idle`), in its declaration, or as the shorthand `.idle`.
    Case {
        /// The enum when it is written, with the package before it if one is.
        enum_name: Option<(Option<Symbol>, Symbol)>,
        /// The case.
        name: Symbol,
    },
    /// The label of an argument or attribute of a view call: the parameter it
    /// gives a value to.
    ViewArg {
        /// The package name or alias before the view's name.
        qualifier: Option<Symbol>,
        /// The view called.
        view: Symbol,
        /// The parameter.
        param: Symbol,
    },
    /// The label of an argument of a call of a top-level function.
    FnArg {
        /// The package name or alias before the function's name.
        qualifier: Option<Symbol>,
        /// The function called.
        function: Symbol,
        /// The parameter.
        param: Symbol,
    },
    /// A name of a selective import, `Card` of `use m.{Card}`.
    Import {
        /// The package as `[dependencies]` names it.
        package: Symbol,
        /// The name imported.
        name: Symbol,
    },
}

impl Name {
    /// The name this one ends with: what a declaration it stands for is called.
    #[must_use]
    pub fn last(&self) -> &Symbol {
        match self {
            Self::View { name, .. }
            | Self::Value { name }
            | Self::Type { name, .. }
            | Self::Path { name, .. }
            | Self::Case { name, .. }
            | Self::Import { name, .. } => name,
            Self::ViewArg { param, .. } | Self::FnArg { param, .. } => param,
        }
    }
}

/// What a name written in the file stands for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// A binding of the file.
    Binding(BindingId),
    /// One of the program's declarations, to be resolved with the project.
    Name(Name),
}

/// One name written in the file.
#[derive(Debug, Clone)]
pub struct Occurrence {
    /// Where the name is written (the name alone).
    pub span: Span,
    /// What it stands for.
    pub target: Target,
    /// Whether this is where the thing is declared.
    pub decl: bool,
}

/// A theme colour read through the injected theme: `t.primary`.
#[derive(Debug, Clone)]
pub struct ThemeToken {
    /// The whole expression, `t.primary`.
    pub span: Span,
    /// The token, `primary`.
    pub token: Symbol,
}

/// Every name of one file and what it stands for.
#[derive(Debug, Default)]
pub struct FileIndex {
    bindings: Vec<Binding>,
    /// In source order, one for each place.
    occurrences: Vec<Occurrence>,
    theme_tokens: Vec<ThemeToken>,
}

impl FileIndex {
    /// Walks `parsed`, whose tokens are `tokens`.
    #[must_use]
    pub fn build(parsed: &ParsedFile, tokens: &Tokens) -> Self {
        let mut builder = Builder {
            tokens,
            index: Self::default(),
            scopes: Vec::new(),
            classes: Vec::new(),
        };
        builder.file(parsed);
        let mut index = builder.index;
        // A lambda that reads both as actions and as elements is walked both
        // ways, like the compiler does; the first reading of a place, the
        // elements, is the one kept.
        index
            .occurrences
            .sort_by_key(|o| (o.span.start, o.span.end));
        index.occurrences.dedup_by(|b, a| a.span == b.span);
        index.theme_tokens.sort_by_key(|t| t.span.start);
        index.theme_tokens.dedup_by(|b, a| a.span == b.span);
        index
    }

    /// The binding `id` names.
    #[must_use]
    pub fn binding(&self, id: BindingId) -> &Binding {
        &self.bindings[id.0 as usize]
    }

    /// Every name written in the file, in source order.
    #[must_use]
    pub fn occurrences(&self) -> &[Occurrence] {
        &self.occurrences
    }

    /// Every theme colour the file reads, in source order.
    #[must_use]
    pub fn theme_tokens(&self) -> &[ThemeToken] {
        &self.theme_tokens
    }

    /// The name at byte `offset`: the one written over it, or else the one
    /// that ends right there, which is where a cursor sits after typing it.
    #[must_use]
    pub fn at(&self, offset: usize) -> Option<&Occurrence> {
        let offset = u32::try_from(offset).ok()?;
        let after = self.occurrences.partition_point(|o| o.span.start <= offset);
        let candidate = self.occurrences.get(after.checked_sub(1)?)?;
        (offset <= candidate.span.end).then_some(candidate)
    }
}

/// The walk that builds a [`FileIndex`].
struct Builder<'a> {
    tokens: &'a Tokens,
    index: FileIndex,
    /// The scopes open at the point of the walk, innermost last.
    scopes: Vec<Vec<(Symbol, BindingId)>>,
    /// The style classes of the view being walked.
    classes: Vec<(Symbol, BindingId)>,
}

/// Who a call's labels name parameters of.
enum Callee {
    /// A function of the view's body, by its parameters.
    Local(BindingId),
    /// A top-level function, as written.
    Function(Option<Symbol>, Symbol),
}

impl Builder<'_> {
    // ---- scopes ----

    fn push(&mut self) {
        self.scopes.push(Vec::new());
    }

    fn pop(&mut self) {
        self.scopes.pop();
    }

    fn lookup(&self, name: &Symbol) -> Option<BindingId> {
        self.scopes
            .iter()
            .rev()
            .flat_map(|scope| scope.iter().rev())
            .find(|(bound, _)| bound == name)
            .map(|(_, id)| *id)
    }

    /// Adds a binding to the innermost scope, and its declaration to the
    /// occurrences when it is written.
    fn declare(&mut self, name: &Symbol, decl: Option<Span>, kind: BindingKind) -> BindingId {
        let id = BindingId(u32::try_from(self.index.bindings.len()).unwrap_or(u32::MAX));
        self.index.bindings.push(Binding {
            name: name.clone(),
            decl,
            kind,
        });
        if let Some(scope) = self.scopes.last_mut() {
            scope.push((name.clone(), id));
        }
        if let Some(span) = decl {
            self.index.occurrences.push(Occurrence {
                span,
                target: Target::Binding(id),
                decl: true,
            });
        }
        id
    }

    fn reference(&mut self, span: Span, id: BindingId) {
        self.index.occurrences.push(Occurrence {
            span,
            target: Target::Binding(id),
            decl: false,
        });
    }

    fn name(&mut self, span: Span, name: Name, decl: bool) {
        self.index.occurrences.push(Occurrence {
            span,
            target: Target::Name(name),
            decl,
        });
    }

    /// Where `name` is written inside `span`.
    fn ident(&self, span: Span, name: &Symbol) -> Option<Span> {
        self.tokens.ident(span.start, span.end, name)
    }

    // ---- declarations of the file ----

    fn file(&mut self, parsed: &ParsedFile) {
        for import in &parsed.imports {
            for (name, span) in import.symbols.iter().flatten() {
                self.name(
                    *span,
                    Name::Import {
                        package: import.package.clone(),
                        name: name.clone(),
                    },
                    false,
                );
            }
        }
        for decl in &parsed.records {
            self.record(decl);
        }
        for decl in &parsed.enums {
            self.enumeration(decl);
        }
        for decl in &parsed.consts {
            self.constant(decl);
        }
        for decl in &parsed.fns {
            self.function(decl);
        }
        for view in &parsed.views {
            self.view(view);
        }
        for preview in &parsed.previews {
            self.preview(preview);
        }
    }

    /// A preview (RFC-0077 §7): what its answers give, and its call, which
    /// is a use of the view it draws like any other call.
    fn preview(&mut self, preview: &PreviewDecl) {
        self.push();
        for answer in &preview.answers {
            for pattern in &answer.patterns {
                if let AnswerPattern::Value(expr) = pattern {
                    self.expr(expr);
                }
            }
            self.expr(answer.result.value());
        }
        self.element(&preview.call);
        self.pop();
    }

    fn record(&mut self, decl: &RecordDecl) {
        if let Some(span) = self.ident(decl.span, &decl.name) {
            let name = Name::Type {
                qualifier: None,
                name: decl.name.clone(),
            };
            self.name(span, name, true);
        }
        for field in &decl.fields {
            self.ty(&field.ty);
            if let Some(default) = &field.default {
                self.expr(default);
            }
        }
    }

    fn enumeration(&mut self, decl: &EnumDecl) {
        if let Some(span) = self.ident(decl.span, &decl.name) {
            let name = Name::Type {
                qualifier: None,
                name: decl.name.clone(),
            };
            self.name(span, name, true);
        }
        for (case, span) in &decl.cases {
            let name = Name::Case {
                enum_name: Some((None, decl.name.clone())),
                name: case.clone(),
            };
            self.name(*span, name, true);
        }
        for (_, fields) in &decl.fields {
            for (_, ty) in fields {
                self.ty(ty);
            }
        }
    }

    fn constant(&mut self, decl: &ConstDecl) {
        if let Some(span) = self.ident(decl.span, &decl.name) {
            let name = Name::Value {
                name: decl.name.clone(),
            };
            self.name(span, name, true);
        }
        if let Some(ty) = &decl.ty {
            self.ty(ty);
        }
        self.expr(&decl.init);
    }

    fn function(&mut self, decl: &FnDecl) {
        if let Some(span) = self.ident(decl.span, &decl.name) {
            let name = Name::Value {
                name: decl.name.clone(),
            };
            self.name(span, name, true);
        }
        self.push();
        self.params(&decl.params, &BindingKind::FnParam(decl.name.clone()));
        if let Some(ret) = &decl.ret {
            self.ty(ret);
        }
        self.expr(&decl.body);
        self.pop();
    }

    fn view(&mut self, view: &ViewDecl) {
        if let Some(span) = self.ident(view.span, &view.name) {
            let name = Name::View {
                qualifier: None,
                name: view.name.clone(),
            };
            self.name(span, name, true);
        }
        self.push();
        self.params(&view.params, &BindingKind::ViewParam(view.name.clone()));
        // A class is seen from anywhere in its view, whichever `style` block
        // declares it.
        self.classes.clear();
        for member in &view.body {
            if let Member::Style { rules, .. } = member {
                for rule in rules {
                    let decl = self.ident(rule.span, &rule.class);
                    let id = self.declare(&rule.class, decl, BindingKind::StyleClass);
                    self.classes.push((rule.class.clone(), id));
                }
            }
        }
        self.body(&view.body, true);
        self.classes.clear();
        self.pop();
    }

    /// Declares `params` in the innermost scope, each of `kind`, and walks
    /// their types and defaults.
    fn params(&mut self, params: &[Param], kind: &BindingKind) -> Vec<BindingId> {
        let ids: Vec<BindingId> = params
            .iter()
            .map(|param| {
                let decl = self.ident(param.span, &param.name);
                self.declare(&param.name, decl, kind.clone())
            })
            .collect();
        for param in params {
            if let Some(ty) = &param.ty {
                self.ty(ty);
            }
            if let Some(default) = &param.default {
                self.expr(default);
            }
        }
        ids
    }

    // ---- members ----

    /// Walks a body. A view's own body is `hoisted`: what it declares is seen
    /// from all of it. Any other body sees a name from where it is written.
    fn body(&mut self, members: &[Member], hoisted: bool) {
        let declared: Vec<Option<BindingId>> = if hoisted {
            members.iter().map(|m| self.predeclare(m)).collect()
        } else {
            Vec::new()
        };
        for (at, member) in members.iter().enumerate() {
            self.member(member, declared.get(at).copied().flatten());
        }
    }

    /// The binding a member of a hoisted body declares, declared ahead of the
    /// walk.
    fn predeclare(&mut self, member: &Member) -> Option<BindingId> {
        let (name, span, kind) = match member {
            Member::Var { name, span, .. } | Member::Let { name, span, .. } => {
                (name, self.ident(*span, name), BindingKind::Local)
            }
            Member::Fn { name, span, .. } => (
                name,
                self.ident(*span, name),
                BindingKind::LocalFn(Vec::new()),
            ),
            Member::Inject { name, ty, span } => (
                name,
                self.tokens
                    .ident_after(span.start, span.end, &Token::As, name),
                BindingKind::Inject(type_name(ty)),
            ),
            _ => return None,
        };
        Some(self.declare(name, span, kind))
    }

    fn member(&mut self, member: &Member, declared: Option<BindingId>) {
        match member {
            Member::Var {
                name,
                ty,
                init,
                span,
            }
            | Member::Let {
                name,
                ty,
                init,
                span,
            } => {
                if let Some(ty) = ty {
                    self.ty(ty);
                }
                self.expr(init);
                if declared.is_none() {
                    let decl = self.ident(*span, name);
                    self.declare(name, decl, BindingKind::Local);
                }
            }
            Member::Fn {
                name,
                params,
                ret,
                body,
                span,
                ..
            } => {
                let id = if let Some(id) = declared {
                    id
                } else {
                    let decl = self.ident(*span, name);
                    self.declare(name, decl, BindingKind::LocalFn(Vec::new()))
                };
                self.push();
                let ids = self.params(params, &BindingKind::Local);
                self.index.bindings[id.0 as usize].kind = BindingKind::LocalFn(ids);
                if let Some(ret) = ret {
                    self.ty(ret);
                }
                self.expr(body);
                self.pop();
            }
            Member::Inject { ty, name, span } => {
                self.ty(ty);
                if declared.is_none() {
                    let decl = self
                        .tokens
                        .ident_after(span.start, span.end, &Token::As, name);
                    self.declare(name, decl, BindingKind::Inject(type_name(ty)));
                }
            }
            Member::Provide { ty, fields, .. } => {
                self.ty(ty);
                for field in fields {
                    self.expr(&field.value);
                }
            }
            Member::Element(el) => self.element(el),
            Member::Match {
                scrutinee, arms, ..
            } => {
                self.expr(scrutinee);
                for arm in arms {
                    self.push();
                    self.pattern(&arm.pattern);
                    self.body(&arm.body, false);
                    self.pop();
                }
            }
            Member::For {
                var,
                index,
                iter,
                key,
                body,
                span,
            } => {
                self.expr(iter);
                self.push();
                let head = Span::new(span.start, iter.span().start);
                for name in index.iter().chain([var]) {
                    let decl = self.ident(head, name);
                    self.declare(name, decl, BindingKind::Local);
                }
                if let Some(key) = key {
                    self.expr(key);
                }
                self.body(body, false);
                self.pop();
            }
            Member::When {
                binding,
                cond,
                then,
                els,
                ..
            } => {
                self.expr(cond);
                self.push();
                if let Some((name, span)) = binding {
                    self.declare(name, Some(*span), BindingKind::Local);
                }
                self.body(then, false);
                self.pop();
                if let Some(els) = els {
                    self.push();
                    self.body(els, false);
                    self.pop();
                }
            }
            Member::Route {
                params,
                body,
                pattern_span,
                span,
                ..
            } => {
                self.push();
                self.declare(&Symbol::intern("route"), None, BindingKind::Local);
                if let Some(params) = params {
                    let decl = self.tokens.ident(pattern_span.end, span.end, params);
                    self.declare(params, decl, BindingKind::Local);
                }
                self.body(body, false);
                self.pop();
            }
            Member::Lifecycle {
                binding,
                action,
                span,
                ..
            } => {
                self.push();
                if let Some(name) = binding {
                    let decl = self.tokens.ident_after(
                        span.start,
                        action.span().start,
                        &Token::LParen,
                        name,
                    );
                    self.declare(name, decl, BindingKind::Local);
                }
                self.expr(action);
                self.pop();
            }
            Member::Timer { dur, action, .. } => {
                self.expr(dur);
                self.expr(action);
            }
            Member::Shortcut { attrs, action, .. } => {
                for attr in attrs {
                    self.attr_value(attr);
                }
                self.expr(action);
            }
            Member::Measure { action, .. } => {
                self.push();
                self.declare(&Symbol::intern("it"), None, BindingKind::Local);
                self.expr(action);
                self.pop();
            }
            Member::Change {
                watched, action, ..
            } => {
                for value in watched {
                    self.expr(value);
                }
                self.expr(action);
            }
            Member::MemoryPressure {
                param,
                param_span,
                action,
                ..
            } => {
                self.push();
                self.declare(param, Some(*param_span), BindingKind::Local);
                self.expr(action);
                self.pop();
            }
            Member::Style { rules, .. } => {
                for rule in rules {
                    for attr in &rule.attrs {
                        self.attr_value(attr);
                    }
                }
            }
            Member::Expr(expr) => self.expr(expr),
        }
    }

    fn element(&mut self, el: &ElementNode) {
        let written = el.name.as_str();
        let (qualifier, view) = if let Some((head, rest)) = written.split_once('.') {
            let spans = self.tokens.dotted(el.span.start, 2);
            let qualifier = Symbol::intern(head);
            let view = Symbol::intern(rest);
            if let Some(span) = spans.get(1) {
                let name = Name::View {
                    qualifier: Some(qualifier.clone()),
                    name: view.clone(),
                };
                self.name(*span, name, false);
            }
            (Some(qualifier), view)
        } else {
            if let Some(span) = self.tokens.dotted(el.span.start, 1).first().copied() {
                // A slot parameter drawn where it goes (`content`) is
                // the view's own name for what its caller gave. Any
                // other binding of the name is a value, never drawn: the
                // element is the view of that name.
                let slot = self.lookup(&el.name).filter(|id| {
                    matches!(
                        self.index.bindings[id.0 as usize].kind,
                        BindingKind::ViewParam(_)
                    )
                });
                if let Some(id) = slot {
                    self.reference(span, id);
                } else {
                    let name = Name::View {
                        qualifier: None,
                        name: el.name.clone(),
                    };
                    self.name(span, name, false);
                }
            }
            (None, el.name.clone())
        };
        for arg in &el.content {
            if let Some(label) = &arg.name {
                if let Some(span) = self.tokens.label_before(arg.value.span().start, label) {
                    let name = Name::ViewArg {
                        qualifier: qualifier.clone(),
                        view: view.clone(),
                        param: label.clone(),
                    };
                    self.name(span, name, false);
                }
            }
            self.expr(&arg.value);
        }
        for attr in &el.attrs {
            if !attr.name.as_str().is_empty() && attr.axis.is_none() {
                let span = Span::new(attr.span.start, attr.span.start + len(attr.name.as_str()));
                if self.tokens.ident(span.start, span.end, &attr.name) == Some(span) {
                    let name = Name::ViewArg {
                        qualifier: qualifier.clone(),
                        view: view.clone(),
                        param: attr.name.clone(),
                    };
                    self.name(span, name, false);
                }
            }
            self.attr_value(attr);
        }
        if let Some(action) = &el.action {
            self.expr(action);
        }
        self.push();
        self.body(&el.children, false);
        self.pop();
    }

    /// What an attribute holds: its value, or its event's action with the
    /// payload bound.
    fn attr_value(&mut self, attr: &Attr) {
        match &attr.kind {
            AttrKind::Prop { value } | AttrKind::Spread { value } => self.expr(value),
            AttrKind::Event { payload, action } => {
                self.push();
                if let Some(payload) = payload {
                    let decl = self.tokens.ident_after(
                        attr.span.start,
                        action.span().start,
                        &Token::LParen,
                        payload,
                    );
                    self.declare(payload, decl, BindingKind::Local);
                }
                self.expr(action);
                self.pop();
            }
        }
    }

    /// A pattern of a `match` arm, binding what it binds in the innermost
    /// scope.
    fn pattern(&mut self, pattern: &Pattern) {
        match pattern {
            Pattern::Case {
                enum_name,
                name,
                binds,
                span,
            } => {
                let enum_name =
                    enum_name
                        .as_ref()
                        .map(|written| match written.as_str().split_once('.') {
                            Some((head, rest)) => {
                                (Some(Symbol::intern(head)), Symbol::intern(rest))
                            }
                            None => (None, written.clone()),
                        });
                // The enum, then the case, then what it binds.
                let mut from = span.start;
                if let Some((qualifier, written)) = &enum_name {
                    if let Some(at) = self.tokens.ident(from, span.end, written) {
                        let name = match qualifier {
                            Some(qualifier) => Name::Path {
                                path: vec![qualifier.clone()],
                                name: written.clone(),
                            },
                            None => Name::Value {
                                name: written.clone(),
                            },
                        };
                        self.name(at, name, false);
                        from = at.end;
                    }
                }
                if let Some(at) = self.tokens.ident(from, span.end, name) {
                    let case = Name::Case {
                        enum_name,
                        name: name.clone(),
                    };
                    self.name(at, case, false);
                    from = at.end;
                }
                for bound in binds {
                    let decl = self.tokens.ident(from, span.end, bound);
                    if let Some(at) = decl {
                        from = at.end;
                    }
                    self.declare(bound, decl, BindingKind::Local);
                }
            }
            Pattern::Literal(expr) => self.expr(expr),
            Pattern::Else(_) => {}
        }
    }

    fn arms(&mut self, arms: &[Arm<Expr>]) {
        for arm in arms {
            self.push();
            self.pattern(&arm.pattern);
            self.expr(&arm.body);
            self.pop();
        }
    }

    fn result_arm(&mut self, arm: &ResultArm) {
        self.push();
        if !arm.binding.as_str().is_empty() {
            // Past the arm's keyword, which could be spelled like the name.
            let decl = self
                .tokens
                .ident(arm.span.start + 1, arm.action.span().start, &arm.binding);
            self.declare(&arm.binding, decl, BindingKind::Local);
        }
        self.expr(&arm.action);
        self.pop();
    }

    // ---- types ----

    fn ty(&mut self, ty: &Type) {
        match ty {
            Type::Named { name, args, span } => {
                let (qualifier, written, segments) = match name.as_str().split_once('.') {
                    Some((head, rest)) => (Some(Symbol::intern(head)), Symbol::intern(rest), 2),
                    None => (None, name.clone(), 1),
                };
                if let Some(at) = self.tokens.dotted(span.start, segments).get(segments - 1) {
                    self.name(
                        *at,
                        Name::Type {
                            qualifier,
                            name: written,
                        },
                        false,
                    );
                }
                for arg in args {
                    self.ty(arg);
                }
            }
            Type::Optional { inner, .. } => self.ty(inner),
            Type::Function { params, ret, .. } => {
                for param in params {
                    self.ty(param);
                }
                if let Some(ret) = ret {
                    self.ty(ret);
                }
            }
        }
    }

    // ---- expressions ----

    fn expr(&mut self, expr: &Expr) {
        // Exhaustive on purpose, like the compiler's own walks: a form added
        // to the language must say how its names are found, or a reference
        // inside it would be missed without a word.
        match expr {
            Expr::Ident(name, span) => match self.lookup(name) {
                Some(id) => self.reference(*span, id),
                None => self.name(*span, Name::Value { name: name.clone() }, false),
            },
            Expr::Member { base, field, span } => self.member_access(base, field, *span),
            Expr::OptionalMember { base, .. } => self.expr(base),
            Expr::Call { callee, args, .. } => {
                self.expr(callee);
                self.call_args(callee, args);
            }
            Expr::ControllerCall {
                call,
                each,
                done,
                ok,
                err,
                ..
            } => {
                self.expr(call);
                for arm in [each, done, ok, err].into_iter().flatten() {
                    self.result_arm(arm);
                }
            }
            Expr::Lambda {
                params,
                types,
                body,
                slot,
                span,
            } => {
                self.push();
                let mut from = span.start;
                for param in params {
                    let decl = self.tokens.ident(from, body.span().start, param);
                    if let Some(at) = decl {
                        from = at.end;
                    }
                    self.declare(param, decl, BindingKind::Local);
                }
                for ty in types.iter().flatten() {
                    self.ty(ty);
                }
                if let Some(members) = slot {
                    self.push();
                    self.body(members, false);
                    self.pop();
                }
                self.expr(body);
                self.pop();
            }
            Expr::Block(statements, _) => {
                self.push();
                for statement in statements {
                    self.expr(statement);
                }
                self.pop();
            }
            Expr::SlotBlock { members, .. } => {
                self.push();
                self.body(members, false);
                self.pop();
            }
            Expr::Let {
                name,
                ty,
                value,
                span,
            } => {
                if let Some(ty) = ty {
                    self.ty(ty);
                }
                self.expr(value);
                let decl = self.ident(Span::new(span.start, value.span().start), name);
                self.declare(name, decl, BindingKind::Local);
            }
            Expr::ForEach {
                var,
                index,
                iter,
                body,
                span,
            } => {
                self.expr(iter);
                self.push();
                let head = Span::new(span.start, iter.span().start);
                for name in index.iter().chain([var]) {
                    let decl = self.ident(head, name);
                    self.declare(name, decl, BindingKind::Local);
                }
                self.expr(body);
                self.pop();
            }
            Expr::Match {
                scrutinee, arms, ..
            } => {
                self.expr(scrutinee);
                self.arms(arms);
            }
            Expr::ClassRef(name, span) => {
                let at = Span::new(span.end.saturating_sub(len(name.as_str())), span.end);
                let class = self
                    .classes
                    .iter()
                    .rev()
                    .find(|(class, _)| class == name)
                    .map(|(_, id)| *id);
                match class {
                    Some(id) => self.reference(at, id),
                    None => self.name(
                        at,
                        Name::Case {
                            enum_name: None,
                            name: name.clone(),
                        },
                        false,
                    ),
                }
            }
            Expr::Array(items, _) => {
                for item in items {
                    self.expr(item);
                }
            }
            Expr::Tuple(args, _) => {
                for arg in args {
                    self.expr(&arg.value);
                }
            }
            Expr::MapLit(pairs, _) => {
                for (key, value) in pairs {
                    self.expr(key);
                    self.expr(value);
                }
            }
            Expr::Record { fields, spread, .. } => {
                if let Some(spread) = spread {
                    self.expr(spread);
                }
                for (_, value) in fields {
                    self.expr(value);
                }
            }
            Expr::StrLit(parts, _) => {
                for part in parts {
                    if let StrPart::Interp(inner, _) = part {
                        self.expr(inner);
                    }
                }
            }
            Expr::Assign { target, value, .. } => {
                self.expr(target);
                self.expr(value);
            }
            Expr::Postfix { target, .. } => self.expr(target),
            Expr::Unary { rhs, .. } => self.expr(rhs),
            Expr::Index { base, index, .. } => {
                self.expr(base);
                self.expr(index);
            }
            Expr::Binary { lhs, rhs, .. } => {
                self.expr(lhs);
                self.expr(rhs);
            }
            Expr::Ternary {
                cond, then, els, ..
            } => {
                self.expr(cond);
                self.expr(then);
                self.expr(els);
            }
            Expr::If {
                cond, then, els, ..
            } => {
                self.expr(cond);
                self.expr(then);
                if let Some(els) = els {
                    self.expr(els);
                }
            }
            Expr::Cast { value, ty, .. } => {
                self.expr(value);
                self.ty(ty);
            }
            Expr::Animated { value, anim, .. } => {
                self.expr(value);
                self.expr(anim);
            }
            Expr::KeyframeStep { value, .. } => self.expr(value),
            Expr::StyleValue { attrs, states, .. } => {
                for attr in attrs {
                    self.attr_value(attr);
                }
                for state in states {
                    for attr in &state.attrs {
                        self.attr_value(attr);
                    }
                }
            }
            Expr::Merge { left, right, .. } => {
                self.expr(left);
                self.expr(right);
            }
            Expr::IntLit(..)
            | Expr::FloatLit(..)
            | Expr::AngleLit(..)
            | Expr::DurationLit(..)
            | Expr::Return(_)
            | Expr::Error(_) => {}
        }
    }

    /// `base.field`. When `base` is a path of names whose first one no scope
    /// binds, each name after it is one of the program's (`m.gap`,
    /// `Variant.tonal`); when a scope binds it, the rest are fields of a
    /// value, which only the types could tell, except a theme colour read
    /// through `inject Theme as t`.
    fn member_access(&mut self, base: &Expr, field: &Symbol, span: Span) {
        let field_span = Span::new(span.end.saturating_sub(len(field.as_str())), span.end);
        let mut path: Vec<(&Symbol, Span)> = Vec::new();
        if !path_of(base, &mut path) {
            self.expr(base);
            return;
        }
        let Some(&(root, root_span)) = path.first() else {
            return;
        };
        if let Some(id) = self.lookup(root) {
            self.reference(root_span, id);
            let theme = matches!(&self.index.bindings[id.0 as usize].kind,
                BindingKind::Inject(ty) if ty.as_str() == THEME);
            if theme && path.len() == 1 {
                self.index.theme_tokens.push(ThemeToken {
                    span: Span::new(root_span.start, span.end),
                    token: field.clone(),
                });
            }
            return;
        }
        self.name(root_span, Name::Value { name: root.clone() }, false);
        let names: Vec<Symbol> = path.iter().map(|(name, _)| (*name).clone()).collect();
        for at in 1..path.len() {
            let (name, segment) = path[at];
            let written = Name::Path {
                path: names[..at].to_vec(),
                name: name.clone(),
            };
            self.name(segment, written, false);
        }
        let written = Name::Path {
            path: names,
            name: field.clone(),
        };
        self.name(field_span, written, false);
    }

    /// The labels of a call's arguments, as names of the parameters of the
    /// function called when the call names one.
    fn call_args(&mut self, callee: &Expr, args: &[Arg]) {
        let target = match callee {
            Expr::Ident(name, _) => match self.lookup(name) {
                Some(id) => matches!(
                    self.index.bindings[id.0 as usize].kind,
                    BindingKind::LocalFn(_)
                )
                .then_some(Callee::Local(id)),
                None => Some(Callee::Function(None, name.clone())),
            },
            Expr::Member { base, field, .. } => match base.as_ref() {
                Expr::Ident(head, _) if self.lookup(head).is_none() => {
                    Some(Callee::Function(Some(head.clone()), field.clone()))
                }
                _ => None,
            },
            _ => None,
        };
        for arg in args {
            if let (Some(label), Some(target)) = (&arg.name, &target) {
                if let Some(span) = self.tokens.label_before(arg.value.span().start, label) {
                    match target {
                        Callee::Local(id) => {
                            let param = match &self.index.bindings[id.0 as usize].kind {
                                BindingKind::LocalFn(params) => params
                                    .iter()
                                    .copied()
                                    .find(|p| self.index.bindings[p.0 as usize].name == *label),
                                _ => None,
                            };
                            if let Some(param) = param {
                                self.reference(span, param);
                            }
                        }
                        Callee::Function(qualifier, function) => {
                            let name = Name::FnArg {
                                qualifier: qualifier.clone(),
                                function: function.clone(),
                                param: label.clone(),
                            };
                            self.name(span, name, false);
                        }
                    }
                }
            }
            self.expr(&arg.value);
        }
    }
}

/// The names of a dotted path, `a.b.c`, with their spans, in `out`; `false`
/// when `expr` is anything else.
fn path_of<'e>(expr: &'e Expr, out: &mut Vec<(&'e Symbol, Span)>) -> bool {
    match expr {
        Expr::Ident(name, span) => {
            out.push((name, *span));
            true
        }
        Expr::Member { base, field, span } => {
            if !path_of(base, out) {
                return false;
            }
            out.push((
                field,
                Span::new(span.end.saturating_sub(len(field.as_str())), span.end),
            ));
            true
        }
        _ => false,
    }
}

/// The name of a named type (`Theme` of `inject Theme as t`), or nothing.
fn type_name(ty: &Type) -> Symbol {
    match ty {
        Type::Named { name, .. } => name.clone(),
        Type::Optional { inner, .. } => type_name(inner),
        Type::Function { .. } => Symbol::intern(""),
    }
}

/// A length of source text as a span counts it.
fn len(text: &str) -> u32 {
    u32::try_from(text.len()).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use byard_compiler::parser::parse;

    fn index(source: &str) -> FileIndex {
        FileIndex::build(&parse(source), &Tokens::lex(source))
    }

    fn text(source: &str, span: Span) -> &str {
        &source[span.start as usize..span.end as usize]
    }

    /// The places that name the same binding as the one at `needle`'s
    /// `nth` occurrence in the text.
    fn same_binding(source: &str, needle: &str, nth: usize) -> Vec<usize> {
        let index = index(source);
        let at = source.match_indices(needle).nth(nth).unwrap().0;
        let Target::Binding(id) = index.at(at).unwrap().target else {
            panic!("{needle} is not a binding");
        };
        index
            .occurrences()
            .iter()
            .filter(|o| o.target == Target::Binding(id))
            .map(|o| o.span.start as usize)
            .collect()
    }

    #[test]
    fn a_var_and_its_uses_are_one_binding() {
        let source =
            "View Main() {\n  var count = 0\n  Button(\"+\") => count++\n  Text(\"{count}\")\n}\n";
        let found = same_binding(source, "count", 0);
        assert_eq!(found.len(), 3, "{found:?}");
    }

    #[test]
    fn a_var_named_like_a_view_is_not_the_view() {
        let source = "View Card() { Text(\"c\") }\nView Main() {\n  var Card = 1\n  Text(\"{Card}\")\n  Card()\n}\n";
        let index = index(source);
        let var_use = source.find("{Card}").unwrap() + 1;
        let element = source.rfind("Card()").unwrap();
        assert!(matches!(
            index.at(var_use).unwrap().target,
            Target::Binding(_)
        ));
        assert!(matches!(
            &index.at(element).unwrap().target,
            Target::Name(Name::View { name, .. }) if name.as_str() == "Card"
        ));
    }

    #[test]
    fn a_loop_variable_shadows_the_views_binding_inside_the_loop_only() {
        let source = "View Main() {\n  let item = 1\n  for item in [1, 2] {\n    Text(\"{item}\")\n  }\n  Text(\"{item}\")\n}\n";
        let outer = same_binding(source, "item", 0);
        let inner = same_binding(source, "item", 1);
        assert_eq!(outer.len(), 2, "{outer:?}");
        assert_eq!(inner.len(), 2, "{inner:?}");
        assert!(outer.iter().all(|o| !inner.contains(o)));
    }

    #[test]
    fn a_let_below_is_seen_from_above_in_a_views_body() {
        let source = "View Main() {\n  let a = b + 1\n  let b = 2\n  Text(\"{a}\")\n}\n";
        let found = same_binding(source, "b", 1);
        assert_eq!(found.len(), 2, "{found:?}");
    }

    #[test]
    fn a_lambda_parameter_is_its_own_binding() {
        let source = "View Main(items: List<Int>) {\n  let p = 1\n  let big = items.filter(p => p > 2)\n  Text(\"{p}\")\n}\n";
        let lambda = same_binding(source, "p =>", 0);
        assert_eq!(lambda.len(), 2, "{lambda:?}");
    }

    #[test]
    fn declarations_are_marked_and_at_their_names() {
        let source =
            "private View   Card(label: Str) { Text(label) }\nfn twice(n: Int) -> Int => n * 2\n";
        let index = index(source);
        let decls: Vec<&str> = index
            .occurrences()
            .iter()
            .filter(|o| o.decl)
            .map(|o| text(source, o.span))
            .collect();
        assert_eq!(decls, ["Card", "label", "twice", "n"]);
    }

    #[test]
    fn labels_of_a_call_name_the_parameters() {
        let source =
            "View Main() {\n  Tile(label: \"a\", value: \"b\")\n  Text(\"{f(n: 1)}\")\n}\n";
        let index = index(source);
        let labels: Vec<(&str, &Name)> = index
            .occurrences()
            .iter()
            .filter_map(|o| match &o.target {
                Target::Name(name @ (Name::ViewArg { .. } | Name::FnArg { .. })) => {
                    Some((text(source, o.span), name))
                }
                _ => None,
            })
            .collect();
        assert_eq!(labels.len(), 3, "{labels:?}");
        assert_eq!(labels[0].0, "label");
        assert_eq!(labels[2].0, "n");
    }

    #[test]
    fn a_theme_colour_is_noted_with_its_token() {
        let source = "View Main() {\n  inject Theme as t\n  Box #[bg: t.primary] {}\n}\n";
        let index = index(source);
        let tokens = index.theme_tokens();
        assert_eq!(tokens.len(), 1);
        assert_eq!(text(source, tokens[0].span), "t.primary");
        assert_eq!(tokens[0].token.as_str(), "primary");
    }

    #[test]
    fn a_style_class_is_a_binding_of_its_view() {
        let source = "View Main() {\n  Text(\"a\") #[style: .title]\n  style {\n    .title #[size: 20]\n  }\n}\n";
        let found = same_binding(source, "title", 0);
        assert_eq!(found.len(), 2, "{found:?}");
    }

    #[test]
    fn a_pattern_binds_inside_its_arm() {
        let source = "enum Load { idle, failed(message: Str) }\nView Main(l: Load) {\n  match l {\n    .failed(message) => Text(message)\n    else => Text(\"ok\")\n  }\n}\n";
        let found = same_binding(source, "message", 1);
        assert_eq!(found.len(), 2, "{found:?}");
    }
}
