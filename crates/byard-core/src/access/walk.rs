//! What a paint walk keeps while it builds the accessibility tree (RFC-0042):
//! which nodes and containers enclose it, whose name the text inside is, and
//! the label a control in a row takes from beside it.

use super::{
    AccessActions, AccessFlags, AccessId, AccessLive, AccessNode, AccessPosition, AccessRole,
    AccessTree,
};
use crate::frame::Rect;

/// A node with a role whose subtree is being walked.
struct Open {
    /// Its index in the tree's `nodes`.
    node: usize,
    /// Whether the text inside names it (a button).
    from_content: bool,
    /// The text found inside so far, joined with a space.
    text: String,
    /// Whether it raised [`Walk::scrolled`].
    scroller: bool,
}

/// A layout container whose subtree is being walked.
struct Container {
    /// Whether it is a `Row`, the only place a control is named by the label
    /// beside it.
    row: bool,
    /// How many nodes the tree held when the walk entered it.
    first: usize,
}

/// What [`Walk::enter`] opened, to close on the way out.
#[derive(Clone, Copy, Default)]
pub struct Scope {
    /// An `a11y_hidden` element was entered.
    hidden: bool,
    /// A layout container was entered.
    container: bool,
    /// A node with a role was entered.
    node: bool,
}

/// How an element with children is entered.
#[derive(Clone, Copy, Default)]
pub struct Enter {
    /// Whether it is a `Row`.
    pub row: bool,
    /// Whether it can be scrolled by a write, so what is inside can be asked
    /// to come into view.
    pub scroller: bool,
    /// Whether what is in it is told on its own, though its role is one that is
    /// named by the text inside: a screen under a tab.
    pub apart: bool,
}

/// The per-frame bookkeeping of a tree being built. Its `Vec`s stay empty, and
/// so unallocated, until a frame with a tree first pushes into them.
#[derive(Default)]
pub struct Walk {
    /// How many `a11y_hidden` elements enclose the walk right now; while it
    /// is above zero nothing is described.
    hidden: u32,
    /// How many enclosing scrollers can be scrolled by a write.
    scrolled: u32,
    /// The nodes with a role that enclose the walk, innermost last.
    open: Vec<Open>,
    /// The layout containers that enclose the walk, innermost last.
    containers: Vec<Container>,
    /// For each node of the tree, how many containers enclosed it, so the
    /// "label beside it" rule can tell a `Row`'s own children from those of a
    /// container nested inside it.
    owners: Vec<u32>,
}

impl Walk {
    /// Starts a frame's tree.
    pub fn begin(&mut self) {
        self.hidden = 0;
        self.scrolled = 0;
        self.open.clear();
        self.containers.clear();
        self.owners.clear();
    }

