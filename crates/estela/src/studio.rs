//! What is open and how it is looked at: the one state the sheet, the panels and the
//! controller share.
//!
//! It is behind one lock. Whoever changes it says so with [`Studio::touch`], which wakes
//! the sheet to draw and the streams the panels read.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use estela_core::doc::{Board, Document, Id, Node};
use estela_core::eval::Evaluator;
use estela_core::letters::Letters;
use estela_core::motion::{self, REST};
use estela_core::ops::Beside;
use estela_core::paint::{Ink, Paint, Stroke};
use estela_core::session::Session;
use estela_core::snap::Guide;
use kurbo::{Affine, Point, Rect, Size, Vec2};
use tokio::sync::watch;

use crate::sheet::tools::{Drag, Tool};

/// How near is on something, in pixels of the window.
pub const NEAR: f64 = 6.0;

/// How the board is seen in the window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Camera {
    /// Pixels of the window for each unit of the board.
    pub zoom: f64,
    /// Where the board's corner is, from the sheet's.
    pub corner: Vec2,
    /// Whether it follows the size of the window until a hand moves it.
    pub fitted: bool,
}

impl Camera {
    /// From the board to the sheet.
    #[must_use]
    pub fn way(&self) -> Affine {
        Affine::translate(self.corner) * Affine::scale(self.zoom)
    }

    /// The point of the board under one of the sheet.
    #[must_use]
    pub fn board(&self, at: Point) -> Point {
        ((at.to_vec2() - self.corner) / self.zoom).to_point()
    }

    /// The point of the sheet over one of the board.
    #[must_use]
    pub fn sheet(&self, at: Point) -> Point {
        (at.to_vec2() * self.zoom + self.corner).to_point()
    }

    /// Makes it `by` times as large, with what is under `at` where it was.
    pub fn zoom_at(&mut self, at: Point, by: f64) {
        let zoom = (self.zoom * by).clamp(0.02, 256.0);
        let held = self.board(at);
        self.corner = at.to_vec2() - held.to_vec2() * zoom;
        self.zoom = zoom;
        self.fitted = false;
    }

    /// Shows all of `area` in the middle of `view`, with `room` round it.
    pub fn show(&mut self, area: Rect, view: Size, room: f64) {
        let wide = (view.width - room * 2.0).max(40.0);
        let high = (view.height - room * 2.0).max(40.0);
        let zoom = (wide / area.width().max(1e-6)).min(high / area.height().max(1e-6));
        self.zoom = zoom.clamp(0.02, 256.0);
        self.corner =
            Vec2::new(view.width, view.height) / 2.0 - area.center().to_vec2() * self.zoom;
    }
}

/// How the sheet shows a board.
#[derive(Debug, Clone, Copy, PartialEq)]
#[allow(clippy::struct_excessive_bools)]
pub struct Looks {
    /// Whether the board is shown with its colours on a dark ground.
    pub dark: bool,
    /// Whether the grid is drawn.
    pub grid: bool,
    /// Whether things settle on each other as they are dragged.
    pub snap: bool,
    /// Whether they settle on the grid too.
    pub snap_grid: bool,
    /// The step of the grid.
    pub step: f64,
    /// Whether only the lines everything is made of are drawn.
    pub wires: bool,
    /// The weight an icon is shown at.
    pub weight: f64,
    /// Whether an icon's drop is lit.
    pub lit: bool,
}

impl Default for Looks {
    fn default() -> Self {
        Self {
            dark: true,
            grid: true,
            snap: true,
            snap_grid: false,
            step: 8.0,
            wires: false,
            weight: 400.0,
            lit: true,
        }
    }
}

/// The paint a new shape gets.
#[derive(Debug, Clone, PartialEq)]
pub struct Look {
    /// What it is filled with.
    pub fill: Paint,
    /// Its line.
    pub stroke: Option<Stroke>,
}

impl Default for Look {
    fn default() -> Self {
        Self {
            fill: Paint::Flat(Ink::Named("azure".into(), 255)),
            stroke: None,
        }
    }
}

/// A motion that is played.
#[derive(Debug, Clone, Copy)]
pub struct Playing {
    /// When it started.
    pub since: Instant,
    /// Where it started from, in milliseconds.
    pub from: f64,
}

/// Something to say to the person.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Notice {
    /// Counts up, so the same words said twice are two.
    pub id: i64,
    /// What it says.
    pub says: String,
    /// Whether something went wrong.
    pub wrong: bool,
}

/// A newer version of the open file waiting for the person to keep theirs or use it.
pub struct PendingDisk {
    /// The parsed document from disk.
    pub document: Document,
    /// The exact bytes read from disk.
    pub bytes: Vec<u8>,
}

