//! A `when` drawn with the branch a tool picks (RFC-0078 §3, Q7).
//!
//! A design canvas shows each branch of a `when` without changing the
//! file: it forces the branch on the preview's interpreter, for that
//! preview only. A forced `when` is named by where it is written, the start
//! of its span in the program, so it stays forced across a reload that
//! keeps the file's text before it. An app forces nothing, and a `when`
//! then reads its condition alone.

use std::collections::HashMap;

use super::{Interpreter, ScopeId};
use crate::diagnostics::Span;

/// The forced `when`s of an interpreter: the branch each draws, `true` for
/// its `then`, by the start of its span in the program.
#[derive(Debug, Default)]
pub(super) struct ForcedWhens {
    taken: HashMap<u32, bool>,
}

impl Interpreter {
    /// Draws the `when` written at `at` (its span in the program) with its
    /// `then` branch for `Some(true)`, its `else` for `Some(false)`,
    /// whatever its condition reads; `None` gives it back to its condition.
    /// The next frame draws the branch, lowering it if it was never taken.
    /// A span that names no `when` forces nothing.
    pub fn force_when(&mut self, at: Span, take: Option<bool>) {
        match take {
            Some(take) => {
                self.forced_whens.taken.insert(at.start, take);
            }
            None => {
                self.forced_whens.taken.remove(&at.start);
            }
        }
        // The `when`s already lowered from there (one for each instance of
        // its view) open their guards on the branch, so what the branch
        // binds is pulled although the condition reads the other way.
        for pool in self.when_pools.iter().filter(|p| p.at == Some(at.start)) {
            self.ctx.force_guard(pool.cond, take);
        }
    }

    /// Opens the guard `cond` of a `when` written at `at`, being lowered, on
    /// its forced branch, if it has one.
    pub(super) fn force_new_when(&mut self, cond: ScopeId, at: u32) {
        if let Some(&take) = self.forced_whens.taken.get(&at) {
            self.ctx.force_guard(cond, Some(take));
        }
    }

    /// The branch the `when` written at `at` is forced to, if it is.
    #[must_use]
    pub fn forced_when(&self, at: Span) -> Option<bool> {
        self.forced_whens.taken.get(&at.start).copied()
    }

    /// Whether a `when` whose condition is bound to `cond`, written at `at`,
    /// draws its `then` branch: the forced branch, or what the condition
    /// reads.
    pub(super) fn when_take(&self, cond: ScopeId, at: Option<u32>) -> bool {
        if !self.forced_whens.taken.is_empty() {
            if let Some(forced) = at.and_then(|at| self.forced_whens.taken.get(&at)) {
                return *forced;
            }
        }
        self.binding_value(cond)
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    }
}
