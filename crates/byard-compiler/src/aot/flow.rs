//! What an action has written so far.
//!
//! A `let` is a value worked out from others, so an action that writes one of
//! those and then reads the `let` sees the new value. The generated handler
//! works its `let`s out once, before its first statement, and again only where
//! a statement reads one that an earlier write has left behind.
use super::expr::{Expressions, Value};
use super::{Failure, LetCode};
use crate::Span;
use std::collections::BTreeSet;

pub(super) struct Write {
    slot: usize,
    field: Option<usize>,
}

#[derive(Default)]
pub(super) struct Flow {
    /// The slots written, in order, as the ids of their code.
    written: Vec<Write>,
    /// Each `let` worked out again in a block that is still open, with how
    /// many writes there were by then. The last entry of a `let` counts.
    refreshed: Vec<(usize, usize)>,
}

/// Where a block of generated code began, to forget at its end what was only
/// bound inside it.
#[derive(Clone, Copy)]
pub(super) struct Mark {
    written: usize,
    refreshed: usize,
}

impl Flow {
    /// The flow of a handler that begins after the slot `written` was written.
    pub fn after(written: Option<&Value>) -> Self {
        Self {
            written: written
                .map(|slot| Write {
                    slot: slot.code,
                    field: None,
                })
                .into_iter()
                .collect(),
            ..Self::default()
        }
    }

    pub fn write(&mut self, slot: usize) {
        self.written.push(Write { slot, field: None });
    }

    pub fn write_field(&mut self, slot: usize, field: usize) {
        self.written.push(Write {
            slot,
            field: Some(field),
        });
    }

    pub fn open(&self) -> Mark {
        Mark {
            written: self.written.len(),
            refreshed: self.refreshed.len(),
        }
    }

    pub fn close(&mut self, mark: Mark) {
        self.refreshed.truncate(mark.refreshed);
    }

    /// Ends the first branch of a choice that began at `mark` and begins the
    /// second, which never runs after it. Gives what the first one wrote, for
    /// [`Self::join`] to add once both are done.
    pub fn other_branch(&mut self, mark: Mark) -> Vec<Write> {
        self.close(mark);
        self.written.split_off(mark.written)
    }

    pub fn join(&mut self, written: Vec<Write>) {
        self.written.extend(written);
    }

    /// The statements that bring up to date the `let`s of `scope` that `code`,
    /// written at `span`, is about to read.
    pub fn refresh(
        &mut self,
        code: &str,
        span: Span,
        scope: &[usize],
        lets: &[LetCode],
        x: &Expressions<'_>,
    ) -> Result<String, Failure> {
        let mut out = String::new();
        if self.written.is_empty() {
            return Ok(out);
        }
        for id in reads([code], scope, lets, x) {
            let rhs = x.code_by_id(lets[id].rhs_code);
            let seen = self.seen_by(id);
            let mut uses = BTreeSet::new();
            lets_in(rhs, scope, &mut uses);
            if !self.wrote(seen, rhs, x) && uses.iter().all(|&on| self.seen_by(on) <= seen) {
                continue;
            }
            if lets[id].narrowed {
                return Err((
                    span,
                    "a value bound by `when let` is read after the action wrote what it came from",
                ));
            }
            lets[id].write_stmt(&mut out, x, "unreachable!()");
            self.refreshed.push((id, self.written.len()));
        }
        Ok(out)
    }

    /// Whether a slot that `code` reads was written after the first `seen`
    /// writes.
    fn wrote(&self, seen: usize, code: &str, x: &Expressions<'_>) -> bool {
        self.written[seen..].iter().any(|write| {
            let slot = x.code_by_id(write.slot);
            if let Some(field) = write.field
                && let Some(read) = direct_field(code, slot)
            {
                return read == field;
            }
            mentions(code, slot)
        })
    }

    /// Whether the slot `value` is read from was written since `mark`.
    pub fn wrote_since(&self, mark: Mark, value: Value, x: &Expressions<'_>) -> bool {
        self.wrote(mark.written, x.code(value), x)
    }

    /// How many writes there were when the `let` was last worked out.
    fn seen_by(&self, let_id: usize) -> usize {
        self.refreshed
            .iter()
            .rev()
            .find(|(id, _)| *id == let_id)
            .map_or(0, |&(_, seen)| seen)
    }
}

/// Recognize only a direct record projection as emitted by the expression
/// compiler. A whole-record read or a more complex expression stays conservative.
fn direct_field(code: &str, slot: &str) -> Option<usize> {
    code.strip_prefix('(')?
        .strip_prefix(slot)?
        .strip_prefix(").f")?
        .parse()
        .ok()
}

/// Whether `code` names `name`, and not only a longer name that holds it.
pub(super) fn mentions(code: &str, name: &str) -> bool {
    let part = |c: char| c.is_ascii_alphanumeric() || c == '_';
    code.match_indices(name).any(|(at, _)| {
        let runs_on = name.ends_with(part) && code[at + name.len()..].starts_with(part);
        !runs_on && !code[..at].ends_with(part)
    })
}

/// Adds the `let`s of `scope`, which is in the order they were written, whose
/// locals `code` names. Text of the program may hold such a name too, which
/// costs a `let` more and changes nothing.
fn lets_in(code: &str, scope: &[usize], out: &mut BTreeSet<usize>) {
    for (at, _) in code.match_indices("_l") {
        if code[..at].ends_with(|c: char| c.is_ascii_alphanumeric() || c == '_') {
            continue;
        }
        let digits = &code[at + 2..];
        let end = digits
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(digits.len());
        if let Ok(id) = digits[..end].parse()
            && scope.binary_search(&id).is_ok()
        {
            out.insert(id);
        }
    }
}

/// Every `let` of `scope` that `codes` read, and those these are worked out
/// from.
pub(super) fn reads<'c>(
    codes: impl IntoIterator<Item = &'c str>,
    scope: &[usize],
    lets: &[LetCode],
    x: &Expressions<'_>,
) -> BTreeSet<usize> {
    let mut read = BTreeSet::new();
    for code in codes {
        lets_in(code, scope, &mut read);
    }
    // A `let` reads only those before it.
    let mut next = read.last().copied();
    while let Some(id) = next {
        lets_in(x.code_by_id(lets[id].rhs_code), scope, &mut read);
        next = read.range(..id).next_back().copied();
    }
    read
}
