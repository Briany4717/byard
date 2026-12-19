//! Planning a [`Change`]: checking it against the file, working out the text
//! to write, the program that text must parse to, and the inverse.

use super::blocks::{self, Block, BlockText, Opening};
use super::change::{Change, Placement, WrapLayout, Wrapper};
use super::compose::Stages;
use super::error::{EditError, UnwrapBlocker, WrapBlocker};
use super::layout::{Extent, Layout, Lines};
use super::members::Placed;
use super::path::{NodePath, NodeRef};
use super::{attrs, members, snippet};
use crate::diagnostics::Span;
use crate::fmt::{Edit, INDENT};
use crate::parser::ParsedFile;
use crate::parser::ast::{ElementNode, Member};
use crate::symbol::Symbol;

/// What an edit reads: the source, its parse and its layout.
pub(super) struct Ctx<'s, 'a> {
    pub text: &'s str,
    pub file: &'a ParsedFile,
    pub layout: &'a Layout,
}

/// Changes the parse of the source into the program the edited text must
/// parse to; `None` when the tree is not as the plan expects (a bug).
pub(super) type Expect = Box<dyn FnOnce(&mut ParsedFile) -> Option<()>>;

/// A planned edit.
pub(super) struct Plan<'s> {
    /// The text, stage by stage, and the ranges to format.
    pub stages: Stages<'s>,
    /// The program the edited text must be.
    pub expect: Expect,
    /// The inverse, its nodes named by path only; [`settle`] fills in their
    /// names and spans from the edited file.
    pub inverse: Change,
}

/// A [`NodeRef`] whose name and span [`settle`] fills in.
pub(super) fn pending(path: NodePath) -> NodeRef {
    NodeRef {
        path,
        name: Symbol::intern(""),
        span: Span::new(0, 0),
    }
}

fn stale(node: &NodeRef) -> EditError {
    EditError::Stale {
        node: node.name.clone(),
        path: node.path.clone(),
    }
}

pub(super) fn broke(node: &NodeRef) -> EditError {
    EditError::Broke {
        node: node.name.clone(),
        path: node.path.clone(),
    }
}

fn wrong_kind(node: &NodeRef, expected: &'static str) -> EditError {
    EditError::WrongKind {
        node: node.name.clone(),
        path: node.path.clone(),
        expected,
    }
}

impl<'s, 'a> Ctx<'s, 'a> {
    /// The member `node` names, when it is still where the caller saw it.
    pub(super) fn member(&self, node: &NodeRef) -> Result<&'a Member, EditError> {
        let Some((name, span)) = blocks::identity(self.file, &node.path) else {
            return Err(stale(node));
        };
        if name != node.name || span != node.span {
            return Err(stale(node));
        }
        blocks::member(self.file, &node.path).ok_or_else(|| wrong_kind(node, "a member"))
    }

    /// The element `node` names.
    pub(super) fn element(&self, node: &NodeRef) -> Result<&'a ElementNode, EditError> {
        match self.member(node)? {
            Member::Element(element) => Ok(element),
            _ => Err(wrong_kind(node, "an element")),
        }
    }

    /// The block `node` names.
    fn block(&self, node: &NodeRef) -> Result<Block<'a>, EditError> {
        let Some((name, span)) = blocks::identity(self.file, &node.path) else {
            return Err(stale(node));
        };
        if name != node.name || span != node.span {
            return Err(stale(node));
        }
        blocks::block(self.file, &node.path)
            .ok_or_else(|| wrong_kind(node, "a member that holds a block"))
    }

    fn block_text(&self, block: &Block<'_>, node: &NodeRef) -> Result<BlockText, EditError> {
        BlockText::new(self.layout, block).ok_or_else(|| broke(node))
    }

    fn slice(&self, extent: Extent, node: &NodeRef) -> Result<&'s str, EditError> {
        self.text
            .get(extent.start..extent.end)
            .ok_or_else(|| broke(node))
    }
}

