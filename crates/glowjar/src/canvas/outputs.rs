//! What the preview threads hand out: each cell's last frame and state, and
//! the canvas's state as the views read it.
//!
//! The lanes that run the cells and the thread that plans them write here
//! from their own threads. A cell's state is kept beside its frame, in its
//! slot, and [`CanvasState::cells`] is made from the slots in the order the
//! plan gave: a lane that changes a cell while the plan is being published
//! never has its change lost, since both are written under the slots' lock
//! (always taken before the state's).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use byard_core::Wake;
use byard_core::frame::RenderFrame;
use byard_core::inspect::FrameRecord;

use super::project::Resolved;
use super::state::{CanvasState, CellState};

/// What is handed out for one cell.
#[derive(Default)]
pub(super) struct Slot {
    /// Counts up with each frame the cell draws.
    pub version: u64,
    pub frame: Option<Arc<RenderFrame>>,
    /// The frame's size, logical pixels.
    pub size: (f32, f32),
    /// What the last frame drew, element by element.
    pub record: FrameRecord,
    /// The program the last frame was drawn from, whose sources the
    /// record's spans are in.
    pub program: Option<Arc<Resolved>>,
    /// The native view showing it, woken when a frame arrives.
    pub wake: Option<Arc<Wake>>,
    /// What the canvas says of the cell.
    pub state: CellState,
}

/// Locks `m`. A panic while one of these was held happened in the canvas's
/// own bookkeeping, between two whole updates, so what the lock holds is
/// still one of them.
pub(super) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The slots and the state, shared by the preview threads, the controller
/// and the canvas's native views.
pub(super) struct Outputs {
    pub slots: Mutex<HashMap<String, Slot>>,
    state: Mutex<CanvasState>,
    next_frame: AtomicU64,
    /// Counts up each time `state` changes.
    changed: tokio::sync::watch::Sender<i64>,
    /// Counts up each time a lane hands over frames.
    drawn: tokio::sync::watch::Sender<u64>,
    /// The program the cells last ran.
    pub program: Mutex<Option<Arc<Resolved>>>,
    /// The `when`s each cell draws with a branch the canvas forces, as the
    /// controller asked; the lanes hold their own copy.
    pub forced: Mutex<HashMap<String, Arc<[super::flow::Forced]>>>,
}

impl Outputs {
    pub fn new() -> Self {
        let (changed, _) = tokio::sync::watch::channel(0);
        let (drawn, _) = tokio::sync::watch::channel(0);
        Self {
            slots: Mutex::new(HashMap::new()),
            state: Mutex::new(CanvasState::default()),
            next_frame: AtomicU64::new(1),
            changed,
            drawn,
            program: Mutex::new(None),
            forced: Mutex::new(HashMap::new()),
        }
    }

    /// A view may still hold a texture after its slot was dropped and
    /// recreated under the same id. Its next frame must be newer.
    pub fn next_version(&self) -> u64 {
        self.next_frame.fetch_add(1, Ordering::Relaxed)
    }

    /// A receiver that changes each time a lane hands over frames.
    pub fn frames(&self) -> tokio::sync::watch::Receiver<u64> {
        self.drawn.subscribe()
    }

    /// Says that a lane handed over frames.
    pub fn note_drawn(&self) {
        self.drawn.send_modify(|n| *n = n.wrapping_add(1));
    }

    /// The canvas's state now.
    pub fn state(&self) -> CanvasState {
        lock(&self.state).clone()
    }

    /// A receiver that changes each time the state does.
    pub fn changes(&self) -> tokio::sync::watch::Receiver<i64> {
        self.changed.subscribe()
    }

    /// Changes the state with `change`, outside its cells, and says it
    /// changed.
    pub fn publish(&self, change: impl FnOnce(&mut CanvasState)) {
        let mut state = lock(&self.state);
        change(&mut state);
        self.bump(state);
    }

    /// Makes the state's cells those of `order` that have a slot, changes
    /// the rest with `change`, and drops the slots of every other cell.
    pub fn publish_cells(&self, order: &[String], change: impl FnOnce(&mut CanvasState)) {
        let mut slots = lock(&self.slots);
        slots.retain(|id, _| order.contains(id));
        let cells = order
            .iter()
            .filter_map(|id| slots.get(id).map(|s| s.state.clone()))
            .collect();
        let mut state = lock(&self.state);
        state.cells = cells;
        change(&mut state);
        self.bump(state);
    }

    /// Writes `cell`'s state into its slot, and into the published state if
    /// the cell is in it.
    pub fn put_cell(&self, mut cell: CellState, keep_frame: bool) {
        let mut slots = lock(&self.slots);
        let slot = slots.entry(cell.id.clone()).or_default();
        // A new plan supplies labels and variants. An unchanged preview
        // keeps its last frame and may never draw another one.
        if keep_frame {
            cell.overflows = std::mem::take(&mut slot.state.overflows);
            cell.fault = std::mem::take(&mut slot.state.fault);
        }
        slot.state = cell;
        self.republish(&slot.state);
    }

    /// Puts `cell`, already in its slot under the slots' lock, into the
    /// published state.
    pub fn republish(&self, cell: &CellState) {
        let mut state = lock(&self.state);
        if let Some(shown) = state.cells.iter_mut().find(|c| c.id == cell.id) {
            shown.clone_from(cell);
            self.bump(state);
        }
    }

    fn bump(&self, mut state: MutexGuard<'_, CanvasState>) {
        state.version += 1;
        let version = state.version;
        drop(state);
        self.changed.send_replace(version);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cell(id: &str, fault: &str) -> CellState {
        CellState {
            id: id.to_string(),
            fault: fault.to_string(),
            ..CellState::default()
        }
    }

    #[test]
    fn the_published_cells_follow_the_order_and_their_slots() {
        let out = Outputs::new();
        out.put_cell(cell("b", ""), false);
        out.put_cell(cell("a", "broke"), false);
        out.put_cell(cell("gone", ""), false);
        let order = vec!["a".to_string(), "b".to_string(), "new".to_string()];
        out.publish_cells(&order, |state| state.file = "parts.byd".to_string());
        let state = out.state();
        let ids: Vec<&str> = state.cells.iter().map(|c| c.id.as_str()).collect();
        // A cell whose lane gave it no state (the lane stopped) is left out.
        assert_eq!(ids, ["a", "b"]);
        assert_eq!(state.cells[0].fault, "broke");
        assert_eq!(state.file, "parts.byd");
        assert!(!lock(&out.slots).contains_key("gone"));
    }

    #[test]
    fn a_change_to_a_published_cell_is_seen_and_counted() {
        let out = Outputs::new();
        out.put_cell(cell("a", ""), false);
        out.publish_cells(&["a".to_string()], |_| {});
        let changes = out.changes();
        let before = out.state().version;
        out.put_cell(cell("a", "broke"), false);
        let after = out.state();
        assert_eq!(after.cells[0].fault, "broke");
        assert_eq!(after.version, before + 1);
        assert!(changes.has_changed().unwrap_or(false));
        // A cell that is not shown changes its slot alone.
        out.put_cell(cell("hidden", "broke"), false);
        assert_eq!(out.state().version, after.version);
    }
}