    /// How much room is kept from one frame to the next, in elements.
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.open.capacity() + self.containers.capacity() + self.owners.capacity()
    }

    /// Takes what is walked until [`unhide`](Self::unhide) out of the tree.
    pub fn hide(&mut self) {
        self.hidden += 1;
    }

    /// Ends a [`hide`](Self::hide).
    pub fn unhide(&mut self) {
        self.hidden = self.hidden.saturating_sub(1);
    }

    /// Whether what is walked now is hidden from a reader.
    #[must_use]
    pub fn is_hidden(&self) -> bool {
        self.hidden > 0
    }

    /// Enters an `a11y_hidden` element, until [`leave`](Self::leave).
    pub fn enter_hidden(&mut self) -> Scope {
        self.hide();
        Scope {
            hidden: true,
            ..Scope::default()
        }
    }

    /// A node with no value, state or action yet.
    #[must_use]
    pub fn leaf(
        &self,
        role: AccessRole,
        id: AccessId,
        name: Option<String>,
        bounds: Rect,
    ) -> AccessNode {
        AccessNode {
            id,
            parent: None,
            role,
            name,
            description: None,
            value: None,
            text: None,
            bounds,
            flags: AccessFlags::empty(),
            actions: if self.scrolled > 0 {
                AccessActions::SCROLL_INTO_VIEW
            } else {
                AccessActions::empty()
            },
            live: AccessLive::Off,
            described_by: None,
            position: AccessPosition::default(),
            foreign: None,
        }
    }

    /// Appends `node` to the tree under the innermost open node, and gives
    /// back its place.
    pub fn push(&mut self, tree: &mut AccessTree, mut node: AccessNode) -> usize {
        if node.parent.is_none() {
            node.parent = self.open.last().map(|o| tree.nodes[o.node].id);
        }
        tree.nodes.push(node);
        self.owners
            .push(u32::try_from(self.containers.len()).unwrap_or(u32::MAX));
        tree.nodes.len() - 1
    }

    /// Enters an element: the node it is, if it is one, and a container around
    /// the walk of its children.
    pub fn enter(
        &mut self,
        tree: Option<&mut AccessTree>,
        node: Option<AccessNode>,
        how: Enter,
    ) -> Scope {
        let first = tree.as_ref().map_or(0, |tree| tree.nodes.len());
        // The node belongs to the container outside it, so it is pushed
        // before this scope's own container is.
        let mut scope = Scope::default();
        if let (Some(node), Some(tree)) = (node, tree) {
            let from_content = !how.apart && node.role.names_from_content();
            let node = self.push(tree, node);
            self.scrolled += u32::from(how.scroller);
            self.open.push(Open {
                node,
                from_content,
                text: String::new(),
                scroller: how.scroller,
            });
            scope.node = true;
        }
        self.containers.push(Container {
            row: how.row,
            first,
        });
        scope.container = true;
        scope
    }

    /// Leaves what an `enter` opened.
    pub fn leave(&mut self, mut tree: Option<&mut AccessTree>, scope: Scope) {
        if scope.hidden {
            self.unhide();
            return;
        }
        if scope.node
            && let Some(open) = self.open.pop()
        {
            self.scrolled -= u32::from(open.scroller);
            if let Some(tree) = tree.as_deref_mut() {
                let node = &mut tree.nodes[open.node];
                if open.from_content && node.name.is_none() && !open.text.is_empty() {
                    node.name = Some(open.text);
                }
            }
        }
        if scope.container
            && let Some(container) = self.containers.pop()
            && container.row
            && let Some(tree) = tree
        {
            self.name_from_label_beside(tree, container.first);
        }
    }

    /// Takes `text` as a word of the name of the control it is inside of, and
    /// says whether it is inside one that is named so.
    pub fn takes_text(&mut self, text: &str) -> bool {
        let Some(open) = self.open.last_mut().filter(|open| open.from_content) else {
            return false;
        };
        if !open.text.is_empty() {
            open.text.push(' ');
        }
        open.text.push_str(text);
        true
    }

    /// The "label beside it" rule (RFC-0042 §3): a switch, checkbox or radio
    /// button nothing else names is named by the next `Text` in the same `Row`,
    /// and that `Text` is then part of its name and not a node of its own, as
    /// the text inside a button is. Left in, a reader would say it twice.
    ///
    /// Runs when the `Row` is left, over the nodes it held: those it owns
    /// itself, not the ones in containers nested inside it.
    fn name_from_label_beside(&mut self, tree: &mut AccessTree, first: usize) {
        // This `Row`'s container has just been popped.
        let depth = u32::try_from(self.containers.len() + 1).unwrap_or(u32::MAX);
        let owners = &mut self.owners;
        let mut consumed: Vec<usize> = Vec::new();
        for i in first..tree.nodes.len() {
            let wants = matches!(
                tree.nodes[i].role,
                AccessRole::Switch | AccessRole::CheckBox | AccessRole::RadioButton
            ) && tree.nodes[i].name.is_none()
                && owners.get(i) == Some(&depth);
            if !wants {
                continue;
            }
            let label = (i + 1..tree.nodes.len()).find(|&j| {
                owners.get(j) == Some(&depth) && tree.nodes[j].role == AccessRole::Label
            });
            if let Some(j) = label {
                // The label goes, unless two controls are named by it.
                let name = tree.nodes[j].name.as_deref().map(str::to_owned);
                tree.nodes[i].name = name;
                consumed.push(j);
            }
        }
        // Back to front, so each removal leaves the indices still to come.
        // Nothing else holds an index past `first`: the nodes open around the
        // walk were pushed before this `Row`, and a `Label` has no children.
        consumed.sort_unstable();
        consumed.dedup();
        for j in consumed.into_iter().rev() {
            tree.nodes.remove(j);
            owners.remove(j);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(walk: &Walk, role: AccessRole, id: u32, name: Option<&str>) -> AccessNode {
        let bounds = Rect::new(0.0, 0.0, 10.0, 10.0);
        walk.leaf(role, AccessId(id), name.map(str::to_owned), bounds)
    }

    #[test]
    fn a_screen_under_a_tab_is_told_on_its_own() {
        for apart in [false, true] {
            let mut tree = AccessTree::default();
            let mut walk = Walk::default();
            walk.begin();
            let tab = walk.leaf(AccessRole::Tab, AccessId(1), None, Rect::default());
            let how = Enter {
                apart,
                ..Enter::default()
            };
            let scope = walk.enter(Some(&mut tree), Some(tab), how);
            assert_eq!(walk.takes_text("Welcome"), !apart);
            walk.leave(Some(&mut tree), scope);
            assert_eq!(tree.nodes[0].name.is_none(), apart);
        }
    }

    #[test]
    fn a_button_is_named_by_the_text_inside_it() {
        let (mut walk, mut tree) = (Walk::default(), AccessTree::default());
        let button = node(&walk, AccessRole::Button, 1, None);
        let scope = walk.enter(Some(&mut tree), Some(button), Enter::default());
        assert!(walk.takes_text("Buy") && walk.takes_text("now"));
        walk.leave(Some(&mut tree), scope);
        assert_eq!(tree.nodes[0].name.as_deref(), Some("Buy now"));
        assert!(!walk.takes_text("outside"));
    }

    #[test]
    fn a_switch_in_a_row_takes_the_label_beside_it() {
        let (mut walk, mut tree) = (Walk::default(), AccessTree::default());
        let row = Enter {
            row: true,
            ..Enter::default()
        };
        let scope = walk.enter(Some(&mut tree), None, row);
        for (role, id, name) in [
            (AccessRole::Switch, 1, None),
            (AccessRole::Label, 2, Some("Wi-Fi")),
        ] {
            let leaf = node(&walk, role, id, name);
            walk.push(&mut tree, leaf);
        }
        walk.leave(Some(&mut tree), scope);
        assert_eq!(tree.nodes.len(), 1);
        assert_eq!(tree.nodes[0].name.as_deref(), Some("Wi-Fi"));
    }

    #[test]
    fn what_is_in_a_scroller_can_be_brought_into_view() {
        let (mut walk, mut tree) = (Walk::default(), AccessTree::default());
        let view = node(&walk, AccessRole::ScrollView, 1, None);
        let how = Enter {
            scroller: true,
            ..Enter::default()
        };
        let scope = walk.enter(Some(&mut tree), Some(view), how);
        let inside = node(&walk, AccessRole::Label, 2, Some("row"));
        assert_eq!(inside.actions, AccessActions::SCROLL_INTO_VIEW);
        walk.push(&mut tree, inside);
        walk.leave(Some(&mut tree), scope);
        assert_eq!(tree.nodes[1].parent, Some(AccessId(1)));
        assert!(node(&walk, AccessRole::Label, 3, None).actions.is_empty());
    }
}