/// The node an edit is about, for its errors.
pub(super) fn subject(change: &Change) -> Option<&NodeRef> {
    match change {
        Change::SetAttr { element, .. }
        | Change::RemoveAttr { element, .. }
        | Change::InsertAttr { element, .. }
        | Change::SetContent { element, .. }
        | Change::Remove { element, .. }
        | Change::MoveTo { element, .. }
        | Change::Unwrap { element }
        | Change::AttachStyle { element, .. }
        | Change::DetachStyle { element, .. } => Some(element),
        Change::InsertChild { container, .. } => Some(container),
        Change::InsertPreview { view, .. }
        | Change::RemovePreview { view, .. }
        | Change::RemoveView { view } => Some(view),
        Change::InsertView { after, .. } => Some(after),
        Change::Wrap { elements, .. } => elements.first(),
    }
}

/// Fills in the names and spans of the nodes `change` names from `file`, the
/// file it applies to. `None` when a path names nothing there.
pub(super) fn settle(change: &mut Change, file: &ParsedFile) -> Option<()> {
    let identify = |node: &mut NodeRef| -> Option<()> {
        (node.name, node.span) = blocks::identity(file, &node.path)?;
        Some(())
    };
    match change {
        Change::SetAttr { element, .. }
        | Change::RemoveAttr { element, .. }
        | Change::InsertAttr { element, .. }
        | Change::SetContent { element, .. }
        | Change::Remove { element, .. }
        | Change::Unwrap { element }
        | Change::AttachStyle { element, .. }
        | Change::DetachStyle { element, .. } => identify(element),
        Change::InsertChild { container, .. } => identify(container),
        Change::MoveTo {
            element, container, ..
        } => {
            identify(element)?;
            identify(container)
        }
        Change::Wrap { elements, .. } => elements.iter_mut().try_for_each(identify),
        Change::InsertPreview { view, .. } | Change::RemoveView { view } => identify(view),
        Change::RemovePreview { view, name, span } => {
            identify(view)?;
            *span = super::previews::settle_preview(file, &view.path.view, name)?;
            Some(())
        }
        Change::InsertView { after, .. } => identify(after),
    }
}

/// Plans `change` on the file `cx` reads.
pub(super) fn plan<'s>(cx: &Ctx<'s, '_>, change: &Change) -> Result<Plan<'s>, EditError> {
    match change {
        Change::SetAttr {
            element,
            name,
            value,
            index,
        } => attrs::set_attr(cx, element, name, value, *index),
        Change::RemoveAttr {
            element,
            attr,
            drop_empty_list,
        } => attrs::remove_attr(cx, element, attr, *drop_empty_list),
        Change::InsertAttr {
            element,
            index,
            source,
        } => attrs::insert_attr(cx, element, *index, source),
        Change::SetContent {
            element,
            index,
            value,
        } => attrs::set_content(cx, element, *index, value),
        Change::AttachStyle { element, style } => attrs::attach_style(cx, element, style),
        Change::DetachStyle {
            element,
            style,
            drop_empty_list,
        } => attrs::detach_style(cx, element, style, *drop_empty_list),
        Change::InsertChild {
            container,
            index,
            source,
            placement,
        } => insert_child(cx, container, *index, source, *placement),
        Change::Remove {
            element,
            drop_empty_block,
        } => remove(cx, element, *drop_empty_block),
        Change::MoveTo {
            element,
            container,
            index,
            placement,
            drop_empty_block,
        } => move_to(
            cx,
            element,
            container,
            *index,
            *placement,
            *drop_empty_block,
        ),
        Change::Wrap {
            elements,
            wrapper,
            layout,
        } => wrap(cx, elements, wrapper, *layout),
        Change::Unwrap { element } => unwrap(cx, element),
        Change::InsertPreview { view, source } => super::previews::insert_preview(cx, view, source),
        Change::RemovePreview { view, name, span } => {
            super::previews::remove_preview(cx, view, name, *span)
        }
        Change::InsertView { after, source } => super::views::insert_view(cx, after, source),
        Change::RemoveView { view } => super::views::remove_view(cx, view),
    }
}

