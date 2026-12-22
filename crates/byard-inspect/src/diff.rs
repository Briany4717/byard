//! What the server last sent of the tree, and how a new record changes it
//! (RFC-0077 §3, "Diffing on the server").
//!
//! The logic thread records the whole drawn tree on every recorded frame.
//! [`TreeState`] keeps the tree its clients were last brought to and turns the
//! next record into the operations that bring them to it, naming each element
//! by a handle it keeps for as long as the element keeps its key. The
//! operations are kept as handles into that state and written out from it,
//! so a frame's changes cost no copy of the text they carry, and a frame
//! that changes nothing allocates nothing once the state has its size.

use std::borrow::Cow;
use std::sync::Arc;

use byard_core::inspect::{self, Dictionary, FileSpan, FrameRecord, SourceOrigin};
use byard_inspect_protocol::codec::{self, EncodeError};
use byard_inspect_protocol::{Element, FileEntry, Instance, Op, Origin, ROOT, Row, Span};
use rustc_hash::FxHashMap;

/// An element's identity across records: its key and which occurrence of
/// that key it is in its record, so two elements whose paths hash alike
/// stay two.
type Identity = (u64, u32);

/// What the state knows of one element.
#[derive(Debug)]
struct Entry {
    identity: Identity,
    /// The record this element was last seen in.
    seen: u64,
    parent: u32,
    kind: u32,
    inst: u32,
    span: Option<Span>,
    rect: [f32; 4],
    text: String,
    row: Option<Row>,
}

impl Entry {
    fn element(&self, handle: u32) -> Element<'_> {
        Element {
            handle,
            parent: self.parent,
            kind: self.kind,
            inst: self.inst,
            span: self.span,
            rect: self.rect,
            text: Cow::Borrowed(&self.text),
            row: self.row,
        }
    }
}

/// One operation of the last frame, naming what the state holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pending {
    Remove(u32),
    Add(u32),
    Parent(u32),
    Rect(u32),
    Text(u32),
    Span(u32),
    Inst(u32),
    Row(u32),
    Order(u32),
}

/// The kind of an element whose kind index the dictionary does not have.
const UNNAMED: &str = "?";

/// The wire span of a span in the record, `None` where it names no file.
pub(crate) fn span(s: FileSpan) -> Option<Span> {
    (s.file != inspect::NO_FILE).then_some(Span {
        file: s.file,
        start: s.start,
        end: s.end,
    })
}

fn row(r: Option<inspect::RecordedRow>) -> Option<Row> {
    r.map(|r| Row {
        of: span(r.of),
        slot: r.slot,
    })
}

fn same_rect(a: [f32; 4], b: [f32; 4]) -> bool {
    a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits())
}

/// The tree as the server last brought its clients to it.
#[derive(Debug, Default)]
pub struct TreeState {
    /// How many records have been applied; stamps [`Entry::seen`].
    applied: u64,
    frame: u64,
    /// The window the last record was laid out for, and whether the last
    /// frame changed it.
    window: [f32; 2],
    window_changed: bool,
    next_handle: u32,
    handles: FxHashMap<Identity, u32>,
    entries: FxHashMap<u32, Entry>,
    /// Each parent's children, as a client that applied every operation so
    /// far has them.
    children: FxHashMap<u32, Vec<u32>>,
    /// The names table: element kinds and view names, only ever appended to.
    names: Vec<String>,
    /// Where the names the last frame appended start.
    new_names: usize,
    /// The dictionary the last record carried, and its names' indices in
    /// [`names`](Self::names).
    dictionary: Option<Arc<Dictionary>>,
    remap: Vec<u32>,
    files_changed: bool,
    instances: Vec<Instance>,
    instances_changed: bool,
    /// The last frame's operations, in the order they are sent.
    pending: Vec<Pending>,
    // Scratch, kept for its capacity.
    occurrences: FxHashMap<u64, u32>,
    uid_handles: FxHashMap<u32, u32>,
    index_of: FxHashMap<u32, usize>,
    /// Each element of the record's handle and identity, by position.
    slots: Vec<(u32, Identity)>,
    next_children: FxHashMap<u32, Vec<u32>>,
    stack: Vec<u32>,
    gone: Vec<u32>,
    adds: Vec<Pending>,
    moves: Vec<Pending>,
    updates: Vec<Pending>,
    parents: Vec<u32>,
    walk: Vec<u32>,
}

impl TreeState {
    /// An empty tree, as before the first record.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether a record has been applied since the state was made or reset.
    #[must_use]
    pub const fn has_frame(&self) -> bool {
        self.applied > 0
    }

