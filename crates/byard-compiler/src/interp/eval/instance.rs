//! Instantiating a user `View` (RFC-0007, RFC-0019).
//!
//! A call to a view the author declared is expanded in place: the call's
//! positional and named arguments are bound to the callee's parameters, one
//! reactive memo each (and the diagnostics for a wrong arity, an unknown, a
//! missing or a duplicated parameter), a callback prop is registered as an
//! action the callee can fire, and the callee's body is lowered in a fresh
//! scope so the parent's environment is untouched. Instantiation depth is
//! bounded, so a guarded recursion that never terminates ends in a
//! diagnostic rather than a stack overflow.

use super::{InstanceBindings, Interpreter, RESERVED_CONTENT, RenderNode, SlotFrame, SlotSource};
use crate::diagnostics::{CompileError, Span};
use crate::interp::env::{SignalId, Value};
use crate::interp::reactive::ScopeId;
use crate::parser::ast::{AttrKind, ElementNode, Expr, Param, Type, ViewDecl};
use crate::symbol::Symbol;
use crate::util::closest_match;

/// Maximum user-`View` instantiation depth before lowering truncates with a
/// diagnostic rather than risking a native stack overflow (RFC-0007 §4, D-C).
/// Far beyond any hand-written nesting, shallow enough to never
/// approach the stack limit. The static cycle check (`load_views`) catches
/// *unguarded* cycles at load; this bound is the backstop for a guarded
/// recursion whose runtime guard never terminates at lower time.
pub(super) const MAX_INSTANCE_DEPTH: u32 = 64;

/// How many views one pass may expand inside themselves before the drawing
/// stops there. The depth bound alone does not end a body that places itself
/// twice: that doubles at every level, and no level is deep.
const MAX_SELF_NESTED_PER_PASS: u32 = 50_000;

/// How many views one pass may expand at all. The backstop for a program that
/// doubles through views that are all different.
const MAX_VIEWS_PER_PASS: u32 = 500_000;

/// What the current pass has expanded.
#[derive(Default)]
pub(super) struct Expansion {
    views: u32,
    self_nested: u32,
    /// Set once a pass expanded more views than it may: nothing more is.
    spent: bool,
}

impl Expansion {
    /// A new pass: the counts start again, and what was stopped stays so.
    pub(super) fn next_pass(&mut self) {
        self.views = 0;
        self.self_nested = 0;
    }
}

/// The user views being expanded, the innermost first. Shared, so a body
/// kept to be lowered later holds on to it for the price of a pointer.
pub(super) struct ViewChain {
    name: Symbol,
    outer: Option<std::rc::Rc<ViewChain>>,
    depth: u32,
}

impl ViewChain {
    fn names(&self) -> impl Iterator<Item = &Symbol> {
        std::iter::successors(Some(self), |link| link.outer.as_deref()).map(|link| &link.name)
    }
}

/// The default-value expression of a parameter, if it declares one (RFC-0007
/// D-B). A parameter with a default is not required at the call site;
/// the default is evaluated in the callee scope when the argument is omitted.
fn param_default(param: &Param) -> Option<&Expr> {
    param.default.as_ref()
}

/// Whether a parameter is a slot (RFC-0062): `content`, or declared `: Slot`.
/// It takes a block of elements from the call and no value.
pub(super) fn is_slot_param(param: &Param) -> bool {
    param.name.as_str() == RESERVED_CONTENT
        || matches!(&param.ty, Some(Type::Named { name, .. }) if name.as_str() == "Slot")
}

/// Whether `expr` is the word `none` (RFC-0062).
fn is_none(expr: &Expr) -> bool {
    matches!(expr, Expr::Ident(n, _) if n.as_str() == "none")
}

/// Whether a parameter is a callback prop, declared with a function type
/// `Fn(...)` (RFC-0019). Callback params bind a caller-supplied action block
/// rather than a projected value, so they take a separate binding path and are
/// skipped by the ordinary value-argument machinery in [`Interpreter::bind_args`].
fn is_callback_param(param: &Param) -> bool {
    matches!(param.ty, Some(Type::Function { .. }))
}

/// What a call wrote for a slot parameter.
enum SlotArg {
    /// A block of elements.
    Members(Vec<crate::parser::ast::Member>),
    /// A slot of the calling view, passed on (`None` inside: it was not given).
    Forward(Option<std::rc::Rc<SlotSource>>),
}

/// The name the root element of a view goes by inside it when the call is
/// tagged `as name`. No program can write it.
const CALLED: &str = "$called";

/// `members` with `attrs` appended to every root element (RFC-0062 §4): into
/// both branches of a root `when` and the body of a root `for`, and onto a user
/// view called at the root as its own layout attributes. A slot placed at the
/// root has no element to take them and is left alone. An attribute the root
/// already wrote under the same name is replaced: the caller knows the
/// neighbours, and the callee does not.
///
/// When the call is `named`, its first root element gets [`CALLED`] unless it
/// has a name of its own, so it is declared with the ones that have one. Of a
/// root `when`, that is the first of each branch.
fn with_layout(
    members: &[crate::parser::ast::Member],
    attrs: &[crate::parser::ast::Attr],
    mut named: bool,
    params: &[Param],
) -> Vec<crate::parser::ast::Member> {
    use crate::parser::ast::Member;
    members
        .iter()
        .map(|m| match m {
            Member::Element(e) if params.iter().any(|p| p.name == e.name && is_slot_param(p)) => {
                m.clone()
            }
            Member::Element(e) => {
                let mut e = e.clone();
                e.attrs
                    .retain(|a| a.axis.is_some() || !attrs.iter().any(|n| n.name == a.name));
                e.content.retain(|a| {
                    !a.name
                        .as_ref()
                        .is_some_and(|n| attrs.iter().any(|x| &x.name == n))
                });
                e.attrs.extend(attrs.iter().cloned());
                if std::mem::take(&mut named) {
                    e.anchor_name.get_or_insert_with(|| Symbol::intern(CALLED));
                }
                Member::Element(e)
            }
            Member::When {
                binding,
                cond,
                then,
                els,
                span,
            } => {
                let named = std::mem::take(&mut named);
                Member::When {
                    binding: binding.clone(),
                    cond: cond.clone(),
                    then: with_layout(then, attrs, named, params),
                    els: els.as_deref().map(|e| with_layout(e, attrs, named, params)),
                    span: *span,
                }
            }
            Member::For {
                var,
                index,
                iter,
                key,
                body,
                span,
            } => Member::For {
                var: var.clone(),
                index: index.clone(),
                iter: iter.clone(),
                key: key.clone(),
                // Each row would be the element the name is for.
                body: with_layout(body, attrs, false, params),
                span: *span,
            },
            other => other.clone(),
        })
        .collect()
}

