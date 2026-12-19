//! A client's copy of an app's tree, kept up to date from `tree` and `ops`
//! (RFC-0077 §3).
//!
//! Every client that shows the tree needs one, and each would otherwise
//! write it again: Glowjar, a test, a script. [`Mirror`] applies the
//! messages exactly as [`Op`] says a client must, and refuses a batch that
//! leaves the tree inconsistent (an element under a parent it does not have,
//! an `order` that is not a reordering), which is also what lets the server's
//! tests check every batch it sends.

use std::collections::{HashMap, HashSet};

use crate::tree::{Element, Instance, Op, Ops, ROOT, Tree};

/// Why a batch of operations could not be applied. The mirror is left as far
/// as the batch got; the next `tree` puts it right.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MirrorError {
    /// An operation names an element the tree does not have.
    UnknownElement {
        /// The operation's name.
        op: &'static str,
        /// The element.
        handle: u32,
    },
    /// An element was put under a parent the tree does not have.
    UnknownParent {
        /// The element.
        handle: u32,
        /// The parent it names.
        parent: u32,
    },
    /// An `add` names an element the tree already has, or the root.
    Duplicate {
        /// The element.
        handle: u32,
    },
    /// An `order` does not list exactly the children the parent has.
    NotAReordering {
        /// The parent.
        parent: u32,
    },
    /// A child of a removed element was neither moved nor removed.
    Orphan {
        /// The child.
        handle: u32,
    },
}

impl std::fmt::Display for MirrorError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownElement { op, handle } => {
                write!(
                    f,
                    "`{op}` names element {handle}, which the tree does not have"
                )
            }
            Self::UnknownParent { handle, parent } => write!(
                f,
                "element {handle} was put under {parent}, which the tree does not have"
            ),
            Self::Duplicate { handle } => {
                write!(
                    f,
                    "`add` names element {handle}, which the tree already has"
                )
            }
            Self::NotAReordering { parent } => write!(
                f,
                "`order` of {parent} does not list exactly the children it has"
            ),
            Self::Orphan { handle } => write!(
                f,
                "element {handle} was left under a parent that was removed"
            ),
        }
    }
}

impl std::error::Error for MirrorError {}

/// A client's copy of the tree.
#[derive(Clone, Debug, Default)]
pub struct Mirror {
    frame: u64,
    window: Option<[f32; 2]>,
    names: Vec<String>,
    instances: Vec<Instance>,
    elements: HashMap<u32, Element<'static>>,
    children: HashMap<u32, Vec<u32>>,
}

impl Mirror {
    /// An empty tree, before the first `tree`.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Replaces everything with a `tree` snapshot.
    ///
    /// # Errors
    ///
    /// [`MirrorError`] when the snapshot lists an element before its parent
    /// or names one twice.
    pub fn set_tree(&mut self, tree: Tree) -> Result<(), MirrorError> {
        self.frame = tree.frame;
        self.window = tree.window;
        self.names = tree.names;
        self.instances = tree.instances;
        self.elements.clear();
        self.children.clear();
        for element in tree.elements {
            self.add(element)?;
        }
        Ok(())
    }

    /// Applies one `ops` message.
    ///
    /// # Errors
    ///
    /// [`MirrorError`] when an operation does not fit the tree, or the batch
    /// leaves a child under a removed parent.
    pub fn apply(&mut self, ops: Ops) -> Result<(), MirrorError> {
        self.frame = ops.frame;
        if ops.window.is_some() {
            self.window = ops.window;
        }
        self.names.extend(ops.names);
        if let Some(instances) = ops.instances {
            self.instances = instances;
        }
        let mut orphans = Vec::new();
        for op in ops.ops {
            self.apply_op(op, &mut orphans)?;
        }
        // A child of a removed element must have been moved or removed by
        // the same batch.
        for handle in orphans {
            if let Some(element) = self.elements.get(&handle)
                && element.parent != ROOT
                && !self.elements.contains_key(&element.parent)
            {
                return Err(MirrorError::Orphan { handle });
            }
        }
        Ok(())
    }

