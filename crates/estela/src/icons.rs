//! What takes too long for the hand that draws: the body of an icon at a weight, the
//! picture that is traced and the small pictures of the boards, made on a thread of
//! their own.
//!
//! A picture that is asked for is given as it was last made, and made again when what
//! it shows has changed. Of what waits only the newest of each is made.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::thread;

use byard_core::frame::{CanvasFill, RenderFrame, Transform};
use estela_core::doc::{Board, Document, Id, find};
use estela_core::eval::Evaluator;
use estela_core::geom::Winding;
use estela_core::icon::Icon;
use estela_core::letters::Letters;
use estela_core::motion;
use estela_core::paint::Ink;
use estela_core::raster;
use kurbo::{Affine, BezPath, Rect, Vec2};

use crate::sheet::mesh::{self, Meshes};
use crate::trace::{self, Pixels};

/// How many finished pictures are kept.
const KEPT: usize = 600;

/// The body of an icon as the sheet draws it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Shown {
    /// Its lines.
    pub ink: BezPath,
    /// Its drop.
    pub drop: BezPath,
    /// What to look at in it: where, and what is wrong there.
    pub warnings: Vec<(kurbo::Point, &'static str)>,
}

/// What a small picture is of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum What {
    /// A board.
    Board(Id),
    /// A node of a board, as large as the picture.
    Node(Id, Id),
    /// A board in one of its poses.
    Pose(Id, Id),
    /// An icon at a weight, with or without its drop lit.
    Icon(Id, u16, bool),
}

/// A picture: what of, how wide and high in the window, and on which ground.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Order {
    /// What it is of.
    pub what: What,
    /// Its size.
    pub size: (u32, u32),
    /// Whether it is on a dark ground.
    pub dark: bool,
}

struct Job {
    document: Arc<Document>,
    board: Arc<Board>,
}

/// What a picture was made from, to know whether it is still so.
struct Done {
    board: Arc<Board>,
    /// The colours it was drawn in.
    colors: u64,
    picture: Arc<RenderFrame>,
    /// When it was last asked for.
    asked: u64,
}

struct BodyJob {
    document: Arc<Document>,
    board: Board,
    weight: f64,
}

#[derive(Default)]
struct State {
    body: Option<BodyJob>,
    /// The icon that is on the sheet, and of which board it is.
    shown: Option<(Id, Arc<Shown>)>,
    /// The picture that is wanted to trace.
    trace: Option<String>,
    /// The one that was read, until the sheet takes it.
    traced: Option<Traced>,
    waiting: VecDeque<Order>,
    jobs: HashMap<Order, Job>,
    done: HashMap<Order, Done>,
    turn: u64,
    closed: bool,
}

/// A picture to trace that was read, and where its file is.
type Traced = (String, Result<Pixels, String>);

struct Inner {
    state: Mutex<State>,
    work: Condvar,
    wakes: Mutex<Vec<byard::Wake>>,
}

/// The thread that makes them, and what it made.
pub struct Workshop {
    inner: Arc<Inner>,
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wake(&self) {
        let mut wakes = self.wakes.lock().unwrap_or_else(PoisonError::into_inner);
        for wake in wakes.iter() {
            wake.view();
        }
        // A view that is gone never needs one.
        wakes.truncate(4096);
    }
}

/// A number that is another one when a colour of the document is.
fn colors(document: &Document) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for s in &document.palette {
        s.name.hash(&mut hasher);
        for c in [s.light, s.dark] {
            (c.r, c.g, c.b, c.a).hash(&mut hasher);
        }
    }
    let f = document.family;
    for v in [f.grid, f.stroke, f.melt, f.moat] {
        v.to_bits().hash(&mut hasher);
    }
    hasher.finish()
}

impl Workshop {
    /// Starts it. Without a thread it makes nothing, and the sheet draws an icon as its
    /// bare lines.
    #[must_use]
    pub fn start(letters: Arc<Letters>) -> Self {
        let inner = Arc::new(Inner {
            state: Mutex::default(),
            work: Condvar::new(),
            wakes: Mutex::default(),
        });
        let held = Arc::downgrade(&inner);
        let made = thread::Builder::new()
            .name("estela-pictures".into())
            .spawn(move || work(&held, letters));
        if made.is_err() {
            inner.lock().closed = true;
        }
        Self { inner }
    }

    /// Wakes `wake`'s view when something was made.
    pub fn wakes(&self, wake: byard::Wake) {
        self.inner
            .wakes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(wake);
    }

    /// Asks for the body of icon `board` at `weight`.
    pub fn body(&self, document: &Arc<Document>, board: Board, weight: f64) {
        let mut state = self.inner.lock();
        if state.closed {
            return;
        }
        state.body = Some(BodyJob {
            document: Arc::clone(document),
            board,
            weight,
        });
        drop(state);
        self.inner.work.notify_one();
    }