    /// The frame the tree was last brought to.
    #[must_use]
    pub const fn frame(&self) -> u64 {
        self.frame
    }

    /// How many elements the tree has.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the tree has no element.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Forgets the tree and its handles: the next client starts over. The
    /// buffers keep their capacity.
    pub fn reset(&mut self) {
        self.applied = 0;
        self.frame = 0;
        self.window = [0.0; 2];
        self.window_changed = false;
        self.next_handle = 0;
        self.handles.clear();
        self.entries.clear();
        self.children.clear();
        self.names.clear();
        self.new_names = 0;
        self.dictionary = None;
        self.remap.clear();
        self.files_changed = false;
        self.instances.clear();
        self.instances_changed = false;
        self.pending.clear();
    }

    /// Whether the last frame changed anything a client is sent.
    #[must_use]
    pub fn has_changes(&self) -> bool {
        self.files_changed
            || self.window_changed
            || self.instances_changed
            || self.new_names < self.names.len()
            || !self.pending.is_empty()
    }

    /// Whether the last frame changed the file table.
    #[must_use]
    pub const fn files_changed(&self) -> bool {
        self.files_changed
    }

    /// Appends `name` to the names table unless it is there, and returns its
    /// index. The table holds the kinds and views of one program, tens of
    /// names, and is only searched when the dictionary changes.
    fn intern(&mut self, name: &str) -> u32 {
        let index = self
            .names
            .iter()
            .position(|n| n == name)
            .unwrap_or_else(|| {
                self.names.push(name.to_owned());
                self.names.len() - 1
            });
        u32::try_from(index).unwrap_or(u32::MAX)
    }

    fn kind(&mut self, index: u16) -> u32 {
        match self.remap.get(usize::from(index)) {
            Some(&id) => id,
            None => self.intern(UNNAMED),
        }
    }

    /// Takes in the dictionary `record` carries, when it is not the one the
    /// last record carried.
    fn take_dictionary(&mut self, record: &FrameRecord) {
        let Some(dict) = record.dictionary.as_ref() else {
            return;
        };
        if self
            .dictionary
            .as_ref()
            .is_some_and(|d| Arc::ptr_eq(d, dict))
        {
            return;
        }
        let mut remap = std::mem::take(&mut self.remap);
        remap.clear();
        for name in &dict.names {
            remap.push(self.intern(name));
        }
        self.remap = remap;
        if self
            .dictionary
            .as_ref()
            .is_none_or(|before| before.files != dict.files)
        {
            self.files_changed = true;
        }
        let instances: Vec<Instance> = dict
            .instances
            .iter()
            .zip(1u32..)
            .map(|(inst, id)| Instance {
                id,
                parent: inst.parent,
                view: self.remap.get(usize::from(inst.view)).copied().unwrap_or(0),
                call: span(inst.call),
            })
            .collect();
        if instances != self.instances {
            self.instances = instances;
            self.instances_changed = true;
        }
        self.dictionary = Some(Arc::clone(dict));
    }

    /// Brings the tree to `record`. What changed is then written by
    /// [`write_ops`](Self::write_ops) and [`write_files`](Self::write_files).
    pub fn apply(&mut self, record: &FrameRecord) {
        self.applied += 1;
        self.frame = record.frame;
        self.window_changed = !same_rect(
            [self.window[0], self.window[1], 0.0, 0.0],
            [record.viewport[0], record.viewport[1], 0.0, 0.0],
        );
        self.window = record.viewport;
        self.files_changed = false;
        self.instances_changed = false;
        self.new_names = self.names.len();
        self.pending.clear();
        self.take_dictionary(record);
        self.assign_handles(record);
        self.remove_gone();
        self.shape(record);
        self.walk_changes(record);
        self.reorder();
    }

    /// Gives each element of `record` the handle its identity had, or a new
    /// one.
    fn assign_handles(&mut self, record: &FrameRecord) {
        let stamp = self.applied;
        self.occurrences.clear();
        self.uid_handles.clear();
        self.slots.clear();
        for el in &record.elements {
            let n = self.occurrences.entry(el.key.0).or_insert(0);
            let identity = (el.key.0, *n);
            *n += 1;
            let kind = self.kind(el.kind);
            let known = self
                .handles
                .get(&identity)
                .copied()
                .filter(|h| self.entries.get(h).is_some_and(|e| e.kind == kind));
            let handle = if let Some(h) = known {
                if let Some(e) = self.entries.get_mut(&h) {
                    e.seen = stamp;
                }
                h
            } else {
                self.next_handle += 1;
                let h = self.next_handle;
                self.handles.insert(identity, h);
                h
            };
            self.uid_handles.insert(el.uid, handle);
            self.slots.push((handle, identity));
        }
    }

