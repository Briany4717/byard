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
use crossbeam_channel::Sender;

/// Where the pointer aims a drop: a cell and a point of its preview.
#[derive(Clone, Debug, PartialEq)]
pub struct Aim {
    /// The cell.
    pub cell: String,
    /// The point, in the preview's logical pixels.
    pub at: (f32, f32),
    /// Whether what drops is the selection (a move) rather than the
    /// palette's entry.
    pub moving: bool,
}

/// What the canvas's native views ask the controller to write, on a
/// release: a gesture that ended on a preview.
#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    /// Writes `source`, the palette's entry, at `at` of `cell`.
    Place {
        /// The cell.
        cell: String,
        /// The point.
        at: (f32, f32),
        /// The byld to write.
        source: String,
    },
    /// Moves the selection to `at` of its cell.
    Move {
        /// The point.
        at: (f32, f32),
    },
    /// Ends the controller's thread that makes these.
    Quit,
}

/// The palette's entry being placed: its name and what a drop writes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Placing {
    /// Its name, `Button`.
    pub name: String,
    /// The byld a drop writes.
    pub source: String,
}

/// The selection, as it is now.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Selected {
    /// The cell the selection is in, or the empty text for none.
    pub cell: String,
    /// The selected elements, the one the panel shows last.
    pub keys: Vec<ElementKey>,
    /// The element the pointer is over, and its cell.
    pub hover: Option<(String, ElementKey)>,
    /// The palette's entry the next click on a preview writes.
    pub placing: Option<Placing>,
    /// Where a drop would land while one is aimed.
    pub aim: Option<Aim>,
    /// Why the last gesture wrote nothing, until the next one.
    pub refused: String,
    /// The cell last pressed, whatever the press selected: the one whose
    /// `when`s the canvas lists.
    pub pressed: String,
    /// Counts up each time a double click asks to enter the view under it.
    pub entered: u64,
    /// Whether the selection was made by the editor's cursor (RFC-0077 §8)
    /// rather than on the canvas: such a selection is not shown back in
    /// the editor.
    pub by_editor: bool,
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
    /// Where requests go: the controller's thread that writes them.
    requests: Mutex<Option<Sender<Request>>>,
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
            requests: Mutex::new(None),
        }
    }

    /// Sends the requests the native views make to `to`.
    pub fn send_requests_to(&self, to: Sender<Request>) {
        *self.requests.lock().unwrap_or_else(PoisonError::into_inner) = Some(to);
    }

    /// Asks the controller to write `request`. With no controller to ask
    /// (a test of the views alone), nothing is written.
    pub fn request(&self, request: Request) {
        if let Some(to) = self
            .requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
        {
            let _ = to.send(request);
        }
    }

    /// The palette's entry the next click on a preview writes, or none.
    pub fn set_placing(&self, placing: Option<Placing>) {
        self.change(|now| {
            now.placing = placing;
            if now.placing.is_none() {
                now.aim = None;
            }
        });
    }

    /// Says where a drop would land, or that none is aimed.
    pub fn aim(&self, aim: Option<Aim>) {
        self.change(|now| now.aim = aim);
    }

    /// Says why a gesture wrote nothing; the empty text clears it.
    pub fn refuse(&self, why: String) {
        self.change(|now| now.refused = why);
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

    /// Selects `key` in `cell` because the editor's cursor is in it: as
    /// [`select`](Self::select) without `extend`, marked as the editor's.
    pub fn select_by_editor(&self, cell: &str, key: ElementKey) {
        self.change(|now| {
            now.by_editor = true;
            now.cell.clear();
            now.cell.push_str(cell);
            now.keys.clear();
            now.keys.push(key);
        });
    }

    /// Selects `key` in `cell`, or nothing for `None`. With `extend`, adds
    /// it to the selection of the same cell, or takes it out when it is in
    /// it already; a selection never spans two cells.
    pub fn select(&self, cell: &str, key: Option<ElementKey>, extend: bool) {
        self.change(|now| {
            now.by_editor = false;
            match key {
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

    /// Says `cell` was pressed.
    pub fn press(&self, cell: &str) {
        self.change(|now| {
            if now.pressed != cell {
                now.pressed.clear();
                now.pressed.push_str(cell);
            }
        });
    }

    /// Asks to enter the view the selection is drawn in: a double click.
    pub fn enter(&self) {
        self.change(|now| now.entered += 1);
    }

    /// A new project can reuse every cell id and element key. Only
    /// counters observed by the mounted views carry over.
    pub(crate) fn reset_project(&self) {
        self.change(|now| {
            *now = Selected {
                entered: now.entered,
                version: now.version,
                ..Selected::default()
            };
        });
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
    fn placing_an_entry_and_aiming_are_part_of_the_selection() {
        let selection = Selection::new();
        let (to, from) = crossbeam_channel::unbounded();
        selection.request(Request::Quit);
        selection.send_requests_to(to);
        selection.set_placing(Some(Placing {
            name: "Button".to_string(),
            source: "Button(\"Button\")".to_string(),
        }));
        selection.aim(Some(Aim {
            cell: "a".to_string(),
            at: (1.0, 2.0),
            moving: false,
        }));
        assert!(selection.get().aim.is_some());
        // Putting the entry down drops the aim with it.
        selection.set_placing(None);
        assert_eq!(selection.get().aim, None);
        selection.request(Request::Move { at: (3.0, 4.0) });
        // The request made before there was anywhere to send it is gone.
        assert_eq!(
            from.try_iter().collect::<Vec<_>>(),
            [Request::Move { at: (3.0, 4.0) }]
        );
        selection.refuse("no".to_string());
        assert_eq!(selection.get().refused, "no");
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