impl Interpreter {
    /// The slots this call gives its callee (RFC-0062 §2): `content` from the
    /// trailing block and each `Slot` parameter from its argument, lowered in
    /// the caller's scope. `None` when the callee has no slot. A required slot
    /// the call leaves out is `MissingParam`.
    fn build_slot_frame(
        &mut self,
        callee: &ViewDecl,
        el: &ElementNode,
        known_views: &[&str],
    ) -> Option<std::rc::Rc<SlotFrame>> {
        let has_content = callee
            .params
            .iter()
            .any(|p| p.name.as_str() == RESERVED_CONTENT);
        if !has_content && !el.children.is_empty() {
            self.errors.push(CompileError::UnexpectedChildren {
                span: el.span,
                name: el.name.as_str().to_string(),
            });
        }
        if !callee.params.iter().any(is_slot_param) {
            return None;
        }
        let mut slots = Vec::new();
        let mut captured: Option<super::env::Captured> = None;
        for param in callee.params.iter().filter(|p| is_slot_param(p)) {
            let wrote = if param.name.as_str() == RESERVED_CONTENT {
                (!el.children.is_empty()).then(|| SlotArg::Members(el.children.clone()))
            } else {
                self.slot_argument(param, el)
            };
            // A slot passed on that was not given to the caller is the caller's
            // `MissingParam`, said once where it was left out.
            let passed_on = matches!(wrote, Some(SlotArg::Forward(_)));
            let given = match wrote {
                // A slot passed on keeps the source of the view that wrote it.
                Some(SlotArg::Forward(source)) => source,
                Some(SlotArg::Members(members)) => {
                    let env = captured
                        .get_or_insert_with(|| self.env.capture(self.env.len()))
                        .clone();
                    Some(std::rc::Rc::new(SlotSource {
                        members,
                        env,
                        inst: self.cur_inst,
                        outer: self.slot_stack.last().cloned(),
                        known_views: known_views.iter().map(|s| (*s).to_string()).collect(),
                        placed: std::cell::Cell::new(false),
                    }))
                }
                None => None,
            };
            if given.is_none()
                && !passed_on
                && param.name.as_str() != RESERVED_CONTENT
                && param_default(param).is_none()
            {
                self.errors.push(CompileError::MissingParam {
                    function: false,
                    span: el.span,
                    name: param.name.as_str().to_string(),
                    callee: el.name.as_str().to_string(),
                });
            }
            slots.push((param.name.clone(), given));
        }
        Some(std::rc::Rc::new(SlotFrame { slots }))
    }

    /// What the call wrote for slot `param`: a block (`{ … }`, and `{}` is empty
    /// but given), or a slot of the caller's own passed on by name. Anything
    /// else is not a slot argument; the checker says so.
    fn slot_argument(&mut self, param: &Param, el: &ElementNode) -> Option<SlotArg> {
        match self.find_named_arg(el, &param.name)? {
            Expr::SlotBlock { members, .. } => Some(SlotArg::Members(members.clone())),
            Expr::Lambda { params, body, .. }
                if params.is_empty()
                    && matches!(body.as_ref(), Expr::Block(s, _) if s.is_empty()) =>
            {
                Some(SlotArg::Members(Vec::new()))
            }
            Expr::Ident(name, _) => match self.slot_stack.last().and_then(|f| f.get(name)) {
                Some(source) => Some(SlotArg::Forward(source.clone())),
                // A view checked on its own has no call above it, so the slot
                // it passes on has not been given anything: that is for the
                // call of this view to say, not for this one.
                None if self.env.lookup(name).is_none() => Some(SlotArg::Forward(None)),
                None => None,
            },
            _ => None,
        }
    }

    /// Lowers a slot's block where the callee places it (RFC-0062): among the
    /// names visible where the call was written, as that view instance, with
    /// that view's own slots. Each placement is lowered afresh, which is what
    /// gives the elements of one a focus and an editing state of their own.
    pub(super) fn lower_slot_source(&mut self, source: &SlotSource) -> Vec<RenderNode> {
        let frame = self.env.enter_closure(source.env.clone());
        let enclosing = std::mem::replace(&mut self.cur_inst, source.inst);
        self.slot_stack
            .push(source.outer.clone().unwrap_or_default());
        let known: Vec<&str> = source.known_views.iter().map(String::as_str).collect();
        // The block's `let`s are defined first, as a `when` or `for` body's
        // are, among the names of the call and gone with them.
        let first = !source.placed.replace(true);
        let nodes = self.lower_body_members(&source.members, &known, first);
        self.slot_stack.pop();
        self.cur_inst = enclosing;
        self.env.leave_closure(frame);
        nodes
    }

