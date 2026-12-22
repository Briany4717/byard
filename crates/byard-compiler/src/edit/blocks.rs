//! Finding a node by its path in a parsed file, and where its block's braces
//! and members are in the text.

use super::layout::{Bracket, Extent, Kind, Layout};
use super::path::{NodePath, Step};
use crate::diagnostics::Span;
use crate::fmt::Edit;
use crate::parser::ParsedFile;
use crate::parser::ast::{AttrKind, ElementNode, Expr, Member, ViewDecl};
use crate::symbol::Symbol;

/// What owns a block of members.
#[derive(Clone, Copy, Debug)]
pub(super) enum Owner<'a> {
    /// A view: its body.
    View(&'a ViewDecl),
    /// A member: its usual block (an element's children, the body of a
    /// `for`, a `route`, a `tab`, the first branch of a `when`).
    Member(&'a Member),
    /// The `else` branch of this `when`.
    Else(&'a Member),
    /// This arm of this `match`.
    Arm(&'a Member, usize),
}

/// A block of members and what owns it.
#[derive(Clone, Copy, Debug)]
pub(super) struct Block<'a> {
    pub members: &'a [Member],
    pub owner: Owner<'a>,
}

impl<'a> Block<'a> {
    /// The owner's name, for errors and [`NodeRef`]s.
    pub(super) fn name(&self) -> Symbol {
        match self.owner {
            Owner::View(view) => view.name.clone(),
            Owner::Member(m) | Owner::Else(m) | Owner::Arm(m, _) => member_name(m),
        }
    }

    /// The owner's span: the view's, or the member's.
    pub(super) fn span(&self) -> Span {
        match self.owner {
            Owner::View(view) => view.span,
            Owner::Member(m) | Owner::Else(m) | Owner::Arm(m, _) => m.span(),
        }
    }

    /// The element that owns the block, when one does.
    pub(super) fn element(&self) -> Option<&'a ElementNode> {
        match self.owner {
            Owner::Member(Member::Element(element)) => Some(element),
            _ => None,
        }
    }
}

/// What a step of a path has reached.
enum Place<'a> {
    Block(Block<'a>),
    Member(&'a Member),
}

/// The view called `name`.
pub(super) fn view<'a>(file: &'a ParsedFile, name: &Symbol) -> Option<&'a ViewDecl> {
    file.views.iter().find(|v| v.name == *name)
}

fn walk<'a>(file: &'a ParsedFile, path: &NodePath) -> Option<Place<'a>> {
    let view = view(file, &path.view)?;
    let mut place = Place::Block(Block {
        members: &view.body,
        owner: Owner::View(view),
    });
    for step in &path.steps {
        place = match (step, place) {
            (Step::Child(i), Place::Block(block)) => Place::Member(block.members.get(*i as usize)?),
            (Step::Child(i), Place::Member(m)) => {
                Place::Member(usual_block(m)?.members.get(*i as usize)?)
            }
            (Step::Else, Place::Member(m @ Member::When { els: Some(els), .. })) => {
                Place::Block(Block {
                    members: els,
                    owner: Owner::Else(m),
                })
            }
            (Step::Arm(k), Place::Member(m @ Member::Match { arms, .. })) => Place::Block(Block {
                members: &arms.get(*k as usize)?.body,
                owner: Owner::Arm(m, *k as usize),
            }),
            _ => return None,
        };
    }
    Some(place)
}

/// The block a member holds its children in, when it has one.
fn usual_block(member: &Member) -> Option<Block<'_>> {
    let members = match member {
        Member::Element(element) => &element.children,
        Member::For { body, .. } | Member::Route { body, .. } => body,
        Member::When { then, .. } => then,
        _ => return None,
    };
    Some(Block {
        members,
        owner: Owner::Member(member),
    })
}

