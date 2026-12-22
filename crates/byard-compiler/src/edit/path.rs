//! Naming a node of a file so that an edit made later can find it again: a
//! view, then the steps from its body down to the node.

use std::fmt;

use smallvec::SmallVec;

use crate::diagnostics::Span;
use crate::symbol::Symbol;

/// One step of a [`NodePath`].
///
/// A path starts in a view's body. [`Step::Child`] takes a member of the
/// block it is in; a step after it goes into a block of that member: another
/// `Child` into its usual block (an element's children, the body of a `for`,
/// a `route` or a `tab`, the first branch of a `when`), [`Step::Else`] into a
/// `when`'s `else` branch, [`Step::Arm`] into an arm of a `match`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Step {
    /// The member at this index of the block, counting every member
    /// (declarations and effects as well as elements).
    Child(u32),
    /// The `else` branch of the `when` the path is on.
    Else,
    /// The members of this arm of the `match` the path is on.
    Arm(u32),
}

/// Where a node is: a view, by name, and the steps from its body to the node.
///
/// A path that ends with [`Step::Child`] names a member; it also names that
/// member's usual block, where a block is wanted (an element's children). A
/// path with no steps names the view's body; one that ends with
/// [`Step::Else`] or [`Step::Arm`] names that branch.
///
/// A path stays valid while the members before it, and around its ancestors,
/// keep their places. It says nothing about the text, so a
/// [`NodeRef`] pairs it with the span the caller saw.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct NodePath {
    /// The view the node is in.
    pub view: Symbol,
    /// The steps from the view's body.
    pub steps: SmallVec<[Step; 6]>,
}

impl NodePath {
    /// The body of `view`.
    #[must_use]
    pub fn view(view: Symbol) -> Self {
        Self {
            view,
            steps: SmallVec::new(),
        }
    }

    /// This path with `step` after it.
    #[must_use]
    pub fn then(mut self, step: Step) -> Self {
        self.steps.push(step);
        self
    }

    /// The member at `index` of the block this path names.
    #[must_use]
    pub fn child(self, index: usize) -> Self {
        self.then(Step::Child(index_u32(index)))
    }

    /// For a path to a member: the block it is in, and its index there.
    /// `None` for a path that does not end with [`Step::Child`].
    #[must_use]
    pub fn parent(&self) -> Option<(Self, usize)> {
        let (last, rest) = self.steps.split_last()?;
        let Step::Child(index) = *last else {
            return None;
        };
        Some((
            Self {
                view: self.view.clone(),
                steps: rest.iter().copied().collect(),
            },
            index as usize,
        ))
    }

    /// Whether `self` is `other` or a node inside it.
    #[must_use]
    pub fn starts_with(&self, other: &Self) -> bool {
        self.view == other.view && self.steps.starts_with(&other.steps)
    }

    /// This path once the member `removed` names has been taken out of its
    /// block: a later sibling of it, or of an ancestor of this path, moves
    /// up one. `None` when this path is `removed` or inside it.
    #[must_use]
    pub fn after_removal(&self, removed: &Self) -> Option<Self> {
        if self.starts_with(removed) {
            return None;
        }
        Some(self.shifted(removed, |at, i| if i > at { i - 1 } else { i }))
    }

    /// This path once a member has been put at `inserted`: a sibling at that
    /// index or after it, or such a sibling of an ancestor, moves down one.
    #[must_use]
    pub fn after_insertion(&self, inserted: &Self) -> Self {
        self.shifted(inserted, |at, i| if i >= at { i + 1 } else { i })
    }

    /// Applies `shift` to the step of this path that is in the same block as
    /// `at`'s last step, when there is one.
    fn shifted(&self, at: &Self, shift: impl Fn(u32, u32) -> u32) -> Self {
        let mut out = self.clone();
        let Some((Step::Child(at_index), block)) = at.steps.split_last() else {
            return out;
        };
        if self.view != at.view || !self.steps.starts_with(block) {
            return out;
        }
        if let Some(Step::Child(i)) = out.steps.get_mut(block.len()) {
            *i = shift(*at_index, *i);
        }
        out
    }
}

/// An index as a path stores it. A block holds far fewer than `u32::MAX`
/// members (a file is at most 4 GiB, as its spans are), so this saturates
/// only for an index no block has, which then resolves to nothing.
pub(super) fn index_u32(index: usize) -> u32 {
    u32::try_from(index).unwrap_or(u32::MAX)
}

impl fmt::Display for NodePath {
    /// `Main/2/0`, `Main/1/else/0`, `Main/3/arm1/0`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.view.as_str())?;
        for step in &self.steps {
            match step {
                Step::Child(i) => write!(f, "/{i}")?,
                Step::Else => f.write_str("/else")?,
                Step::Arm(i) => write!(f, "/arm{i}")?,
            }
        }
        Ok(())
    }
}

/// A node as the caller saw it: where it is, what it is called and its span.
///
/// An edit checks the span against the file before it changes anything, and
/// refuses with [`EditError::Stale`](super::EditError::Stale) when the file
/// has changed under it, rather than editing whatever is at that path now.
/// [`Document::node`](super::Document::node) makes one for the file as it is.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct NodeRef {
    /// Where the node is.
    pub path: NodePath,
    /// What it is called: an element's name, a view's name for a view's body,
    /// or the keyword of a `when`, `for`, `match`, `route` or `tab`. Used to
    /// name the node in an error, and checked with the span.
    pub name: Symbol,
    /// The span the caller saw: the member's, or the view's for its body.
    pub span: Span,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(steps: &[Step]) -> NodePath {
        NodePath {
            view: Symbol::intern("Main"),
            steps: steps.iter().copied().collect(),
        }
    }

    #[test]
    fn a_removal_moves_later_siblings_and_their_insides_up() {
        let removed = path(&[Step::Child(1), Step::Child(2)]);
        assert_eq!(
            path(&[Step::Child(1), Step::Child(4), Step::Child(0)]).after_removal(&removed),
            Some(path(&[Step::Child(1), Step::Child(3), Step::Child(0)]))
        );
        assert_eq!(
            path(&[Step::Child(1), Step::Child(1)]).after_removal(&removed),
            Some(path(&[Step::Child(1), Step::Child(1)])),
            "an earlier sibling stays"
        );
        assert_eq!(
            path(&[Step::Child(2)]).after_removal(&removed),
            Some(path(&[Step::Child(2)])),
            "another block stays"
        );
        assert_eq!(removed.after_removal(&removed), None);
        assert_eq!(
            path(&[Step::Child(1), Step::Child(2), Step::Else]).after_removal(&removed),
            None
        );
    }

    #[test]
    fn an_insertion_moves_the_sibling_at_its_place_down() {
        let at = path(&[Step::Child(0), Step::Else, Step::Child(1)]);
        assert_eq!(
            path(&[Step::Child(0), Step::Else, Step::Child(1)]).after_insertion(&at),
            path(&[Step::Child(0), Step::Else, Step::Child(2)])
        );
        assert_eq!(
            path(&[Step::Child(0), Step::Child(1)]).after_insertion(&at),
            path(&[Step::Child(0), Step::Child(1)]),
            "the `when`'s first branch is another block"
        );
    }

    #[test]
    fn a_path_prints_as_its_steps() {
        let p = path(&[Step::Child(3), Step::Arm(1)])
            .child(0)
            .then(Step::Else);
        assert_eq!(p.to_string(), "Main/3/arm1/0/else");
        assert_eq!(p.parent(), None);
        assert_eq!(
            path(&[Step::Child(3), Step::Child(2)]).parent(),
            Some((path(&[Step::Child(3)]), 2))
        );
    }
}