    /// Removes every element the record did not have.
    fn remove_gone(&mut self) {
        let stamp = self.applied;
        self.gone.clear();
        self.gone.extend(
            self.entries
                .iter()
                .filter(|(_, e)| e.seen != stamp)
                .map(|(&h, _)| h),
        );
        self.gone.sort_unstable();
        for &h in &self.gone {
            let Some(e) = self.entries.remove(&h) else {
                continue;
            };
            if self.handles.get(&e.identity) == Some(&h) {
                self.handles.remove(&e.identity);
            }
            if let Some(kids) = self.children.get_mut(&e.parent) {
                kids.retain(|&k| k != h);
            }
            // Its children that are still drawn are moved by a `parent`.
            if let Some(kids) = self.children.get_mut(&h) {
                kids.clear();
            }
            self.pending.push(Pending::Remove(h));
        }
    }

    /// The parent an element of the record has now.
    fn parent_of(&self, el: &inspect::RecordedElement, handle: u32) -> u32 {
        if el.parent == inspect::ROOT {
            return ROOT;
        }
        // An element is its own parent only in a broken record; it goes
        // under the root rather than make a cycle.
        self.uid_handles
            .get(&el.parent)
            .copied()
            .filter(|&p| p != handle)
            .unwrap_or(ROOT)
    }

    /// Each parent's children in the record, in drawing order.
    fn shape(&mut self, record: &FrameRecord) {
        for kids in self.next_children.values_mut() {
            kids.clear();
        }
        self.index_of.clear();
        for (i, (el, &(handle, _))) in record.elements.iter().zip(&self.slots).enumerate() {
            let parent = self.parent_of(el, handle);
            self.next_children.entry(parent).or_default().push(handle);
            self.index_of.insert(handle, i);
        }
    }

    /// Walks the record's tree from the root, so a parent is added before its
    /// children, and notes what is new, what moved and what changed.
    fn walk_changes(&mut self, record: &FrameRecord) {
        let stamp = self.applied;
        self.adds.clear();
        self.moves.clear();
        self.updates.clear();
        self.stack.clear();
        if let Some(top) = self.next_children.get(&ROOT) {
            self.stack.extend(top.iter().rev());
        }
        while let Some(handle) = self.stack.pop() {
            if let Some(kids) = self.next_children.get(&handle) {
                self.stack.extend(kids.iter().rev());
            }
            let Some(&i) = self.index_of.get(&handle) else {
                continue;
            };
            let el = &record.elements[i];
            let parent = self.parent_of(el, handle);
            let kind = self.kind(el.kind);
            let span = span(el.span);
            let row = row(el.row);
            let text = record.text_of(el);
            if let Some(e) = self.entries.get_mut(&handle) {
                if e.parent != parent {
                    let from = std::mem::replace(&mut e.parent, parent);
                    if let Some(kids) = self.children.get_mut(&from) {
                        kids.retain(|&k| k != handle);
                    }
                    // Appended to its new parent once every `add` is, as a
                    // client applies them.
                    self.moves.push(Pending::Parent(handle));
                }
                if !same_rect(e.rect, el.rect) {
                    e.rect = el.rect;
                    self.updates.push(Pending::Rect(handle));
                }
                if e.text != text {
                    e.text.clear();
                    e.text.push_str(text);
                    self.updates.push(Pending::Text(handle));
                }
                if e.span != span {
                    e.span = span;
                    self.updates.push(Pending::Span(handle));
                }
                if e.inst != el.inst {
                    e.inst = el.inst;
                    self.updates.push(Pending::Inst(handle));
                }
                if e.row != row {
                    e.row = row;
                    self.updates.push(Pending::Row(handle));
                }
            } else {
                self.entries.insert(
                    handle,
                    Entry {
                        identity: self.slots[i].1,
                        seen: stamp,
                        parent,
                        kind,
                        inst: el.inst,
                        span,
                        rect: el.rect,
                        text: text.to_owned(),
                        row,
                    },
                );
                self.children.entry(parent).or_default().push(handle);
                self.adds.push(Pending::Add(handle));
            }
        }
        for &moved in &self.moves {
            if let Pending::Parent(handle) = moved
                && let Some(e) = self.entries.get(&handle)
            {
                self.children.entry(e.parent).or_default().push(handle);
            }
        }
        self.pending.append(&mut self.adds);
        self.pending.append(&mut self.moves);
        self.pending.append(&mut self.updates);
    }

