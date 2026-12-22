//! Faults: what a running program did that has no right answer, a division by
//! zero, an overflow, an index past the end or a field read from nothing. A
//! fault never stops the program, which goes on with the answer it always gave;
//! it is noted so that whoever is developing it can be told.
//!
//! A frame is not computed in one go: what is drawn is computed, then `on
//! mount` runs and writes, then what read it is computed again. So a fault is
//! only told once the frame is over, and one in a computation that has been
//! done again, hidden or dropped since is not told: it was never on screen.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use crate::diagnostics::{CompileError, Span};
use crate::interp::env::Value;
use crate::interp::reactive::{ReactiveCtx, ScopeId, current_scope};
use crate::parser::ast::BinOp;

#[derive(Default)]
struct Log {
    /// The places already told, by span and kind: a fault in what is drawn
    /// happens again on every frame, and is one fault.
    told: HashSet<(u32, u32, &'static str)>,
    /// What has not been taken yet, with the computation it happened in,
    /// `None` for what an action did.
    pending: Vec<(Option<ScopeId>, CompileError)>,
    /// How many times anything has faulted, told places included.
    count: u64,
    /// Each fault told since the program was last replaced, while an inspect
    /// tool may ask for them: one that starts watching is told these first.
    kept: Option<Vec<CompileError>>,
}

/// Where a fault is and what it is: what makes two the same one.
fn place(fault: &CompileError) -> (u32, u32, &'static str) {
    let at = fault.span();
    (at.start, at.end, fault.kind())
}

/// The faults of one running program, shared with the closures it is lowered
/// to.
#[derive(Clone, Default)]
pub(super) struct Faults(Rc<RefCell<Log>>);

impl Faults {
    /// Notes `fault`, unless its place has been told already.
    fn note(&self, fault: CompileError) {
        let scope = current_scope();
        let mut log = self.0.borrow_mut();
        log.count += 1;
        let place = place(&fault);
        let noted =
            |(s, f): &(Option<ScopeId>, CompileError)| *s == scope && self::place(f) == place;
        if !log.told.contains(&place) && !log.pending.iter().any(noted) {
            log.pending.push((scope, fault));
        }
    }

    /// Has `ctx` say which computations no longer stand, whose faults are then
    /// not to be told.
    pub(super) fn follow(&self, ctx: &mut ReactiveCtx) {
        let log = Rc::clone(&self.0);
        ctx.on_superseded(move |scope| {
            let mut log = log.borrow_mut();
            if !log.pending.is_empty() {
                log.pending.retain(|(s, _)| *s != Some(scope));
            }
        });
    }

    /// What has happened since the last call, each place told once. Called
    /// between frames.
    pub(super) fn take(&self) -> Vec<CompileError> {
        let log = &mut *self.0.borrow_mut();
        let told: Vec<CompileError> = std::mem::take(&mut log.pending)
            .into_iter()
            .filter(|(_, fault)| log.told.insert(place(fault)))
            .map(|(_, fault)| fault)
            .collect();
        if let Some(kept) = log.kept.as_mut() {
            kept.extend(told.iter().cloned());
        }
        told
    }

    /// From now on, keeps each fault told, for an inspect tool that starts
    /// watching later ([`told`](Self::told)).
    pub(super) fn keep_told(&self) {
        self.0.borrow_mut().kept.get_or_insert_with(Vec::new);
    }

    /// Calls `f` with every fault told since the program was last replaced,
    /// while they are kept.
    pub(super) fn with_told(&self, f: impl FnOnce(&[CompileError])) {
        if let Some(kept) = self.0.borrow().kept.as_deref() {
            f(kept);
        }
    }

    /// Forgets everything: another program's places are not these.
    pub(super) fn clear(&self) {
        let mut log = self.0.borrow_mut();
        log.told.clear();
        log.pending.clear();
        if let Some(kept) = log.kept.as_mut() {
            kept.clear();
        }
    }

    /// Notes what is wrong with `lhs op rhs`, written at `at`.
    pub(super) fn arithmetic(&self, op: BinOp, lhs: &Value, rhs: &Value, at: Span) {
        let written = match op {
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
            BinOp::Div => "/",
            BinOp::Rem => "%",
            _ => return,
        };
        let divides = matches!(op, BinOp::Div | BinOp::Rem);
        let by_zero = match rhs {
            Value::Int(0) => matches!(lhs, Value::Int(_) | Value::Float(_)),
            Value::Float(f) => *f == 0.0 && matches!(lhs, Value::Int(_) | Value::Float(_)),
            _ => false,
        };
        if divides && by_zero {
            self.note(CompileError::DivisionByZero {
                span: at,
                op: written.to_string(),
            });
            return;
        }
        let (&Value::Int(a), &Value::Int(b)) = (lhs, rhs) else {
            return;
        };
        let fits = match op {
            BinOp::Add => a.checked_add(b),
            BinOp::Sub => a.checked_sub(b),
            BinOp::Mul => a.checked_mul(b),
            BinOp::Div => a.checked_div(b),
            // `MIN % -1` is `0`, which is its answer.
            _ => Some(0),
        };
        if fits.is_none() {
            self.overflow(written, at);
        }
    }

    /// Notes that `op`, written at `at`, left the range of an `Int`.
    pub(super) fn overflow(&self, op: &str, at: Span) {
        self.note(CompileError::IntOverflow {
            span: at,
            op: op.to_string(),
        });
    }

    /// Notes that `base[index]`, written at `at`, is past an end of `base`.
    pub(super) fn index(&self, base: &Value, index: &Value, graphemes: bool, at: Span) {
        let &Value::Int(index) = index else {
            return;
        };
        let len = match base {
            Value::List(xs) => xs.len(),
            Value::Str(s) => super::expr::text_len(s, graphemes),
            _ => return,
        };
        if usize::try_from(index).map_or(true, |i| i >= len) {
            self.note(CompileError::IndexOutOfRange {
                span: at,
                index,
                len,
                text: matches!(base, Value::Str(_)),
            });
        }
    }

    /// A mark to compare a later one with: it moves with every fault, one
    /// told before included.
    pub(super) fn mark(&self) -> u64 {
        self.0.borrow().count
    }

    /// Notes that `.field`, written at `at`, was read from nothing. Not when
    /// working out what it was read from faulted since `before`: that fault is
    /// why there is nothing, and one mistake is told once.
    pub(super) fn read_of_nothing(&self, field: &str, at: Span, before: u64) {
        if self.mark() != before {
            return;
        }
        self.note(CompileError::ReadOfNothing {
            span: at,
            field: field.to_string(),
        });
    }
}