    // ── argument → parameter binding (RFC-0007 §3) ──────────────────

    /// Projects one call argument into a reactive memo over the **parent** scope
    /// (the env active at the call site), so a parameter fed a parent `var` stays
    /// live (RFC-0004); a literal lowers to a constant memo with no dirty edges.
    pub(super) fn project_arg(&mut self, expr: &Expr) -> ScopeId {
        let compute = self.lower_expr(expr, None);
        self.ctx.open_memo(compute)
    }

    /// [`project_arg`](Self::project_arg) for the argument of `param`. The word
    /// `none` given to an optional parameter (`T?`, RFC-0065) is nothing, not
    /// the text "none" it would read as elsewhere.
    fn param_arg(&mut self, param: &Param, value: &Expr) -> ScopeId {
        if param.optional && is_none(value) && self.env.lookup(&Symbol::intern("none")).is_none() {
            let nothing: super::Lowered = Box::new(|_| Value::Unit);
            return self.ctx.open_memo(nothing);
        }
        let compute = self.lower_expr(value, None);
        // An `Int` given where a `Float` is wanted is one.
        let compute = super::coerced_value(compute, param.ty.as_ref());
        self.ctx.open_memo(compute)
    }

    /// The default of a parameter that holds a value, for a view nothing calls.
    pub(super) fn standalone_default(&mut self, param: &Param) -> Option<ScopeId> {
        if is_slot_param(param) || is_callback_param(param) {
            return None;
        }
        let default = param_default(param)?;
        Some(self.param_arg(param, default))
    }

    /// Binds a single named argument (`name: value`, from `(...)` or `#[...]`) to
    /// the callee parameter of the same `Symbol`, filling `slots[i]` and emitting
    /// `UnknownParam`/`DuplicateParam` as needed (RFC-0007 §3/§6).
    #[allow(clippy::too_many_arguments)]
    fn bind_named_arg(
        &mut self,
        params: &[Param],
        callee: &str,
        name: &Symbol,
        value: &Expr,
        slots: &mut [Option<ScopeId>],
        binds: &mut [Option<SignalId>],
        layout: &mut Vec<(Symbol, ScopeId, Option<Symbol>)>,
    ) {
        // A slot (`content`, or one declared `: Slot`) is filled by a block,
        // which `lower_user_view_call` lowers; it is never a projected value.
        if name.as_str() == RESERVED_CONTENT
            || params.iter().any(|p| &p.name == name && is_slot_param(p))
        {
            return;
        }
        // `bind: x` is the short form of `bind name: x` for the view's only
        // binding (RFC-0051 §2). With none, or several, the checker has said
        // so (`BindNeedsName`); here it is `UnknownParam` for none.
        let position = if name.as_str() == "bind" {
            let mut bindings = params.iter().enumerate().filter(|(_, p)| p.bind);
            match (bindings.next(), bindings.next()) {
                (Some((i, _)), None) => Some(i),
                (Some(_), Some(_)) => return,
                (None, _) => None,
            }
        } else {
            params.iter().position(|p| &p.name == name)
        };
        match position {
            // A binding takes the caller's signal, not a projection of it. A
            // value passed to one is bound the same way: `BindArgMismatch` is
            // the checker's, and one word is enough.
            Some(i) if params[i].bind => {
                if binds[i].is_none() {
                    binds[i] = Some(self.resolve_binding_arg(value));
                } else {
                    self.errors.push(CompileError::DuplicateParam {
                        function: false,
                        declared: false,
                        span: value.span(),
                        name: params[i].name.as_str().to_string(),
                        callee: callee.to_string(),
                    });
                }
            }
            // A callback prop is bound separately (RFC-0019): it captures the
            // caller's action block, not a projected value, so leave its slot
            // empty here and let `bind_callbacks` handle it.
            Some(i) if is_callback_param(&params[i]) => {}
            Some(i) if slots[i].is_none() => {
                slots[i] = Some(self.param_arg(&params[i], value));
            }
            Some(_) => self.errors.push(CompileError::DuplicateParam {
                function: false,
                declared: false,
                span: value.span(),
                name: name.as_str().to_string(),
                callee: callee.to_string(),
            }),
            // A layout attribute (RFC-0062 §4): the view's parent decides where it
            // sits, so it goes to the callee's root element.
            None if crate::interp::intrinsics::VIEW_CALL_LAYOUT.contains(&name.as_str()) => {
                if layout.iter().any(|(n, ..)| n == name) {
                    self.errors.push(CompileError::DuplicateParam {
                        function: false,
                        declared: false,
                        span: value.span(),
                        name: name.as_str().to_string(),
                        callee: callee.to_string(),
                    });
                } else {
                    // A bare word (`align_self: center`) is passed on as the
                    // word, which is all an enum attribute reads.
                    let word = match value {
                        Expr::Ident(w, _) if self.env.lookup(w).is_none() => Some(w.clone()),
                        _ => None,
                    };
                    let scope = self.project_arg(value);
                    layout.push((name.clone(), scope, word));
                }
            }
            None => {
                let hint = closest_match(name.as_str(), params.iter().map(|p| p.name.as_str()))
                    .map(str::to_string);
                self.errors.push(CompileError::UnknownParam {
                    function: false,
                    span: value.span(),
                    name: name.as_str().to_string(),
                    callee: callee.to_string(),
                    hint,
                });
            }
        }
    }

