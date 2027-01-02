//! The preview host (RFC-0077 §7, Q6): every preview the canvas shows runs
//! here, one interpreter per preview and variant, and its frames are handed
//! to the canvas's native view to draw into a texture.
//!
//! A planning thread watches the project's files. When the program changes
//! (a save, or a change Iris makes) it resolves the project again, plans
//! the cells, and hands them to the lanes (`super::lane`), which reload each
//! running preview in place side by side, keeping its `var`s when the change
//! keeps the shape of what it draws. A cell stays on the lane it started
//! on. The planning thread waits on its commands, so an idle canvas wakes
//! nothing.

use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::JoinHandle;

use byard_core::Wake;
use byard_core::frame::RenderFrame;
use byard_core::inspect::FrameRecord;
use byard_core::platform::InputEvent;
use crossbeam_channel::{Receiver, Sender};

use super::cell::ProgramChange;
use super::flow::Forced;
use super::lane::{Change, Lane, Order};
use super::made_up;
use super::outputs::{Outputs, lock};
use super::plan::{Planned, plan_cells, program_problem};
use super::project::{Overlay, ProjectFiles, Resolved};
use super::state::CanvasState;
use super::variants::VariantSet;
use crate::words::{self, Arg, Language};

/// The most lanes the previews run on. A save reloads the previews it
/// reaches side by side, one lane each; past four, a canvas is rarely wide
/// enough to gain, and each lane is a thread.
const MAX_LANES: usize = 4;

/// What the canvas shows: which project and file, in which variants.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Show {
    /// The project's folder.
    pub root: PathBuf,
    /// The file in focus, as the project's tree names it.
    pub file: String,
    /// The variants every preview is shown in.
    pub variants: VariantSet,
    /// The preview shown as a matrix of every variant, by address, or none.
    pub matrix: Option<String>,
    /// The previews kept on the canvas whatever file is in focus.
    pub pinned: Vec<String>,
}

enum Command {
    Show(Show, Overlay),
    FilesChanged,
    /// Draws `file` (by its id) with `text` in place of what is on disk, or
    /// with what is on disk again for `None`.
    Text {
        file: String,
        text: Option<Arc<String>>,
    },
    /// The editor's text of `file` (by its id), or `None` when the editor
    /// closed it (RFC-0077 §8).
    Buffer {
        file: String,
        text: Option<Arc<String>>,
    },
    Input {
        cell: String,
        events: Vec<InputEvent>,
    },
    Restart {
        cell: String,
    },
    Force {
        cell: String,
        forced: Arc<[Forced]>,
    },
    Quit,
}

/// A frame of a cell, as the canvas's native view takes it.
#[derive(Debug, Clone)]
pub struct Shown {
    /// Counts up with each frame the cell draws.
    pub version: u64,
    /// The frame.
    pub frame: Arc<RenderFrame>,
    /// Its size in logical pixels.
    pub size: (f32, f32),
}

/// The preview host: the planning thread, its lanes, and what they hand
/// out. Shared by the controller, which asks it to show a file and reads
/// its state, and the canvas's native views, which draw its frames.
pub struct PreviewHost {
    commands: Sender<Command>,
    out: Arc<Outputs>,
    is_spanish: Arc<OnceLock<Arc<AtomicBool>>>,
    planner: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for PreviewHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreviewHost").finish_non_exhaustive()
    }
}

impl PreviewHost {
    /// Starts the planning thread and its lanes, which wait for something
    /// to show: one lane for each core, up to four.
    ///
    /// # Errors
    ///
    /// When the system cannot start a thread.
    pub fn start() -> std::io::Result<Self> {
        let lanes = std::thread::available_parallelism().map_or(1, NonZeroUsize::get);
        Self::with_lanes(lanes.clamp(1, MAX_LANES))
    }

