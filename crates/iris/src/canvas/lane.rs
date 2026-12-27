//! A lane: one of the threads the previews run on (RFC-0077 §7, Q6).
//!
//! An interpreter stays on the thread that made it, so each cell lives on
//! one lane for as long as it runs. The thread that plans the canvas hands
//! each lane its cells for every program, and the lanes reload them side by
//! side: a save redraws in the time of the slowest lane, not of every cell
//! in turn. A lane waits on its commands while none of its cells is busy, so
//! an idle canvas wakes nothing; while one is (an animation, an answer that
//! arrives `after` a while, a live preview being used) it steps the busy
//! ones about sixty times a second.
//!
//! A preview that panics is caught here: its interpreter is dropped and the
//! cell says it stopped, with a way to start it again. The other previews
//! keep drawing.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use byard_compiler::parser::ast::ViewDecl;
use byard_core::frame::RenderFrame;
use byard_core::inspect::FrameRecord;
use byard_core::platform::InputEvent;
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};

use super::cell::{Cell, ProgramChange};
use super::flow::Forced;
use super::outputs::{Outputs, lock};
use super::plan::{Planned, errors};
use super::project::Resolved;
use super::variants::Variant;
use crate::words::{self, Language};

/// How long a lane waits between two frames of a busy preview.
const FRAME: Duration = Duration::from_millis(16);

/// How a program changed since the one before it, worked out once by the
/// planning thread for every lane: `from` is the views it changed from.
pub(super) struct Change {
    pub from: Arc<Vec<ViewDecl>>,
    pub change: ProgramChange,
}

/// What a lane is asked to do.
pub(super) enum Order {
    /// Runs `cells` on `program`, reusing the cells of the same id, and
    /// drops every other; sends on `done` when each has its state.
    Run {
        program: Arc<Resolved>,
        change: Option<Arc<Change>>,
        cells: Vec<Planned>,
        done: Sender<()>,
    },
    /// Hands `events` to the live cell `cell`.
    Input {
        cell: String,
        events: Vec<InputEvent>,
    },
    /// Draws the `when`s `forced` names in `cell` with their branches, now
    /// and after every run.
    Force {
        cell: String,
        forced: Arc<[Forced]>,
    },
    /// Forgets that `cell` stopped, so the next run starts it again.
    Restart {
        cell: String,
    },
    /// Drops every cell.
    Clear,
    Quit,
}

/// A lane, as the planning thread holds it.
pub(super) struct Lane {
    orders: Sender<Order>,
    thread: Option<JoinHandle<()>>,
}

impl Lane {
    /// Starts lane `index`, which hands out through `out`.
    pub fn start(
        index: usize,
        out: Arc<Outputs>,
        is_spanish: Arc<OnceLock<Arc<AtomicBool>>>,
    ) -> std::io::Result<Self> {
        let (orders, inbox) = crossbeam_channel::unbounded();
        let thread = std::thread::Builder::new()
            .name(format!("iris previews {index}"))
            .spawn(move || Worker::new(out, is_spanish).run(&inbox))?;
        Ok(Self {
            orders,
            thread: Some(thread),
        })
    }

    /// Sends `order`. A lane that stopped takes nothing; its cells are left
    /// out of the canvas, which says so.
    pub fn send(&self, order: Order) -> bool {
        self.orders.send(order).is_ok()
    }
}