/// All there is to know of what is open.
pub struct Inner {
    /// The document, what is chosen and every step.
    pub session: Session,
    /// Whether a document is open, or the start screen is shown.
    pub open: bool,
    /// Its file, when it can be saved back to it.
    pub file: Option<PathBuf>,
    /// The file on disk being watched for external changes (`.estela`, `.toml`, or `.svg`).
    pub watched: Option<PathBuf>,
    /// The bytes last read from or written to [`Inner::watched`].
    pub disk_bytes: Option<Vec<u8>>,
    /// A newer version of [`Inner::watched`] waiting while unsaved edits are open.
    pub pending_disk: Option<PendingDisk>,
    /// Last missing/unreadable trace picture message: `(resolved_path, message)`.
    pub trace_error: Option<(String, String)>,
    /// The tool in hand.
    pub tool: Tool,
    /// The tool to go back to when the space bar is let go.
    pub held: Option<Tool>,
    /// How the board is seen.
    pub camera: Camera,
    /// How large the sheet is.
    pub view: Size,
    /// How it is shown.
    pub looks: Looks,
    /// What a new shape is painted with.
    pub look: Look,
    /// What a hand is doing on the sheet.
    pub drag: Drag,
    /// The node under the pointer.
    pub hover: Id,
    /// Where the pointer is on the board.
    pub pointer: Option<Point>,
    /// What the thing that is dragged settled on.
    pub guides: Vec<Guide>,
    /// The line that is being drawn with the pen, by its node, or 0.
    pub pen: Id,
    /// The text that is being written on the sheet, by its node, or 0.
    pub writing: Id,
    /// What was copied.
    pub clipboard: Option<Document>,
    /// The paint that was copied.
    pub copied_look: Option<(Look, f64, f64)>,
    /// The motion, while it is played.
    pub playing: Option<Playing>,
    /// Where the motion is shown when it is not played, in milliseconds.
    pub shown_at: Option<f64>,
    /// What was last said.
    pub notice: Notice,
    /// The layers that are open in the list.
    pub opened: Vec<Id>,
    /// Where a menu is open on the sheet.
    pub menu: Option<Point>,
    /// The number that is being dragged: which drag, its key and where it started.
    pub scrub: Option<(i64, String, f64)>,
    /// Where the layer that is carried in the list would go.
    pub carried: Option<(Id, Beside)>,
    /// The folder every board is written to again when the document is saved, and how.
    pub follows: Option<(PathBuf, crate::files::How)>,
}

impl Inner {
    /// Nothing open yet.
    #[must_use]
    pub fn new(letters: Arc<Letters>) -> Self {
        Self {
            session: Session::new(Document::default(), Evaluator::new(letters)),
            open: false,
            file: None,
            watched: None,
            disk_bytes: None,
            pending_disk: None,
            trace_error: None,
            tool: Tool::Select,
            held: None,
            camera: Camera {
                zoom: 1.0,
                corner: Vec2::ZERO,
                fitted: true,
            },
            view: Size::new(800.0, 600.0),
            looks: Looks::default(),
            look: Look::default(),
            drag: Drag::None,
            hover: 0,
            pointer: None,
            guides: Vec::new(),
            pen: 0,
            writing: 0,
            clipboard: None,
            copied_look: None,
            playing: None,
            shown_at: None,
            notice: Notice::default(),
            opened: Vec::new(),
            menu: None,
            scrub: None,
            carried: None,
            follows: None,
        }
    }

    /// Opens `document`, which is what `file` has when there is one.
    pub fn show(&mut self, document: Document, file: Option<PathBuf>) {
        let letters = Arc::clone(self.session.evaluator().letters());
        self.session = Session::new(document, Evaluator::new(letters));
        self.open = true;
        self.file = file;
        self.watched = None;
        self.disk_bytes = None;
        self.pending_disk = None;
        self.trace_error = None;
        self.tool = Tool::Select;
        self.drag = Drag::None;
        (self.hover, self.pen, self.writing) = (0, 0, 0);
        (self.playing, self.shown_at) = (None, None);
        (self.menu, self.scrub, self.follows) = (None, None, None);
        self.guides.clear();
        self.opened.clear();
        self.front();
    }

    /// Puts what `from` has on the board in front, its middle at `at` when there is
    /// one, and chooses it.
    pub fn paste_at(&mut self, from: &Document, at: Option<Point>) {
        self.still();
        self.session.edit("Paste", "", |d, v, e| {
            estela_core::session::paste(d, v, from, at, e);
        });
    }