/// The member's block and its index there.
fn parent(node: &NodeRef) -> Result<(NodePath, usize), EditError> {
    node.path
        .parent()
        .ok_or_else(|| wrong_kind(node, "a member"))
}

/// The columns of indent the members of `block` have: one step more than
/// the line its `{` is on, or would go on.
fn member_indent(text: &str, lines: &Lines, block: &BlockText) -> usize {
    if block.opening == Opening::Unbraced {
        return 0;
    }
    // Members already on lines of their own show the indent; else it is one
    // deeper than the head's, as the formatter puts it.
    match block
        .items
        .iter()
        .find(|item| lines.starts_line(text, item.start))
    {
        Some(item) => lines.indent(text, lines.line_of(item.start)),
        None => lines.indent(text, lines.line_of(block.head)) + INDENT,
    }
}

fn spaces(n: usize) -> String {
    " ".repeat(n)
}

/// The edit that puts `source` at `index` of the block `text` shows: an
/// element with no `{ }` gets one holding it. The `{ }` and the indent are
/// written here, so nothing but `source` needs formatting.
#[allow(clippy::too_many_arguments)]
fn insert_into(
    text: &str,
    lines: &Lines,
    block: &BlockText,
    container: &NodeRef,
    index: usize,
    source: &str,
    ends_in_comment: bool,
    placement: Placement,
) -> Result<Placed, EditError> {
    let indent = member_indent(text, lines, block);
    match block.opening {
        Opening::Unbraced => Err(EditError::Unbraced {
            node: container.name.clone(),
            path: container.path.clone(),
        }),
        Opening::Absent { at } => {
            let open = format!(" {{\n{}", spaces(indent));
            Ok(Placed {
                edit: Edit {
                    start: at,
                    end: at,
                    text: format!(
                        "{open}{source}\n{}}}",
                        spaces(indent.saturating_sub(INDENT))
                    ),
                },
                source_at: open.len(),
            })
        }
        Opening::Braced { .. } => {
            let slot = block.slot(index).ok_or_else(|| broke(container))?;
            members::insert(
                text,
                lines,
                slot,
                source,
                ends_in_comment,
                placement,
                indent,
            )
            .ok_or_else(|| EditError::Placement {
                node: container.name.clone(),
                path: container.path.clone(),
            })
        }
    }
}

fn out_of_range(node: &NodeRef, index: usize, len: usize) -> EditError {
    EditError::IndexOutOfRange {
        node: node.name.clone(),
        path: node.path.clone(),
        index,
        len,
    }
}

/// [`Change::InsertChild`].
fn insert_child<'s>(
    cx: &Ctx<'s, '_>,
    container: &NodeRef,
    index: usize,
    source: &str,
    placement: Placement,
) -> Result<Plan<'s>, EditError> {
    let block = cx.block(container)?;
    let (member, ends_in_comment) = snippet::member(source)?;
    if index > block.members.len() {
        return Err(out_of_range(container, index, block.members.len()));
    }
    let text = cx.block_text(&block, container)?;
    let Placed { edit, source_at } = insert_into(
        cx.text,
        &cx.layout.lines,
        &text,
        container,
        index,
        source,
        ends_in_comment,
        placement,
    )?;
    // The member is the caller's text: it is formatted, and only it. The
    // space around it is written here, so the lines around keep their layout
    // (a line the member makes too long is left for `byard fmt` to break,
    // which a removal could not join again).
    let at = edit.start + source_at;
    let mut stages = Stages::new(cx.text);
    stages.push_quiet(vec![edit]);
    stages.touch_inside(at..at + source.len());
    let path = container.path.clone();
    let inverse = Change::Remove {
        element: pending(path.clone().child(index)),
        drop_empty_block: matches!(text.opening, Opening::Absent { .. }),
    };
    Ok(Plan {
        stages,
        expect: Box::new(move |file| {
            let members = blocks::block_mut(file, &path)?;
            (index <= members.len()).then(|| members.insert(index, member))
        }),
        inverse,
    })
}