    /// Puts each parent's children in drawing order where the operations
    /// before leave them out of it, and drops the lists of parents that are
    /// gone.
    fn reorder(&mut self) {
        self.parents.clear();
        self.parents.extend(
            self.next_children
                .iter()
                .filter(|(_, kids)| !kids.is_empty())
                .map(|(&p, _)| p),
        );
        self.parents.sort_unstable();
        for &p in &self.parents {
            let Some(now) = self.next_children.get(&p) else {
                continue;
            };
            let have = self.children.entry(p).or_default();
            if have != now {
                have.clear();
                have.extend_from_slice(now);
                self.pending.push(Pending::Order(p));
            }
        }
        let entries = &self.entries;
        self.children
            .retain(|&p, kids| !kids.is_empty() && (p == ROOT || entries.contains_key(&p)));
        self.next_children
            .retain(|&p, _| p == ROOT || entries.contains_key(&p));
    }

    /// The operation `p` names, written from the state.
    fn op(&self, p: Pending) -> Option<Op<'_>> {
        let entry = |h: u32| self.entries.get(&h);
        Some(match p {
            Pending::Remove(h) => Op::Remove(h),
            Pending::Add(h) => Op::Add(entry(h)?.element(h)),
            Pending::Parent(h) => Op::Parent(h, entry(h)?.parent),
            Pending::Rect(h) => Op::Rect(h, entry(h)?.rect),
            Pending::Text(h) => Op::Text(h, Cow::Borrowed(&entry(h)?.text)),
            Pending::Span(h) => Op::Span(h, entry(h)?.span),
            Pending::Inst(h) => Op::Inst(h, entry(h)?.inst),
            Pending::Row(h) => Op::Row(h, entry(h)?.row),
            Pending::Order(parent) => Op::Order(
                parent,
                Cow::Borrowed(self.children.get(&parent).map_or(&[][..], Vec::as_slice)),
            ),
        })
    }

    /// Appends the `ops` message of the last frame to `out`. Writes nothing
    /// when the frame changed nothing.
    ///
    /// # Errors
    ///
    /// As [`codec::encode_line`].
    pub fn write_ops(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        if !self.has_changes() {
            return Ok(());
        }
        codec::write_ops(
            self.frame,
            self.window_changed.then_some(self.window),
            self.names[self.new_names..].iter().map(String::as_str),
            self.instances_changed.then_some(self.instances.as_slice()),
            self.pending.iter().filter_map(|&p| self.op(p)),
            out,
        )
    }

    /// Appends the `files` message to `out`.
    ///
    /// # Errors
    ///
    /// As [`codec::encode_line`].
    pub fn write_files(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        let files = self
            .dictionary
            .as_ref()
            .map_or(&[][..], |d| d.files.as_slice());
        codec::write_files(
            files.iter().map(|f| FileEntry {
                path: Cow::Borrowed(&f.path),
                origin: match &f.origin {
                    SourceOrigin::Project => Origin::Project,
                    SourceOrigin::Package(name) => Origin::Package(Cow::Borrowed(name)),
                },
            }),
            out,
        )
    }

    /// The `uid` the element `handle` had in the last record, which is what
    /// the app's logic thread knows it by.
    #[must_use]
    pub fn uid_of(&self, handle: u32) -> Option<u32> {
        self.uid_handles
            .iter()
            .find(|&(_, &h)| h == handle)
            .map(|(&uid, _)| uid)
    }

    /// The handle of the element whose `uid` was `uid` in the last record.
    #[must_use]
    pub fn handle_of(&self, uid: u32) -> Option<u32> {
        self.uid_handles.get(&uid).copied()
    }

    /// The rect the element `handle` was drawn at.
    #[must_use]
    pub fn rect_of(&self, handle: u32) -> Option<[f32; 4]> {
        self.entries.get(&handle).map(|e| e.rect)
    }

    /// The topmost element whose rect holds the point `(x, y)`: the last such
    /// element in drawing order, which is the order of the tree walked from
    /// the root, a parent before its children.
    #[must_use]
    pub fn topmost_at(&self, x: f32, y: f32) -> Option<u32> {
        let mut stack: Vec<u32> = self
            .children
            .get(&ROOT)
            .map(|top| top.iter().rev().copied().collect())
            .unwrap_or_default();
        let mut found = None;
        while let Some(handle) = stack.pop() {
            if let Some(kids) = self.children.get(&handle) {
                stack.extend(kids.iter().rev());
            }
            if let Some(e) = self.entries.get(&handle) {
                let [ex, ey, w, h] = e.rect;
                if w > 0.0 && h > 0.0 && x >= ex && y >= ey && x < ex + w && y < ey + h {
                    found = Some(handle);
                }
            }
        }
        found
    }

    /// Appends the whole tree, as a `tree` message answering the `watch`
    /// `id`, to `out`.
    ///
    /// # Errors
    ///
    /// As [`codec::encode_line`].
    pub fn write_tree(&mut self, id: Option<u64>, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        self.walk.clear();
        self.stack.clear();
        if let Some(top) = self.children.get(&ROOT) {
            self.stack.extend(top.iter().rev());
        }
        while let Some(handle) = self.stack.pop() {
            if let Some(kids) = self.children.get(&handle) {
                self.stack.extend(kids.iter().rev());
            }
            self.walk.push(handle);
        }
        let entries = &self.entries;
        codec::write_tree(
            id,
            self.frame,
            self.has_frame().then_some(self.window),
            self.names.iter().map(String::as_str),
            &self.instances,
            self.walk
                .iter()
                .filter_map(|&h| entries.get(&h).map(|e| e.element(h))),
            out,
        )
    }
}

