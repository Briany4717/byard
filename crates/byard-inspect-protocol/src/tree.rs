//! The element tree on the wire (RFC-0077 §2, §3): files, view instances,
//! elements, and the operations that change them.
//!
//! Elements are named by a handle, a small integer the server gives each
//! element the first time it sends it and keeps for as long as the element
//! keeps its key (across frames and reloads), so a client that remembers a
//! handle follows the same element. Handle [`ROOT`] is the parent of the top
//! elements and is no element itself. Kinds and view names are indices into a
//! table of names the server only appends to during a session.
//!
//! [`Element`] and [`Op`] borrow their text where they can, so the server
//! writes a frame's changes straight from what it keeps (see
//! [`codec::write_ops`](crate::codec::write_ops)). What a client reads owns
//! its text: `Element<'static>`, `Op<'static>`.

use std::borrow::Cow;

use serde::de::{self, IgnoredAny, SeqAccess, Visitor};
use serde::ser::{SerializeSeq, SerializeTuple};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// The handle of the root, which is no element.
pub const ROOT: u32 = 0;

/// Where something is written: a file of the `files` table and a byte range
/// in it. `[file, start, end]` on the wire.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(from = "(u32, u32, u32)", into = "(u32, u32, u32)")]
pub struct Span {
    /// An index into the `files` table.
    pub file: u32,
    /// The first byte, in that file.
    pub start: u32,
    /// The byte after the last.
    pub end: u32,
}

impl From<(u32, u32, u32)> for Span {
    fn from((file, start, end): (u32, u32, u32)) -> Self {
        Self { file, start, end }
    }
}

impl From<Span> for (u32, u32, u32) {
    fn from(s: Span) -> Self {
        (s.file, s.start, s.end)
    }
}

/// Which side of a project a file belongs to.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Origin<'a> {
    /// The project. `"project"` on the wire. Its spans may be edited.
    Project,
    /// A package, by name. `"package:<name>"` on the wire. Shown, never
    /// edited.
    Package(Cow<'a, str>),
}

impl std::fmt::Display for Origin<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Project => f.write_str("project"),
            Self::Package(name) => write!(f, "package:{name}"),
        }
    }
}

impl Origin<'_> {
    /// Reads the wire form. Anything that is not `project` is a package, by
    /// what follows `package:` or by the whole text, so an origin a later
    /// version adds is at least never offered for editing.
    #[must_use]
    pub fn parse(text: &str) -> Origin<'static> {
        match text {
            "project" => Origin::Project,
            other => Origin::Package(Cow::Owned(
                other.strip_prefix("package:").unwrap_or(other).to_owned(),
            )),
        }
    }

    /// Whether a tool may offer the file's spans for editing.
    #[must_use]
    pub const fn is_editable(&self) -> bool {
        matches!(self, Self::Project)
    }

    /// The same origin, owning its name.
    #[must_use]
    pub fn into_owned(self) -> Origin<'static> {
        match self {
            Self::Project => Origin::Project,
            Self::Package(name) => Origin::Package(Cow::Owned(name.into_owned())),
        }
    }
}

/// One source file: `[path, origin]` on the wire.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Deserialize)]
#[serde(from = "(String, String)")]
pub struct FileEntry<'a> {
    /// The path, relative to the project root for a project file
    /// (`src/main.byd`), as the resolver names it for a package file
    /// (`material/src/button.byd`).
    pub path: Cow<'a, str>,
    /// The project's or a package's.
    pub origin: Origin<'a>,
}

impl From<(String, String)> for FileEntry<'_> {
    fn from((path, origin): (String, String)) -> Self {
        Self {
            path: Cow::Owned(path),
            origin: Origin::parse(&origin),
        }
    }
}

impl FileEntry<'_> {
    /// The same entry, owning what it borrowed.
    #[must_use]
    pub fn into_owned(self) -> FileEntry<'static> {
        FileEntry {
            path: Cow::Owned(self.path.into_owned()),
            origin: self.origin.into_owned(),
        }
    }
}

impl Serialize for FileEntry<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut t = serializer.serialize_tuple(2)?;
        t.serialize_element(self.path.as_ref())?;
        t.serialize_element(&format_args!("{}", self.origin))?;
        t.end()
    }
}