    /// The body that was last made, when it is of board `id`.
    #[must_use]
    pub fn shown(&self, id: Id) -> Option<Arc<Shown>> {
        let state = self.inner.lock();
        let (of, shown) = state.shown.as_ref()?;
        (*of == id).then(|| Arc::clone(shown))
    }

    /// Asks for the picture at `path`, to trace, and for no other that was asked for.
    pub fn trace(&self, path: &str) {
        let mut state = self.inner.lock();
        if state.closed {
            return;
        }
        state.trace = Some(path.into());
        state.traced = None;
        drop(state);
        self.inner.work.notify_one();
    }

    /// The picture that was asked for with [`Workshop::trace`], once it is read. It is
    /// given away and not kept here.
    #[must_use]
    pub fn traced(&self, path: &str) -> Option<Result<Pixels, String>> {
        let mut state = self.inner.lock();
        let (_, read) = state.traced.take_if(|(of, _)| of == path)?;
        Some(read)
    }

    /// The picture that was `order`ed, as it was last made, and makes it again when it
    /// is of another drawing now.
    #[must_use]
    pub fn picture(&self, document: &Arc<Document>, order: Order) -> Option<Arc<RenderFrame>> {
        let id = match order.what {
            What::Board(b) | What::Node(b, _) | What::Pose(b, _) | What::Icon(b, ..) => b,
        };
        let board = document.board(id)?;
        let mut state = self.inner.lock();
        state.turn += 1;
        let turn = state.turn;
        let colors = colors(document);
        let known = state.done.get_mut(&order).map(|done| {
            done.asked = turn;
            let same = Arc::ptr_eq(&done.board, board) && done.colors == colors;
            (Arc::clone(&done.picture), same)
        });
        if !known.as_ref().is_some_and(|k| k.1) && !state.closed {
            let job = Job {
                document: Arc::clone(document),
                board: Arc::clone(board),
            };
            if state.jobs.insert(order, job).is_none() {
                state.waiting.push_back(order);
            }
            drop(state);
            self.inner.work.notify_one();
        }
        known.map(|k| k.0)
    }
}

impl Drop for Workshop {
    fn drop(&mut self) {
        self.inner.lock().closed = true;
        self.inner.work.notify_all();
    }
}

enum Next {
    Body(Box<BodyJob>),
    Trace(String),
    Picture(Order, Job),
}

fn work(inner: &Weak<Inner>, letters: Arc<Letters>) {
    let mut evaluator = Evaluator::new(letters);
    // The bodies that were found, since an icon is asked for in many sizes at once.
    let mut bodies: HashMap<Id, (Arc<Board>, u64, Arc<Icon>)> = HashMap::new();
    loop {
        let Some(inner) = inner.upgrade() else { return };
        let next = {
            let mut state = inner.lock();
            loop {
                if state.closed {
                    return;
                }
                // What the hand is on comes first.
                if let Some(body) = state.body.take() {
                    break Next::Body(Box::new(body));
                }
                if let Some(path) = state.trace.take() {
                    break Next::Trace(path);
                }
                if let Some(order) = state.waiting.pop_front() {
                    if let Some(job) = state.jobs.remove(&order) {
                        break Next::Picture(order, job);
                    }
                    continue;
                }
                state = inner
                    .work
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner);
            }
        };
        match next {
            Next::Body(job) => {
                let shown = Arc::new(body(&job, &mut evaluator));
                inner.lock().shown = Some((job.board.id, shown));
            }
            Next::Trace(path) => {
                let read = trace::read(Path::new(&path));
                let mut state = inner.lock();
                // Another may be wanted by now.
                if state.trace.is_none() {
                    state.traced = Some((path, read));
                }
            }
            Next::Picture(order, job) => {
                let picture = Arc::new(picture(order, &job, &mut evaluator, &mut bodies));
                let mut state = inner.lock();
                state.turn += 1;
                let asked = state.turn;
                let done = Done {
                    colors: colors(&job.document),
                    board: job.board,
                    picture,
                    asked,
                };
                state.done.insert(order, done);
                if state.done.len() > KEPT {
                    forget(&mut state);
                }
            }
        }
        inner.wake();
    }
}

/// Lets go of the half of the pictures nobody asked for lately.
fn forget(state: &mut State) {
    let mut asked: Vec<u64> = state.done.values().map(|d| d.asked).collect();
    asked.sort_unstable();
    let middle = asked[asked.len() / 2];
    state.done.retain(|_, d| d.asked >= middle);
    let boards: HashSet<_> = state.done.keys().copied().collect();
    state
        .jobs
        .retain(|o, _| boards.contains(o) || state.waiting.contains(o));
}