    fn apply_op(&mut self, op: Op<'static>, orphans: &mut Vec<u32>) -> Result<(), MirrorError> {
        match op {
            Op::Add(element) => self.add(element),
            Op::Remove(handle) => {
                let element = self
                    .elements
                    .remove(&handle)
                    .ok_or(MirrorError::UnknownElement {
                        op: "remove",
                        handle,
                    })?;
                self.detach(handle, element.parent);
                if let Some(kids) = self.children.remove(&handle) {
                    orphans.extend(kids);
                }
                Ok(())
            }
            Op::Parent(handle, parent) => {
                if parent != ROOT && !self.elements.contains_key(&parent) {
                    return Err(MirrorError::UnknownParent { handle, parent });
                }
                let element = self.element_mut("parent", handle)?;
                let from = std::mem::replace(&mut element.parent, parent);
                self.detach(handle, from);
                self.children.entry(parent).or_default().push(handle);
                Ok(())
            }
            Op::Rect(handle, rect) => {
                self.element_mut("rect", handle)?.rect = rect;
                Ok(())
            }
            Op::Text(handle, text) => {
                self.element_mut("text", handle)?.text = text;
                Ok(())
            }
            Op::Span(handle, span) => {
                self.element_mut("span", handle)?.span = span;
                Ok(())
            }
            Op::Inst(handle, inst) => {
                self.element_mut("inst", handle)?.inst = inst;
                Ok(())
            }
            Op::Row(handle, row) => {
                self.element_mut("row", handle)?.row = row;
                Ok(())
            }
            Op::Order(parent, order) => {
                let kids = self.children.entry(parent).or_default();
                let same = kids.len() == order.len() && {
                    let have: HashSet<u32> = kids.iter().copied().collect();
                    order.iter().all(|h| have.contains(h))
                        && order.iter().collect::<HashSet<_>>().len() == order.len()
                };
                if !same {
                    return Err(MirrorError::NotAReordering { parent });
                }
                kids.clear();
                kids.extend_from_slice(&order);
                Ok(())
            }
            // The next `tree` brings what this version cannot read.
            Op::Unknown(_) => Ok(()),
        }
    }

    fn add(&mut self, element: Element<'static>) -> Result<(), MirrorError> {
        let (handle, parent) = (element.handle, element.parent);
        if handle == ROOT || self.elements.contains_key(&handle) {
            return Err(MirrorError::Duplicate { handle });
        }
        if parent != ROOT && !self.elements.contains_key(&parent) {
            return Err(MirrorError::UnknownParent { handle, parent });
        }
        self.elements.insert(handle, element);
        self.children.entry(parent).or_default().push(handle);
        Ok(())
    }

    fn element_mut(
        &mut self,
        op: &'static str,
        handle: u32,
    ) -> Result<&mut Element<'static>, MirrorError> {
        self.elements
            .get_mut(&handle)
            .ok_or(MirrorError::UnknownElement { op, handle })
    }

    fn detach(&mut self, handle: u32, parent: u32) {
        if let Some(kids) = self.children.get_mut(&parent) {
            kids.retain(|&k| k != handle);
        }
    }

    /// The frame the tree was last brought to.
    #[must_use]
    pub const fn frame(&self) -> u64 {
        self.frame
    }

    /// The size of the app's window, `[width, height]` in logical pixels,
    /// once a server of 1.1 or later has said it.
    #[must_use]
    pub const fn window(&self) -> Option<[f32; 2]> {
        self.window
    }

    /// The names table.
    #[must_use]
    pub fn names(&self) -> &[String] {
        &self.names
    }

    /// The name at `index`.
    #[must_use]
    pub fn name(&self, index: u32) -> Option<&str> {
        self.names
            .get(usize::try_from(index).ok()?)
            .map(String::as_str)
    }

    /// Every view instance.
    #[must_use]
    pub fn instances(&self) -> &[Instance] {
        &self.instances
    }

    /// The instance `id`.
    #[must_use]
    pub fn instance(&self, id: u32) -> Option<&Instance> {
        self.instances.iter().find(|i| i.id == id)
    }

    /// The element `handle`.
    #[must_use]
    pub fn get(&self, handle: u32) -> Option<&Element<'static>> {
        self.elements.get(&handle)
    }

    /// The children of `handle` ([`ROOT`] for the top elements), in drawing
    /// order.
    #[must_use]
    pub fn children(&self, handle: u32) -> &[u32] {
        self.children.get(&handle).map_or(&[], Vec::as_slice)
    }

    /// How many elements the tree has.
    #[must_use]
    pub fn len(&self) -> usize {
        self.elements.len()
    }

    /// Whether the tree has no element.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.elements.is_empty()
    }

    /// Every element, a parent before its children and each parent's
    /// children in drawing order: the order of a `tree` snapshot.
    #[must_use]
    pub fn walk(&self) -> Walk<'_> {
        Walk {
            mirror: self,
            stack: self.children(ROOT).iter().rev().copied().collect(),
        }
    }
}

/// The elements of a [`Mirror`] in tree order, from [`Mirror::walk`].
#[derive(Debug)]
pub struct Walk<'m> {
    mirror: &'m Mirror,
    stack: Vec<u32>,
}