/// A view instance: `[id, parent, view, call]` on the wire.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(
    from = "(u32, u32, u32, Option<Span>)",
    into = "(u32, u32, u32, Option<Span>)"
)]
pub struct Instance {
    /// The instance's id, which elements name in their `inst`. Never `0`.
    pub id: u32,
    /// The instance whose body made the call, `0` for a call from the root
    /// view.
    pub parent: u32,
    /// The view's name, an index into the names table.
    pub view: u32,
    /// Where the call is written, when it is.
    pub call: Option<Span>,
}

impl From<(u32, u32, u32, Option<Span>)> for Instance {
    fn from((id, parent, view, call): (u32, u32, u32, Option<Span>)) -> Self {
        Self {
            id,
            parent,
            view,
            call,
        }
    }
}

impl From<Instance> for (u32, u32, u32, Option<Span>) {
    fn from(i: Instance) -> Self {
        (i.id, i.parent, i.view, i.call)
    }
}

/// Which row of a `for` an element is the root of: `[for, slot]` on the
/// wire, the `for` by where it is written.
///
/// A plain `for` names its rows by position, and a windowed list by the slot
/// a row is drawn in as it scrolls (RFC-0077 §2, "Keys"); `slot` is that
/// position, from 0. Since 1.1.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(from = "(Option<Span>, u32)", into = "(Option<Span>, u32)")]
pub struct Row {
    /// Where the `for` is written, when it is.
    pub of: Option<Span>,
    /// The row's position among the rows the `for` draws.
    pub slot: u32,
}

impl From<(Option<Span>, u32)> for Row {
    fn from((of, slot): (Option<Span>, u32)) -> Self {
        Self { of, slot }
    }
}

impl From<Row> for (Option<Span>, u32) {
    fn from(r: Row) -> Self {
        (r.of, r.slot)
    }
}

/// One drawn element: `[handle, parent, kind, inst, span, rect, text]` on the
/// wire, and `row` after them for the root of a `for` row (since 1.1).
#[derive(Clone, Debug, PartialEq)]
pub struct Element<'a> {
    /// The element's handle. Never [`ROOT`].
    pub handle: u32,
    /// Its parent's handle, [`ROOT`] for a top element.
    pub parent: u32,
    /// Its kind (`Column`, `Text`, a native view's name), an index into the
    /// names table.
    pub kind: u32,
    /// The view instance whose body it is written in, `0` for none.
    pub inst: u32,
    /// Where it is written, when it is.
    pub span: Option<Span>,
    /// `[x, y, width, height]` in logical pixels of the window, after
    /// transforms.
    pub rect: [f32; 4],
    /// The text it draws, empty for an element that draws none.
    pub text: Cow<'a, str>,
    /// The `for` row it is the root of, if it is one.
    pub row: Option<Row>,
}

impl Element<'_> {
    /// The same element, owning its text.
    #[must_use]
    pub fn into_owned(self) -> Element<'static> {
        Element {
            handle: self.handle,
            parent: self.parent,
            kind: self.kind,
            inst: self.inst,
            span: self.span,
            rect: self.rect,
            text: Cow::Owned(self.text.into_owned()),
            row: self.row,
        }
    }

    /// How many fields it is written with: the seven, and its row when it
    /// has one.
    const fn field_count(&self) -> usize {
        if self.row.is_some() { 8 } else { 7 }
    }

    fn serialize_fields<S: SerializeSeq>(&self, seq: &mut S) -> Result<(), S::Error> {
        seq.serialize_element(&self.handle)?;
        seq.serialize_element(&self.parent)?;
        seq.serialize_element(&self.kind)?;
        seq.serialize_element(&self.inst)?;
        seq.serialize_element(&self.span)?;
        seq.serialize_element(&self.rect)?;
        seq.serialize_element(self.text.as_ref())?;
        if let Some(row) = &self.row {
            seq.serialize_element(row)?;
        }
        Ok(())
    }
}

impl Serialize for Element<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.field_count()))?;
        self.serialize_fields(&mut seq)?;
        seq.end()
    }
}

impl<'de> Deserialize<'de> for Element<'_> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_seq(ElementVisitor)
    }
}

struct ElementVisitor;

impl<'de> Visitor<'de> for ElementVisitor {
    type Value = Element<'static>;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("an element: [handle, parent, kind, inst, span, rect, text]")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let element = element_fields(&mut seq, 0)?;
        // A newer minor may add fields at the end.
        while seq.next_element::<IgnoredAny>()?.is_some() {}
        Ok(element)
    }
}