    /// The signal a binding argument names, looked up where the call is
    /// written: a `var` or a binding of the calling view, or `theme.dark`. Any
    /// other argument was reported by the checker (`BindNotAVar`); the callee
    /// still gets a cell of its own, so that the body does not report a second
    /// time for the one mistake.
    fn resolve_binding_arg(&mut self, value: &Expr) -> SignalId {
        if let Expr::Ident(name, _) = value {
            if let Some(Value::Signal(sig)) = self.env.lookup(name) {
                return *sig;
            }
        }
        if let Some(sig) = self.resolve_theme_scheme_target(value) {
            return sig;
        }
        self.ctx.create_signal(Value::Unit)
    }

    /// Binds a user-view call's positional `content` and named `content`/`attrs`
    /// arguments to the callee's declared parameters, producing one reactive memo
    /// per bound parameter (RFC-0007 §3) and the §6 diagnostics
    /// (`ViewArityMismatch`/`UnknownParam`/`MissingParam`/`DuplicateParam`).
    ///
    /// Positional arguments (unnamed `(...)` entries) match by declaration order;
    /// named arguments (`name:` in `(...)` or `#[name: value]`) match by symbol.
    pub fn bind_args(&mut self, callee: &ViewDecl, call: &ElementNode) -> InstanceBindings {
        let params = &callee.params;
        let callee_name = callee.name.as_str().to_string();
        let mut slots: Vec<Option<ScopeId>> = vec![None; params.len()];
        let mut binds: Vec<Option<SignalId>> = vec![None; params.len()];
        let mut layout: Vec<(Symbol, ScopeId, Option<Symbol>)> = Vec::new();
        // Positional arguments map only to *value* parameters; the reserved
        // `content` slot is filled by the child block, not a value.
        let value_param_idx: Vec<usize> = params
            .iter()
            .enumerate()
            .filter(|(_, p)| !is_slot_param(p) && !is_callback_param(p) && !p.bind)
            .map(|(i, _)| i)
            .collect();
        let mut positional_count = 0usize;
        let mut next_positional = 0usize;

        // 1) `(...)` content: unnamed → positional by order; named → by symbol.
        for arg in &call.content {
            if let Some(name) = &arg.name {
                self.bind_named_arg(
                    params,
                    &callee_name,
                    name,
                    &arg.value,
                    &mut slots,
                    &mut binds,
                    &mut layout,
                );
            } else {
                positional_count += 1;
                if let Some(&i) = value_param_idx.get(next_positional) {
                    next_positional += 1;
                    let scope = self.param_arg(&params[i], &arg.value);
                    if slots[i].is_some() {
                        self.errors.push(CompileError::DuplicateParam {
                            function: false,
                            declared: false,
                            span: arg.value.span(),
                            name: params[i].name.as_str().to_string(),
                            callee: callee_name.clone(),
                        });
                    } else {
                        slots[i] = Some(scope);
                    }
                }
                // Excess positional args are reported once via the arity check
                // below.
            }
        }

        // 2) `#[name: value]` attrs: named arguments (events are not parameters).
        for attr in &call.attrs {
            if let AttrKind::Prop { value } = &attr.kind {
                self.bind_named_arg(
                    params,
                    &callee_name,
                    &attr.name,
                    value,
                    &mut slots,
                    &mut binds,
                    &mut layout,
                );
            }
        }

        // 2b) An action on the call itself has no parameter to land in: the
        //    view receives behaviour only through its `Fn(...)` parameters.
        let mut zero_fns = params
            .iter()
            .filter(|p| matches!(&p.ty, Some(Type::Function { params, .. }) if params.is_empty()));
        let callback = match (zero_fns.next(), zero_fns.next()) {
            (Some(p), None) => Some(p.name.as_str().to_string()),
            _ => None,
        };
        if let Some(action) = &call.action {
            self.errors.push(CompileError::ViewCallAction {
                span: action.span(),
                callee: callee_name.clone(),
                event: None,
                callback: callback.clone(),
            });
        }
        for attr in &call.attrs {
            if matches!(attr.kind, AttrKind::Event { .. }) {
                self.errors.push(CompileError::ViewCallAction {
                    span: attr.span,
                    callee: callee_name.clone(),
                    event: Some(attr.name.as_str().to_string()),
                    callback: callback.clone(),
                });
            }
        }

        // 3) Arity: more positional args than the callee declares value
        //    parameters (RFC-0007 §6).
        if positional_count > value_param_idx.len() {
            self.errors.push(CompileError::ViewArityMismatch {
                span: call.span,
                name: callee_name.clone(),
                expected: value_param_idx.len(),
                found: positional_count,
            });
        }

        // 4) Missing required parameters: an unbound parameter with no default
        //   . The reserved `content` slot is never required, it
        //    defaults to an empty block.
        for (i, slot) in slots.iter().enumerate() {
            if slot.is_none()
                && binds[i].is_none()
                && param_default(&params[i]).is_none()
                && !is_slot_param(&params[i])
                // Callback params are checked for presence in `bind_callbacks`.
                && !is_callback_param(&params[i])
            {
                self.errors.push(CompileError::MissingParam {
                    function: false,
                    span: call.span,
                    name: params[i].name.as_str().to_string(),
                    callee: callee_name.clone(),
                });
            }
        }

        InstanceBindings {
            bindings: slots
                .into_iter()
                .enumerate()
                .filter_map(|(i, s)| s.map(|sc| (params[i].name.clone(), sc)))
                .collect(),
            signals: binds
                .into_iter()
                .enumerate()
                .filter_map(|(i, s)| s.map(|sig| (params[i].name.clone(), sig)))
                .collect(),
            layout,
        }
    }

    // ── callback props (RFC-0019) ───────────────────────────────────────