#[cfg(test)]
mod tests {
    use byard_core::inspect::{ElementKey, RecordedElement, RecordedInstance, SourceFile, TextRef};
    use byard_inspect_protocol::{Incoming, Mirror, ServerMessage, decode_server};

    use super::*;

    /// One element of a test frame: its key, its parent's key (`0` at the
    /// root), its kind and its text.
    #[derive(Clone)]
    struct Node {
        key: u64,
        parent: u64,
        kind: u16,
        text: String,
        x: f32,
        row: Option<u32>,
    }

    fn node(key: u64, parent: u64, text: &str) -> Node {
        Node {
            key,
            parent,
            kind: u16::from(!text.is_empty()),
            text: text.to_owned(),
            x: 0.0,
            row: None,
        }
    }

    fn dictionary(generation: u64, names: &[&str]) -> Arc<Dictionary> {
        Arc::new(Dictionary {
            generation,
            files: vec![SourceFile {
                path: "src/main.byd".into(),
                origin: SourceOrigin::Project,
            }],
            names: names.iter().map(|&n| n.to_owned()).collect(),
            instances: vec![RecordedInstance {
                parent: 0,
                view: names
                    .iter()
                    .position(|&n| n == "Card")
                    .and_then(|i| u16::try_from(i).ok())
                    .unwrap(),
                call: FileSpan {
                    file: 0,
                    start: 1,
                    end: 5,
                },
            }],
        })
    }

    /// A record of `nodes`, which must list a parent before its children.
    /// Each element's uid is its position plus one, as a fresh lowering
    /// would give.
    fn record(frame: u64, dict: &Arc<Dictionary>, nodes: &[Node]) -> FrameRecord {
        let mut r = FrameRecord {
            frame,
            dictionary: Some(Arc::clone(dict)),
            ..FrameRecord::default()
        };
        for (i, n) in nodes.iter().enumerate() {
            let parent = nodes
                .iter()
                .position(|p| p.key == n.parent)
                .map_or(inspect::ROOT, |p| u32::try_from(p + 1).unwrap());
            let start = u32::try_from(r.text.len()).unwrap();
            r.text.push_str(&n.text);
            r.elements.push(RecordedElement {
                key: ElementKey(n.key),
                uid: u32::try_from(i + 1).unwrap(),
                parent,
                inst: 1,
                kind: n.kind,
                span: FileSpan {
                    file: 0,
                    start: 0,
                    end: 1,
                },
                rect: [n.x, 0.0, 10.0, 10.0],
                text: TextRef {
                    start,
                    len: u32::try_from(n.text.len()).unwrap(),
                },
                row: n.row.map(|slot| inspect::RecordedRow {
                    of: FileSpan {
                        file: 0,
                        start: 7,
                        end: 9,
                    },
                    slot,
                }),
            });
        }
        r
    }

    fn decode(line: &[u8]) -> ServerMessage {
        match decode_server(line).unwrap() {
            Incoming::Message(m) => m,
            Incoming::Unknown(t) => panic!("unknown {t}"),
        }
    }