impl<'m> Iterator for Walk<'m> {
    type Item = &'m Element<'static>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let handle = self.stack.pop()?;
            self.stack
                .extend(self.mirror.children(handle).iter().rev().copied());
            if let Some(element) = self.mirror.get(handle) {
                return Some(element);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::borrow::Cow;

    fn el(handle: u32, parent: u32, text: &'static str) -> Element<'static> {
        Element {
            handle,
            parent,
            kind: 0,
            inst: 0,
            span: None,
            rect: [0.0; 4],
            text: Cow::Borrowed(text),
            row: None,
        }
    }

    fn tree(elements: Vec<Element<'static>>) -> Tree {
        Tree {
            frame: 1,
            names: vec!["Column".into()],
            elements,
            ..Tree::default()
        }
    }

    fn handles(m: &Mirror) -> Vec<u32> {
        m.walk().map(|e| e.handle).collect()
    }

    #[test]
    fn a_snapshot_is_walked_in_its_own_order() {
        let mut m = Mirror::new();
        m.set_tree(tree(vec![
            el(1, 0, ""),
            el(2, 1, "a"),
            el(3, 1, "b"),
            el(4, 0, ""),
        ]))
        .unwrap();
        assert_eq!(handles(&m), [1, 2, 3, 4]);
        assert_eq!(m.children(1), [2, 3]);
        assert_eq!(m.name(0), Some("Column"));
    }

    #[test]
    fn operations_change_the_tree_as_they_say() {
        let mut m = Mirror::new();
        m.set_tree(tree(vec![
            el(1, 0, ""),
            el(2, 1, "a"),
            el(3, 1, "b"),
            el(4, 0, ""),
        ]))
        .unwrap();
        assert_eq!(m.window(), None);
        let row = Some(crate::tree::Row { of: None, slot: 1 });
        m.apply(Ops {
            frame: 2,
            window: Some([640.0, 480.0]),
            names: vec!["Text".into()],
            instances: None,
            ops: vec![
                Op::Remove(1),
                Op::Add(el(5, 4, "c")),
                Op::Parent(2, 4),
                Op::Parent(3, 4),
                Op::Text(3, Cow::Borrowed("B")),
                Op::Row(3, row),
                Op::Order(4, vec![3, 5, 2].into()),
            ],
        })
        .unwrap();
        assert_eq!(handles(&m), [4, 3, 5, 2]);
        assert_eq!(m.get(3).and_then(|e| e.row), row);
        assert_eq!(m.window(), Some([640.0, 480.0]));
        assert_eq!(m.get(3).map(|e| e.text.as_ref()), Some("B"));
        assert_eq!(m.frame(), 2);
        assert_eq!(m.names(), ["Column", "Text"]);
        m.apply(Ops {
            frame: 3,
            ..Ops::default()
        })
        .unwrap();
        assert_eq!(m.window(), Some([640.0, 480.0]), "kept when not sent");
    }

    #[test]
    fn a_batch_that_leaves_an_orphan_is_refused() {
        let mut m = Mirror::new();
        m.set_tree(tree(vec![el(1, 0, ""), el(2, 1, "")])).unwrap();
        let err = m.apply(Ops {
            frame: 2,
            ops: vec![Op::Remove(1)],
            ..Ops::default()
        });
        assert_eq!(err, Err(MirrorError::Orphan { handle: 2 }));
    }

    #[test]
    fn an_order_must_be_a_reordering() {
        let mut m = Mirror::new();
        m.set_tree(tree(vec![el(1, 0, ""), el(2, 0, "")])).unwrap();
        let wrong = |order: Vec<u32>| Ops {
            frame: 2,
            ops: vec![Op::Order(0, order.into())],
            ..Ops::default()
        };
        assert_eq!(
            m.apply(wrong(vec![1])),
            Err(MirrorError::NotAReordering { parent: 0 })
        );
        assert_eq!(
            m.apply(wrong(vec![1, 1])),
            Err(MirrorError::NotAReordering { parent: 0 })
        );
        assert!(m.apply(wrong(vec![2, 1])).is_ok());
        assert_eq!(handles(&m), [2, 1]);
    }

    #[test]
    fn an_element_must_come_after_its_parent_and_only_once() {
        let mut m = Mirror::new();
        assert_eq!(
            m.set_tree(tree(vec![el(2, 1, "")])),
            Err(MirrorError::UnknownParent {
                handle: 2,
                parent: 1
            })
        );
        assert_eq!(
            m.set_tree(tree(vec![el(1, 0, ""), el(1, 0, "")])),
            Err(MirrorError::Duplicate { handle: 1 })
        );
        assert_eq!(
            m.apply(Ops {
                frame: 1,
                ops: vec![Op::Rect(9, [0.0; 4])],
                ..Ops::default()
            }),
            Err(MirrorError::UnknownElement {
                op: "rect",
                handle: 9
            })
        );
    }
}