    /// Registers a caller-supplied callback body in the shared `fn_table`,
    /// returning its [`AstId`]. The body is the caller's action block; it is
    /// lowered later, at the callee's invocation site, but among the `captured`
    /// names, those visible where it was written, so `count++` is the
    /// caller's `count` whatever the callee calls its own names (RFC-0019
    /// §2/§3).
    pub(super) fn register_callback(
        &mut self,
        params: &[Symbol],
        body: &Expr,
        captured: super::env::Captured,
    ) -> super::env::AstId {
        self.keep_fn((
            params.to_vec(),
            body.clone(),
            super::FnOrigin::Callback(captured),
        ))
    }

    /// Keeps the types `ty`, an `Fn(…)`, writes for what the callback `id` is
    /// given, so a call gives it each argument as the type says.
    pub(super) fn type_callback(&mut self, id: super::env::AstId, ty: Option<&Type>) {
        let Some(Type::Function { params, .. }) = ty else {
            return;
        };
        self.fn_types
            .insert(id.0, params.iter().cloned().map(Some).collect());
    }

    /// Registers an arity-matched no-op callback (an empty action block with
    /// `arity` ignored parameters), used when a bare-identifier forward cannot
    /// be resolved to a live callback in the current lowering context. Matching
    /// the declared arity keeps the invocation-site arity check (§4) quiet.
    pub(super) fn noop_callback(&mut self, arity: usize, span: Span) -> super::env::AstId {
        let params: Vec<Symbol> = (0..arity)
            .map(|i| Symbol::intern(&format!("__cb_arg{i}")))
            .collect();
        self.register_callback(
            &params,
            &Expr::Block(Vec::new(), span),
            super::env::Captured::default(),
        )
    }