/// The member `path` names.
pub(super) fn member<'a>(file: &'a ParsedFile, path: &NodePath) -> Option<&'a Member> {
    match walk(file, path)? {
        Place::Member(m) => Some(m),
        Place::Block(_) => None,
    }
}

/// The block `path` names.
pub(super) fn block<'a>(file: &'a ParsedFile, path: &NodePath) -> Option<Block<'a>> {
    match walk(file, path)? {
        Place::Block(block) => Some(block),
        Place::Member(m) => usual_block(m),
    }
}

/// The name and span a [`NodeRef`] to what `path` names carries: the
/// member's, or for a block, its owner's.
pub(super) fn identity(file: &ParsedFile, path: &NodePath) -> Option<(Symbol, Span)> {
    Some(match walk(file, path)? {
        Place::Member(m) => (member_name(m), m.span()),
        Place::Block(block) => (block.name(), block.span()),
    })
}

/// What a step of a path has reached, to change it.
enum PlaceMut<'a> {
    Block(&'a mut Vec<Member>),
    Member(&'a mut Member),
}

fn walk_mut<'a>(file: &'a mut ParsedFile, path: &NodePath) -> Option<PlaceMut<'a>> {
    let view = file.views.iter_mut().find(|v| v.name == path.view)?;
    let mut place = PlaceMut::Block(&mut view.body);
    for step in &path.steps {
        place = match (step, place) {
            (Step::Child(i), PlaceMut::Block(members)) => {
                PlaceMut::Member(members.get_mut(*i as usize)?)
            }
            (Step::Child(i), PlaceMut::Member(m)) => {
                PlaceMut::Member(usual_block_mut(m)?.get_mut(*i as usize)?)
            }
            (Step::Else, PlaceMut::Member(Member::When { els: Some(els), .. })) => {
                PlaceMut::Block(els)
            }
            (Step::Arm(k), PlaceMut::Member(Member::Match { arms, .. })) => {
                PlaceMut::Block(&mut arms.get_mut(*k as usize)?.body)
            }
            _ => return None,
        };
    }
    Some(place)
}

fn usual_block_mut(member: &mut Member) -> Option<&mut Vec<Member>> {
    match member {
        Member::Element(element) => Some(&mut element.children),
        Member::For { body, .. } | Member::Route { body, .. } => Some(body),
        Member::When { then, .. } => Some(then),
        _ => None,
    }
}

/// The members of the block `path` names, to change them.
pub(super) fn block_mut<'a>(
    file: &'a mut ParsedFile,
    path: &NodePath,
) -> Option<&'a mut Vec<Member>> {
    match walk_mut(file, path)? {
        PlaceMut::Block(members) => Some(members),
        PlaceMut::Member(m) => usual_block_mut(m),
    }
}

/// The element `path` names, to change it.
pub(super) fn element_mut<'a>(
    file: &'a mut ParsedFile,
    path: &NodePath,
) -> Option<&'a mut ElementNode> {
    match walk_mut(file, path)? {
        PlaceMut::Member(Member::Element(element)) => Some(element),
        _ => None,
    }
}

/// What a member is called in a [`NodeRef`]: an element's name, else its
/// keyword.
pub(super) fn member_name(member: &Member) -> Symbol {
    let word = match member {
        Member::Element(element) => return element.name.clone(),
        Member::Var { .. } => "var",
        Member::Let { .. } => "let",
        Member::Fn { .. } => "fn",
        Member::Inject { .. } => "inject",
        Member::Provide { .. } => "provide",
        Member::Match { .. } => "match",
        Member::For { .. } => "for",
        Member::When { .. } => "when",
        Member::Route { kind, .. } => kind.as_str(),
        Member::Lifecycle { .. }
        | Member::Measure { .. }
        | Member::Change { .. }
        | Member::MemoryPressure { .. } => "on",
        Member::Timer { every, .. } => {
            if *every {
                "every"
            } else {
                "after"
            }
        }
        Member::Shortcut { .. } => "shortcut",
        Member::Style { .. } => "style",
        Member::Expr(_) => "expression",
    };
    Symbol::intern(word)
}