    /// Places what was read from a file: a family's icons as boards of their own, and
    /// anything else on the board in front.
    pub fn place(&mut self, from: &Document) {
        if from.boards.len() < 2 {
            self.paste_at(from, None);
            // What comes from a file is one thing until it is ungrouped.
            if self.session.view.chosen.len() > 1 {
                self.run("group");
                self.session.settle();
            }
            return;
        }
        self.still();
        self.session.edit("Place", "", |d, _, _| {
            for board in &from.boards {
                let mut board = Board::clone(board);
                board.id = d.fresh();
                let mut was = std::collections::BTreeMap::new();
                for node in &mut board.nodes {
                    d.renumber(node, &mut was);
                }
                // The poses speak of nodes by the ids they had.
                for pose in &mut board.motion.poses {
                    let nodes = std::mem::take(&mut pose.nodes);
                    pose.nodes = nodes
                        .into_iter()
                        .filter_map(|(id, mut n)| {
                            let new = *was.get(&id)?;
                            Arc::make_mut(&mut n).id = new;
                            Some((new, n))
                        })
                        .collect();
                }
                d.boards.push(Arc::new(board));
            }
        });
    }

    /// Gets ready for the board that is in front now: all of it in view.
    pub fn front(&mut self) {
        self.camera.fitted = true;
        self.fit();
        self.pen = 0;
        self.drag = Drag::None;
        (self.playing, self.shown_at) = (None, None);
        if let Some(board) = self.session.board() {
            // An icon is drawn on its own small grid.
            self.looks.step = if board.icon {
                1.0
            } else {
                (board.width.max(board.height) / 64.0).round().max(1.0)
            };
            let line = Ink::Named("ink".into(), 255);
            if board.icon {
                let width = self.session.document().family.stroke;
                self.look = Look {
                    fill: Paint::None,
                    stroke: Some(Stroke::new(line, width)),
                };
            } else if !self.look.fill.is_some() {
                self.look = Look::default();
            }
        }
    }

    /// Shows all of the board.
    pub fn fit(&mut self) {
        if let Some(board) = self.session.board() {
            let area = Rect::new(0.0, 0.0, board.width, board.height);
            let room = (self.view.width.min(self.view.height) * 0.1).clamp(24.0, 80.0);
            // What is over the sheet at its foot has its own room.
            let view = Size::new(self.view.width, self.view.height - 52.0);
            self.camera.show(area, view, room);
        }
    }

    /// The board as it is seen now: as its pose has it, or where its motion is.
    #[must_use]
    pub fn seen(&self) -> Option<Board> {
        let board = self.session.board()?;
        if let Some(ms) = self.now() {
            return Some(motion::at(board, ms).into_owned());
        }
        self.session.seen()
    }

    /// Where the motion is, when it is played or looked at.
    #[must_use]
    pub fn now(&self) -> Option<f64> {
        self.playing
            .map(|p| p.from + p.since.elapsed().as_secs_f64() * 1000.0)
            .or(self.shown_at)
    }

    /// The one node that is chosen.
    #[must_use]
    pub fn one(&self) -> Option<Arc<Node>> {
        let [id] = self.session.view.chosen[..] else {
            return None;
        };
        let board = self.session.board()?;
        if self.session.view.pose == REST {
            return board.node(id).cloned();
        }
        self.session.seen()?.node(id).cloned()
    }

    /// How near is on something, in units of the board.
    #[must_use]
    pub fn slack(&self) -> f64 {
        NEAR / self.camera.zoom
    }

    /// Changes the board in front as one step. Says whether anything changed.
    pub fn edit(
        &mut self,
        says: &str,
        key: &str,
        change: impl FnOnce(&mut Board, &mut Vec<Id>, &mut Evaluator),
    ) -> bool {
        self.still();
        self.session.edit(says, key, |d, v, e| {
            if let Some(board) = d.board_mut(v.board) {
                change(board, &mut v.chosen, e);
            }
        })
    }

    /// Stops what is played, since a hand that changes something wants it to stay.
    pub fn still(&mut self) {
        (self.playing, self.shown_at) = (None, None);
    }

    /// Says something to the person.
    pub fn say(&mut self, says: impl Into<String>, wrong: bool) {
        self.notice = Notice {
            id: self.notice.id + 1,
            says: says.into(),
            wrong,
        };
    }

    /// Sets a trace picture under the board in front, fitted to the board and stored
    /// relative to the open document file when it has one.
    ///
    /// # Errors
    /// When the path is not a supported image or cannot be decoded.
    pub fn set_trace(&mut self, path: &std::path::Path) -> Result<(), String> {
        if !crate::trace::is_trace_image(path) {
            return Err("Trace picture must be a PNG, JPEG, or WebP file".into());
        }
        let Some((board_w, board_h)) = self.session.board().map(|b| (b.width, b.height)) else {
            return Err("There is no board to trace on".into());
        };
        let image = crate::trace::decode(path)?;
        let (x, y, width, height) = crate::trace::fit_to_board(
            f64::from(image.width()),
            f64::from(image.height()),
            board_w,
            board_h,
        );
        let stored = crate::trace::relative_path(path, self.file.as_deref());
        let trace = estela_core::doc::Trace {
            path: stored,
            x,
            y,
            width,
            height,
            opacity: 0.5,
            hidden: false,
            locked: false,
        };
        self.edit("Trace picture", "", |b, _, _| {
            b.trace = Some(trace);
        });
        self.trace_error = None;
        Ok(())
    }