    /// The caller-supplied argument expression for a named parameter, a `name:`
    /// entry in the `(...)` content or a `#[name: value]` attribute. Callback
    /// props are always passed by name.
    fn find_named_arg<'a>(&self, call: &'a ElementNode, name: &Symbol) -> Option<&'a Expr> {
        call.content
            .iter()
            .find(|a| a.name.as_ref() == Some(name))
            .map(|a| &a.value)
            .or_else(|| {
                call.attrs.iter().find_map(|attr| match &attr.kind {
                    AttrKind::Prop { value } if &attr.name == name => Some(value),
                    _ => None,
                })
            })
    }

    /// Binds a callback-prop parameter (RFC-0019): pushes a `Value::Fn` naming
    /// the caller's action block (or the `= { … }` default, or a forwarded
    /// callback already in scope). Emits the §4 diagnostics, arity mismatch
    /// between the `Fn(...)` type and the block's `|params|`, a non-callback
    /// argument, or a missing required callback.
    fn bind_callback_param(
        &mut self,
        param: &Param,
        call: &ElementNode,
        call_site: &mut CallerFrame,
    ) {
        let arg_ty_count = match &param.ty {
            Some(Type::Function { params, .. }) => params.len(),
            _ => 0,
        };
        if let Some(arg) = self.find_named_arg(call, &param.name) {
            match arg {
                // `on_tap: none`, given on purpose: not given (RFC-0062).
                Expr::Ident(word, _)
                    if word.as_str() == "none"
                        && call_site.captured(&self.env).find(word).is_none() =>
                {
                    self.env.push(param.name.clone(), Value::Unit);
                }
                Expr::Lambda {
                    params, body, span, ..
                } => {
                    if params.len() != arg_ty_count {
                        self.errors.push(CompileError::CallbackArityMismatch {
                            span: *span,
                            name: param.name.as_str().to_string(),
                            expected: arg_ty_count,
                            found: params.len(),
                        });
                    }
                    let captured = call_site.captured(&self.env);
                    let id = self.register_callback(params, body, captured);
                    self.type_callback(id, param.ty.as_ref());
                    self.env.push(param.name.clone(), Value::Fn(id));
                }
                // Forwarding: `on_tap: outer_on_tap` re-binds a callback already
                // in scope (a wrapper forwarding its own callback prop inward).
                // A bare identifier that does *not* currently resolve to a
                // callback is bound to an arity-matched no-op rather than a hard
                // type error, a wrapper checked in isolation has its own
                // callback params unbound, and that must not false-positive.
                Expr::Ident(other, span) => {
                    // The name is looked up where the call is written, not
                    // among the callee's parameters pushed so far.
                    let captured = call_site.captured(&self.env);
                    let found = captured.find(other).cloned();
                    if matches!(found, Some(Value::Unit)) {
                        // Forwarded from a view that was not given one.
                        self.env.push(param.name.clone(), Value::Unit);
                    } else if let Some(Value::Fn(id)) = found {
                        if self
                            .fn_table
                            .get(id.0 as usize)
                            .is_some_and(|e| matches!(e.2, super::FnOrigin::Callback(_)))
                        {
                            self.env.push(param.name.clone(), Value::Fn(id));
                        } else {
                            // A `let` action of the caller: a callback that
                            // calls it, among the caller's names.
                            let params: Vec<Symbol> = (0..arg_ty_count)
                                .map(|i| Symbol::intern(&format!("__cb_arg{i}")))
                                .collect();
                            let args = params
                                .iter()
                                .map(|p| crate::parser::ast::Arg {
                                    name: None,
                                    value: Expr::Ident(p.clone(), *span),
                                    bind: false,
                                    span: *span,
                                })
                                .collect();
                            let body = Expr::Call {
                                callee: Box::new(Expr::Ident(other.clone(), *span)),
                                args,
                                span: *span,
                            };
                            let id = self.register_callback(&params, &body, captured);
                            self.env.push(param.name.clone(), Value::Fn(id));
                        }
                    } else {
                        let id = self.noop_callback(arg_ty_count, *span);
                        self.env.push(param.name.clone(), Value::Fn(id));
                    }
                }
                other => self.errors.push(CompileError::CallbackTypeMismatch {
                    span: other.span(),
                    callee: call.name.as_str().to_string(),
                    name: param.name.as_str().to_string(),
                }),
            }
        } else if param_default(param).is_some_and(is_none) {
            // `= none`: not given, and calling it does nothing (RFC-0062).
            self.env.push(param.name.clone(), Value::Unit);
        } else if let Some(Expr::Lambda { params, body, .. }) = param_default(param) {
            // The default is an action block (`= {}` / `= {|_|}`) written in
            // the callee: it sees the callee's frame so far.
            let captured = self.env.capture(self.env.len());
            let id = self.register_callback(params, body, captured);
            self.type_callback(id, param.ty.as_ref());
            self.env.push(param.name.clone(), Value::Fn(id));
        } else {
            // A required callback with no default and no argument.
            self.errors.push(CompileError::MissingParam {
                function: false,
                span: call.span,
                name: param.name.as_str().to_string(),
                callee: call.name.as_str().to_string(),
            });
        }
    }

    /// Captures the instance environment for a box being lowered (RFC-0019 §2),
    /// or none at the top level. Only boxes lowered *inside* a
    /// user-view instance need one, a top-level box's event actions re-lower
    /// against the persistent root env, exactly as before.
    pub(super) fn capture_env_snapshot(&self) -> Option<super::env::Captured> {
        if self.views.is_none()
            && self.for_depth == 0
            && self.nav_depth == 0
            && self.restored_depth == 0
            && self.collapse_depth == 0
            // RFC-0066: a name an `as` declared in a branch is gone from the
            // environment once the branch is lowered, and a `when` written
            // inside it is lowered later.
            && !self.state_uses.names
        {
            None
        } else {
            Some(self.env.snapshot())
        }
    }

    /// Whether `el` is a user-`View` call: a name that resolves in the view
    /// table and is not an RFC-0005 intrinsic, which always wins.
    pub(super) fn is_user_view_call(&self, el: &ElementNode) -> bool {
        el.intrinsic().is_none() && self.view_table.contains(&el.name)
    }

    /// Expands a user-`View` call site into its instantiated subtree, spliced as
    /// siblings at `out` (RFC-0007 §2). Opens a fresh instance scope holding the
    /// argument bindings plus the callee's own local `var`/`let`/`fn`
    /// (isolated per instance), lowers the callee body, then truncates the scope
    /// so the parent environment is untouched.
    pub(super) fn lower_user_view_call(
        &mut self,
        el: &ElementNode,
        known_views: &[&str],
        out: &mut Vec<RenderNode>,
    ) {
        // A user view is not validated by the intrinsic contract; its argument
        // diagnostics come from `bind_args` (RFC-0007 §3/§6).
        let Some(id) = self.view_table.resolve(&el.name) else {
            // Unreachable in practice (caller checked), but degrade gracefully.
            out.push(self.lower_element(el, known_views));
            return;
        };
        // Keep the immutable program alive across recursive lowering. Only
        // bindings and state belong to the instance, not a copy of its AST.
        let table = std::rc::Rc::clone(&self.view_table);
        let callee = table.decl(id);
        // A `{ … }` argument that reads as actions and as elements is settled by
        // what the callee's parameter is (RFC-0062 §2).
        let settled = el.with_blocks_settled(
            |name| {
                callee
                    .params
                    .iter()
                    .any(|p| &p.name == name && is_slot_param(p))
            },
            |name| {
                callee
                    .params
                    .iter()
                    .any(|p| &p.name == name && is_callback_param(p))
            },
        );
        let el = settled.as_ref().unwrap_or(el);

        // A view that ran away is not expanded inside itself again: a body
        // that calls itself twice would otherwise be expanded twice at every
        // one of the levels above the bound.
        let inside_itself = self
            .views
            .as_deref()
            .is_some_and(|chain| chain.names().any(|name| name == &el.name));
        if self.expansion.spent || (inside_itself && self.cut_views.contains(&el.name)) {
            return;
        }
        if !self.count_expansion(el, inside_itself) {
            return;
        }

        // Runtime depth bound (RFC-0007 §4): a recursion whose guard never
        // stops it is truncated with a diagnostic rather than expanded until
        // the stack or the memory runs out.
        let depth = self.views.as_deref().map_or(0, |chain| chain.depth);
        if depth >= MAX_INSTANCE_DEPTH {
            self.cut_runaway(&el.name);
            self.errors.push(CompileError::RecursiveView {
                span: el.span,
                path: format!(
                    "{} (instantiation depth bound {MAX_INSTANCE_DEPTH} exceeded)",
                    el.name.as_str()
                ),
            });
            return; // truncate the subtree; never recurse past the bound
        }
        let outer_views = self.views.clone();
        self.views = Some(std::rc::Rc::new(ViewChain {
            name: el.name.clone(),
            outer: outer_views.clone(),
            depth: depth + 1,
        }));

        // Slots (RFC-0007 D-A, RFC-0062): each is lowered here, in the
        // *caller's* scope, capturing the caller's names, and handed to the
        // instance as a frame. A block passed to a view with no `content`
        // parameter is `UnexpectedChildren`.
        let frame = self.build_slot_frame(callee, el, known_views);

        // 1) Bind arguments → parameters in the *parent* scope (RFC-0007 §3).
        let bindings = self.bind_args(callee, el);

        // Checking: a call written like one whose body was lowered already has
        // nothing more to say. Its arguments and its block are checked above
        // and below, its body is the same body.
        if self.already_expanded(callee, el) {
            // The body is not lowered again, but what this call wrote in its
            // slots is its own and still has to be checked.
            if let Some(frame) = &frame {
                for source in frame.slots.iter().filter_map(|(_, s)| s.as_ref()) {
                    let _ = self.lower_slot_source(source);
                }
            }
            self.views = outer_views;
            return;
        }

        // From here the nodes belong to this call's instance: its path is the
        // caller's plus this call site, so two calls of one view are two
        // instances, and a reload lowering the same call again gets the same one.
        let caller_inst = self.cur_inst;
        self.cur_inst = self.instances.enter(caller_inst, el.span);
        // `Save() as save` names what the view is drawn as: its root element.
        let tagged = el
            .anchor_name
            .as_ref()
            .and_then(|name| self.declared_uid(name));

        // 2) Open the per-instance lexical frame (D-D): push each
        //    parameter in declaration order, a bound argument's memo, else a
        //    default evaluated in the callee scope, then the callee's
        //    own declarations.
        let snapshot = self.env.len();
        let mut call_site = CallerFrame::new(snapshot);
        for param in &callee.params {
            // A slot is present or not, which `slot != none` asks (RFC-0062).
            if is_slot_param(param) {
                let given = frame
                    .as_ref()
                    .and_then(|f| f.get(&param.name))
                    .is_some_and(Option::is_some);
                let value = if given {
                    Value::Bool(true)
                } else {
                    Value::Unit
                };
                self.env.push(param.name.clone(), value);
                continue;
            }
            // A callback prop (RFC-0019) binds the caller's action block as a
            // `Value::Fn`, resolved at invocation in `lower_call`, rather than a
            // projected value memo.
            if is_callback_param(param) {
                self.bind_callback_param(param, el, &mut call_site);
                continue;
            }
            // A binding (RFC-0051) is the caller's signal itself, so a read
            // subscribes to it and an assignment writes it. A binding the call
            // did not pass was reported as `MissingParam`; it gets a cell of
            // its own so that the body is not reported for it again.
            if param.bind {
                let bound = bindings.signals.iter().find(|(n, _)| n == &param.name);
                if let (None, Some(default)) = (bound, param_default(param)) {
                    // Nothing bound: the instance keeps a `var` of its own
                    // with the default (RFC-0065 §2), the same as if the view
                    // had written `var name = default`, and reads and writes
                    // it the same way.
                    self.eval_member(&crate::parser::ast::Member::Var {
                        name: param.name.clone(),
                        ty: param.ty.clone(),
                        init: default.clone(),
                        span: param.span,
                    });
                    continue;
                }
                let sig = match bound {
                    Some(&(_, sig)) => sig,
                    None => self.ctx.create_signal(Value::Unit),
                };
                self.env.push(param.name.clone(), Value::Signal(sig));
            } else if let Some((_, scope)) =
                bindings.bindings.iter().find(|(n, _)| n == &param.name)
            {
                self.env.push(param.name.clone(), Value::Memo(*scope));
            } else if param.optional {
                // Left out (`= none`): nothing, which `??` and `!= none` see.
                self.env.push(param.name.clone(), Value::Unit);
            } else if let Some(default) = param_default(param) {
                // Lowered in the current (callee) frame, so a default may
                // reference earlier parameters.
                let scope = self.param_arg(param, default);
                self.env.push(param.name.clone(), Value::Memo(scope));
            }
            // An unbound, defaultless parameter already produced a `MissingParam`
            // diagnostic in `bind_args`; leave it unbound.
        }
        // Local `var`/`let`/`fn`/`inject` open in the instance frame, so two
        // instances of the same view keep independent state. What the view
        // `provide`s is in the chain only while its body is lowered.
        let outer_contexts = self.ctx_chain.clone();
        let outer_kept = self.kept_open(&callee.name);
        self.eval_view_decls(callee);
        self.kept_close(outer_kept);

        // 3) Lower the callee body and splice the roots as siblings (RFC-0007
        //    §2 step 5; reuses the multi-node `when`/`for` splice shape). The
        //    slot is live for `content` references within the body.
        // Layout attributes on the call go to the root elements (RFC-0062 §4).
        // The caller's values are bound under names no program can write, and
        // the body is copied with the attributes appended only when there are
        // any: a call without them lowers the shared body as before.
        let layout: Vec<crate::parser::ast::Attr> = bindings
            .layout
            .iter()
            .map(|(name, scope, word)| {
                let hidden = word.clone().unwrap_or_else(|| {
                    let hidden = Symbol::intern(&format!("$layout:{}", name.as_str()));
                    self.env.push(hidden.clone(), Value::Memo(*scope));
                    hidden
                });
                crate::parser::ast::Attr {
                    name: name.clone(),
                    axis: None,
                    kind: AttrKind::Prop {
                        value: Expr::Ident(hidden, el.span),
                    },
                    span: el.span,
                }
            })
            .collect();
        let laid_out;
        let body: &[crate::parser::ast::Member] = if layout.is_empty() && tagged.is_none() {
            &callee.body
        } else {
            laid_out = with_layout(&callee.body, &layout, tagged.is_some(), &callee.params);
            &laid_out
        };
        // A view sees its own slots and no caller's: one with none has an
        // empty frame, so a name in its body is never a slot it was not given.
        self.slot_stack.push(frame.unwrap_or_default());
        // RFC-0077 §2: the body's elements are named from this call.
        let path = self.inspect_enter_instance(self.cur_inst, caller_inst, &el.name, el.span);
        self.declare_state_names(body, false, tagged);
        let nodes = self.lower_members(body, known_views);
        self.inspect_restore(path);
        self.inspect_note_bindings(self.cur_inst, snapshot, &callee.params);
        self.slot_stack.pop();
        self.ctx_chain = outer_contexts;
        self.cur_inst = caller_inst;
        out.extend(nodes);

        // 4) Close the instance scope (RFC-0007 §2 step 6).
        self.env.truncate(snapshot);
        self.views = outer_views;
    }

    /// Counts one more view against what a pass may expand, and says whether
    /// it still fits. The first that does not is told, and cuts the views that
    /// were multiplying.
    fn count_expansion(&mut self, el: &ElementNode, inside_itself: bool) -> bool {
        self.expansion.views += 1;
        self.expansion.self_nested += u32::from(inside_itself);
        let limit = if self.expansion.views > MAX_VIEWS_PER_PASS {
            self.expansion.spent = true;
            MAX_VIEWS_PER_PASS
        } else if self.expansion.self_nested > MAX_SELF_NESTED_PER_PASS {
            self.cut_runaway(&el.name);
            self.expansion.self_nested = 0;
            MAX_SELF_NESTED_PER_PASS
        } else {
            return true;
        };
        self.errors.push(CompileError::ViewExpansionLimit {
            span: el.span,
            view: el.name.to_string(),
            limit,
        });
        false
    }

    /// Marks `name`, and every view that repeats in the chain under it, as
    /// run away.
    fn cut_runaway(&mut self, name: &Symbol) {
        let mut seen = std::collections::HashSet::new();
        for outer in self.views.iter().flat_map(|chain| chain.names()) {
            if !seen.insert(outer) {
                self.cut_views.insert(outer.clone());
            }
        }
        self.cut_views.insert(name.clone());
    }
}