/// Every member of `file`, depth first, by path: what a canvas lists, and
/// what the round-trip tests walk.
pub(super) fn all_members(file: &ParsedFile) -> Vec<NodePath> {
    fn block_paths(member: &Member, path: &NodePath, out: &mut Vec<NodePath>) {
        let visit = |members: &[Member], block: NodePath, out: &mut Vec<NodePath>| {
            for (i, m) in members.iter().enumerate() {
                let p = block.clone().child(i);
                out.push(p.clone());
                block_paths(m, &p, out);
            }
        };
        match member {
            Member::Element(element) => visit(&element.children, path.clone(), out),
            Member::For { body, .. } | Member::Route { body, .. } => {
                visit(body, path.clone(), out);
            }
            Member::When { then, els, .. } => {
                visit(then, path.clone(), out);
                if let Some(els) = els {
                    visit(els, path.clone().then(Step::Else), out);
                }
            }
            Member::Match { arms, .. } => {
                for (k, arm) in arms.iter().enumerate() {
                    let arm_path = path.clone().then(Step::Arm(super::path::index_u32(k)));
                    visit(&arm.body, arm_path, out);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    for view in &file.views {
        let root = NodePath::view(view.name.clone());
        for (i, m) in view.body.iter().enumerate() {
            let p = root.clone().child(i);
            out.push(p.clone());
            block_paths(m, &p, &mut out);
        }
    }
    out
}

/// How a block is delimited in the text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Opening {
    /// `{ … }`: where its inside starts (after the `{`, or after a route's
    /// `|params|`) and where its `}` is.
    Braced { inner_start: usize, close: usize },
    /// One member with no braces around it.
    Unbraced,
    /// An element with no `{ }`; it would go at `at`.
    Absent { at: usize },
}

/// A block as text: its braces and the extents of what is in it, members and
/// an element's `on <state>` blocks, in order.
#[derive(Clone, Debug)]
pub(super) struct BlockText {
    pub opening: Opening,
    /// Where the block's head starts: the owner, or for a `match` arm its
    /// `{`. Members go one indent deeper than the line it is on.
    pub head: usize,
    pub items: Vec<Extent>,
    /// For each member, its index in `items`.
    pub members: Vec<usize>,
}

impl BlockText {
    pub(super) fn new(layout: &Layout, block: &Block<'_>) -> Option<Self> {
        let opening = opening(layout, block)?;
        let mut items: Vec<(Extent, Option<usize>)> = Vec::with_capacity(block.members.len());
        for (i, m) in block.members.iter().enumerate() {
            let span = m.span();
            items.push((
                layout.extent(span.start as usize, span.end as usize)?,
                Some(i),
            ));
        }
        if let Some(element) = block.element() {
            for span in state_blocks(element) {
                items.push((layout.extent(span.start as usize, span.end as usize)?, None));
            }
        }
        items.sort_by_key(|(e, _)| e.start);
        let mut members = vec![0; block.members.len()];
        for (at, (_, member)) in items.iter().enumerate() {
            if let Some(slot) = member.and_then(|m| members.get_mut(m)) {
                *slot = at;
            }
        }
        let head = match (block.owner, opening) {
            (Owner::Arm(..), Opening::Braced { inner_start, .. }) => inner_start.saturating_sub(1),
            _ => block.span().start as usize,
        };
        Some(Self {
            opening,
            head,
            items: items.into_iter().map(|(e, _)| e).collect(),
            members,
        })
    }

    /// The extent of member `i`.
    pub(super) fn member(&self, i: usize) -> Option<Extent> {
        self.items.get(*self.members.get(i)?).copied()
    }

    /// The text around the place before member `i` (or at the end, for `i`
    /// the number of members).
    pub(super) fn slot(&self, i: usize) -> Option<Slot> {
        let Opening::Braced { inner_start, close } = self.opening else {
            return None;
        };
        let next_item = match self.members.get(i) {
            Some(&at) => Some(at),
            None if i == self.members.len() => None,
            None => return None,
        };
        let prev_item = match next_item {
            Some(at) => at.checked_sub(1),
            None => self.items.len().checked_sub(1),
        };
        let prev = prev_item.and_then(|at| self.items.get(at));
        let next = next_item.and_then(|at| self.items.get(at));
        Some(Slot {
            inner_start,
            prev_end: prev.map_or(inner_start, |e| e.end),
            prev_comment: prev.is_some_and(Extent::ends_in_comment),
            opener: prev.is_none(),
            next_start: next.map_or(close, |e| e.start),
            closer: next.is_none(),
        })
    }

    /// The text around member `i`: the slot it fills.
    pub(super) fn around(&self, i: usize) -> Option<Slot> {
        let Opening::Braced { inner_start, close } = self.opening else {
            return None;
        };
        let at = *self.members.get(i)?;
        let prev = at.checked_sub(1).and_then(|p| self.items.get(p));
        let next = self.items.get(at + 1);
        Some(Slot {
            inner_start,
            prev_end: prev.map_or(inner_start, |e| e.end),
            prev_comment: prev.is_some_and(Extent::ends_in_comment),
            opener: prev.is_none(),
            next_start: next.map_or(close, |e| e.start),
            closer: next.is_none(),
        })
    }

    /// This block once `edit` is made on the text: an item inside the bytes
    /// it replaces goes, and everything after them moves by the difference.
    pub(super) fn after(&self, edit: &Edit) -> Self {
        let (from, to) = (edit.start, edit.end);
        let shift = |at: usize| {
            if at >= to {
                at - (to - from) + edit.text.len()
            } else {
                at
            }
        };
        let mut items = Vec::with_capacity(self.items.len());
        let mut members = Vec::with_capacity(self.members.len());
        let mut renumber = vec![None; self.items.len()];
        for (at, item) in self.items.iter().enumerate() {
            if item.start >= from && item.end <= to {
                continue;
            }
            renumber[at] = Some(items.len());
            items.push(Extent {
                start: shift(item.start),
                end: shift(item.end),
                token_end: shift(item.token_end),
            });
        }
        for &at in &self.members {
            if let Some(Some(new)) = renumber.get(at) {
                members.push(*new);
            }
        }
        let opening = match self.opening {
            Opening::Braced { inner_start, close } => Opening::Braced {
                inner_start: shift(inner_start),
                close: shift(close),
            },
            Opening::Absent { at } => Opening::Absent { at: shift(at) },
            Opening::Unbraced => Opening::Unbraced,
        };
        Self {
            opening,
            head: shift(self.head),
            items,
            members,
        }
    }
}

/// The text around a place in a block, as offsets.
#[derive(Clone, Copy, Debug)]
pub(super) struct Slot {
    /// Where the inside of the `{` starts.
    pub inner_start: usize,
    /// Where what is before the place ends: the item before, its comment
    /// included, or the inside of the `{`.
    pub prev_end: usize,
    /// Whether the item before ends with a comment.
    pub prev_comment: bool,
    /// Whether what is before is the `{`.
    pub opener: bool,
    /// Where what is after the place starts: the item after, its comments
    /// included, or the `}`.
    pub next_start: usize,
    /// Whether what is after is the `}`.
    pub closer: bool,
}

/// The spans of the `on <state>` blocks written in an element's body.
fn state_blocks(element: &ElementNode) -> impl Iterator<Item = Span> + '_ {
    let written = element.spans.attrs;
    element
        .attrs
        .iter()
        .filter(move |a| written.is_none_or(|w| a.span.start < w.start || a.span.end > w.end))
        .filter_map(|a| match &a.kind {
            AttrKind::Spread {
                value: Expr::StyleValue { states, .. },
            } => Some(states.iter().map(|s| s.span)),
            _ => None,
        })
        .flatten()
}

/// Whether the element's body has `on <state>` blocks.
pub(super) fn has_state_blocks(element: &ElementNode) -> bool {
    state_blocks(element).next().is_some()
}

/// Where a block's braces are.
fn opening(layout: &Layout, block: &Block<'_>) -> Option<Opening> {
    let open_after = |at: usize| layout.find_from(at, Kind::Open(Bracket::Brace));
    let braced = |open: usize| -> Option<Opening> {
        let close = layout.pair(open)?;
        Some(Opening::Braced {
            inner_start: layout.get(open)?.end,
            close: layout.get(close)?.start,
        })
    };
    match block.owner {
        Owner::View(view) => {
            let params = layout.find_from(view.span.start as usize, Kind::Open(Bracket::Paren))?;
            let open = layout.next_token(layout.pair(params)?)?;
            (layout.get(open)?.kind == Kind::Open(Bracket::Brace))
                .then_some(())
                .and_then(|()| braced(open))
        }
        Owner::Member(Member::Element(element)) => match element.spans.children {
            Some(children) => braced(layout.starting_at(children.start as usize)?),
            None => Some(Opening::Absent {
                at: children_place(layout, element)?,
            }),
        },
        Owner::Member(Member::For { iter, key, .. }) => {
            let after = key.as_ref().map_or(iter.span().end, |k| k.span().end);
            braced(open_after(after as usize)?)
        }
        Owner::Member(Member::Route { pattern_span, .. }) => {
            let open = open_after(pattern_span.end as usize)?;
            let Some(Opening::Braced { close, .. }) = braced(open) else {
                return None;
            };
            // `{|params| …}`: the inside starts after the second `|`.
            let first = layout.next_token(open)?;
            let inner_start = if layout.get(first)?.kind == Kind::Pipe {
                let second = layout.next_token(layout.next_token(first)?)?;
                layout.get(second)?.end
            } else {
                layout.get(open)?.end
            };
            Some(Opening::Braced { inner_start, close })
        }
        Owner::Member(Member::When { cond, .. }) => braced(open_after(cond.span().end as usize)?),
        Owner::Else(Member::When { cond, .. }) => {
            let then = open_after(cond.span().end as usize)?;
            let word = layout.next_token(layout.pair(then)?)?;
            let after = layout.next_token(word)?;
            if layout.get(after)?.kind == Kind::Open(Bracket::Brace) {
                braced(after)
            } else {
                Some(Opening::Unbraced)
            }
        }
        Owner::Arm(Member::Match { arms, .. }, k) => {
            let arm = arms.get(k)?;
            let arrow = layout.find_from(arm.pattern.span().end as usize, Kind::Arrow)?;
            let body = layout.next_token(arrow)?;
            if layout.get(body)?.kind == Kind::Open(Bracket::Brace) {
                braced(body)
            } else {
                Some(Opening::Unbraced)
            }
        }
        _ => None,
    }
}

/// Where an element with no `{ }` would have one: after its name, content,
/// attributes and `as` name, before its `=> action`.
fn children_place(layout: &Layout, element: &ElementNode) -> Option<usize> {
    let spans = element.spans;
    let mut at = spans.name.end;
    for part in [spans.content, spans.attrs].into_iter().flatten() {
        at = at.max(part.end);
    }
    let mut at = at as usize;
    if element.anchor_name.is_some() {
        let word = layout.token_from(at)?;
        let name = layout.next_token(word)?;
        at = layout.get(name)?.end;
    }
    Some(at)
}

/// Where an element with no `#[ ]` would have one: after its name and
/// content.
pub(super) fn attrs_place(element: &ElementNode) -> usize {
    let spans = element.spans;
    spans.content.map_or(spans.name.end, |c| c.end) as usize
}
