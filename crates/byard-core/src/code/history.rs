//! Undo and redo for a document: every change, whoever made it, is a step
//! of one history, so a person's typing and an edit made from outside (a
//! canvas, a formatter) undo in the order they happened.
//!
//! Typing coalesces the way RFC-0041 §5 says a field does: consecutive
//! characters are one step until the caret moves, something other than
//! typing happens, a new word starts after a space or punctuation, or a
//! second passes. Deleting with Backspace or Delete coalesces the same way.
//! Everything else (a paste, a line break, an indent, a cut) is a step of
//! its own.

use std::sync::atomic::{AtomicU64, Ordering};

use super::Selection;
use super::text::Change;

/// Where the next step of any document goes in the order of them all.
static STEPS: AtomicU64 = AtomicU64::new(1);

/// The next place in the order of every document's steps. An app that keeps
/// an undo of its own beside the documents numbers its steps with it, so that
/// what is undone is what was done last, wherever it was done.
#[must_use]
pub fn next_step() -> u64 {
    STEPS.fetch_add(1, Ordering::Relaxed)
}

/// How many steps a document keeps; the oldest drops.
pub const UNDO_LIMIT: usize = 1000;

/// How long a pause ends a run of typing as one step, in milliseconds.
pub const COALESCE_MS: u64 = 1000;

/// What made a step, which says whether the next edit may join it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepKind {
    /// Characters typed.
    Typing,
    /// Characters deleted one at a time.
    Deleting,
    /// Anything else: a step of its own.
    Other,
}

/// One step: the changes it made, in order, and the selection before and
/// after.
#[derive(Clone, Debug)]
pub struct Step {
    id: u64,
    /// The changes, in the order they were made.
    pub changes: Vec<Change>,
    /// The selection before the first change.
    pub before: Selection,
    /// The selection after the last change.
    pub after: Selection,
    kind: StepKind,
    at_ms: u64,
    /// Whether the next edit may still join this step.
    open: bool,
}

/// The undo and redo stacks, and which state was last saved.
#[derive(Clone, Debug)]
pub struct History {
    undo: Vec<Step>,
    redo: Vec<Step>,
    /// Where the history stood when the text was saved.
    clean: Clean,
}

/// Where the history stood when the text was last saved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Clean {
    /// With no step to undo.
    Empty,
    /// With this step on top.
    Step(u64),
    /// Somewhere undo and redo can no longer reach.
    Gone,
}

impl Default for History {
    fn default() -> Self {
        Self {
            undo: Vec::new(),
            redo: Vec::new(),
            clean: Clean::Empty,
        }
    }
}

impl History {
    fn here(&self) -> Clean {
        self.undo.last().map_or(Clean::Empty, |s| Clean::Step(s.id))
    }

    /// Whether the text differs from the last saved state, as far as the
    /// history knows: undoing back to the saved state makes it clean again.
    #[must_use]
    pub fn modified(&self) -> bool {
        self.clean != self.here()
    }

    /// Marks the current state as the one saved.
    pub fn mark_saved(&mut self) {
        self.clean = self.here();
    }

    /// Marks the text as differing from what is saved, whatever is undone.
    pub fn mark_unsaved(&mut self) {
        self.clean = Clean::Gone;
    }

    /// Ends the open step, so the next edit starts a new one: the caret moved.
    pub fn seal(&mut self) {
        if let Some(top) = self.undo.last_mut() {
            top.open = false;
        }
    }

    /// Records `changes` made by an edit of `kind` at `now_ms`, joining the
    /// open step when it may. `fresh` forces a new step (a new word typed).
    pub fn record(
        &mut self,
        changes: Vec<Change>,
        before: Selection,
        after: Selection,
        kind: StepKind,
        now_ms: u64,
        fresh: bool,
    ) {
        if changes.is_empty() {
            return;
        }
        self.redo.clear();
        if let Some(top) = self.undo.last_mut() {
            let joins = top.open
                && !fresh
                && kind != StepKind::Other
                && top.kind == kind
                && top.after == before
                && now_ms.saturating_sub(top.at_ms) < COALESCE_MS;
            if joins {
                top.changes.extend(changes);
                top.after = after;
                top.at_ms = now_ms;
                return;
            }
            top.open = false;
        }
        self.undo.push(Step {
            id: next_step(),
            changes,
            before,
            after,
            kind,
            at_ms: now_ms,
            open: kind != StepKind::Other,
        });
        if self.undo.len() > UNDO_LIMIT {
            self.undo.remove(0);
            // The state below the dropped step cannot be reached again.
            if self.clean == Clean::Empty {
                self.clean = Clean::Gone;
            }
        }
    }