/// Where the member at `index` of `block` is, and the text around it. The
/// block must have braces.
fn place_of(
    block: &BlockText,
    index: usize,
    owner: &Block<'_>,
    owner_path: &NodePath,
    node: &NodeRef,
) -> Result<(Extent, blocks::Slot), EditError> {
    if block.opening == Opening::Unbraced {
        return Err(EditError::Unbraced {
            node: owner.name(),
            path: owner_path.clone(),
        });
    }
    let extent = block.member(index).ok_or_else(|| broke(node))?;
    let slot = block.around(index).ok_or_else(|| broke(node))?;
    Ok((extent, slot))
}

/// For [`Change::Remove`] with `drop_empty_block`: the edit that takes away
/// the `{ }` of an element whose only content is this member, on its own line
/// between braces on theirs.
fn whole_block(
    cx: &Ctx<'_, '_>,
    owner: &Block<'_>,
    block: &BlockText,
    extent: Extent,
) -> Option<Edit> {
    let Opening::Braced { inner_start, close } = block.opening else {
        return None;
    };
    owner.element()?;
    let (text, lines) = (cx.text, &cx.layout.lines);
    let open = cx.layout.token_ending_at(inner_start)?;
    let alone = block.items.len() == 1
        && lines.ends_line(text, inner_start)
        && lines.starts_line(text, extent.start)
        && lines.line_of(extent.start) == lines.line_of(inner_start) + 1
        && lines.ends_line(text, extent.end)
        && lines.starts_line(text, close)
        && lines.line_of(close) == lines.line_of(extent.end) + 1;
    if !alone {
        return None;
    }
    let before = cx.layout.prev_token(open)?;
    if cx.layout.comment_between(before, open) {
        return None;
    }
    Some(Edit {
        start: cx.layout.get(before)?.end,
        end: close + 1,
        text: String::new(),
    })
}

/// [`Change::Remove`].
fn remove<'s>(
    cx: &Ctx<'s, '_>,
    element: &NodeRef,
    drop_empty_block: bool,
) -> Result<Plan<'s>, EditError> {
    cx.member(element)?;
    let (parent_path, index) = parent(element)?;
    let owner = blocks::block(cx.file, &parent_path).ok_or_else(|| broke(element))?;
    let block = cx.block_text(&owner, element)?;
    let (extent, slot) = place_of(&block, index, &owner, &parent_path, element)?;
    let source = cx.slice(extent, element)?.to_string();
    let dropped = drop_empty_block
        .then(|| whole_block(cx, &owner, &block, extent))
        .flatten();
    let (edit, placement) = match dropped {
        Some(edit) => (edit, Placement::Auto),
        None => members::remove(cx.text, &cx.layout.lines, slot, extent),
    };
    let mut stages = Stages::new(cx.text);
    stages.push_quiet(vec![edit]);
    let inverse = Change::InsertChild {
        container: pending(parent_path.clone()),
        index,
        source,
        placement,
    };
    Ok(Plan {
        stages,
        expect: Box::new(move |file| {
            let members = blocks::block_mut(file, &parent_path)?;
            (index < members.len()).then(|| drop(members.remove(index)))
        }),
        inverse,
    })
}