    /// Applies `rec`, brings `mirror` up with the ops it writes, and checks
    /// the mirror against a fresh snapshot. Returns the ops message.
    fn step(
        state: &mut TreeState,
        mirror: &mut Mirror,
        rec: &FrameRecord,
    ) -> Option<ServerMessage> {
        state.apply(rec);
        let mut out = Vec::new();
        state.write_ops(&mut out).unwrap();
        let ops = (!out.is_empty()).then(|| decode(out.strip_suffix(b"\n").unwrap()));
        if let Some(ServerMessage::Ops(ops)) = ops.clone() {
            mirror.apply(ops).unwrap();
        }
        let mut snapshot = Vec::new();
        state.write_tree(None, &mut snapshot).unwrap();
        let ServerMessage::Tree(tree) = decode(snapshot.strip_suffix(b"\n").unwrap()) else {
            panic!("not a tree");
        };
        let mirrored: Vec<_> = mirror.walk().cloned().collect();
        assert_eq!(
            mirrored, tree.elements,
            "the ops bring a client to the snapshot"
        );
        assert_eq!(mirror.names(), tree.names);
        assert_eq!(mirror.instances(), tree.instances);
        assert_eq!(mirror.window(), tree.window);
        assert_eq!(state.len(), tree.elements.len());
        ops
    }

    fn start(state: &mut TreeState, rec: &FrameRecord) -> Mirror {
        state.apply(rec);
        let mut out = Vec::new();
        state.write_tree(Some(1), &mut out).unwrap();
        let ServerMessage::Tree(tree) = decode(out.strip_suffix(b"\n").unwrap()) else {
            panic!("not a tree");
        };
        assert_eq!(tree.id, Some(1));
        let mut mirror = Mirror::new();
        mirror.set_tree(tree).unwrap();
        mirror
    }

    #[test]
    fn the_first_tree_names_every_element_once_in_drawing_order() {
        let dict = dictionary(1, &["Column", "Text", "Card"]);
        let mut state = TreeState::new();
        let mirror = start(
            &mut state,
            &record(
                1,
                &dict,
                &[node(1, 0, ""), node(2, 1, "a"), node(3, 1, "b")],
            ),
        );
        let texts: Vec<&str> = mirror.walk().map(|e| e.text.as_ref()).collect();
        assert_eq!(texts, ["", "a", "b"]);
        assert_eq!(
            mirror.name(mirror.walk().nth(1).unwrap().kind),
            Some("Text")
        );
        assert_eq!(mirror.instances()[0].view, 2);
        assert!(state.files_changed());
    }

    #[test]
    fn a_frame_that_changes_nothing_writes_nothing() {
        let dict = dictionary(1, &["Column", "Text", "Card"]);
        let nodes = [node(1, 0, ""), node(2, 1, "a")];
        let mut state = TreeState::new();
        let mut mirror = start(&mut state, &record(1, &dict, &nodes));
        assert!(step(&mut state, &mut mirror, &record(2, &dict, &nodes)).is_none());
        assert!(!state.has_changes());
    }

    #[test]
    fn a_changed_text_and_rect_are_sent_alone() {
        let dict = dictionary(1, &["Column", "Text", "Card"]);
        let mut state = TreeState::new();
        let mut mirror = start(
            &mut state,
            &record(1, &dict, &[node(1, 0, ""), node(2, 1, "a")]),
        );
        let mut moved = node(1, 0, "");
        moved.x = 4.0;
        let Some(ServerMessage::Ops(ops)) = step(
            &mut state,
            &mut mirror,
            &record(2, &dict, &[moved, node(2, 1, "b")]),
        ) else {
            panic!("ops");
        };
        assert_eq!(
            ops.ops,
            [Op::Rect(1, [4.0, 0.0, 10.0, 10.0]), Op::Text(2, "b".into())]
        );
    }

    #[test]
    fn the_topmost_element_under_a_point_is_the_last_drawn() {
        let dict = dictionary(1, &["Column", "Text", "Card"]);
        let mut state = TreeState::new();
        let mut right = node(3, 1, "b");
        right.x = 20.0;
        state.apply(&record(1, &dict, &[node(1, 0, ""), node(2, 1, "a"), right]));
        // Every test element is 10 by 10 at its x.
        assert_eq!(state.topmost_at(5.0, 5.0), Some(2));
        assert_eq!(state.topmost_at(25.0, 5.0), Some(3));
        assert_eq!(state.topmost_at(15.0, 5.0), None);
        assert_eq!(state.uid_of(2), Some(2));
        assert_eq!(state.handle_of(3), Some(3));
        assert_eq!(state.rect_of(3), Some([20.0, 0.0, 10.0, 10.0]));
    }