fn body(job: &BodyJob, evaluator: &mut Evaluator) -> Shown {
    let icon = Icon::of(evaluator, &job.board, &job.document.family);
    let drawn = icon.at(job.weight);
    let side = Rect::new(0.0, 0.0, job.board.width, job.board.height);
    Shown {
        ink: drawn.ink.polygons(),
        drop: drawn.drop.polygons(),
        warnings: icon
            .warnings(side)
            .into_iter()
            .map(|w| (w.at, w.says))
            .collect(),
    }
}

/// `board` in the middle of a picture of `size`.
fn draw(
    document: &Document,
    board: &Board,
    evaluator: &mut Evaluator,
    (width, height): (u32, u32),
    dark: bool,
) -> RenderFrame {
    let (width, height) = (f64::from(width), f64::from(height));
    let scale = (width / board.width.max(1e-6)).min(height / board.height.max(1e-6));
    let left = Vec2::new(width - board.width * scale, height - board.height * scale) / 2.0;
    let by = Affine::translate(left) * Affine::scale(scale);
    let mut out = RenderFrame::new();
    let mut meshes = Meshes::default();
    let color = |ink: &Ink| document.color(ink, dark);
    if board.ground.is_some() {
        let whole = kurbo::Shape::to_path(&Rect::new(0.0, 0.0, board.width, board.height), 0.1);
        let ground = estela_core::eval::Piece::new(0, whole, board.ground.duplicate());
        meshes.draw(&mut out, &Arc::new(vec![ground]), by, &color);
    }
    for pieces in evaluator.board(board) {
        meshes.draw(&mut out, &pieces, by, &color);
    }
    out
}

fn picture(
    order: Order,
    job: &Job,
    evaluator: &mut Evaluator,
    bodies: &mut HashMap<Id, (Arc<Board>, u64, Arc<Icon>)>,
) -> RenderFrame {
    let Job { document, board } = job;
    let (size, dark) = (order.size, order.dark);
    match order.what {
        What::Icon(_, weight, lit) => icon(order, job, evaluator, bodies, f64::from(weight), lit),
        What::Board(_) if board.icon => icon(order, job, evaluator, bodies, 400.0, true),
        What::Board(_) => draw(document, board, evaluator, size, dark),
        What::Pose(_, pose) => {
            let board = motion::posed(board, pose);
            draw(document, &board, evaluator, size, dark)
        }
        What::Node(_, node) => {
            let tolerance = Evaluator::tolerance(board);
            let found = find(&board.nodes, node);
            let area = found
                .map(|n| evaluator.node(n, tolerance))
                .and_then(|pieces| raster::reach(std::slice::from_ref(&pieces)));
            let (Some(found), Some(area)) = (found, area) else {
                return RenderFrame::new();
            };
            let mut small = Board::new(0, "", area.width().max(1e-3), area.height().max(1e-3));
            let mut moved = estela_core::doc::Node::clone(found);
            moved.shift(-area.origin().to_vec2());
            moved.hidden = false;
            small.nodes.push(Arc::new(moved));
            draw(document, &small, evaluator, size, dark)
        }
    }
}

fn icon(
    order: Order,
    job: &Job,
    evaluator: &mut Evaluator,
    bodies: &mut HashMap<Id, (Arc<Board>, u64, Arc<Icon>)>,
    weight: f64,
    lit: bool,
) -> RenderFrame {
    let Job { document, board } = job;
    let colors = colors(document);
    let known = bodies
        .get(&board.id)
        .filter(|(b, c, _)| Arc::ptr_eq(b, board) && *c == colors)
        .map(|(.., icon)| Arc::clone(icon));
    let icon = known.unwrap_or_else(|| {
        let icon = Arc::new(Icon::of(evaluator, board, &document.family));
        if bodies.len() > KEPT {
            bodies.clear();
        }
        bodies.insert(board.id, (Arc::clone(board), colors, Arc::clone(&icon)));
        icon
    });
    let ink = document.color(&Ink::Named("ink".into(), 255), order.dark);
    let light = document.color(&Ink::Named("azure".into(), 255), order.dark);
    let drawn = icon.at(weight);
    let scale = f64::from(order.size.0.min(order.size.1)) / board.width.max(1e-6);
    let mut out = RenderFrame::new();
    for (region, color) in [
        (&drawn.ink, ink),
        (&drawn.drop, if lit { light } else { ink }),
    ] {
        let path = Affine::scale(scale) * region.polygons();
        let mesh = mesh::fill(&path, Winding::NonZero, 0.05, Rect::ZERO);
        if !mesh.indices.is_empty() {
            out.push_fill(CanvasFill {
                mesh,
                color: mesh::linear(color),
                gradient: None,
                transform: Transform::IDENTITY,
                opacity: 1.0,
                dirty: true,
            });
        }
    }
    out
}