/// Reads the fields of an element from `seq`, the first at position `at`
/// (`0` for an element, `1` inside an `add`): the seven, and the row when
/// it is there and not `null`.
fn element_fields<'de, A: SeqAccess<'de>>(
    seq: &mut A,
    at: usize,
) -> Result<Element<'static>, A::Error> {
    Ok(Element {
        handle: next(seq, at)?,
        parent: next(seq, at + 1)?,
        kind: next(seq, at + 2)?,
        inst: next(seq, at + 3)?,
        span: next(seq, at + 4)?,
        rect: next(seq, at + 5)?,
        text: Cow::Owned(next::<A, String>(seq, at + 6)?),
        row: seq.next_element::<Option<Row>>()?.flatten(),
    })
}

/// The whole tree, as a client reads it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Tree {
    /// The `watch` this answers, when it answers one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u64>,
    /// The frame it was recorded in.
    pub frame: u64,
    /// The size of the app's window, `[width, height]` in logical pixels.
    /// Since 1.1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<[f32; 2]>,
    /// The whole names table. Replaces the one the client had.
    pub names: Vec<String>,
    /// Every view instance. Replaces the ones the client had.
    pub instances: Vec<Instance>,
    /// Every element, a parent before its children and each parent's
    /// children in drawing order.
    pub elements: Vec<Element<'static>>,
}

/// What changed since the last `tree` or `ops`, as a client reads it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Ops {
    /// The frame they bring the client to.
    pub frame: u64,
    /// The window's new size, when it changed. Since 1.1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<[f32; 2]>,
    /// Names appended to the names table, in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub names: Vec<String>,
    /// When present, every view instance, replacing the ones the client had
    /// (the program was lowered again, or a view was called for the first
    /// time).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instances: Option<Vec<Instance>>,
    /// The changes, applied in order.
    pub ops: Vec<Op<'static>>,
}

impl Ops {
    /// Whether this changes nothing.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.window.is_none()
            && self.names.is_empty()
            && self.instances.is_none()
            && self.ops.is_empty()
    }
}

/// One change to the tree, an array whose first item names it.
///
/// The server sends a frame's operations in this order, and a client applies
/// them in the order they come:
///
/// 1. `remove`: the element leaves the tree. Only that element: a child that
///    is still drawn is moved by a `parent` below, and one that is not has
///    its own `remove`.
/// 2. `add`: a new element, appended to its parent's children. A parent is
///    added before its children.
/// 3. `parent`: an element moves to the end of another parent's children.
/// 4. `rect`, `text`, `span`, `inst`, `row`: a field of an element changed.
/// 5. `order`: a parent's children, in their new order, for a parent whose
///    children the operations before it do not already leave in order.
#[derive(Clone, Debug, PartialEq)]
pub enum Op<'a> {
    /// `["add", handle, parent, kind, inst, span, rect, text]`.
    Add(Element<'a>),
    /// `["remove", handle]`.
    Remove(u32),
    /// `["parent", handle, parent]`.
    Parent(u32, u32),
    /// `["rect", handle, [x, y, w, h]]`.
    Rect(u32, [f32; 4]),
    /// `["text", handle, text]`.
    Text(u32, Cow<'a, str>),
    /// `["span", handle, span]`.
    Span(u32, Option<Span>),
    /// `["inst", handle, inst]`.
    Inst(u32, u32),
    /// `["row", handle, row]`: the `for` row it is the root of, `null` for
    /// none. Since 1.1.
    Row(u32, Option<Row>),
    /// `["order", parent, [handles]]`.
    Order(u32, Cow<'a, [u32]>),
    /// An operation this version does not know, by name. A client keeps
    /// going: the next `tree` puts it right.
    Unknown(String),
}

impl Op<'_> {
    /// The operation's name.
    #[must_use]
    pub fn name(&self) -> &str {
        match self {
            Self::Add(_) => "add",
            Self::Remove(_) => "remove",
            Self::Parent(..) => "parent",
            Self::Rect(..) => "rect",
            Self::Text(..) => "text",
            Self::Span(..) => "span",
            Self::Inst(..) => "inst",
            Self::Row(..) => "row",
            Self::Order(..) => "order",
            Self::Unknown(name) => name,
        }
    }

    /// The same operation, owning what it borrowed.
    #[must_use]
    pub fn into_owned(self) -> Op<'static> {
        match self {
            Self::Add(e) => Op::Add(e.into_owned()),
            Self::Remove(h) => Op::Remove(h),
            Self::Parent(h, p) => Op::Parent(h, p),
            Self::Rect(h, r) => Op::Rect(h, r),
            Self::Text(h, t) => Op::Text(h, Cow::Owned(t.into_owned())),
            Self::Span(h, s) => Op::Span(h, s),
            Self::Inst(h, i) => Op::Inst(h, i),
            Self::Row(h, r) => Op::Row(h, r),
            Self::Order(p, hs) => Op::Order(p, Cow::Owned(hs.into_owned())),
            Self::Unknown(name) => Op::Unknown(name),
        }
    }
}