    /// Returns a clear user-facing message when `trace`'s file is missing or unreadable.
    #[must_use]
    pub fn trace_missing(&self, trace: &estela_core::doc::Trace) -> Option<String> {
        let resolved = crate::trace::resolve_path(&trace.path, self.file.as_deref());
        let key = resolved.display().to_string();
        if let Some((err_path, msg)) = &self.trace_error {
            if err_path == &key {
                return Some(text(msg));
            }
        }
        if !resolved.exists() {
            return Some(format!("Trace picture not found: {key}"));
        }
        None
    }

    /// The name of what is open.
    #[must_use]
    pub fn title(&self) -> String {
        let of_file = self
            .file
            .as_ref()
            .and_then(|f| f.file_stem())
            .map(|s| s.to_string_lossy().into_owned());
        of_file.unwrap_or_else(|| text(&self.session.document().name))
    }
}

/// Copies a string slice into an owned `String`.
pub(crate) fn text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    out.push_str(s);
    out
}

/// Copies a path slice into an owned `PathBuf`.
pub(crate) fn path_copy(p: &std::path::Path) -> PathBuf {
    let mut out = PathBuf::new();
    out.push(p);
    out
}

/// Copies a slice of node ids into an owned `Vec`.
pub(crate) fn ids_copy(ids: &[Id]) -> Vec<Id> {
    Vec::from(ids)
}

/// Copies an [`Ink`].
pub(crate) fn ink_copy(ink: &Ink) -> Ink {
    match ink {
        Ink::Own(c) => Ink::Own(*c),
        Ink::Named(name, a) => Ink::Named(text(name), *a),
    }
}

/// Copies a [`Paint`].
pub(crate) fn paint_copy(paint: &Paint) -> Paint {
    match paint {
        Paint::None => Paint::None,
        Paint::Flat(ink) => Paint::Flat(ink_copy(ink)),
        Paint::Gradient(g) => Paint::Gradient(estela_core::paint::Gradient {
            sweep: g.sweep,
            angle: g.angle,
            center: g.center,
            radius: g.radius,
            stops: g
                .stops
                .iter()
                .map(|s| estela_core::paint::Stop {
                    at: s.at,
                    ink: ink_copy(&s.ink),
                })
                .collect(),
        }),
    }
}

/// Copies a [`Stroke`].
pub(crate) fn stroke_copy(stroke: &Stroke) -> Stroke {
    Stroke {
        paint: paint_copy(&stroke.paint),
        width: stroke.width,
        cap: stroke.cap,
        join: stroke.join,
        side: stroke.side,
        dash: stroke.dash,
        offset: stroke.offset,
    }
}

/// The state, shared by all that shows or changes it.
pub struct Studio {
    inner: Mutex<Inner>,
    changed: watch::Sender<u64>,
    wakes: Mutex<Vec<byard::Wake>>,
}

impl Studio {
    /// A new one that sets texts with `letters`.
    #[must_use]
    pub fn new(letters: Arc<Letters>) -> Self {
        Self {
            inner: Mutex::new(Inner::new(letters)),
            changed: watch::Sender::new(1),
            wakes: Mutex::new(Vec::new()),
        }
    }

    /// The state, held for as long as what this gives lives. Whoever changes it calls
    /// [`Studio::touch`] after.
    pub fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Changes the state with `change` and says so.
    pub fn change<R>(&self, change: impl FnOnce(&mut Inner) -> R) -> R {
        let done = change(&mut self.lock());
        self.touch();
        done
    }

    /// Says that something changed: what draws draws again, and what reads reads.
    pub fn touch(&self) {
        self.changed.send_modify(|v| *v += 1);
        let wakes = self.wakes.lock().unwrap_or_else(PoisonError::into_inner);
        for wake in wakes.iter() {
            wake.view();
        }
    }

    /// Told of every change from now on, the state as it is now with it.
    #[must_use]
    pub fn watch(&self) -> watch::Receiver<u64> {
        let mut changes = self.changed.subscribe();
        changes.mark_changed();
        changes
    }

    /// Wakes `wake`'s view at every change.
    pub fn wakes(&self, wake: byard::Wake) {
        self.wakes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(wake);
    }
}