    #[test]
    fn a_row_and_the_window_are_sent_when_they_change() {
        let dict = dictionary(1, &["Column", "Text", "Card"]);
        let mut state = TreeState::new();
        let mut first = record(1, &dict, &[node(1, 0, ""), node(2, 1, "a")]);
        first.viewport = [800.0, 600.0];
        let mut mirror = start(&mut state, &first);
        assert_eq!(mirror.window(), Some([800.0, 600.0]));
        let mut row = node(2, 1, "a");
        row.row = Some(3);
        let mut second = record(2, &dict, &[node(1, 0, ""), row]);
        second.viewport = [900.0, 600.0];
        let Some(ServerMessage::Ops(ops)) = step(&mut state, &mut mirror, &second) else {
            panic!("ops");
        };
        assert_eq!(ops.window, Some([900.0, 600.0]));
        let of = Some(Span {
            file: 0,
            start: 7,
            end: 9,
        });
        assert_eq!(ops.ops, [Op::Row(2, Some(Row { of, slot: 3 }))]);
        second.frame = 3;
        assert!(
            step(&mut state, &mut mirror, &second).is_none(),
            "the same window and row again send nothing"
        );
    }

    #[test]
    fn handles_follow_keys_not_positions() {
        let dict = dictionary(1, &["Column", "Text", "Card"]);
        let mut state = TreeState::new();
        let mut mirror = start(
            &mut state,
            &record(
                1,
                &dict,
                &[node(1, 0, ""), node(7, 1, "seven"), node(8, 1, "eight")],
            ),
        );
        let handle_of = |m: &Mirror, text: &str| m.walk().find(|e| e.text == text).unwrap().handle;
        let (seven, eight) = (handle_of(&mirror, "seven"), handle_of(&mirror, "eight"));
        let Some(ServerMessage::Ops(ops)) = step(
            &mut state,
            &mut mirror,
            &record(
                2,
                &dict,
                &[node(1, 0, ""), node(8, 1, "eight"), node(7, 1, "seven")],
            ),
        ) else {
            panic!("ops");
        };
        assert_eq!(ops.ops, [Op::Order(1, vec![eight, seven].into())]);
        assert_eq!(handle_of(&mirror, "seven"), seven);
    }

    #[test]
    fn a_removed_parent_takes_only_itself_and_its_kept_children_move() {
        let dict = dictionary(1, &["Column", "Text", "Card"]);
        let mut state = TreeState::new();
        let mut mirror = start(
            &mut state,
            &record(
                1,
                &dict,
                &[
                    node(1, 0, ""),
                    node(2, 1, ""),
                    node(3, 2, "x"),
                    node(4, 2, "y"),
                ],
            ),
        );
        let Some(ServerMessage::Ops(ops)) = step(
            &mut state,
            &mut mirror,
            &record(2, &dict, &[node(1, 0, ""), node(3, 1, "x")]),
        ) else {
            panic!("ops");
        };
        assert_eq!(ops.ops, [Op::Remove(2), Op::Remove(4), Op::Parent(3, 1)]);
    }

    #[test]
    fn a_new_dictionary_appends_only_new_names_and_sends_instances_when_they_change() {
        let first = dictionary(1, &["Column", "Text", "Card"]);
        let mut state = TreeState::new();
        let mut mirror = start(&mut state, &record(1, &first, &[node(1, 0, "")]));
        // A reload that keeps everything makes a new dictionary with the
        // same names: nothing is sent.
        let same = dictionary(2, &["Column", "Text", "Card"]);
        assert!(
            step(
                &mut state,
                &mut mirror,
                &record(2, &same, &[node(1, 0, "")])
            )
            .is_none()
        );
        let more = dictionary(3, &["Image", "Column", "Text", "Card"]);
        let mut image = node(5, 1, "");
        image.kind = 0;
        let Some(ServerMessage::Ops(ops)) = step(
            &mut state,
            &mut mirror,
            &record(3, &more, &[node(1, 0, ""), image]),
        ) else {
            panic!("ops");
        };
        assert_eq!(ops.names, ["Image"]);
        assert_eq!(ops.instances, None, "the instances did not change");
    }