/// [`Change::MoveTo`]: takes the member out, then puts it in the text that
/// is left.
fn move_to<'s>(
    cx: &Ctx<'s, '_>,
    element: &NodeRef,
    container: &NodeRef,
    index: usize,
    placement: Placement,
    drop_empty_block: bool,
) -> Result<Plan<'s>, EditError> {
    cx.member(element)?;
    let target = cx.block(container)?;
    if container.path.starts_with(&element.path) {
        return Err(EditError::IntoItself {
            element: element.name.clone(),
            path: element.path.clone(),
        });
    }
    let (parent_path, from) = parent(element)?;
    let owner = blocks::block(cx.file, &parent_path).ok_or_else(|| broke(element))?;
    let block = cx.block_text(&owner, element)?;
    let (extent, slot) = place_of(&block, from, &owner, &parent_path, element)?;
    let source = cx.slice(extent, element)?;
    let dropped = (drop_empty_block && container.path != parent_path)
        .then(|| whole_block(cx, &owner, &block, extent))
        .flatten();
    let (cut, back) = match dropped {
        Some(edit) => (edit, Placement::Auto),
        None => members::remove(cx.text, &cx.layout.lines, slot, extent),
    };
    let target = cx.block_text(&target, container)?.after(&cut);
    let target_absent = matches!(target.opening, Opening::Absent { .. });
    if index > target.members.len() {
        return Err(out_of_range(container, index, target.members.len()));
    }

    let mut stages = Stages::new(cx.text);
    stages.push_quiet(vec![cut]);
    let put = {
        let text = stages.text();
        let lines = Lines::new(text);
        let slot = target.slot(index);
        let own_lines = match target.opening {
            Opening::Absent { .. } => true,
            _ => slot
                .is_some_and(|slot| members::on_own_lines(text, &lines, slot, source, placement)),
        };
        // Its lines go to the depth of their new place; nothing in them is
        // laid out again, so a move and its inverse give back the bytes.
        let old_lines = &cx.layout.lines;
        let old = old_lines.indent(cx.text, old_lines.line_of(extent.start));
        let new = match (own_lines, slot) {
            (true, _) | (false, None) => member_indent(text, &lines, &target),
            (false, Some(slot)) => {
                let joins = if placement == Placement::BeforeNext {
                    slot.next_start
                } else {
                    slot.prev_end
                };
                lines.indent(text, lines.line_of(joins))
            }
        };
        let moved = cx
            .layout
            .reindent(cx.text, extent.start..extent.end, old, new);
        insert_into(
            text,
            &lines,
            &target,
            container,
            index,
            &moved,
            extent.ends_in_comment(),
            placement,
        )?
    };
    stages.push_quiet(vec![put.edit]);

    let target_path = container
        .path
        .after_removal(&element.path)
        .ok_or_else(|| broke(container))?;
    let new_path = target_path.clone().child(index);
    let back_to = parent_path
        .after_removal(&element.path)
        .ok_or_else(|| broke(element))?
        .after_insertion(&new_path);
    let inverse = Change::MoveTo {
        element: pending(new_path),
        container: pending(back_to),
        index: from,
        placement: back,
        drop_empty_block: target_absent,
    };
    Ok(Plan {
        stages,
        expect: Box::new(move |file| {
            let members = blocks::block_mut(file, &parent_path)?;
            let moved = (from < members.len()).then(|| members.remove(from))?;
            let members = blocks::block_mut(file, &target_path)?;
            (index <= members.len()).then(|| members.insert(index, moved))
        }),
        inverse,
    })
}