impl Serialize for Op<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let len = match self {
            Self::Add(e) => 1 + e.field_count(),
            Self::Remove(_) | Self::Unknown(_) => 2,
            _ => 3,
        };
        let mut seq = serializer.serialize_seq(Some(len))?;
        seq.serialize_element(self.name())?;
        match self {
            Self::Add(e) => e.serialize_fields(&mut seq)?,
            Self::Remove(h) => seq.serialize_element(h)?,
            Self::Parent(h, p) | Self::Inst(h, p) => {
                seq.serialize_element(h)?;
                seq.serialize_element(p)?;
            }
            Self::Rect(h, r) => {
                seq.serialize_element(h)?;
                seq.serialize_element(r)?;
            }
            Self::Text(h, t) => {
                seq.serialize_element(h)?;
                seq.serialize_element(t.as_ref())?;
            }
            Self::Span(h, s) => {
                seq.serialize_element(h)?;
                seq.serialize_element(s)?;
            }
            Self::Row(h, r) => {
                seq.serialize_element(h)?;
                seq.serialize_element(r)?;
            }
            Self::Order(p, hs) => {
                seq.serialize_element(p)?;
                seq.serialize_element(hs.as_ref())?;
            }
            Self::Unknown(_) => {}
        }
        seq.end()
    }
}

impl<'de> Deserialize<'de> for Op<'_> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_seq(OpVisitor)
    }
}

struct OpVisitor;

fn next<'de, A: SeqAccess<'de>, T: Deserialize<'de>>(
    seq: &mut A,
    at: usize,
) -> Result<T, A::Error> {
    seq.next_element()?
        .ok_or_else(|| de::Error::invalid_length(at, &"the fields of an operation"))
}