impl Drop for Lane {
    fn drop(&mut self) {
        let _ = self.orders.send(Order::Quit);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// One cell on a lane: its running preview and what drawing it needs.
struct Entry {
    id: String,
    variant: Variant,
    /// The running preview; `None` when it could not start or stopped.
    cell: Option<Cell>,
    /// Why it stopped, kept across runs until it is started again.
    stopped: String,
    busy: bool,
    events: Vec<InputEvent>,
    last: Instant,
    /// A frame to draw into, taken back from the canvas when it let go.
    spare: Option<RenderFrame>,
    record: FrameRecord,
    /// The calls not run it last showed.
    not_run: Vec<String>,
    frames: i64,
    /// The `when`s the canvas draws with a branch of its choosing.
    forced: Arc<[Forced]>,
}

impl Entry {
    fn new(id: String, variant: Variant) -> Self {
        Self {
            id,
            variant,
            cell: None,
            stopped: String::new(),
            busy: false,
            events: Vec::new(),
            last: Instant::now(),
            spare: None,
            record: FrameRecord::default(),
            not_run: Vec::new(),
            frames: 0,
            forced: Arc::from([]),
        }
    }
}

/// A lane's own state, on its thread.
struct Worker {
    out: Arc<Outputs>,
    is_spanish: Arc<OnceLock<Arc<AtomicBool>>>,
    entries: Vec<Entry>,
}

impl Worker {
    fn new(out: Arc<Outputs>, is_spanish: Arc<OnceLock<Arc<AtomicBool>>>) -> Self {
        Self {
            out,
            is_spanish,
            entries: Vec::new(),
        }
    }

    fn language(&self) -> Language {
        if self
            .is_spanish
            .get()
            .is_some_and(|flag| flag.load(Ordering::Relaxed))
        {
            Language::Es
        } else {
            Language::En
        }
    }

    fn run(mut self, inbox: &Receiver<Order>) {
        loop {
            let busy = self.entries.iter().any(|e| e.busy);
            let first = if busy {
                match inbox.recv_timeout(FRAME) {
                    Ok(order) => Some(order),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            } else {
                match inbox.recv() {
                    Ok(order) => Some(order),
                    Err(_) => return,
                }
            };
            for order in first.into_iter().chain(inbox.try_iter()) {
                match order {
                    Order::Quit => return,
                    Order::Run {
                        program,
                        change,
                        cells,
                        done,
                    } => {
                        self.apply(&program, change.as_deref(), cells);
                        let _ = done.send(());
                    }
                    Order::Input { cell, events } => {
                        if let Some(entry) = self.entries.iter_mut().find(|e| e.id == cell) {
                            entry.events.extend(events);
                            entry.busy = true;
                        }
                    }
                    Order::Force { cell, forced } => {
                        if let Some(entry) = self.entries.iter_mut().find(|e| e.id == cell) {
                            entry.forced = forced;
                            if let Some(running) = entry.cell.as_mut() {
                                entry.busy |= running.set_forced(&entry.forced);
                            }
                        }
                    }
                    Order::Clear => self.entries.clear(),
                    Order::Restart { cell } => {
                        if let Some(entry) = self.entries.iter_mut().find(|e| e.id == cell) {
                            entry.stopped.clear();
                            entry.cell = None;
                        }
                    }
                }
            }
            self.step();
        }
    }

    /// Makes this lane's cells `plan`, reusing those already running.
    fn apply(&mut self, program: &Arc<Resolved>, change: Option<&Change>, plan: Vec<Planned>) {
        let mut old: HashMap<String, Entry> =
            self.entries.drain(..).map(|e| (e.id.clone(), e)).collect();
        let mut entries = Vec::with_capacity(plan.len());
        // Changes worked out here, for cells that ran a program older than
        // the one `change` is from.
        let mut own: Vec<(Arc<Vec<ViewDecl>>, ProgramChange)> = Vec::new();
        for planned in plan {
            let Planned {
                mut state,
                variant,
                preview,
                held,
            } = planned;
            let mut entry = old
                .remove(&state.id)
                .unwrap_or_else(|| Entry::new(state.id.clone(), variant));
            entry.variant = variant;
            let preview = preview.and_then(|at| program.program.previews.get(at));
            let mut keep_frame = false;
            if let Some(fault) = held {
                // An error in the preview itself: it is not drawn.
                entry.cell = None;
                entry.busy = false;
                state.fault = fault;
            } else if let Some(preview) = preview {
                if entry.stopped.is_empty() || entry.cell.is_some() {
                    entry.stopped.clear();
                    let outcome = run_cell(
                        &mut entry,
                        program,
                        preview,
                        change,
                        &mut own,
                        self.language(),
                    );
                    match outcome {
                        Ok(redraw) => keep_frame = !redraw,
                        Err(Ended::Fault(fault)) => state.fault = fault,
                        Err(Ended::Stopped(why)) => entry.stopped = why,
                    }
                }
                // A stopped preview stays stopped until it is started
                // again; a change to the file does not restart it.
            }
            state.stopped.clone_from(&entry.stopped);
            state.frames = entry.frames;
            if let Some(cell) = &entry.cell {
                entry.not_run = not_run_of(cell);
                state.not_run.clone_from(&entry.not_run);
            }
            self.out.put_cell(state, keep_frame);
            entries.push(entry);
        }
        self.entries = entries;
    }

    /// Draws a frame of every cell that is busy, and hands the frames over.
    fn step(&mut self) {
        let mut wakes = Vec::new();
        let mut drew = false;
        let lang = self.language();
        for entry in &mut self.entries {
            if !entry.busy {
                continue;
            }
            let Some(cell) = entry.cell.as_mut() else {
                entry.busy = false;
                continue;
            };
            let now = Instant::now();
            let elapsed =
                u32::try_from(now.duration_since(entry.last).as_millis()).unwrap_or(u32::MAX);
            entry.last = now;
            let mut frame = entry.spare.take().unwrap_or_default();
            let events = std::mem::take(&mut entry.events);
            let record = &mut entry.record;
            let stepped = catch_in(lang, || cell.step(&mut frame, record, &events, elapsed));
            let mut slots = lock(&self.out.slots);
            let Some(slot) = slots.get_mut(&entry.id) else {
                // The cell is no longer shown; the next run drops it.
                entry.busy = false;
                continue;
            };
            match stepped {
                Ok(step) => {
                    entry.busy = step.busy;
                    let mut changed = entry.frames == 0;
                    entry.frames += 1;
                    if let Some(fault) = step
                        .faults
                        .first()
                        .map(byard_compiler::CompileError::headline)
                    {
                        if slot.state.fault != fault {
                            slot.state.fault = fault;
                            changed = true;
                        }
                    }
                    if step.overflows != slot.state.overflows {
                        slot.state.overflows = step.overflows;
                        changed = true;
                    }
                    let not_run = not_run_of(cell);
                    if not_run != entry.not_run {
                        entry.not_run = not_run;
                        slot.state.not_run.clone_from(&entry.not_run);
                        changed = true;
                    }
                    slot.state.frames = entry.frames;
                    slot.version = self.out.next_version();
                    slot.size = (
                        f32::from(u16::try_from(entry.variant.size.0).unwrap_or(u16::MAX)),
                        f32::from(u16::try_from(entry.variant.size.1).unwrap_or(u16::MAX)),
                    );
                    std::mem::swap(&mut slot.record, &mut entry.record);
                    if slot
                        .program
                        .as_ref()
                        .is_none_or(|p| !Arc::ptr_eq(p, cell.program()))
                    {
                        slot.program = Some(Arc::clone(cell.program()));
                    }
                    let old = slot.frame.replace(Arc::new(frame));
                    // The frame before, when nothing holds it any more, is
                    // drawn into next time rather than a new one made.
                    entry.spare = old.and_then(|f| Arc::try_unwrap(f).ok());
                    if let Some(wake) = &slot.wake {
                        wakes.push(Arc::clone(wake));
                    }
                    drew = true;
                    if changed {
                        self.out.republish(&slot.state);
                    }
                }
                Err(panic) => {
                    entry.cell = None;
                    entry.busy = false;
                    entry.stopped = panic;
                    slot.state.stopped.clone_from(&entry.stopped);
                    self.out.republish(&slot.state);
                }
            }
        }
        if !wakes.is_empty() || drew {
            self.out.note_drawn();
        }
        for wake in wakes {
            wake.view();
        }
    }
}

/// How starting or reloading a cell ended, when it did not draw.
enum Ended {
    /// An error in what the preview runs: the cell shows it.
    Fault(String),
    /// A panic: the cell stopped.
    Stopped(String),
}

/// Starts or reloads `entry`'s preview on `program`. Says whether it needs a new frame.
fn run_cell(
    entry: &mut Entry,
    program: &Arc<Resolved>,
    preview: &byard_compiler::preview::Preview,
    change: Option<&Change>,
    own: &mut Vec<(Arc<Vec<ViewDecl>>, ProgramChange)>,
    lang: Language,
) -> Result<bool, Ended> {
    let reloaded = match entry.cell.as_mut() {
        Some(cell) => {
            let from = cell.views();
            let change = if let Some(shared) = change.filter(|c| Arc::ptr_eq(&c.from, from)) {
                &shared.change
            } else {
                let at = own
                    .iter()
                    .position(|(v, _)| Arc::ptr_eq(v, from))
                    .unwrap_or_else(|| {
                        own.push((
                            Arc::clone(from),
                            ProgramChange::between(from, &program.views),
                        ));
                        own.len() - 1
                    });
                &own[at].1
            };
            cell.keeps_state_across(change, preview)
                .then(|| catch_in(lang, || cell.reload(program, preview, change)))
        }
        None => None,
    };
    let drew = match reloaded {
        Some(Ok(Ok(changed))) => changed,
        Some(Ok(Err(e))) => {
            entry.cell = None;
            return Err(Ended::Fault(errors(program, &e)));
        }
        Some(Err(panic)) => {
            entry.cell = None;
            return Err(Ended::Stopped(panic));
        }
        None => match catch_in(lang, || Cell::start(program, preview, entry.variant)) {
            Ok(Ok(cell)) => {
                entry.cell = Some(cell);
                true
            }
            Ok(Err(e)) => {
                entry.cell = None;
                return Err(Ended::Fault(errors(program, &e)));
            }
            Err(panic) => {
                entry.cell = None;
                return Err(Ended::Stopped(panic));
            }
        },
    };
    // A preview the change did not reach draws what it drew.
    entry.busy |= drew;
    // A cell started again, or lowered from a program whose spans moved,
    // forces its `when`s again.
    if let Some(cell) = entry.cell.as_mut() {
        entry.busy |= cell.set_forced(&entry.forced);
    }
    Ok(drew)
}

/// The controller calls `cell` made that no `answer` gave a result for.
fn not_run_of(cell: &Cell) -> Vec<String> {
    cell.not_run()
        .iter()
        .map(|n| format!("{}.{}", n.controller.as_str(), n.method))
        .collect()
}

/// Runs `f`, turning a panic in it into its message.
#[cfg(test)]
pub(super) fn catch<R>(f: impl FnOnce() -> R) -> Result<R, String> {
    catch_in(Language::En, f)
}

/// Runs `f`, turning a panic in it into its message in `lang`.
pub(super) fn catch_in<R>(lang: Language, f: impl FnOnce() -> R) -> Result<R, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).map_err(|payload| {
        payload
            .downcast_ref::<&str>()
            .map(|s| (*s).to_owned())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| words::tr(lang, "the preview stopped").to_owned())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panic_becomes_its_message() {
        assert_eq!(catch(|| 7), Ok(7));
        assert_eq!(
            catch(|| -> () { panic!("plain") }),
            Err("plain".to_string())
        );
        let n = 3;
        assert_eq!(
            catch(|| -> () { panic!("formatted {n}") }),
            Err("formatted 3".to_string())
        );
        assert_eq!(
            catch(|| -> () { std::panic::panic_any(5_u8) }),
            Err("the preview stopped".to_string())
        );
    }
}