    /// [`start`](Self::start) with `lanes` lanes (at least one).
    ///
    /// # Errors
    ///
    /// When the system cannot start a thread.
    pub fn with_lanes(lanes: usize) -> std::io::Result<Self> {
        let (commands, inbox) = crossbeam_channel::unbounded();
        let out = Arc::new(Outputs::new());
        let is_spanish = Arc::new(OnceLock::new());
        let lanes = (0..lanes.max(1))
            .map(|index| Lane::start(index, Arc::clone(&out), Arc::clone(&is_spanish)))
            .collect::<std::io::Result<Vec<_>>>()?;
        let planner_out = Arc::clone(&out);
        let planner_lang = Arc::clone(&is_spanish);
        let again = commands.clone();
        let planner = std::thread::Builder::new()
            .name("iris previews".to_string())
            .spawn(move || Planner::new(planner_out, planner_lang, again, lanes).run(&inbox))?;
        Ok(Self {
            commands,
            out,
            is_spanish,
            planner: Some(planner),
        })
    }

    /// Reads the UI language from `is_spanish`.
    pub fn follow_language(&self, is_spanish: Arc<AtomicBool>) {
        let _ = self.is_spanish.set(is_spanish);
    }

    #[allow(dead_code)]
    pub(super) fn language(&self) -> Language {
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

    /// Shows `show`: its file's previews, each in its variants, and the
    /// pinned ones.
    pub fn show(&self, show: Show) {
        self.show_with_buffers(show, Overlay::new());
    }

    pub(crate) fn show_with_buffers(&self, show: Show, buffers: Overlay) {
        let _ = self.commands.send(Command::Show(show, buffers));
    }

    /// Hands `events` to the live preview `cell`. Positions are in the
    /// preview's own logical pixels.
    pub fn input(&self, cell: &str, events: Vec<InputEvent>) {
        let _ = self.commands.send(Command::Input {
            cell: cell.to_string(),
            events,
        });
    }

    /// Starts the stopped preview `cell` again.
    pub fn restart(&self, cell: &str) {
        let _ = self.commands.send(Command::Restart {
            cell: cell.to_string(),
        });
    }

    /// Draws the `when`s `forced` names in `cell` with their branches, and
    /// every other `when` of it as its condition reads, until it is asked
    /// again: the file does not change (RFC-0078 Q7).
    pub fn force(&self, cell: &str, forced: Vec<Forced>) {
        let forced: Arc<[Forced]> = forced.into();
        lock(&self.out.forced).insert(cell.to_string(), Arc::clone(&forced));
        let _ = self.commands.send(Command::Force {
            cell: cell.to_string(),
            forced,
        });
    }

    /// The `when`s `cell` draws with a branch the canvas forces.
    #[must_use]
    pub fn forced(&self, cell: &str) -> Arc<[Forced]> {
        lock(&self.out.forced)
            .get(cell)
            .map_or_else(|| Arc::from([]), Arc::clone)
    }

    /// Looks at the files again, as a save would make it.
    pub fn refresh(&self) {
        let _ = self.commands.send(Command::FilesChanged);
    }

    /// Draws the previews with `text` in place of the file `file` (by its
    /// id), without writing it: a handle being dragged, or an editor's
    /// unsaved buffer. `None` draws what is on disk again.
    pub fn draw_text(&self, file: &str, text: Option<String>) {
        let _ = self.commands.send(Command::Text {
            file: file.to_string(),
            text: text.map(Arc::new),
        });
    }

    /// Draws the previews with the editor's unsaved `text` of `file` (by its
    /// id), or with the file on disk again for `None` once the editor closed
    /// it. A text drawn with [`draw_text`](Self::draw_text) (a handle being
    /// dragged) stands over it until the drag gives it back.
    pub fn draw_buffer(&self, file: &str, text: Option<Arc<String>>) {
        let _ = self.commands.send(Command::Buffer {
            file: file.to_string(),
            text,
        });
    }

    /// The program the previews last ran, once they ran one.
    #[must_use]
    pub fn program(&self) -> Option<Arc<Resolved>> {
        lock(&self.out.program).as_ref().map(Arc::clone)
    }

    /// A receiver that changes each time a preview draws a frame.
    #[must_use]
    pub fn frames(&self) -> tokio::sync::watch::Receiver<u64> {
        self.out.frames()
    }

    /// The version of `cell`'s last frame, 0 before its first.
    #[must_use]
    pub fn version_of(&self, cell: &str) -> u64 {
        lock(&self.out.slots).get(cell).map_or(0, |s| s.version)
    }

    /// What the canvas shows now.
    #[must_use]
    pub fn state(&self) -> CanvasState {
        self.out.state()
    }

    /// A receiver that changes each time [`state`](Self::state) does.
    #[must_use]
    pub fn changes(&self) -> tokio::sync::watch::Receiver<i64> {
        self.out.changes()
    }

    /// The frame of `cell` drawn after `seen`, if there is a newer one.
    #[must_use]
    pub fn frame_after(&self, cell: &str, seen: u64) -> Option<Shown> {
        self.frame_for_view(cell, seen, None)
    }

    pub(super) fn frame_for_view(
        &self,
        cell: &str,
        seen: u64,
        wake: Option<&Arc<Wake>>,
    ) -> Option<Shown> {
        let mut slots = lock(&self.out.slots);
        let slot = slots.get_mut(cell)?;
        // Subscribe under the same lock as the read, including when the
        // cell returned with a fresh slot while its view stayed mounted.
        if let Some(wake) = wake {
            if slot.wake.as_ref().is_none_or(|old| !Arc::ptr_eq(old, wake)) {
                slot.wake = Some(Arc::clone(wake));
            }
        }
        if slot.version <= seen {
            return None;
        }
        Some(Shown {
            version: slot.version,
            frame: Arc::clone(slot.frame.as_ref()?),
            size: slot.size,
        })
    }

    /// The size of `cell`'s last frame, if it drew one.
    #[must_use]
    pub fn size_of(&self, cell: &str) -> Option<(f32, f32)> {
        let slots = lock(&self.out.slots);
        slots
            .get(cell)
            .filter(|s| s.frame.is_some())
            .map(|s| s.size)
    }

    /// Has `wake` called each time `cell` draws a frame.
    pub fn watch(&self, cell: &str, wake: Wake) {
        lock(&self.out.slots)
            .entry(cell.to_string())
            .or_default()
            .wake = Some(Arc::new(wake));
    }

    /// Reads what `cell`'s last frame drew.
    pub fn read_record<R>(&self, cell: &str, read: impl FnOnce(&FrameRecord) -> R) -> Option<R> {
        let slots = lock(&self.out.slots);
        slots.get(cell).map(|slot| read(&slot.record))
    }

    /// Reads what `cell`'s last frame drew, with the program it was drawn
    /// from: the record's spans are in that program's sources.
    pub fn read_drawn<R>(
        &self,
        cell: &str,
        read: impl FnOnce(&FrameRecord, &Arc<Resolved>) -> R,
    ) -> Option<R> {
        let slots = lock(&self.out.slots);
        let slot = slots.get(cell)?;
        Some(read(&slot.record, slot.program.as_ref()?))
    }
}

impl Drop for PreviewHost {
    fn drop(&mut self) {
        let _ = self.commands.send(Command::Quit);
        if let Some(planner) = self.planner.take() {
            let _ = planner.join();
        }
    }
}

/// The planning thread's own state.
struct Planner {
    out: Arc<Outputs>,
    is_spanish: Arc<OnceLock<Arc<AtomicBool>>>,
    /// Where the file watcher sends what it saw.
    again: Sender<Command>,
    show: Option<Show>,
    project: Option<ProjectFiles>,
    watcher: Option<FileWatch>,
    lanes: Vec<Lane>,
    /// The lane each cell runs on, by id.
    placed: HashMap<String, usize>,
    /// The program the cells last ran.
    last: Option<Arc<Resolved>>,
    /// The files drawn with a text that is not on disk, by id.
    texts: Overlay,
    /// The editor's texts of the files it has open, by id: what a file is
    /// drawn with when nothing else stands over it.
    buffers: Overlay,
}

impl Planner {
    fn new(
        out: Arc<Outputs>,
        is_spanish: Arc<OnceLock<Arc<AtomicBool>>>,
        again: Sender<Command>,
        lanes: Vec<Lane>,
    ) -> Self {
        Self {
            out,
            is_spanish,
            again,
            show: None,
            project: None,
            watcher: None,
            lanes,
            placed: HashMap::new(),
            last: None,
            texts: Overlay::new(),
            buffers: Overlay::new(),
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

    fn run(mut self, inbox: &Receiver<Command>) {
        while let Ok(first) = inbox.recv() {
            // Everything that arrived together is one change: a save that
            // the watcher reports three times is resolved once.
            let mut rebuild = false;
            let mut refresh = false;
            let mut commands = std::iter::once(first).chain(inbox.try_iter());
            // Apply the new project's open buffers before any later edits.
            let mut opening = Vec::new();
            while let Some(command) = opening.pop().or_else(|| commands.next()) {
                match command {
                    Command::Quit => return,
                    Command::Show(show, buffers) => {
                        if self.show.as_ref().is_none_or(|s| s.root != show.root) {
                            self.open(&show.root);
                        }
                        opening.extend(buffers.into_iter().map(|(file, text)| Command::Buffer {
                            file,
                            text: Some(text),
                        }));
                        self.show = Some(show);
                        rebuild = true;
                    }
                    Command::FilesChanged => refresh = true,
                    Command::Text { file, text } => {
                        match text {
                            Some(text) => {
                                self.texts.insert(file, text);
                            }
                            // Back to the file's own text: the editor's,
                            // where it has the file open.
                            None => match self.buffers.get(&file) {
                                Some(buffer) => {
                                    self.texts.insert(file, Arc::clone(buffer));
                                }
                                None => {
                                    self.texts.remove(&file);
                                }
                            },
                        }
                        rebuild = true;
                    }
                    Command::Buffer { file, text } => {
                        if let Some(text) = text {
                            // Two owners: the text drawn now, and the one a
                            // drag gives back to.
                            self.texts.insert(file.clone(), Arc::clone(&text));
                            self.buffers.insert(file, text);
                        } else {
                            self.texts.remove(&file);
                            self.buffers.remove(&file);
                        }
                        rebuild = true;
                    }
                    Command::Input { cell, events } => {
                        self.to_lane_of(&cell, |cell| Order::Input { cell, events });
                    }
                    Command::Force { cell, forced } => {
                        self.to_lane_of(&cell, |cell| Order::Force { cell, forced });
                    }
                    Command::Restart { cell } => {
                        self.to_lane_of(&cell, |cell| Order::Restart { cell });
                        rebuild = true;
                    }
                }
            }
            if rebuild || refresh {
                if refresh || self.project.is_none() {
                    let Some(show) = &self.show else { continue };
                    if self.watcher.is_none() {
                        self.watcher = watch(&show.root, &self.again);
                    }
                    // A failed refresh must not let the next buffer edit
                    // silently resolve against an obsolete file list.
                    self.project = match ProjectFiles::open(&show.root) {
                        Ok(project) => Some(project),
                        Err(problem) => {
                            self.out.publish(|state| {
                                state.root = show.root.to_string_lossy().into_owned();
                                state.problem = problem;
                                state.problem_line = 0;
                            });
                            None
                        }
                    };
                }
                self.rebuild();
            }
        }
    }

    /// Sends the order `make` gives to the lane `cell` runs on.
    fn to_lane_of(&self, cell: &str, make: impl FnOnce(String) -> Order) {
        if let Some(lane) = self.placed.get(cell).and_then(|&at| self.lanes.get(at)) {
            lane.send(make(cell.to_string()));
        }
    }

    /// Opens the project at `root` and watches its files.
    fn open(&mut self, root: &Path) {
        // File and cell ids are relative to a project. Even identical
        // sources in another folder have their own state and assets.
        if self.show.is_some() {
            for lane in &self.lanes {
                lane.send(Order::Clear);
            }
            self.placed.clear();
            self.texts.clear();
            self.buffers.clear();
            lock(&self.out.forced).clear();
            *lock(&self.out.program) = None;
            self.out.publish_cells(&[], |state| {
                *state = CanvasState {
                    version: state.version,
                    root: root.to_string_lossy().into_owned(),
                    ..CanvasState::default()
                };
            });
        }
        self.last = None;
        self.project = None;
        // Start watching before discovery, even if the first manifest
        // cannot be read. Its repair must trigger another attempt.
        self.watcher = watch(root, &self.again);
    }

    /// Resolves the program again and brings every cell in line with it.
    fn rebuild(&mut self) {
        let Some(project) = self.project.take() else {
            return;
        };
        let Some(show) = self.show.take() else {
            self.project = Some(project);
            return;
        };
        self.rebuild_with(&project, &show);
        self.project = Some(project);
        self.show = Some(show);
    }

    #[allow(clippy::too_many_lines)]
    fn rebuild_with(&mut self, project: &ProjectFiles, show: &Show) {
        let lang = self.language();
        let file = &show.file;
        let text = match project.text_in(lang, file, &self.texts) {
            Ok(text) => text,
            Err(problem) => {
                let root = project.root().to_string_lossy().into_owned();
                let file = file.clone();
                self.out.publish(|state| {
                    state.root = root;
                    state.file = file;
                    state.problem = problem;
                });
                return;
            }
        };
        let parsed = text.as_deref().map(byard_compiler::parser::parse);
        // A file that does not parse keeps the previews as they last drew,
        // and says why nothing changes.
        if let (Some(parsed), Some(text)) = (&parsed, &text) {
            if let Some(error) = parsed.errors.first() {
                let (line, _) =
                    byard_compiler::resolve::line_col(text, error.span().start as usize);
                let headline = error.headline();
                let problem = words::say(
                    lang,
                    "line {line}: {error}",
                    &[
                        ("line", Arg::from(line)),
                        ("error", Arg::from(headline.as_str())),
                    ],
                );
                let file = file.clone();
                self.out.publish(|state| {
                    state.file = file;
                    state.problem = problem;
                    state.problem_line = i64::try_from(line).unwrap_or(0);
                });
                return;
            }
        }
        // Values made up for each view of the file that has no preview,
        // added to the file's text for the resolver, from the types the
        // program last declared (a view's parameter may be a record of
        // another file).
        let known = self.last.as_ref().and_then(|last| known_types(last));
        let (overlay, made_up) = with_made_up(
            lang,
            &self.texts,
            file,
            parsed.as_ref(),
            text.as_deref(),
            known.as_ref(),
        );
        let mut resolved = match project.resolve_in(lang, &overlay) {
            Ok(resolved) => resolved,
            Err(problem) => {
                self.out.publish(|state| state.problem = problem);
                return;
            }
        };
        // On the first look at a project its types are not known yet: a
        // view whose values could not be made is made again with them.
        let mut made_up = made_up;
        if known.is_none() && made_up.iter().any(|(_, made)| made.is_err()) {
            if let Some(types) = known_types(&resolved) {
                let (again, remade) = with_made_up(
                    lang,
                    &self.texts,
                    file,
                    parsed.as_ref(),
                    text.as_deref(),
                    Some(&types),
                );
                if remade != made_up {
                    match project.resolve_in(lang, &again) {
                        Ok(better) => {
                            resolved = better;
                            made_up = remade;
                        }
                        Err(problem) => {
                            self.out.publish(|state| state.problem = problem);
                            return;
                        }
                    }
                }
            }
        }
        let root = project.root().to_string_lossy().into_owned();
        let shown_file = file.clone();
        if let Some((problem, line)) = program_problem(project, &resolved, file, &self.texts) {
            // The previews keep what they last drew.
            self.out.publish(|state| {
                state.root = root;
                state.file = shown_file;
                state.problem = problem;
                state.problem_line = line;
            });
            return;
        }
        let plan = plan_cells(project, show, &resolved, &made_up);
        let pinned = show.pinned.clone();
        let matrix = show.matrix.clone().unwrap_or_default();
        let order = self.hand_out(Arc::new(resolved), plan);
        self.out.publish_cells(&order, |state| {
            state.root = root;
            state.file = shown_file;
            state.problem.clear();
            state.problem_line = 0;
            state.pinned = pinned;
            state.matrix = matrix;
        });
    }

    /// Hands `plan` to the lanes and waits until each has run its cells:
    /// a cell stays on its lane, and a new one goes to the lane with the
    /// fewest. Answers the cells' ids in the plan's order.
    fn hand_out(&mut self, program: Arc<Resolved>, plan: Vec<Planned>) -> Vec<String> {
        // How the program changed, worked out once for every lane.
        let change = self.last.as_ref().map(|last| {
            Arc::new(Change {
                from: Arc::clone(&last.views),
                change: ProgramChange::between(&last.views, &program.views),
            })
        });
        let order: Vec<String> = plan.iter().map(|p| p.state.id.clone()).collect();
        let mut placed = HashMap::with_capacity(plan.len());
        let mut shares: Vec<Vec<Planned>> = self.lanes.iter().map(|_| Vec::new()).collect();
        let mut fresh = Vec::new();
        for planned in plan {
            match self.placed.get(&planned.state.id) {
                Some(&at) if at < shares.len() => {
                    placed.insert(planned.state.id.clone(), at);
                    shares[at].push(planned);
                }
                _ => fresh.push(planned),
            }
        }
        for planned in fresh {
            let at = (0..shares.len())
                .min_by_key(|&at| shares[at].len())
                .unwrap_or(0);
            placed.insert(planned.state.id.clone(), at);
            if let Some(share) = shares.get_mut(at) {
                share.push(planned);
            }
        }
        self.placed = placed;
        let (done, finished) = crossbeam_channel::bounded(self.lanes.len());
        let mut asked = 0;
        for (lane, cells) in self.lanes.iter().zip(shares) {
            // Every lane is told, so one whose cells are gone drops them.
            if lane.send(Order::Run {
                program: Arc::clone(&program),
                change: change.as_ref().map(Arc::clone),
                cells,
                done: done.clone(),
            }) {
                asked += 1;
            }
        }
        drop(done);
        for _ in 0..asked {
            // A lane that stopped drops its sender: its cells have no state,
            // and are left out.
            if finished.recv().is_err() {
                break;
            }
        }
        *lock(&self.out.program) = Some(Arc::clone(&program));
        self.last = Some(program);
        order
    }
}

/// How the files of the project on the canvas are watched. Each is held for
/// its `Drop`, which ends the watch; nothing reads it.
#[allow(dead_code)]
enum FileWatch {
    /// The system's own events (`inotify`, `FSEvents`, `ReadDirectoryChangesW`).
    Native(notify::RecommendedWatcher),
    /// A look at the files' times every [`POLL`], where the system has no
    /// watch left to give (inotify's instances are shared by every program
    /// of the user).
    Polling(notify::PollWatcher),
}

/// How often the files are looked at when they are polled: well under the
/// time a person takes to look from the editor to the canvas.
const POLL: std::time::Duration = std::time::Duration::from_millis(250);

/// Watches the `.byd` files and the manifest under `root`, sending
/// [`Command::FilesChanged`] on a change: with the system's events, or by
/// polling when the system cannot watch. `None` when neither can watch it
/// (the folder is gone): the canvas then redraws when asked.
fn watch(root: &Path, again: &Sender<Command>) -> Option<FileWatch> {
    use notify::Watcher;
    let native = notify::recommended_watcher(changes_to(again.clone(), NATIVE_SAVES))
        .and_then(|mut watcher| {
            watcher
                .watch(root, notify::RecursiveMode::Recursive)
                .map(|()| watcher)
        })
        .map(FileWatch::Native);
    match native {
        Ok(native) => Some(native),
        Err(_) => poll(root, again).map(FileWatch::Polling),
    }
}

/// Watches `root` as [`watch`] does, by looking at its files every [`POLL`].
fn poll(root: &Path, again: &Sender<Command>) -> Option<notify::PollWatcher> {
    use notify::Watcher;
    let mut polling = notify::PollWatcher::new(
        changes_to(again.clone(), Saves::OnWrite),
        notify::Config::default().with_poll_interval(POLL),
    )
    .ok()?;
    polling.watch(root, notify::RecursiveMode::Recursive).ok()?;
    Some(polling)
}

/// Which events of a watch say that a file is written in full.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Saves {
    /// The system says when a writer closes a file (inotify). A save
    /// truncates the file, then writes it, and the file read between the
    /// two is empty or half written: a preview drawn from it loses its
    /// cells and their state. Only the close that ends the write, a rename
    /// into place, a creation or a removal is a change.
    OnClose,
    /// Every modification is a change: the system says nothing of closes
    /// (`FSEvents`, `ReadDirectoryChangesW`), or the files are polled.
    OnWrite,
}

/// How the system's own watch tells a finished save.
const NATIVE_SAVES: Saves = if cfg!(target_os = "linux") {
    Saves::OnClose
} else {
    Saves::OnWrite
};

/// The handler that sends [`Command::FilesChanged`] to `again` when a
/// `.byd` file or the manifest changed, as `saves` tells a finished save,
/// or when the watch itself failed.
fn changes_to(
    again: Sender<Command>,
    saves: Saves,
) -> impl Fn(notify::Result<notify::Event>) + Send + 'static {
    use notify::EventKind;
    use notify::event::{AccessKind, AccessMode, ModifyKind};
    move |event: notify::Result<notify::Event>| {
        let relevant = match &event {
            Ok(e) => {
                let change = match e.kind {
                    EventKind::Create(_)
                    | EventKind::Remove(_)
                    | EventKind::Modify(ModifyKind::Name(_))
                    | EventKind::Access(AccessKind::Close(AccessMode::Write)) => true,
                    EventKind::Access(_) => false,
                    EventKind::Modify(_) | EventKind::Any | EventKind::Other => {
                        saves == Saves::OnWrite
                    }
                };
                change
                    && e.paths.iter().any(|p| {
                        p.extension().is_some_and(|x| x == "byd")
                            || p.file_name().is_some_and(|n| n == "byard.toml")
                    })
            }
            Err(_) => true,
        };
        if relevant {
            let _ = again.send(Command::FilesChanged);
        }
    }
}

/// What was made up for each view of a file with no preview, or why
/// nothing could be, by view.
type MadeUp = Vec<(String, Result<String, String>)>;

/// The record and enum types a program declares, which a made-up value of
/// a parameter is built from.
struct KnownTypes {
    records: Arc<Vec<byard_compiler::parser::ast::RecordDecl>>,
    enums: Arc<Vec<byard_compiler::parser::ast::EnumDecl>>,
}

/// The types `program` declares, shared by each of its views.
fn known_types(program: &Resolved) -> Option<KnownTypes> {
    let view = program.views.first()?;
    Some(KnownTypes {
        records: Arc::clone(&view.records),
        enums: Arc::clone(&view.enums),
    })
}

/// The texts to resolve: `texts`, and the focused `file` (`text`, parsed
/// as `parsed`) with a made-up preview for each of its views that has
/// none. Answers them with what was made for each view, or why nothing
/// could be. The types of `known` and the file's own are what values are
/// made of.
fn with_made_up(
    lang: Language,
    texts: &Overlay,
    file: &str,
    parsed: Option<&byard_compiler::parser::ParsedFile>,
    text: Option<&str>,
    known: Option<&KnownTypes>,
) -> (Overlay, MadeUp) {
    // The map is copied, not the texts: each is shared.
    let mut overlay = texts.clone();
    let mut made_up = Vec::new();
    let (Some(parsed), Some(text)) = (parsed, text) else {
        return (overlay, made_up);
    };
    // The file's own types, then the program's that it does not declare
    // again.
    let mut records = parsed.records.clone();
    let mut enums = parsed.enums.clone();
    if let Some(known) = known {
        records.extend(
            known
                .records
                .iter()
                .filter(|r| !parsed.records.iter().any(|own| own.name == r.name))
                .cloned(),
        );
        enums.extend(
            known
                .enums
                .iter()
                .filter(|e| !parsed.enums.iter().any(|own| own.name == e.name))
                .cloned(),
        );
    }
    let records = Arc::new(records);
    let enums = Arc::new(enums);
    let mut extended = text.to_string();
    for view in &parsed.views {
        if parsed.previews.iter().any(|p| p.call.name == view.name) {
            continue;
        }
        let mut view = view.clone();
        view.records = Arc::clone(&records);
        view.enums = Arc::clone(&enums);
        match made_up::preview_source(&view, made_up::NAME) {
            Ok(source) => {
                extended.push_str("\n\n");
                extended.push_str(&source);
                extended.push('\n');
                made_up.push((view.name.as_str().to_string(), Ok(source)));
            }
            Err(why) => {
                made_up.push((view.name.as_str().to_owned(), Err(why.message(lang))));
            }
        }
    }
    overlay.insert(file.to_string(), Arc::new(extended));
    (overlay, made_up)
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    /// Where the system tells closes, only the close that ends a save is a
    /// change, so a file is never read half written; elsewhere every write
    /// is. A read of a file is never a change.
    #[test]
    fn a_save_is_seen_when_it_ends() {
        use notify::event::{AccessKind, AccessMode, DataChange, Event, EventKind, ModifyKind};
        let at = |kind| Ok(Event::new(kind).add_path(PathBuf::from("/p/src/main.byd")));
        let write = EventKind::Modify(ModifyKind::Data(DataChange::Any));
        let close = EventKind::Access(AccessKind::Close(AccessMode::Write));
        let (again, changes) = crossbeam_channel::unbounded();
        let on_close = changes_to(again, Saves::OnClose);
        on_close(at(write));
        on_close(at(EventKind::Access(AccessKind::Open(AccessMode::Any))));
        assert!(changes.try_recv().is_err());
        on_close(at(close));
        assert!(matches!(changes.try_recv(), Ok(Command::FilesChanged)));
        let (again, changes) = crossbeam_channel::unbounded();
        let on_write = changes_to(again, Saves::OnWrite);
        on_write(at(write));
        assert!(matches!(changes.try_recv(), Ok(Command::FilesChanged)));
        on_write(at(EventKind::Access(AccessKind::Close(AccessMode::Read))));
        assert!(changes.try_recv().is_err());
    }

    /// Where the system has no watch left, a save is still seen: by polling.
    #[test]
    fn polling_sees_a_save_of_a_byd_file_and_not_of_another() {
        let root = std::env::temp_dir().join(format!("iris-poll-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/main.byd"), "View Main() {}\n").unwrap();
        std::fs::write(root.join("notes.txt"), "one").unwrap();
        let (again, changes) = crossbeam_channel::unbounded();
        let _watch = poll(&root, &again).unwrap();
        // The first look takes the files' times; a later one sees a change.
        std::thread::sleep(POLL * 2);
        std::fs::write(root.join("notes.txt"), "two").unwrap();
        std::thread::sleep(POLL * 3);
        assert!(
            changes.try_recv().is_err(),
            "a text file is not the project's"
        );
        std::fs::write(root.join("src/main.byd"), "View Main() { Text(\"a\") }\n").unwrap();
        let started = Instant::now();
        loop {
            if matches!(changes.try_recv(), Ok(Command::FilesChanged)) {
                break;
            }
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "the save was not seen"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}