    /// Takes the step to undo, and keeps it to redo.
    pub fn undo(&mut self) -> Option<&Step> {
        let mut step = self.undo.pop()?;
        step.open = false;
        self.redo.push(step);
        self.redo.last()
    }

    /// Takes the step to redo, and keeps it to undo again.
    pub fn redo(&mut self) -> Option<&Step> {
        let step = self.redo.pop()?;
        self.undo.push(step);
        self.undo.last()
    }

    /// Whether there is a step to undo, and one to redo.
    #[must_use]
    pub fn can_undo_redo(&self) -> (bool, bool) {
        (!self.undo.is_empty(), !self.redo.is_empty())
    }

    /// The step undo would take back: its place in the order of
    /// [`next_step`], and what made it.
    #[must_use]
    pub fn undo_step(&self) -> Option<(u64, StepKind)> {
        self.undo.last().map(|s| (s.id, s.kind))
    }

    /// The step redo would make again, as [`undo_step`](Self::undo_step)
    /// gives it.
    #[must_use]
    pub fn redo_step(&self) -> Option<(u64, StepKind)> {
        self.redo.last().map(|s| (s.id, s.kind))
    }

    /// The selection the top step leaves, to correct it when an edit
    /// places the caret after recording.
    pub(crate) fn top_after_mut(&mut self) -> Option<&mut Selection> {
        self.undo.last_mut().map(|s| &mut s.after)
    }

    /// How many steps there are to undo.
    #[must_use]
    pub fn undo_len(&self) -> usize {
        self.undo.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code::text::{Pos, Text};

    fn sel(col: usize) -> Selection {
        Selection::caret(Pos::new(0, col))
    }

    #[test]
    fn typing_joins_until_a_pause_and_saving_tracks_the_state() {
        let mut text = Text::new("");
        let mut h = History::default();
        assert!(!h.modified());
        let c = text.replace(Pos::new(0, 0), Pos::new(0, 0), "a");
        h.record(vec![c], sel(0), sel(1), StepKind::Typing, 0, false);
        let c = text.replace(Pos::new(0, 1), Pos::new(0, 1), "b");
        h.record(vec![c], sel(1), sel(2), StepKind::Typing, 500, false);
        assert_eq!(h.undo_len(), 1);
        let c = text.replace(Pos::new(0, 2), Pos::new(0, 2), "c");
        h.record(vec![c], sel(2), sel(3), StepKind::Typing, 2000, false);
        assert_eq!(h.undo_len(), 2);
        assert!(h.modified());
        h.mark_saved();
        assert!(!h.modified());
        assert!(h.undo().is_some());
        assert!(h.modified());
        assert!(h.redo().is_some());
        assert!(!h.modified());
    }

    #[test]
    fn a_moved_caret_or_another_kind_starts_a_step() {
        let mut h = History::default();
        let mut text = Text::new("");
        let c = text.replace(Pos::new(0, 0), Pos::new(0, 0), "a");
        h.record(vec![c], sel(0), sel(1), StepKind::Typing, 0, false);
        h.seal();
        let c = text.replace(Pos::new(0, 1), Pos::new(0, 1), "b");
        h.record(vec![c], sel(1), sel(2), StepKind::Typing, 1, false);
        let c = text.replace(Pos::new(0, 1), Pos::new(0, 2), "");
        h.record(vec![c], sel(2), sel(1), StepKind::Deleting, 2, false);
        assert_eq!(h.undo_len(), 3);
    }

    #[test]
    fn a_new_edit_after_undo_makes_the_saved_state_unreachable() {
        let mut h = History::default();
        let mut text = Text::new("");
        let c = text.replace(Pos::new(0, 0), Pos::new(0, 0), "a");
        h.record(vec![c], sel(0), sel(1), StepKind::Other, 0, false);
        h.mark_saved();
        h.undo();
        let c = text.replace(Pos::new(0, 0), Pos::new(0, 0), "b");
        h.record(vec![c], sel(0), sel(1), StepKind::Other, 0, false);
        assert!(h.modified());
        assert_eq!(h.can_undo_redo(), (true, false));
    }
}
