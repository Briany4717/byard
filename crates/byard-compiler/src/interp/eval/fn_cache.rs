//! Lowered function bodies kept and shared across call sites.
//!
//! Each `fn_table` entry that depends only on its parameters (and, for a view
//! function or named action, bindings that resolve identically at the call
//! site) is lowered once into a reference-counted [`SharedFn`] whose
//! parameters are read from runtime slots rather than pushed into the lowering
//! environment.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use super::Lowered;
use crate::interp::env::Value;
use crate::parser::ast::Expr;
use crate::symbol::Symbol;

thread_local! {
    /// Runtime argument values for the shared function call currently running,
    /// indexed from [`FN_BASE`].
    static FN_ARGS: RefCell<Vec<Value>> = const { RefCell::new(Vec::new()) };

    /// Base offset in [`FN_ARGS`] for the innermost active shared call.
    static FN_BASE: Cell<usize> = const { Cell::new(0) };
}

/// Reads argument `slot` of the active shared function call.
pub(super) fn read_arg(slot: usize) -> Value {
    let base = FN_BASE.with(Cell::get);
    FN_ARGS.with(|args| {
        args.borrow()
            .get(base + slot)
            .cloned()
            .unwrap_or(Value::Unit)
    })
}

/// Restores the [`FN_ARGS`] stack and [`FN_BASE`] even on early return.
struct FrameGuard {
    prev_base: usize,
    truncate_to: usize,
}

impl Drop for FrameGuard {
    fn drop(&mut self) {
        FN_BASE.with(|b| b.set(self.prev_base));
        FN_ARGS.with(|args| args.borrow_mut().truncate(self.truncate_to));
    }
}

/// One lowered function body shared across its call sites.
pub(super) struct SharedFn {
    /// Lowered default expression for each parameter, or `None` when none was
    /// written. Each reads only parameters before it via [`read_arg`].
    defaults: Vec<Option<Lowered>>,
    /// The lowered function body, reading parameters via [`read_arg`].
    body: Lowered,
    /// Free names referenced by the body/defaults and the `Value` each
    /// resolved to in `self.env` when lowered (empty for top-level `fn`s).
    pub(super) free_env: Vec<(Symbol, Option<Value>)>,
    /// Whether this body contained action-position checks (`Assign`, `Postfix`,
    /// `Return`), and if so, whether `action_depth > 0` when lowered.
    pub(super) in_action: Option<bool>,
}

impl SharedFn {
    /// Creates a shared compiled function from its lowered defaults, body,
    /// resolved free environment entries, and optional action-position flag.
    pub(super) fn new(
        defaults: Vec<Option<Lowered>>,
        body: Lowered,
        free_env: Vec<(Symbol, Option<Value>)>,
        in_action: Option<bool>,
    ) -> Self {
        Self {
            defaults,
            body,
            free_env,
            in_action,
        }
    }
}

/// Compiled function bodies keyed by `fn_table` `AstId`.
#[derive(Default)]
pub(super) struct FnCache {
    kept: HashMap<u32, Rc<RefCell<SharedFn>>>,
    lowered: u64,
}

impl FnCache {
    /// How many times a function body has been lowered so far.
    pub(super) fn lowered(&self) -> u64 {
        self.lowered
    }

    /// Records one function body lowering.
    pub(super) fn note_lowered(&mut self) {
        self.lowered += 1;
    }

    /// Forgets every cached body when top-level tables or the theme change.
    pub(super) fn clear(&mut self) {
        self.kept.clear();
    }

    /// Forgets the body of `fn_id`, whose view has gone.
    pub(super) fn forget(&mut self, fn_id: u32) {
        self.kept.remove(&fn_id);
    }

    /// Returns the cached [`SharedFn`] for `fn_id`, if already lowered.
    pub(super) fn get(&self, fn_id: u32) -> Option<Rc<RefCell<SharedFn>>> {
        self.kept.get(&fn_id).map(Rc::clone)
    }

    /// Stores `shared` for `fn_id` and returns a handle to it.
    pub(super) fn insert(&mut self, fn_id: u32, shared: SharedFn) -> Rc<RefCell<SharedFn>> {
        let rc = Rc::new(RefCell::new(shared));
        self.kept.insert(fn_id, Rc::clone(&rc));
        rc
    }
}

/// Builds a call-site closure that evaluates `args`, pushes a parameter frame
/// onto [`FN_ARGS`], fills any omitted defaults from `shared`, and runs
/// `shared.body`.
pub(super) fn call_shared(
    shared: Rc<RefCell<SharedFn>>,
    mut args: Vec<Option<Lowered>>,
) -> Lowered {
    if args.is_empty() {
        return Box::new(move |ctx| {
            let Ok(mut shared) = shared.try_borrow_mut() else {
                return Value::Unit;
            };
            (shared.body)(ctx)
        });
    }
    Box::new(move |ctx| {
        // Evaluate caller arguments in the caller's frame before pushing ours,
        // so nested calls like `f(f(1))` finish before we borrow `shared`.
        let mut evaluated = Vec::with_capacity(args.len());
        let mut missing = Vec::with_capacity(args.len());
        for arg in &mut args {
            if let Some(c) = arg {
                evaluated.push(c(ctx));
                missing.push(false);
            } else {
                evaluated.push(Value::Unit);
                missing.push(true);
            }
        }
        let base = FN_ARGS.with(|stack| {
            let mut stack = stack.borrow_mut();
            let base = stack.len();
            stack.extend(evaluated);
            base
        });
        let prev_base = FN_BASE.with(|b| b.replace(base));
        let _guard = FrameGuard {
            prev_base,
            truncate_to: base,
        };
        let Ok(mut shared) = shared.try_borrow_mut() else {
            return Value::Unit;
        };
        for (i, is_missing) in missing.iter().enumerate() {
            if *is_missing {
                if let Some(Some(def)) = shared.defaults.get_mut(i) {
                    let v = def(ctx);
                    FN_ARGS.with(|stack| {
                        if let Some(slot) = stack.borrow_mut().get_mut(base + i) {
                            *slot = v;
                        }
                    });
                }
            }
        }
        (shared.body)(ctx)
    })
}