/// The calls of each user view, from each view, whose body checking has
/// lowered: one representative call per shape (children left out, they are
/// lowered in the caller and are not part of the shape).
pub(crate) type ExpandedCalls = std::collections::HashMap<(Symbol, Span, Symbol), Vec<ElementNode>>;

impl Interpreter {
    /// Whether this call of `callee` repeats a shape checking has lowered the
    /// body for; if it does not, remembers the shape (checking mode only).
    fn already_expanded(&mut self, callee: &ViewDecl, el: &ElementNode) -> bool {
        let Some(seen) = self.expanded_calls.as_mut() else {
            return false;
        };
        let home = self
            .lowered_view
            .clone()
            .unwrap_or_else(|| (Symbol::intern(""), Span::new(0, 0)));
        let shapes = seen
            .entry((home.0, home.1, callee.name.clone()))
            .or_default();
        if shapes.iter().any(|known| same_shape(known, el)) {
            return true;
        }
        shapes.push(ElementNode {
            children: Vec::new(),
            ..el.clone()
        });
        false
    }
}

/// Whether two calls are written the same way, apart from positions and from
/// the value of an argument that is a plain literal: a text, an integer or a
/// number stands for its kind (and for empty or not, zero or not, negative or
/// not, because a body can branch on those). Anything else, a name, a block,
/// an enum case, a sum, must be the same.
fn same_shape(a: &ElementNode, b: &ElementNode) -> bool {
    use crate::parser::span_eq::SpanEq;
    if a.name != b.name
        || a.content.len() != b.content.len()
        || a.attrs.len() != b.attrs.len()
        || a.action.is_some() != b.action.is_some()
        || a.children.is_empty() != b.children.is_empty()
    {
        return false;
    }
    if let (Some(x), Some(y)) = (&a.action, &b.action) {
        if !x.span_eq(y) {
            return false;
        }
    }
    a.content
        .iter()
        .zip(&b.content)
        .all(|(x, y)| x.name == y.name && x.bind == y.bind && same_value(&x.value, &y.value))
        && a.attrs.iter().zip(&b.attrs).all(|(x, y)| {
            x.name == y.name
                && x.axis == y.axis
                && match (&x.kind, &y.kind) {
                    (AttrKind::Prop { value: p }, AttrKind::Prop { value: q }) => same_value(p, q),
                    (p, q) => p.span_eq(q),
                }
        })
}