/// [`Change::Wrap`].
fn wrap<'s>(
    cx: &Ctx<'s, '_>,
    elements: &[NodeRef],
    wrapper: &Wrapper,
    layout: WrapLayout,
) -> Result<Plan<'s>, EditError> {
    let not_siblings = EditError::CannotWrap {
        why: WrapBlocker::NotSiblings,
    };
    let first = elements.first().ok_or(EditError::CannotWrap {
        why: WrapBlocker::Nothing,
    })?;
    for node in elements {
        cx.member(node)?;
    }
    let (parent_path, start) = parent(first)?;
    for (k, node) in elements.iter().enumerate() {
        match node.path.parent() {
            Some((p, i)) if p == parent_path && i == start + k => {}
            _ => return Err(not_siblings),
        }
    }
    let end = start + elements.len() - 1;
    let header = wrapper.header();
    let mut wrapper_element = snippet::wrapper(header)?;
    let owner = blocks::block(cx.file, &parent_path).ok_or_else(|| broke(first))?;
    let block = cx.block_text(&owner, first)?;
    // `else when`: the `when` cannot become another member there.
    if block.opening == Opening::Unbraced {
        return Err(EditError::Unbraced {
            node: owner.name(),
            path: parent_path,
        });
    }
    // Nothing else (an `on` block) between them.
    let items = block.members.get(start..=end).ok_or_else(|| broke(first))?;
    if items.windows(2).any(|w| w[1] != w[0] + 1) {
        return Err(not_siblings);
    }
    let a = block.member(start).ok_or_else(|| broke(first))?;
    let b = block.member(end).ok_or_else(|| broke(first))?;
    let lines = &cx.layout.lines;
    let alone = lines.starts_line(cx.text, a.start) && lines.ends_line(cx.text, b.end);
    let own_lines = match layout {
        WrapLayout::OneLine => false,
        WrapLayout::Lines if alone => true,
        WrapLayout::Lines => {
            return Err(EditError::Placement {
                node: first.name.clone(),
                path: parent_path,
            });
        }
        WrapLayout::Auto => {
            let apart = items.windows(2).all(|w| {
                let (x, y) = (block.items.get(w[0]), block.items.get(w[1]));
                x.zip(y)
                    .is_some_and(|(x, y)| lines.line_of(x.end) < lines.line_of(y.start))
            });
            alone && apart
        }
    };
    // The members keep their lines, one step deeper; only the wrapper's own
    // line is formatted. Laying them out again could break a line the new
    // depth pushed past the width, which an unwrap would not join again.
    let mut stages = Stages::new(cx.text);
    if own_lines {
        let indent = lines.indent(cx.text, lines.line_of(a.start));
        let inner = cx
            .layout
            .reindent(cx.text, a.start..b.end, indent, indent + INDENT);
        let head = format!("{}{header} {{", spaces(indent));
        let start = lines.start(lines.line_of(a.start));
        stages.push_quiet(vec![Edit {
            start,
            end: lines.start(lines.line_of(b.end) + 1),
            text: format!(
                "{head}\n{}{inner}\n{}}}\n",
                spaces(indent + INDENT),
                spaces(indent)
            ),
        }]);
        stages.touch(start..start + head.len());
    } else {
        let inner = cx.text.get(a.start..b.end).ok_or_else(|| broke(first))?;
        let close = if b.ends_in_comment() { "\n}" } else { " }" };
        stages.push_quiet(vec![Edit {
            start: a.start,
            end: b.end,
            text: format!("{header} {{ {inner}{close}"),
        }]);
    }
    let inverse = Change::Unwrap {
        element: pending(parent_path.clone().child(start)),
    };
    Ok(Plan {
        stages,
        expect: Box::new(move |file| {
            let members = blocks::block_mut(file, &parent_path)?;
            if end >= members.len() {
                return None;
            }
            wrapper_element.children = members.drain(start..=end).collect();
            members.insert(start, Member::Element(wrapper_element));
            Some(())
        }),
        inverse,
    })
}

