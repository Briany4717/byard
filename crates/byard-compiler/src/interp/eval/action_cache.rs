//! Lowered actions kept across frames.
//!
//! The router and the platform views are rebuilt on every frame, and each
//! rebuild used to lower every handler again: the same closures, built from
//! the same expression among the same names. A handler that calls a few
//! functions inlines all of them, so a screen with a few dozen handlers spent
//! most of its frame lowering.
//!
//! A lowering is a function of the expression, of what the environment holds
//! and of the place it is lowered in (the view instance, the `for` row, the
//! lambda parameters in sight, how deep inside an action or a pure function it
//! is). Everything else it reads (functions, constants, records, the theme) is
//! fixed once the views are loaded, and is dropped with this cache when they
//! are loaded again. So when all of those are equal the closures it would
//! build are the ones it built last time, and those are handed out again.
//!
//! Only a lowering with no effect besides its closures is kept: one that
//! reported an error, or made or wrote a signal or a scope, runs again the
//! next time, so whatever it did is done again too.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use super::super::env::{Env, EnvSnapshot, Segments};
use super::super::events::Action;
use crate::diagnostics::Span;
use crate::parser::ast::Expr;
use crate::symbol::Symbol;

/// The most lowerings kept for one expression: one per `for` row it is
/// written in, up to this many, then the oldest goes.
const PER_EXPRESSION: usize = 64;

/// How many frames a lowering is kept without being asked for. A handler is
/// lowered on every frame it is drawn, so one that was not asked for since
/// is no longer drawn, or was drawn among other values.
const UNUSED_FRAMES: u64 = 2;

/// Where an action is lowered, besides the environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Place {
    pub(super) payload: Option<Symbol>,
    pub(super) inst: u32,
    pub(super) row: u32,
    pub(super) leave: u32,
    pub(super) action_depth: u32,
    pub(super) pure_depth: u32,
    pub(super) lambda_params: Vec<Symbol>,
    pub(super) inlining: Vec<Symbol>,
    pub(super) inlined_params: Vec<(Symbol, crate::interp::reactive::ScopeId)>,
}

struct Kept {
    expr: Expr,
    place: Place,
    env: EnvSnapshot,
    action: Rc<RefCell<Action>>,
    /// The frame it was last asked for in.
    used: u64,
}

/// The lowered actions, by the expression they were lowered from.
#[derive(Default)]
pub(super) struct ActionCache {
    kept: HashMap<(usize, Span), Vec<Kept>>,
    /// How many actions have been lowered rather than handed out again.
    lowered: u64,
    /// The binding segments the kept snapshots share.
    segments: Segments,
    frame: u64,
}

impl ActionCache {
    /// The frame lowerings are being kept for.
    pub(super) fn frame(&self) -> u64 {
        self.frame
    }

    /// Whether every lowering that was in use in frame `since` or before it has
    /// gone, unless it was asked for later too.
    pub(super) fn has_forgotten(&self, since: u64) -> bool {
        self.frame > since + UNUSED_FRAMES
    }

    /// How many actions have been lowered and kept so far.
    pub(super) fn lowered(&self) -> u64 {
        self.lowered
    }

    /// Forgets every lowering, when what they read may have changed.
    pub(super) fn clear(&mut self) {
        self.kept.clear();
        self.segments.clear();
    }

    /// Starts a frame: what was not asked for in the last ones goes, and the
    /// segments no kept lowering shares any more with it.
    pub(super) fn next_frame(&mut self) {
        self.frame += 1;
        let oldest = self.frame.saturating_sub(UNUSED_FRAMES);
        self.kept.retain(|_, kept| {
            kept.retain(|k| k.used >= oldest);
            !kept.is_empty()
        });
        self.segments
            .retain(|(_, seg)| std::sync::Arc::strong_count(seg) > 1);
    }

    /// A handle to the action lowered last time from `expr` at `place` among
    /// what `env` holds now, if there was one.
    pub(super) fn find(&mut self, expr: &Expr, place: &Place, env: &Env<'_>) -> Option<Action> {
        let frame = self.frame;
        let kept = self.kept.get_mut(&key(expr))?;
        let found = kept
            .iter_mut()
            .rev()
            .find(|k| k.place == *place && env.lowers_like(&k.env) && k.expr == *expr)?;
        found.used = frame;
        Some(handle(Rc::clone(&found.action)))
    }