impl<'de> Visitor<'de> for OpVisitor {
    type Value = Op<'static>;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("an operation: an array whose first item names it")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let name: Cow<'de, str> = next(&mut seq, 0)?;
        let op = match name.as_ref() {
            "add" => Op::Add(element_fields(&mut seq, 1)?),
            "remove" => Op::Remove(next(&mut seq, 1)?),
            "parent" => Op::Parent(next(&mut seq, 1)?, next(&mut seq, 2)?),
            "rect" => Op::Rect(next(&mut seq, 1)?, next(&mut seq, 2)?),
            "text" => Op::Text(next(&mut seq, 1)?, Cow::Owned(next(&mut seq, 2)?)),
            "span" => Op::Span(next(&mut seq, 1)?, next(&mut seq, 2)?),
            "inst" => Op::Inst(next(&mut seq, 1)?, next(&mut seq, 2)?),
            "row" => Op::Row(next(&mut seq, 1)?, next(&mut seq, 2)?),
            "order" => Op::Order(
                next(&mut seq, 1)?,
                Cow::Owned(next::<A, Vec<u32>>(&mut seq, 2)?),
            ),
            _ => Op::Unknown(name.into_owned()),
        };
        // A newer minor may add fields at the end of an operation.
        while seq.next_element::<IgnoredAny>()?.is_some() {}
        Ok(op)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn element() -> Element<'static> {
        Element {
            handle: 64,
            parent: 17,
            kind: 3,
            inst: 4,
            span: Some(Span {
                file: 2,
                start: 1834,
                end: 1912,
            }),
            rect: [28.0, 120.5, 90.0, 18.0],
            text: Cow::Borrowed("Low"),
            row: None,
        }
    }

    #[test]
    fn a_row_root_carries_its_row_and_a_reader_of_1_0_skips_it() {
        let mut e = element();
        e.row = Some(Row {
            of: Some(Span {
                file: 2,
                start: 100,
                end: 140,
            }),
            slot: 3,
        });
        let json = serde_json::to_string(&e).unwrap();
        assert!(json.ends_with(r#","Low",[[2,100,140],3]]"#), "{json}");
        let back: Element<'static> = serde_json::from_str(&json).unwrap();
        assert_eq!(back, e);
        let add = serde_json::to_string(&Op::Add(e.clone())).unwrap();
        let back: Op<'static> = serde_json::from_str(&add).unwrap();
        assert_eq!(back, Op::Add(e));
        let moved = Op::Row(4, None);
        let json = serde_json::to_string(&moved).unwrap();
        assert_eq!(json, r#"["row",4,null]"#);
        assert_eq!(serde_json::from_str::<Op<'static>>(&json).unwrap(), moved);
    }

    #[test]
    fn an_element_is_an_array() {
        let json = serde_json::to_string(&element()).unwrap();
        assert_eq!(
            json,
            r#"[64,17,3,4,[2,1834,1912],[28.0,120.5,90.0,18.0],"Low"]"#
        );
        let back: Element<'static> = serde_json::from_str(&json).unwrap();
        assert_eq!(back, element());
    }

    #[test]
    fn every_operation_reads_back() {
        let ops = vec![
            Op::Add(element()),
            Op::Remove(9),
            Op::Parent(9, 2),
            Op::Rect(9, [1.0, 2.0, 3.0, 4.5]),
            Op::Text(9, "58 of 60".into()),
            Op::Span(9, None),
            Op::Inst(9, 3),
            Op::Order(0, vec![3, 2, 1].into()),
        ];
        let json = serde_json::to_string(&ops).unwrap();
        assert!(
            json.starts_with(r#"[["add",64,17,3,4,[2,1834,1912]"#),
            "{json}"
        );
        let back: Vec<Op<'static>> = serde_json::from_str(&json).unwrap();
        assert_eq!(back, ops);
    }

    #[test]
    fn an_operation_this_version_does_not_know_is_kept_by_name() {
        let back: Vec<Op<'static>> =
            serde_json::from_str(r#"[["glow",1,{"a":2}],["remove",4,"later field"]]"#).unwrap();
        assert_eq!(back, [Op::Unknown("glow".into()), Op::Remove(4)]);
    }

    #[test]
    fn an_operation_missing_a_field_does_not_read() {
        assert!(serde_json::from_str::<Op<'static>>(r#"["rect",4]"#).is_err());
        assert!(serde_json::from_str::<Op<'static>>("[]").is_err());
    }

    #[test]
    fn into_owned_keeps_what_it_borrowed() {
        let text = String::from("Low");
        let order = [3, 1];
        let borrowed = [
            Op::Text(1, Cow::Borrowed(text.as_str())),
            Op::Order(0, Cow::Borrowed(&order[..])),
        ];
        let owned: Vec<Op<'static>> = borrowed.iter().cloned().map(Op::into_owned).collect();
        assert_eq!(owned, borrowed);
    }

    #[test]
    fn a_file_names_its_origin() {
        let files = vec![
            FileEntry {
                path: "src/main.byd".into(),
                origin: Origin::Project,
            },
            FileEntry {
                path: "material/src/button.byd".into(),
                origin: Origin::Package("material".into()),
            },
        ];
        let json = serde_json::to_string(&files).unwrap();
        assert_eq!(
            json,
            r#"[["src/main.byd","project"],["material/src/button.byd","package:material"]]"#
        );
        let back: Vec<FileEntry<'static>> = serde_json::from_str(&json).unwrap();
        assert_eq!(back, files);
        assert!(back[0].origin.is_editable());
        assert!(!back[1].origin.is_editable());
    }

    #[test]
    fn an_origin_a_later_version_adds_is_never_editable() {
        assert_eq!(
            Origin::parse("generated"),
            Origin::Package("generated".into())
        );
    }

    #[test]
    fn ops_leave_out_what_did_not_change() {
        let ops = Ops {
            frame: 3,
            ops: vec![Op::Remove(1)],
            ..Ops::default()
        };
        assert_eq!(
            serde_json::to_string(&ops).unwrap(),
            r#"{"frame":3,"ops":[["remove",1]]}"#
        );
        assert!(!ops.is_empty());
        assert!(Ops::default().is_empty());
    }
}