/// [`Change::Unwrap`].
fn unwrap<'s>(cx: &Ctx<'s, '_>, node: &NodeRef) -> Result<Plan<'s>, EditError> {
    let element = cx.element(node)?;
    let refuse = |why| EditError::CannotUnwrap {
        element: node.name.clone(),
        path: node.path.clone(),
        why,
    };
    if element.action.is_some() {
        return Err(refuse(UnwrapBlocker::Action));
    }
    if blocks::has_state_blocks(element) {
        return Err(refuse(UnwrapBlocker::StateBlocks));
    }
    let count = element.children.len();
    if count == 0 {
        return Err(refuse(UnwrapBlocker::NoChildren));
    }
    let (parent_path, index) = parent(node)?;
    let owner = blocks::block(cx.file, &parent_path).ok_or_else(|| broke(node))?;
    let around = cx.block_text(&owner, node)?;
    if around.opening == Opening::Unbraced && count > 1 {
        return Err(EditError::Unbraced {
            node: owner.name(),
            path: parent_path,
        });
    }
    let own = around.member(index).ok_or_else(|| broke(node))?;
    let (span_start, span_end) = (element.span.start as usize, element.span.end as usize);
    if own.start != span_start || own.end != span_end {
        return Err(refuse(UnwrapBlocker::Comments));
    }
    let inside = blocks::block(cx.file, &node.path).ok_or_else(|| broke(node))?;
    let block = cx.block_text(&inside, node)?;
    let Opening::Braced { inner_start, close } = block.opening else {
        return Err(refuse(UnwrapBlocker::NoChildren));
    };
    let (first, last) = match (block.items.first(), block.items.last()) {
        (Some(first), Some(last)) => (*first, *last),
        _ => return Err(refuse(UnwrapBlocker::NoChildren)),
    };
    // A comment between the `{` and the first child, or after the last, would
    // be lost; one between two children stays between them.
    let blank = |from: usize, to: usize| cx.text.get(from..to).is_some_and(|t| t.trim().is_empty());
    if !blank(inner_start, first.start) || !blank(last.end, close) {
        return Err(refuse(UnwrapBlocker::Comments));
    }
    let open = element
        .spans
        .children
        .ok_or_else(|| refuse(UnwrapBlocker::NoChildren))?;
    let header = cx
        .text
        .get(span_start..open.start as usize)
        .ok_or_else(|| broke(node))?
        .trim_end()
        .to_string();
    // As it was: braces on lines of their own around the children, or not.
    let lines = &cx.layout.lines;
    let braces_apart = lines.ends_line(cx.text, inner_start) && lines.starts_line(cx.text, close);
    let alone = lines.starts_line(cx.text, span_start) && lines.ends_line(cx.text, span_end);
    // The children keep their lines, one step less deep, and nothing is laid
    // out again (see `wrap`).
    let mut stages = Stages::new(cx.text);
    if braces_apart && alone {
        let indent = lines.indent(cx.text, lines.line_of(span_start));
        let old = lines.indent(cx.text, lines.line_of(first.start));
        let inner = cx
            .layout
            .reindent(cx.text, first.start..last.end, old, indent);
        stages.push_quiet(vec![Edit {
            start: lines.start(lines.line_of(span_start)),
            end: lines.start(lines.line_of(span_end) + 1),
            text: format!("{}{inner}\n", spaces(indent)),
        }]);
    } else {
        let inner = cx
            .text
            .get(first.start..last.end)
            .ok_or_else(|| broke(node))?;
        // A comment that ends the last child would swallow what follows the
        // element on its line.
        let line_end = if last.ends_in_comment() && !lines.ends_line(cx.text, span_end) {
            "\n"
        } else {
            ""
        };
        stages.push_quiet(vec![Edit {
            start: span_start,
            end: span_end,
            text: format!("{inner}{line_end}"),
        }]);
    }
    let inverse = Change::Wrap {
        elements: (index..index + count)
            .map(|i| pending(parent_path.clone().child(i)))
            .collect(),
        wrapper: Wrapper::Element(header),
        layout: if braces_apart && alone {
            WrapLayout::Lines
        } else {
            WrapLayout::OneLine
        },
    };
    Ok(Plan {
        stages,
        expect: Box::new(move |file| {
            let members = blocks::block_mut(file, &parent_path)?;
            if index >= members.len() {
                return None;
            }
            let Member::Element(element) = members.remove(index) else {
                return None;
            };
            members.splice(index..index, element.children);
            Some(())
        }),
        inverse,
    })
}
