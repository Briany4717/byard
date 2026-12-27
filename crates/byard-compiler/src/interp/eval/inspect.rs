//! The interpreter's side of inspection (RFC-0077 §2, §3): where each element
//! is written, its structural key, and the record of a frame's elements.
//!
//! Two halves, each behind its own switch:
//!
//! - **At lowering**, once [`Interpreter::enable_inspect`] has been called,
//!   every element lowered gets an entry in a table keyed by its `uid`: its
//!   span, its kind and its [`ElementKey`]. The key is the hash of the
//!   element's structural path, which lowering builds as it goes down the
//!   tree ([`Inspect::path`]). Nothing here runs per frame, and with inspect
//!   not enabled each hook is one branch on a `bool`.
//! - **In the paint walk**, on a frame whose [`RenderFrame::inspect_wanted`]
//!   is set, each drawn element with an entry is appended to a
//!   [`FrameRecord`], with its rect after transforms and, for a `Text`, what
//!   it shows. The record is handed to the inspect server through the
//!   [`InspectChannel`] at the end of the frame. As with the accessibility
//!   tree (`access.rs`), the flag is read once per frame and every other hook
//!   starts with the plain `bool` it leaves behind.
//!
//! Nothing in [`RenderNode`] carries any of this but the `uid` each drawn
//! node has: the table and the record sit beside the tree.
//!
//! [`RenderFrame::inspect_wanted`]: byard_core::frame::RenderFrame::inspect_wanted

use std::hash::{Hash, Hasher};
use std::sync::Arc;

use byard_core::frame::{RenderFrame, Transform};
use byard_core::inspect::{
    Dictionary, ElementKey, FileSpan, FrameRecord, InspectChannel, NO_FILE, ROOT, RecordedElement,
    RecordedInstance, RecordedRow, SourceFile, SourceOrigin, TextRef,
};
use rustc_hash::FxHashMap;

use super::{Interpreter, RenderNode};
use crate::diagnostics::Span;
use crate::parser::ast::Member;
use crate::resolve::SourceMap;
use crate::symbol::Symbol;

/// What one step of a structural path is, mixed into the hash before the
/// step's own value so that two kinds of step never collide.
#[derive(Clone, Copy)]
#[repr(u64)]
pub(super) enum Step {
    /// The root view, by name.
    Root = 1,
    /// An element among its parent's members, by name and index.
    Element = 2,
    /// An element tagged `as name`, by its anchor instead of its index.
    Anchor = 3,
    /// Into the body of a user view, by the view's name.
    View = 4,
    /// The `then` branch of a `when`.
    Then = 5,
    /// The `else` branch of a `when`.
    Else = 6,
    /// A row of a plain `for`, by position.
    Row = 7,
    /// A row of a keyed `for`, by its key.
    KeyedRow = 8,
    /// A screen of a navigation container, by route and path.
    Route = 9,
    /// An element the interpreter made for one written (a button's label).
    Made = 10,
}

/// One step down a structural path.
pub(super) fn mix(path: u64, step: Step, value: u64) -> u64 {
    // FxHash's step, which is deterministic across runs and platforms: a key
    // must mean the same element in every process that computes it.
    const K: u64 = 0x517c_c1b7_2722_0a95;
    let h = (path.rotate_left(5) ^ step as u64).wrapping_mul(K);
    (h.rotate_left(5) ^ value).wrapping_mul(K)
}