    #[test]
    fn an_element_whose_kind_changes_is_a_new_element() {
        let dict = dictionary(1, &["Column", "Text", "Card"]);
        let mut state = TreeState::new();
        let mut mirror = start(&mut state, &record(1, &dict, &[node(1, 0, "")]));
        let mut as_text = node(1, 0, "");
        as_text.kind = 1;
        let Some(ServerMessage::Ops(ops)) =
            step(&mut state, &mut mirror, &record(2, &dict, &[as_text]))
        else {
            panic!("ops");
        };
        assert!(matches!(ops.ops.as_slice(), [Op::Remove(1), Op::Add(e)] if e.handle == 2));
    }

    #[test]
    fn two_elements_with_one_key_stay_two() {
        let dict = dictionary(1, &["Column", "Text", "Card"]);
        let mut state = TreeState::new();
        let mirror = start(
            &mut state,
            &record(
                1,
                &dict,
                &[node(1, 0, ""), node(9, 1, "a"), node(9, 1, "b")],
            ),
        );
        assert_eq!(mirror.len(), 3);
    }

    #[test]
    fn a_reset_starts_the_handles_over() {
        let dict = dictionary(1, &["Column", "Text", "Card"]);
        let mut state = TreeState::new();
        let _ = start(&mut state, &record(1, &dict, &[node(1, 0, "")]));
        state.reset();
        assert!(!state.has_frame());
        let mirror = start(&mut state, &record(2, &dict, &[node(1, 0, "")]));
        assert_eq!(mirror.walk().next().map(|e| e.handle), Some(1));
        assert_eq!(mirror.names(), ["Column", "Text", "Card"]);
    }

    /// A small deterministic generator, so the random test needs no crate.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        fn below(&mut self, n: usize) -> usize {
            usize::try_from(self.next() % u64::try_from(n).unwrap()).unwrap()
        }
    }

    /// Lists `nodes` with every parent before its children, keeping each
    /// parent's children in the order `nodes` gives them.
    fn in_tree_order(nodes: &[Node]) -> Vec<Node> {
        let mut out = Vec::new();
        let mut stack: Vec<u64> = nodes
            .iter()
            .filter(|n| n.parent == 0)
            .rev()
            .map(|n| n.key)
            .collect();
        while let Some(key) = stack.pop() {
            let Some(n) = nodes.iter().find(|n| n.key == key) else {
                continue;
            };
            out.push(n.clone());
            stack.extend(
                nodes
                    .iter()
                    .filter(|c| c.parent == key)
                    .rev()
                    .map(|c| c.key),
            );
        }
        out
    }

    #[test]
    fn random_edits_always_bring_a_client_to_the_snapshot() {
        let dict = dictionary(1, &["Column", "Text", "Card"]);
        for seed in 1..200u64 {
            let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
            let mut nodes: Vec<Node> = (1..=12)
                .map(|k| node(k, if k == 1 { 0 } else { 1 + (k % 3) }, ""))
                .collect();
            let mut next_key = 13;
            let mut state = TreeState::new();
            let mut mirror = start(&mut state, &record(0, &dict, &in_tree_order(&nodes)));
            for frame in 1..60 {
                for _ in 0..=rng.below(4) {
                    let at = rng.below(nodes.len());
                    match rng.below(6) {
                        0 => {
                            nodes.push(node(next_key, nodes[at].key, "new"));
                            next_key += 1;
                        }
                        1 if nodes.len() > 2 && nodes[at].key != 1 => {
                            let key = nodes.remove(at).key;
                            // Its children go up to the root's first child.
                            for n in &mut nodes {
                                if n.parent == key {
                                    n.parent = 1;
                                }
                            }
                        }
                        2 => {
                            let n = nodes.remove(at);
                            let to = rng.below(nodes.len() + 1);
                            nodes.insert(to, n);
                        }
                        3 => nodes[at].text = format!("t{}", rng.next() % 5),
                        4 => nodes[at].x = f32::from(u8::try_from(rng.next() % 50).unwrap()),
                        _ => {
                            let target = nodes[rng.below(nodes.len())].key;
                            let key = nodes[at].key;
                            // Never under itself or its own descendants.
                            let mut up = target;
                            let mut cycle = false;
                            while up != 0 {
                                if up == key {
                                    cycle = true;
                                    break;
                                }
                                up = nodes.iter().find(|n| n.key == up).map_or(0, |n| n.parent);
                            }
                            if !cycle && key != 1 {
                                nodes[at].parent = target;
                            }
                        }
                    }
                }
                step(
                    &mut state,
                    &mut mirror,
                    &record(frame, &dict, &in_tree_order(&nodes)),
                );
            }
        }
    }
}