    /// Keeps `action`, lowered from `expr` at `place` among what `env` holds,
    /// and returns a handle to it in its place.
    pub(super) fn keep(
        &mut self,
        expr: &Expr,
        place: Place,
        env: &Env<'_>,
        action: Action,
    ) -> Action {
        self.lowered += 1;
        let Some(snapshot) = env.lowering_snapshot(&mut self.segments) else {
            return action;
        };
        let action = Rc::new(RefCell::new(action));
        let kept = self.kept.entry(key(expr)).or_default();
        if kept.len() >= PER_EXPRESSION {
            kept.remove(0);
        }
        kept.push(Kept {
            expr: expr.clone(),
            place,
            env: snapshot,
            action: Rc::clone(&action),
            used: self.frame,
        });
        handle(action)
    }
}

/// The expression's address and span: the address tells apart two
/// expressions written at one place (a desugaring), the span two that came
/// to live at one address. [`Kept::expr`] settles it either way.
fn key(expr: &Expr) -> (usize, Span) {
    (std::ptr::from_ref(expr) as usize, expr.span())
}

/// An action that runs the kept one.
///
/// An action does not run itself, but if one ever did, the inner run would
/// find the kept closure busy, and is skipped rather than allowed to alias it.
fn handle(action: Rc<RefCell<Action>>) -> Action {
    Box::new(move |ctx, payload| {
        if let Ok(mut run) = action.try_borrow_mut() {
            run(ctx, payload);
        }
    })
}

#[cfg(test)]
mod tests {
    use crate::interp::env::Value;
    use crate::interp::eval::Interpreter;
    use crate::parser::ast::{AttrKind, Expr, Member};
    use crate::symbol::Symbol;

    /// The action written on the view's one element, `picked = n`.
    fn action() -> Expr {
        let parsed = crate::parser::parse(r#"View T() { Text("") #[tap => picked = n] }"#);
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        let Some(Member::Element(element)) = parsed.views[0].body.first() else {
            panic!("an element");
        };
        element
            .attrs
            .iter()
            .find_map(|a| match &a.kind {
                AttrKind::Event { action, .. } => Some(action.clone()),
                _ => None,
            })
            .expect("a tap action")
    }

    #[test]
    fn the_same_action_among_other_values_is_lowered_again() {
        let mut interp = Interpreter::new();
        let expr = action();
        let picked = interp.ctx.create_signal(Value::Int(0));
        let base = interp.env.len();
        let mut wrote = Vec::new();
        for n in [1, 2, 2, 1] {
            interp
                .env
                .push(Symbol::intern("picked"), Value::Signal(picked));
            interp.env.push(Symbol::intern("n"), Value::Int(n));
            let mut action = interp.lower_action(&expr, None).expect("lowers");
            interp.env.truncate(base);
            action(&mut interp.ctx, None);
            wrote.push(interp.ctx.peek_signal(picked));
        }
        assert_eq!(
            wrote,
            [1, 2, 2, 1].map(Value::Int),
            "each run wrote the `n` it was lowered among"
        );
        assert_eq!(
            interp.actions_lowered(),
            2,
            "lowered once for each `n`, and handed out again for the same one"
        );
    }

    #[test]
    fn a_lowering_that_reported_an_error_is_not_kept() {
        let mut interp = Interpreter::new();
        let expr = action();
        let base = interp.env.len();
        let mut reported = Vec::new();
        for _ in 0..2 {
            // `picked` is a plain value here, not a `var`: writing it is an
            // error, and each lowering must say so again.
            interp.env.push(Symbol::intern("picked"), Value::Int(0));
            interp.env.push(Symbol::intern("n"), Value::Int(1));
            let _ = interp.lower_action(&expr, None);
            interp.env.truncate(base);
            reported.push(interp.errors().len());
        }
        assert!(reported[0] > 0, "writing a plain value is an error");
        assert_eq!(
            reported[1],
            2 * reported[0],
            "the second lowering said it again"
        );
        assert_eq!(interp.actions_lowered(), 0, "neither was kept");
    }
}