/// Whether `expr` can be lowered once and shared across call sites.
///
/// Forms tied to the call site keep inlining:
/// - `ControllerCall` reads `cur_inst`, `anim_slot.row`, `inlined_params`, and
///   `lambda_params`, and its result arms capture parameters from `LAMBDA_ARGS`.
/// - Builtin `window` and `screens` lazily allocate signals and depend on the
///   enclosing `Window` at the call site.
/// - Non-pure `now()` / `nowUtc()` reads depend on `pure_depth == 0` and
///   `action_depth > 0`.
pub(super) fn is_shareable(expr: &Expr, params: &[Symbol], pure: bool) -> bool {
    let mut bound = params.to_vec();
    expr_is_shareable(expr, &mut bound, pure)
}

fn expr_is_shareable(expr: &Expr, bound: &mut Vec<Symbol>, pure: bool) -> bool {
    match expr {
        Expr::ControllerCall { .. } => false,
        Expr::Ident(name, _) if !bound.contains(name) => {
            !matches!(name.as_str(), "window" | "screens")
        }
        Expr::Call { callee, args, .. } => {
            if let Expr::Ident(name, _) = callee.as_ref() {
                if !bound.contains(name) && !pure && matches!(name.as_str(), "now" | "nowUtc") {
                    return false;
                }
            }
            expr_is_shareable(callee, bound, pure)
                && args
                    .iter()
                    .all(|a| expr_is_shareable(&a.value, bound, pure))
        }
        Expr::Lambda { params, body, .. } => {
            let mark = bound.len();
            bound.extend(params.iter().cloned());
            let ok = expr_is_shareable(body, bound, pure);
            bound.truncate(mark);
            ok
        }
        Expr::ForEach {
            var,
            index,
            iter,
            body,
            ..
        } => {
            if !expr_is_shareable(iter, bound, pure) {
                return false;
            }
            let mark = bound.len();
            bound.push(var.clone());
            if let Some(idx) = index {
                bound.push(idx.clone());
            }
            let ok = expr_is_shareable(body, bound, pure);
            bound.truncate(mark);
            ok
        }
        Expr::Block(stmts, _) => {
            let mark = bound.len();
            let mut ok = true;
            for stmt in stmts {
                if !expr_is_shareable(stmt, bound, pure) {
                    ok = false;
                    break;
                }
                if let Expr::Let { name, .. } = stmt {
                    bound.push(name.clone());
                }
            }
            bound.truncate(mark);
            ok
        }
        _ => super::measure::children(expr)
            .into_iter()
            .all(|child| expr_is_shareable(child, bound, pure)),
    }
}

/// Whether `expr` contains any action-position check (`Assign`, `Postfix`,
/// `Return`).
pub(super) fn has_action_check(expr: &Expr) -> bool {
    match expr {
        Expr::Assign { .. } | Expr::Postfix { .. } | Expr::Return(_) => true,
        _ => super::measure::children(expr)
            .into_iter()
            .any(has_action_check),
    }
}

/// Collects every free identifier referenced by `expr` (excluding names in
/// `bound` and inner local bindings). For `x.method(...)` calls, also records
/// `@x` so command targets bound in `self.env` are tracked.
pub(super) fn collect_free_names(expr: &Expr, bound: &mut Vec<Symbol>, out: &mut Vec<Symbol>) {
    match expr {
        Expr::Ident(name, _) => {
            if !bound.contains(name) && !out.contains(name) {
                out.push(name.clone());
            }
        }
        Expr::Call { callee, args, .. } => {
            if let Expr::Member { base, .. } = callee.as_ref() {
                if let Expr::Ident(receiver, _) = base.as_ref() {
                    if !bound.contains(receiver) {
                        let anchor = Symbol::intern(&format!("@{}", receiver.as_str()));
                        if !out.contains(&anchor) {
                            out.push(anchor);
                        }
                    }
                }
            }
            collect_free_names(callee, bound, out);
            for arg in args {
                collect_free_names(&arg.value, bound, out);
            }
        }
        Expr::Lambda { params, body, .. } => {
            let mark = bound.len();
            bound.extend(params.iter().cloned());
            collect_free_names(body, bound, out);
            bound.truncate(mark);
        }
        Expr::ForEach {
            var,
            index,
            iter,
            body,
            ..
        } => {
            collect_free_names(iter, bound, out);
            let mark = bound.len();
            bound.push(var.clone());
            if let Some(idx) = index {
                bound.push(idx.clone());
            }
            collect_free_names(body, bound, out);
            bound.truncate(mark);
        }
        Expr::Block(stmts, _) => {
            let mark = bound.len();
            for stmt in stmts {
                collect_free_names(stmt, bound, out);
                if let Expr::Let { name, .. } = stmt {
                    bound.push(name.clone());
                }
            }
            bound.truncate(mark);
        }
        _ => {
            for child in super::measure::children(expr) {
                collect_free_names(child, bound, out);
            }
        }
    }
}
