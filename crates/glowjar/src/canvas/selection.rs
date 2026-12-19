//! What is selected on the canvas, and what the pointer is over (RFC-0078
//! §2, "Selecting").
//!
//! The canvas's native views pick the element under a click from their
//! cell's frame record and write it here; the `Designer` controller reads it
//! to fill the property panel and draw the handles. An element is named by
//! its cell and its key, which a reload does not change, so a selection
//! stays on its element across a save.

use std::sync::{Mutex, MutexGuard, PoisonError};

use byard_core::inspect::ElementKey;

/// The selection, as it is now.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Selected {
    /// The cell the selection is in, or the empty text for none.
    pub cell: String,
    /// The selected elements, the one the panel shows last.
    pub keys: Vec<ElementKey>,
    /// The element the pointer is over, and its cell.
    pub hover: Option<(String, ElementKey)>,
    /// Counts up with each change.
    pub version: u64,
}

impl Selected {
    /// The element the panel shows: the last one selected.
    #[must_use]
    pub fn primary(&self) -> Option<ElementKey> {
        self.keys.last().copied()
    }
}

/// The canvas's selection, shared by its native views and its controller.
#[derive(Debug)]
pub struct Selection {
    now: Mutex<Selected>,
    changed: tokio::sync::watch::Sender<u64>,
}

impl Default for Selection {
    fn default() -> Self {
        Self::new()
    }
}

impl Selection {
    /// Nothing selected.
    #[must_use]
    pub fn new() -> Self {
        let (changed, _) = tokio::sync::watch::channel(0);
        Self {
            now: Mutex::new(Selected::default()),
            changed,
        }
    }

    fn lock(&self) -> MutexGuard<'_, Selected> {
        // Each change below is one assignment of whole values.
        self.now.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Changes the selection with `change`; says so when it changed.
    fn change(&self, change: impl FnOnce(&mut Selected)) {
        let mut now = self.lock();
        let before = now.clone();
        change(&mut now);
        if *now != before {
            now.version = before.version + 1;
            let version = now.version;
            drop(now);
            self.changed.send_replace(version);
        }
    }

    /// Selects `key` in `cell`, or nothing for `None`. With `extend`, adds
    /// it to the selection of the same cell, or takes it out when it is in
    /// it already; a selection never spans two cells.
    pub fn select(&self, cell: &str, key: Option<ElementKey>, extend: bool) {
        self.change(|now| match key {
            None if !extend => {
                now.cell.clear();
                now.keys.clear();
            }
            None => {}
            Some(key) if extend && now.cell == cell => {
                if let Some(at) = now.keys.iter().position(|k| *k == key) {
                    now.keys.remove(at);
                } else {
                    now.keys.push(key);
                }
                if now.keys.is_empty() {
                    now.cell.clear();
                }
            }
            Some(key) => {
                now.cell.clear();
                now.cell.push_str(cell);
                now.keys.clear();
                now.keys.push(key);
            }
        });
    }

    /// Replaces the primary element with `key`, in the same cell: what
    /// selecting the parent does.
    pub fn replace_primary(&self, key: ElementKey) {
        self.change(|now| {
            if let Some(last) = now.keys.last_mut() {
                *last = key;
            }
        });
    }

    /// Says the pointer is over `key` in `cell`, or over nothing.
    pub fn hover(&self, cell: &str, key: Option<ElementKey>) {
        self.change(|now| {
            now.hover = key.map(|key| (cell.to_string(), key));
        });
    }

    /// Says the selection changed though it names the same elements: what
    /// they show did (a handle moved).
    pub fn touch(&self) {
        let version = {
            let mut now = self.lock();
            now.version += 1;
            now.version
        };
        self.changed.send_replace(version);
    }

    /// Selects nothing.
    pub fn clear(&self) {
        self.change(|now| {
            now.cell.clear();
            now.keys.clear();
        });
    }

    /// The selection now.
    #[must_use]
    pub fn get(&self) -> Selected {
        self.lock().clone()
    }

    /// A receiver that changes each time the selection does.
    #[must_use]
    pub fn changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.changed.subscribe()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_click_selects_one_and_shift_adds_and_takes_away() {
        let selection = Selection::new();
        selection.select("a", Some(ElementKey(1)), false);
        assert_eq!(selection.get().keys, [ElementKey(1)]);
        selection.select("a", Some(ElementKey(2)), true);
        assert_eq!(selection.get().keys, [ElementKey(1), ElementKey(2)]);
        assert_eq!(selection.get().primary(), Some(ElementKey(2)));
        selection.select("a", Some(ElementKey(1)), true);
        assert_eq!(selection.get().keys, [ElementKey(2)]);
        // Another cell starts again: a selection is in one cell.
        selection.select("b", Some(ElementKey(3)), true);
        assert_eq!(selection.get().cell, "b");
        assert_eq!(selection.get().keys, [ElementKey(3)]);
        selection.select("b", None, false);
        assert_eq!(selection.get().cell, "");
        assert_eq!(selection.get().keys, []);
    }

    #[test]
    fn only_a_change_counts_up() {
        let selection = Selection::new();
        let changes = selection.changes();
        selection.select("a", Some(ElementKey(1)), false);
        let version = selection.get().version;
        selection.select("a", Some(ElementKey(1)), false);
        assert_eq!(selection.get().version, version);
        assert!(changes.has_changed().unwrap_or(false));
        selection.hover("a", Some(ElementKey(4)));
        assert_eq!(selection.get().version, version + 1);
        selection.replace_primary(ElementKey(9));
        assert_eq!(selection.get().primary(), Some(ElementKey(9)));
    }
}