fn same_value(a: &Expr, b: &Expr) -> bool {
    use crate::parser::ast::StrPart;
    use crate::parser::span_eq::SpanEq;
    fn plain(parts: &[StrPart]) -> Option<bool> {
        match parts {
            [] => Some(true),
            [StrPart::Text(t)] => Some(t.is_empty()),
            _ => None,
        }
    }
    match (a, b) {
        // Whether a slot was given is what a body can branch on, not what is in it.
        (Expr::SlotBlock { .. }, Expr::SlotBlock { .. }) => true,
        (Expr::StrLit(p, _), Expr::StrLit(q, _)) if plain(p).is_some() && plain(q).is_some() => {
            plain(p) == plain(q)
        }
        (Expr::IntLit(x, _), Expr::IntLit(y, _)) => x.signum() == y.signum(),
        (Expr::FloatLit(x, _), Expr::FloatLit(y, _)) => {
            (*x == 0.0, x.is_sign_negative()) == (*y == 0.0, y.is_sign_negative())
        }
        _ => a.span_eq(b),
    }
}

/// The names visible where a user view is called: the frame a callback written
/// in the call captures. Taken once, on the first callback that needs it, so a
/// call with no callback copies nothing.
struct CallerFrame {
    len: usize,
    captured: Option<super::env::Captured>,
}

impl CallerFrame {
    fn new(len: usize) -> Self {
        Self {
            len,
            captured: None,
        }
    }

    fn captured(&mut self, env: &super::env::Env<'_>) -> super::env::Captured {
        self.captured
            .get_or_insert_with(|| env.capture(self.len))
            .clone()
    }
}