/// The hash of a name, for a path step. FNV-1a, for the same reason.
fn name_hash(name: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in name.bytes() {
        h ^= u64::from(byte);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// The value a keyed `for` row contributes to its path: a stable hash of its
/// key.
pub(super) fn row_key<T: Hash>(key: &T) -> u64 {
    let mut hasher = rustc_hash::FxHasher::default();
    key.hash(&mut hasher);
    hasher.finish()
}

/// Whether a member takes a place among its parent's members for a path:
/// what draws, or decides what draws. A `let`, an effect or a handler added
/// above an element does not move it.
const fn is_structural(member: &Member) -> bool {
    matches!(
        member,
        Member::Element(_) | Member::When { .. } | Member::For { .. }
    )
}

/// What the table knows about one lowered element.
#[derive(Clone, Copy, Debug)]
struct Entry {
    key: u64,
    span: FileSpan,
    kind: u16,
    /// The `for` row it is the root of, if it is one.
    row: Option<RecordedRow>,
}

/// The inspect state of an interpreter (see the module docs).
#[derive(Default)]
pub(super) struct Inspect {
    /// Whether lowering fills the table. Set once, before the first lowering.
    pub(super) enabled: bool,
    /// Where finished records go.
    pub(super) channel: Option<Arc<InspectChannel>>,
    /// The structural path of what is being lowered now.
    pub(super) path: u64,
    /// The paths of the `when`, `for` and navigation pools, by pool index:
    /// their branches, rows and screens are lowered later, away from where
    /// they were written, and start from these.
    when_paths: Vec<u64>,
    for_paths: Vec<u64>,
    nav_paths: Vec<u64>,
    /// Where each `for` pool is written, by pool index, to name the rows its
    /// bodies are the roots of.
    for_spans: Vec<FileSpan>,
    /// Every lowered element, by `uid`.
    entries: FxHashMap<u32, Entry>,
    /// Element kinds and view names, interned.
    pub(super) names: Vec<String>,
    name_ids: FxHashMap<Symbol, u16>,
    /// The view instances, instance `n` at index `n - 1`.
    instances: Vec<RecordedInstance>,
    /// The program's files, and where each starts and ends in program-wide
    /// span space.
    files: Vec<SourceFile>,
    bounds: Vec<(u32, u32)>,
    /// What the last record referred to; `None` once lowering met something
    /// it does not hold, and made again at the next record.
    dictionary: Option<Arc<Dictionary>>,
    generation: u64,
    /// Whether the frame being painted is being recorded.
    pub(super) recording: bool,
    /// The record being filled.
    pub(super) record: FrameRecord,
    /// The `uid` of the recorded element the walk is inside.
    parent: u32,
    /// The index in the record of the element the walk is at.
    current: Option<usize>,
    /// Whether a tool watched at the last tick, to see one start watching.
    watched: bool,
    /// What the server asked for beyond the record (`inspect_service.rs`).
    pub(super) service: super::inspect_service::Service,
    /// Each view instance's bindings as lowering left them, by instance
    /// (`0` the root view), while inspect is enabled (RFC-0077 §5).
    pub(super) bindings: Vec<Vec<super::inspect_state::Bound>>,
    /// What clients watch of state and calls.
    pub(super) state: super::inspect_state::StateService,
    /// What a tool that watches telemetry has been told.
    pub(super) events: super::inspect_events::Told,
}

impl Inspect {
    /// The file span of a program-wide span.
    pub(super) fn locate(&self, span: Span) -> FileSpan {
        if self.bounds.is_empty() {
            return FileSpan {
                file: NO_FILE,
                start: span.start,
                end: span.end,
            };
        }
        // The files are laid out in order, so the one holding the span is
        // the last that starts at or before it.
        let after = self.bounds.partition_point(|(base, _)| *base <= span.start);
        let found = after
            .checked_sub(1)
            .and_then(|index| Some((index, self.bounds.get(index)?)))
            .filter(|(_, (_, end))| span.start <= *end);
        match found {
            Some((index, (base, _))) => FileSpan {
                file: u32::try_from(index).unwrap_or(NO_FILE),
                start: span.start - base,
                end: span.end.saturating_sub(*base),
            },
            None => FileSpan {
                file: NO_FILE,
                start: span.start,
                end: span.end,
            },
        }
    }

    /// The path of file `index` of the program, as a tool is told it.
    pub(super) fn file_path(&self, index: u32) -> Option<&str> {
        let file = self.files.get(usize::try_from(index).ok()?)?;
        Some(&file.path)
    }

    /// The index of `name` among the names, interned.
    fn name(&mut self, name: &Symbol) -> u16 {
        if let Some(&id) = self.name_ids.get(name) {
            return id;
        }
        let id = u16::try_from(self.names.len()).unwrap_or(u16::MAX);
        if id != u16::MAX {
            self.names.push(name.as_str().to_string());
            self.name_ids.insert(name.clone(), id);
            self.dictionary = None;
        }
        id
    }

    fn set_pool_path(paths: &mut Vec<u64>, pool: usize, path: u64) {
        if paths.len() <= pool {
            paths.resize(pool + 1, 0);
        }
        paths[pool] = path;
    }

    fn pool_path(paths: &[u64], pool: usize) -> u64 {
        paths.get(pool).copied().unwrap_or(0)
    }

    /// The element of the record the walk is at.
    fn current_mut(&mut self) -> Option<&mut RecordedElement> {
        let index = self.current?;
        self.record.elements.get_mut(index)
    }
}

/// The smallest rect holding `rect` under `transform`.
fn transformed_rect(transform: &Transform, rect: [f32; 4]) -> [f32; 4] {
    if transform.is_identity() {
        return rect;
    }
    let [x, y, w, h] = rect;
    let corners = [
        transform.apply_point([x, y]),
        transform.apply_point([x + w, y]),
        transform.apply_point([x, y + h]),
        transform.apply_point([x + w, y + h]),
    ];
    let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for [cx, cy] in corners {
        x0 = x0.min(cx);
        y0 = y0.min(cy);
        x1 = x1.max(cx);
        y1 = y1.max(cy);
    }
    [x0, y0, x1 - x0, y1 - y0]
}

impl RenderNode {
    /// The identity a drawn node carries, for the inspect table. `None` for
    /// the structural nodes and for a `Text` lowered while inspect was off.
    pub(super) const fn inspect_uid(&self) -> Option<u32> {
        match self {
            Self::Box { uid, .. }
            | Self::Overlay { uid, .. }
            | Self::Spacer { uid, .. }
            | Self::Image { uid, .. }
            | Self::Native { uid, .. }
            | Self::Platform { uid, .. }
            | Self::Vector { uid, .. }
            | Self::Canvas { uid, .. } => Some(*uid),
            Self::Text { uid, .. } => *uid,
            Self::When { .. }
            | Self::For { .. }
            | Self::Effect { .. }
            | Self::Owned(_)
            | Self::Nav { .. } => None,
        }
    }
}

impl Interpreter {
    /// Turns inspection on (RFC-0077): from now on lowering records where
    /// each element is written and what it is, and every frame whose
    /// [`RenderFrame::inspect_wanted`] is set records its elements and hands
    /// the record to `channel`.
    ///
    /// Call it before the program is first lowered: what was lowered before
    /// has no entry until it is lowered again (a reload does that).
    pub fn enable_inspect(&mut self, channel: Arc<InspectChannel>) {
        self.inspect.enabled = true;
        self.inspect.channel = Some(channel);
        // A tool that starts watching telemetry is told the faults told
        // before it did (RFC-0077 §6).
        self.faults.keep_told();
        self.inspect.dictionary = None;
    }

    /// Whether [`enable_inspect`](Self::enable_inspect) was called.
    #[must_use]
    pub const fn inspect_enabled(&self) -> bool {
        self.inspect.enabled
    }

    /// Tells inspection which files the program is made of, so every span is
    /// sent as a file and a byte range of it (RFC-0077 §2, "Files"). Call it
    /// before lowering, and again with the new map before a reload lowers the
    /// program again. Does nothing while inspection is not enabled.
    ///
    /// The resolver names a project file from the entry's directory;
    /// `project_dir` is that directory relative to the project root (`src`,
    /// or empty), put in front of those names so a tool finds each file from
    /// the root. A package file keeps the resolver's name for it.
    ///
    /// Elements lowered against an earlier map keep their file by path, so a
    /// reload that adds a file does not make them point at another one.
    pub fn set_inspect_sources(&mut self, map: &SourceMap, project_dir: &str) {
        if !self.inspect.enabled {
            return;
        }
        let files: Vec<SourceFile> = map
            .entries()
            .iter()
            .map(|e| {
                if e.is_project() {
                    SourceFile {
                        path: if project_dir.is_empty() {
                            e.file.clone()
                        } else {
                            format!("{project_dir}/{}", e.file)
                        },
                        origin: SourceOrigin::Project,
                    }
                } else {
                    SourceFile {
                        path: e.file.clone(),
                        origin: SourceOrigin::Package(e.package.clone()),
                    }
                }
            })
            .collect();
        let bounds = map
            .entries()
            .iter()
            .map(|e| {
                let len = u32::try_from(e.source.len()).unwrap_or(u32::MAX);
                (e.base, e.base.saturating_add(len))
            })
            .collect();
        if files != self.inspect.files {
            let moved: Vec<u32> = self
                .inspect
                .files
                .iter()
                .map(|old| {
                    files
                        .iter()
                        .position(|f| f.path == old.path)
                        .and_then(|i| u32::try_from(i).ok())
                        .unwrap_or(NO_FILE)
                })
                .collect();
            let remap = |span: &mut FileSpan| {
                if let Some(&to) = moved.get(span.file as usize) {
                    span.file = to;
                }
            };
            for entry in self.inspect.entries.values_mut() {
                remap(&mut entry.span);
            }
            for instance in &mut self.inspect.instances {
                remap(&mut instance.call);
            }
            self.inspect.files = files;
            self.inspect.dictionary = None;
        }
        self.inspect.bounds = bounds;
    }

    /// How many elements the inspect table describes, for tests.
    #[must_use]
    pub fn inspect_table_len(&self) -> usize {
        self.inspect.entries.len()
    }

    /// The bytes the inspect state holds for recording, for the budget tests:
    /// zero until a frame is first recorded.
    #[must_use]
    pub fn inspect_record_capacity(&self) -> usize {
        self.inspect.record.capacity()
    }

    // ── lowering ─────────────────────────────────────────────────────────

    /// Starts the paths of a tree being lowered from its root view.
    pub(super) fn inspect_begin_tree(&mut self, root: &Symbol) {
        if !self.inspect.enabled {
            return;
        }
        self.inspect.entries.clear();
        self.inspect.when_paths.clear();
        self.inspect.for_paths.clear();
        self.inspect.for_spans.clear();
        self.inspect.nav_paths.clear();
        self.inspect.path = mix(0, Step::Root, name_hash(root.as_str()));
    }

    /// The path of `member`, the `index`th structural member of the members
    /// being lowered, or `None` for a member that takes no place (or with
    /// inspect off). The caller sets it as the path while the member is
    /// lowered and puts the old one back after.
    pub(super) fn inspect_member_path(&self, member: &Member, index: u32) -> Option<u64> {
        if !self.inspect.enabled || !is_structural(member) {
            return None;
        }
        let path = self.inspect.path;
        Some(match member {
            Member::Element(el) => match &el.anchor_name {
                Some(anchor) => mix(path, Step::Anchor, name_hash(anchor.as_str())),
                None => mix(
                    mix(path, Step::Element, name_hash(el.name.as_str())),
                    Step::Element,
                    u64::from(index),
                ),
            },
            _ => mix(path, Step::Element, u64::from(index)),
        })
    }

    /// Whether `member` takes a place among its parent's members.
    pub(super) const fn inspect_counts(member: &Member) -> bool {
        is_structural(member)
    }

    /// Notes an element lowered with `uid`, written at `span` as `name`.
    pub(super) fn inspect_note(&mut self, uid: u32, name: &Symbol, span: Span) {
        if !self.inspect.enabled {
            return;
        }
        let kind = self.inspect.name(name);
        let entry = Entry {
            key: self.inspect.path,
            span: self.inspect.locate(span),
            kind,
            row: None,
        };
        self.inspect.entries.insert(uid, entry);
    }

    /// A `uid` for an element the interpreter makes beside one that was
    /// written (a button's label), noted as `name` at `span` one step below
    /// the current path. `None` with inspect off, which is what such an
    /// element carried before inspection existed.
    pub(super) fn inspect_made(&mut self, name: &str, span: Span) -> Option<u32> {
        if !self.inspect.enabled {
            return None;
        }
        let uid = self.fresh_elem_uid();
        let saved = self.inspect.path;
        self.inspect.path = mix(saved, Step::Made, name_hash(name));
        self.inspect_note(uid, &Symbol::intern(name), span);
        self.inspect.path = saved;
        Some(uid)
    }

    /// Notes the view instance `inst`, a call of `view` at `call` made from
    /// instance `parent`, and returns the path to lower its body with (the
    /// caller puts the old one back after). `None` with inspect off.
    pub(super) fn inspect_enter_instance(
        &mut self,
        inst: u32,
        parent: u32,
        view: &Symbol,
        call: Span,
    ) -> Option<u64> {
        if !self.inspect.enabled {
            return None;
        }
        let saved = self.inspect.path;
        let recorded = RecordedInstance {
            parent,
            view: self.inspect.name(view),
            call: self.inspect.locate(call),
        };
        if let Some(index) = inst.checked_sub(1).map(|i| i as usize) {
            if self.inspect.instances.len() <= index {
                self.inspect
                    .instances
                    .resize(index + 1, RecordedInstance::default());
            }
            if self.inspect.instances[index] != recorded {
                self.inspect.instances[index] = recorded;
                self.inspect.dictionary = None;
            }
        }
        self.inspect.path = mix(saved, Step::View, name_hash(view.as_str()));
        Some(saved)
    }

    /// Puts back the path saved by one of the `inspect_enter_*` calls.
    pub(super) fn inspect_restore(&mut self, saved: Option<u64>) {
        if let Some(path) = saved {
            self.inspect.path = path;
        }
    }

    /// Remembers the path a `when` pool was written at.
    pub(super) fn inspect_when_pool(&mut self, pool: usize) {
        if self.inspect.enabled {
            Inspect::set_pool_path(&mut self.inspect.when_paths, pool, self.inspect.path);
        }
    }

    /// Remembers the path a `for` pool was written at, and where (`span`).
    pub(super) fn inspect_for_pool(&mut self, pool: usize, span: Span) {
        if self.inspect.enabled {
            Inspect::set_pool_path(&mut self.inspect.for_paths, pool, self.inspect.path);
            let at = self.inspect.locate(span);
            let spans = &mut self.inspect.for_spans;
            if spans.len() <= pool {
                spans.resize(pool + 1, FileSpan::default());
            }
            spans[pool] = at;
        }
    }

    /// Notes the top nodes lowered for row `slot` of `for` pool `pool` as
    /// the roots of that row. A row whose top is a `when` or a nested `for`
    /// has no drawn root of its own, and its elements are not marked.
    pub(super) fn inspect_mark_row(&mut self, pool: usize, slot: usize, nodes: &[RenderNode]) {
        if !self.inspect.enabled {
            return;
        }
        let row = RecordedRow {
            of: self
                .inspect
                .for_spans
                .get(pool)
                .copied()
                .unwrap_or(FileSpan {
                    file: NO_FILE,
                    start: 0,
                    end: 0,
                }),
            slot: u32::try_from(slot).unwrap_or(u32::MAX),
        };
        for node in nodes {
            if let Some(entry) = node
                .inspect_uid()
                .and_then(|uid| self.inspect.entries.get_mut(&uid))
            {
                entry.row = Some(row);
            }
        }
    }

    /// Remembers the path a navigation pool was written at.
    pub(super) fn inspect_nav_pool(&mut self, pool: usize) {
        if self.inspect.enabled {
            Inspect::set_pool_path(&mut self.inspect.nav_paths, pool, self.inspect.path);
        }
    }

    /// Sets the path for lowering a branch of `when` pool `pool`, returning
    /// the one to put back.
    pub(super) fn inspect_enter_branch(&mut self, pool: usize, then: bool) -> Option<u64> {
        if !self.inspect.enabled {
            return None;
        }
        let saved = self.inspect.path;
        let base = Inspect::pool_path(&self.inspect.when_paths, pool);
        self.inspect.path = mix(base, if then { Step::Then } else { Step::Else }, 0);
        Some(saved)
    }

    /// Sets the path for lowering a row of `for` pool `pool`: `keyed` is the
    /// [`row_key`] of a keyed row, `None` for a plain row at `position`.
    pub(super) fn inspect_enter_row(
        &mut self,
        pool: usize,
        keyed: Option<u64>,
        position: usize,
    ) -> Option<u64> {
        if !self.inspect.enabled {
            return None;
        }
        let saved = self.inspect.path;
        let base = Inspect::pool_path(&self.inspect.for_paths, pool);
        self.inspect.path = match keyed {
            Some(key) => mix(base, Step::KeyedRow, key),
            None => mix(base, Step::Row, position as u64),
        };
        Some(saved)
    }

    /// Sets the path for lowering screen `route` of navigation pool `pool`,
    /// shown for `path`.
    pub(super) fn inspect_enter_route(
        &mut self,
        pool: usize,
        route: usize,
        path: &str,
    ) -> Option<u64> {
        if !self.inspect.enabled {
            return None;
        }
        let saved = self.inspect.path;
        let base = Inspect::pool_path(&self.inspect.nav_paths, pool);
        self.inspect.path = mix(
            mix(base, Step::Route, route as u64),
            Step::Route,
            name_hash(path),
        );
        Some(saved)
    }

    /// The [`row_key`] of a keyed row, or `None` with inspect off, which is
    /// what keeps a keyed `for` from hashing its keys for nothing.
    pub(super) fn inspect_row_key<T: Hash>(&self, key: &T) -> Option<u64> {
        self.inspect.enabled.then(|| row_key(key))
    }

    /// Forgets the entry of a node that is going away.
    pub(super) fn inspect_forget(&mut self, node: &RenderNode) {
        if self.inspect.enabled {
            if let Some(uid) = node.inspect_uid() {
                self.inspect.entries.remove(&uid);
            }
        }
    }

    // ── recording ────────────────────────────────────────────────────────

    /// Whether a tool started watching since the last call: a program with
    /// windows draws only what changed, and a tool that just attached needs
    /// one frame recorded whole. One relaxed load, and only with inspect
    /// enabled.
    pub(super) fn inspect_newly_watched(&mut self) -> bool {
        let Some(channel) = self.inspect.channel.as_ref() else {
            return false;
        };
        let watched = channel.is_active();
        let started = watched && !self.inspect.watched;
        self.inspect.watched = watched;
        started
    }

    /// Starts a frame's record if the frame asked for one and inspection is
    /// enabled.
    pub(super) fn inspect_begin(&mut self, frame: &RenderFrame) {
        if self.inspect.enabled {
            self.inspect_serve();
        }
        // A program with several windows records its main one: that is the
        // window a tool shows, and one record per tick keeps the server's
        // diff about one tree.
        self.inspect.recording = self.inspect.enabled
            && self.inspect.channel.is_some()
            && frame.inspect_wanted()
            && self.current_surface.is_main();
        if !self.inspect.recording {
            return;
        }
        self.inspect.record.clear();
        self.inspect.parent = ROOT;
        self.inspect.current = None;
    }

    /// Records `node` as the walk reaches it, with `rect` its laid-out rect
    /// under `inherited` (its ancestors' transforms), and makes it the parent
    /// of what the walk records inside it. Returns what
    /// [`inspect_leave`](Self::inspect_leave) puts back, `None` for a node
    /// with no entry.
    pub(super) fn inspect_enter(
        &mut self,
        node: &RenderNode,
        atlas_node: byard_core::atlas::layout::AtlasNodeId,
        rect: Option<[f32; 4]>,
        inherited: &Transform,
    ) -> Option<(u32, Option<usize>)> {
        let uid = node.inspect_uid()?;
        let entry = *self.inspect.entries.get(&uid)?;
        if !self.inspect.service.watched.is_empty() {
            self.inspect_gather(node, uid, entry.span, atlas_node);
        }
        let rect = rect.map_or([0.0; 4], |r| transformed_rect(inherited, r));
        let index = self.inspect.record.elements.len();
        self.inspect.record.elements.push(RecordedElement {
            key: ElementKey(entry.key),
            uid,
            parent: self.inspect.parent,
            inst: self.instances.view(node.inst()),
            kind: entry.kind,
            span: entry.span,
            rect,
            text: TextRef::default(),
            row: entry.row,
        });
        let saved = (self.inspect.parent, self.inspect.current);
        self.inspect.parent = uid;
        self.inspect.current = Some(index);
        Some(saved)
    }

    /// Ends what [`inspect_enter`](Self::inspect_enter) started.
    pub(super) fn inspect_leave(&mut self, saved: (u32, Option<usize>)) {
        (self.inspect.parent, self.inspect.current) = saved;
    }

    /// Makes the element the walk is at a child of the recorded element
    /// `uid` (an overlay's content, painted away from where it was written).
    /// Returns what to put back.
    pub(super) fn inspect_reparent(&mut self, uid: u32) -> Option<(u32, Option<usize>)> {
        if !self.inspect.recording || !self.inspect.entries.contains_key(&uid) {
            return None;
        }
        let saved = (self.inspect.parent, self.inspect.current);
        self.inspect.parent = uid;
        self.inspect.current = None;
        Some(saved)
    }

    /// Replaces the rect of the element the walk is at with `rect` under its
    /// full transform, its own included.
    pub(super) fn inspect_transform(&mut self, transform: &Transform, rect: [f32; 4]) {
        if !self.inspect.recording {
            return;
        }
        if let Some(element) = self.inspect.current_mut() {
            element.rect = transformed_rect(transform, rect);
        }
    }

    /// Records what the `Text` the walk is at shows.
    pub(super) fn inspect_text(&mut self, text: &str) {
        if !self.inspect.recording {
            return;
        }
        let record = &mut self.inspect.record;
        let start = u32::try_from(record.text.len()).unwrap_or(u32::MAX);
        let len = u32::try_from(text.len()).unwrap_or(0);
        let Some(element) = self
            .inspect
            .current
            .and_then(|i| record.elements.get_mut(i))
        else {
            return;
        };
        element.text = TextRef { start, len };
        record.text.push_str(text);
    }

    /// Finishes the frame's record, does what the server asked of the frame
    /// (`inspect_service.rs`), and hands the record over.
    pub(super) fn inspect_end(&mut self, frame: &mut RenderFrame) {
        if !self.inspect.recording {
            return;
        }
        let _owned = super::inspect_events::tool_scope();
        self.inspect_finish(frame);
        self.inspect.recording = false;
        let inspect = &mut self.inspect;
        let Some(channel) = inspect.channel.as_ref() else {
            return;
        };
        let dictionary = inspect.dictionary.get_or_insert_with(|| {
            inspect.generation += 1;
            Arc::new(Dictionary {
                generation: inspect.generation,
                files: inspect.files.clone(),
                names: inspect.names.clone(),
                instances: inspect.instances.clone(),
            })
        });
        let mut record = std::mem::take(&mut inspect.record);
        record.frame = self.frame_seq;
        record.viewport = [self.viewport.0, self.viewport.1];
        record.dictionary = Some(Arc::clone(dictionary));
        inspect.record = channel.publish(record);
        inspect.current = None;
        self.inspect.parent = ROOT;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_step_of_one_kind_never_equals_a_step_of_another() {
        let base = mix(0, Step::Root, name_hash("Main"));
        assert_ne!(mix(base, Step::Then, 0), mix(base, Step::Else, 0));
        assert_ne!(mix(base, Step::Row, 1), mix(base, Step::KeyedRow, 1));
        assert_ne!(mix(base, Step::Element, 0), mix(base, Step::Row, 0));
    }

    #[test]
    fn a_path_is_the_same_in_every_process() {
        // The constants pin the hash: a change to it changes every key a
        // tool has remembered, which has to be on purpose.
        assert_eq!(name_hash(""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(name_hash("a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(mix(0, Step::Root, 0), mix(0, Step::Root, 0));
    }

    #[test]
    fn a_rect_under_a_rotation_is_its_bounding_box() {
        let turned = Transform {
            rotate: std::f32::consts::FRAC_PI_2,
            origin: [0.0, 0.0],
            ..Transform::IDENTITY
        };
        let [x, y, w, h] = transformed_rect(&turned, [0.0, 0.0, 10.0, 4.0]);
        assert!(
            (w - 4.0).abs() < 1e-3 && (h - 10.0).abs() < 1e-3,
            "{x} {y} {w} {h}"
        );
    }
}
