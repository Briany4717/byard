//! Edits of an element's call: its `#[ ]` attributes, its spreads, its
//! positional content.
//!
//! The text is changed only where the attribute is; the formatter then lays
//! the whole `#[ ]` out again (on one line when it fits, else one attribute a
//! line), so the spaces and commas written here need only be valid.

use std::ops::Range;

use super::change::{AttrKey, Change};
use super::compose::Stages;
use super::error::EditError;
use super::layout::{Extent, Kind, Layout, starts_with_comment};
use super::path::NodeRef;
use super::plan::{Ctx, Plan, pending};
use super::{blocks, snippet};
use crate::fmt::Edit;
use crate::parser::ast::{Attr, AttrKind, ElementNode};
use crate::parser::span_eq::SpanEq;

/// An element's written `#[ ]`: where its brackets are, and how many of its
/// attributes are written there (those its body's `on` blocks add come
/// after them).
struct List<'a> {
    element: &'a ElementNode,
    /// The lexemes of `#[` and `]`.
    brackets: Option<(usize, usize)>,
    written: usize,
}

impl<'a> List<'a> {
    fn new(layout: &Layout, element: &'a ElementNode, node: &NodeRef) -> Result<Self, EditError> {
        let Some(span) = element.spans.attrs else {
            return Ok(Self {
                element,
                brackets: None,
                written: 0,
            });
        };
        let open = layout
            .starting_at(span.start as usize)
            .ok_or_else(|| broke(node))?;
        let close = layout.pair(open).ok_or_else(|| broke(node))?;
        let written = element
            .attrs
            .iter()
            .take_while(|a| a.span.start >= span.start && a.span.end <= span.end)
            .count();
        Ok(Self {
            element,
            brackets: Some((open, close)),
            written,
        })
    }

    fn attrs(&self) -> &'a [Attr] {
        // `written` counts attributes of the element, so it is never past
        // the end; were it, there would be no list to edit.
        self.element.attrs.get(..self.written).unwrap_or_default()
    }

    /// Where the list ends, or where it would go.
    fn end(&self, layout: &Layout) -> usize {
        self.brackets
            .and_then(|(_, close)| layout.get(close))
            .map_or_else(|| blocks::attrs_place(self.element), |l| l.end)
    }

    /// The range the formatter lays out again: the inside of the list, from
    /// its `#[` to its `]` (an attribute list is laid out the one way it can
    /// be, on one line when it fits). The call's other parts, and what
    /// follows the list on its line, keep their layout.
    fn touched(&self, layout: &Layout) -> Range<usize> {
        let end = self.end(layout);
        self.brackets
            .and_then(|(open, _)| layout.get(open))
            .map_or(end..end, |open| open.start..end)
    }
}

/// An attribute's extent, its comma and the comment after that included, and
/// the lexeme of that comma.
fn extent(layout: &Layout, attr: &Attr) -> Option<(Extent, Option<usize>)> {
    let last = layout.token_ending_at(attr.span.end as usize)?;
    let comma = layout
        .next_token(last)
        .filter(|&c| layout.get(c).is_some_and(|l| l.kind == Kind::Comma));
    let end = comma
        .and_then(|c| layout.get(c))
        .map_or(attr.span.end as usize, |l| l.end);
    Some((layout.extent(attr.span.start as usize, end)?, comma))
}

fn broke(node: &NodeRef) -> EditError {
    EditError::Broke {
        node: node.name.clone(),
        path: node.path.clone(),
    }
}

/// `source` with a comma after its last token (before a comment that ends
/// it).
fn with_comma(source: &str) -> String {
    let layout = Layout::new(source);
    let mut end = source.len();
    let mut i = 0;
    while let Some(lexeme) = layout.get(i) {
        if lexeme.kind.is_token() {
            end = lexeme.end;
        }
        i += 1;
    }
    // `end` is where a token ends, so both halves are whole.
    let (head, tail) = source.split_at_checked(end).unwrap_or((source, ""));
    format!("{head},{tail}")
}

fn at(offset: usize, text: String) -> Edit {
    Edit {
        start: offset,
        end: offset,
        text,
    }
}

fn cut(range: Range<usize>) -> Edit {
    Edit {
        start: range.start,
        end: range.end,
        text: String::new(),
    }
}

/// The edits that put `source` (one attribute) at `index` of the list.
fn insert_edits(
    cx: &Ctx<'_, '_>,
    list: &List<'_>,
    node: &NodeRef,
    index: usize,
    source: &str,
    ends_in_comment: bool,
) -> Result<Vec<Edit>, EditError> {
    let (text, layout) = (cx.text, cx.layout);
    let line_end = if ends_in_comment { "\n" } else { "" };
    // Comments above it go on lines of their own, or they would belong to
    // what is before them on the line.
    let commented = starts_with_comment(source);
    let own_line = if commented { "\n" } else { "" };
    let Some((_, close)) = list.brackets else {
        return Ok(vec![at(
            blocks::attrs_place(list.element),
            format!(" #[{own_line}{source}{line_end}]"),
        )]);
    };
    let attrs = list.attrs();
    if let Some(attr) = attrs.get(index) {
        let (ext, _) = extent(layout, attr).ok_or_else(|| broke(node))?;
        let gap = if ends_in_comment { "\n" } else { " " };
        let lead = if layout.lines.starts_line(text, ext.start) {
            ""
        } else {
            own_line
        };
        return Ok(vec![at(
            ext.start,
            format!("{lead}{}{gap}", with_comma(source)),
        )]);
    }
    let Some(tail) = attrs.last() else {
        // An empty list: before its `]`. A comment in it ends its line, so
        // the `]` starts a line of its own.
        let close = layout.get(close).ok_or_else(|| broke(node))?;
        return Ok(vec![at(
            close.start,
            format!("{own_line}{source}{line_end}"),
        )]);
    };
    let (ext, comma) = extent(layout, tail).ok_or_else(|| broke(node))?;
    let lead = if ext.ends_in_comment() || commented {
        "\n"
    } else {
        " "
    };
    if comma.is_some() {
        return Ok(vec![at(
            ext.end,
            format!("{lead}{}{line_end}", with_comma(source)),
        )]);
    }
    let new = format!("{lead}{source}{line_end}");
    if ext.token_end == ext.end {
        Ok(vec![at(ext.end, format!(",{new}"))])
    } else {
        Ok(vec![at(ext.token_end, ",".to_string()), at(ext.end, new)])
    }
}

/// The edits that take the attribute at `index` out of the list, and the
/// attribute as source, its comments included, for the inverse.
fn remove_edits(
    cx: &Ctx<'_, '_>,
    list: &List<'_>,
    node: &NodeRef,
    index: usize,
    drop_empty_list: bool,
) -> Result<(Vec<Edit>, String), EditError> {
    let (text, layout) = (cx.text, cx.layout);
    let attrs = list.attrs();
    let attr = attrs.get(index).ok_or_else(|| broke(node))?;
    let (ext, comma) = extent(layout, attr).ok_or_else(|| broke(node))?;
    let comma = comma.and_then(|c| layout.get(c));
    let piece = |from: usize, to: usize| text.get(from..to).ok_or_else(|| broke(node));
    let source = match comma {
        Some(c) => format!("{}{}", piece(ext.start, c.start)?, piece(c.end, ext.end)?),
        None => piece(ext.start, ext.end)?.to_string(),
    };
    if attrs.len() == 1 && drop_empty_list {
        if let Some((open, close)) = list.brackets {
            let (Some(o), Some(c)) = (layout.get(open), layout.get(close)) else {
                return Err(broke(node));
            };
            let from = layout
                .prev_token(open)
                .filter(|&p| !layout.comment_between(p, open))
                .and_then(|p| layout.get(p))
                .map_or(o.start, |p| p.end);
            return Ok((vec![cut(from..c.end)], source));
        }
    }
    let lines = &layout.lines;
    if lines.starts_line(text, ext.start) && lines.ends_line(text, ext.end) {
        let first = lines.start(lines.line_of(ext.start));
        let past = lines.start(lines.line_of(ext.end) + 1);
        return Ok((vec![cut(first..past)], source));
    }
    let spaces_after = |at: usize| {
        at + text.get(at..).map_or(0, |rest| {
            rest.len() - rest.trim_start_matches([' ', '\t']).len()
        })
    };
    if comma.is_some() || index == 0 {
        return Ok((vec![cut(ext.start..spaces_after(ext.end))], source));
    }
    // The last, with no comma of its own: the one before it goes.
    let prev = attrs.get(index - 1).ok_or_else(|| broke(node))?;
    let (_, prev_comma) = extent(layout, prev).ok_or_else(|| broke(node))?;
    let prev_comma = prev_comma
        .and_then(|c| layout.get(c))
        .ok_or_else(|| broke(node))?;
    Ok((
        vec![
            cut(prev_comma.start..prev_comma.end),
            cut(ext.start..ext.end),
        ],
        source,
    ))
}

/// What an attribute is called in an [`AttrKey::Name`]: `p`, `translate.y`,
/// `tap`. A spread has no name.
fn written_name(attr: &Attr) -> Option<String> {
    match (&attr.kind, &attr.axis) {
        (AttrKind::Spread { .. }, _) => None,
        (_, Some(axis)) => Some(format!("{}.{}", attr.name.as_str(), axis.as_str())),
        (_, None) => Some(attr.name.as_str().to_string()),
    }
}

/// The index of the written attribute `key` means.
fn find(list: &List<'_>, node: &NodeRef, key: &AttrKey) -> Result<usize, EditError> {
    let missing = |attr: String| EditError::NoSuchAttr {
        element: node.name.clone(),
        path: node.path.clone(),
        attr,
    };
    match key {
        AttrKey::Index(i) if *i < list.written => Ok(*i),
        AttrKey::Index(i) => Err(missing(format!("at index {i}"))),
        AttrKey::Name(name) => {
            let mut found = list
                .attrs()
                .iter()
                .enumerate()
                .filter(|(_, a)| written_name(a).as_deref() == Some(name.as_str()))
                .map(|(i, _)| i);
            match (found.next(), found.next()) {
                (Some(i), None) => Ok(i),
                (None, _) => Err(missing(name.clone())),
                (Some(_), Some(_)) => Err(EditError::AmbiguousAttr {
                    element: node.name.clone(),
                    path: node.path.clone(),
                    attr: name.clone(),
                }),
            }
        }
    }
}

/// A plan that makes `edits` on the source, formats the element's call, and
/// checks the result with `expect`.
fn plan<'s>(
    cx: &Ctx<'s, '_>,
    list: &List<'_>,
    edits: Vec<Edit>,
    expect: impl FnOnce(&mut ElementNode) -> Option<()> + 'static,
    node: &NodeRef,
    inverse: Change,
) -> Plan<'s> {
    let mut stages = Stages::new(cx.text);
    stages.push_inside(edits, list.touched(cx.layout));
    let path = node.path.clone();
    Plan {
        stages,
        expect: Box::new(move |file| expect(blocks::element_mut(file, &path)?)),
        inverse,
    }
}

/// [`Change::InsertAttr`], and the insertion half of [`Change::SetAttr`] and
/// [`Change::AttachStyle`].
fn insert<'s>(
    cx: &Ctx<'s, '_>,
    node: &NodeRef,
    index: usize,
    source: &str,
    parsed: (Attr, bool),
) -> Result<Plan<'s>, EditError> {
    let element = cx.element(node)?;
    let list = List::new(cx.layout, element, node)?;
    if index > list.written {
        return Err(EditError::IndexOutOfRange {
            node: node.name.clone(),
            path: node.path.clone(),
            index,
            len: list.written,
        });
    }
    let (attr, ends_in_comment) = parsed;
    let edits = insert_edits(cx, &list, node, index, source, ends_in_comment)?;
    let inverse = Change::RemoveAttr {
        element: pending(node.path.clone()),
        attr: AttrKey::Index(index),
        drop_empty_list: list.brackets.is_none(),
    };
    Ok(plan(
        cx,
        &list,
        edits,
        move |element| (index <= element.attrs.len()).then(|| element.attrs.insert(index, attr)),
        node,
        inverse,
    ))
}

/// [`Change::InsertAttr`].
pub(super) fn insert_attr<'s>(
    cx: &Ctx<'s, '_>,
    node: &NodeRef,
    index: usize,
    source: &str,
) -> Result<Plan<'s>, EditError> {
    let parsed = snippet::attr(source)?;
    insert(cx, node, index, source, parsed)
}

/// [`Change::RemoveAttr`], and [`Change::DetachStyle`] once the spread is
/// found.
fn remove<'s>(
    cx: &Ctx<'s, '_>,
    node: &NodeRef,
    list: &List<'_>,
    index: usize,
    drop_empty_list: bool,
) -> Result<Plan<'s>, EditError> {
    let (edits, source) = remove_edits(cx, list, node, index, drop_empty_list)?;
    let inverse = Change::InsertAttr {
        element: pending(node.path.clone()),
        index,
        source,
    };
    Ok(plan(
        cx,
        list,
        edits,
        move |element| (index < element.attrs.len()).then(|| drop(element.attrs.remove(index))),
        node,
        inverse,
    ))
}

/// [`Change::RemoveAttr`].
pub(super) fn remove_attr<'s>(
    cx: &Ctx<'s, '_>,
    node: &NodeRef,
    key: &AttrKey,
    drop_empty_list: bool,
) -> Result<Plan<'s>, EditError> {
    let element = cx.element(node)?;
    let list = List::new(cx.layout, element, node)?;
    let index = find(&list, node, key)?;
    remove(cx, node, &list, index, drop_empty_list)
}

/// [`Change::SetAttr`].
pub(super) fn set_attr<'s>(
    cx: &Ctx<'s, '_>,
    node: &NodeRef,
    name: &str,
    value: &str,
    index: Option<usize>,
) -> Result<Plan<'s>, EditError> {
    let element = cx.element(node)?;
    snippet::attr_name(name)?;
    let parsed_value = snippet::value(value)?;
    let list = List::new(cx.layout, element, node)?;
    let at = match find(&list, node, &AttrKey::Name(name.to_string())) {
        Ok(i) => i,
        Err(EditError::NoSuchAttr { .. }) => {
            let source = format!("{name}: {value}");
            let parsed = snippet::attr(&source)?;
            let index = index.unwrap_or(list.written);
            return insert(cx, node, index, &source, parsed);
        }
        Err(other) => return Err(other),
    };
    let AttrKind::Prop { value: old } = &list.attrs().get(at).ok_or_else(|| broke(node))?.kind
    else {
        return Err(EditError::NoSuchAttr {
            element: node.name.clone(),
            path: node.path.clone(),
            attr: name.to_string(),
        });
    };
    let span = old.span();
    let range = cx
        .layout
        .written(span.start as usize, span.end as usize)
        .ok_or_else(|| broke(node))?;
    let old_text = cx.text.get(range.clone()).ok_or_else(|| broke(node))?;
    let inverse = Change::SetAttr {
        element: pending(node.path.clone()),
        name: name.to_string(),
        value: old_text.to_string(),
        index: None,
    };
    let edits = vec![Edit {
        start: range.start,
        end: range.end,
        text: value.to_string(),
    }];
    Ok(plan(
        cx,
        &list,
        edits,
        move |element| match &mut element.attrs.get_mut(at)?.kind {
            AttrKind::Prop { value } => {
                *value = parsed_value;
                Some(())
            }
            _ => None,
        },
        node,
        inverse,
    ))
}

/// [`Change::SetContent`].
pub(super) fn set_content<'s>(
    cx: &Ctx<'s, '_>,
    node: &NodeRef,
    index: usize,
    value: &str,
) -> Result<Plan<'s>, EditError> {
    let element = cx.element(node)?;
    let arg = element
        .content
        .get(index)
        .ok_or_else(|| EditError::IndexOutOfRange {
            node: node.name.clone(),
            path: node.path.clone(),
            index,
            len: element.content.len(),
        })?;
    let parsed_value = snippet::value(value)?;
    let span = arg.value.span();
    let range = cx
        .layout
        .written(span.start as usize, span.end as usize)
        .ok_or_else(|| broke(node))?;
    let old_text = cx.text.get(range.clone()).ok_or_else(|| broke(node))?;
    let inverse = Change::SetContent {
        element: pending(node.path.clone()),
        index,
        value: old_text.to_string(),
    };
    // Only the inside of the value is formatted: the arguments around it,
    // and the space between them, keep the lines they are on.
    let mut stages = Stages::new(cx.text);
    stages.push_quiet(vec![Edit {
        start: range.start,
        end: range.end,
        text: value.to_string(),
    }]);
    stages.touch_inside(range.start..range.start + value.len());
    let path = node.path.clone();
    Ok(Plan {
        stages,
        expect: Box::new(move |file| {
            blocks::element_mut(file, &path)?
                .content
                .get_mut(index)?
                .value = parsed_value;
            Some(())
        }),
        inverse,
    })
}

/// [`Change::AttachStyle`].
pub(super) fn attach_style<'s>(
    cx: &Ctx<'s, '_>,
    node: &NodeRef,
    style: &str,
) -> Result<Plan<'s>, EditError> {
    snippet::style(style)?;
    let element = cx.element(node)?;
    let list = List::new(cx.layout, element, node)?;
    let index = list
        .attrs()
        .iter()
        .rposition(|a| matches!(a.kind, AttrKind::Spread { .. }))
        .map_or(0, |i| i + 1);
    let source = format!("..{style}");
    let parsed = snippet::attr(&source)?;
    insert(cx, node, index, &source, parsed)
}

/// [`Change::DetachStyle`]: the last spread of `style` goes.
pub(super) fn detach_style<'s>(
    cx: &Ctx<'s, '_>,
    node: &NodeRef,
    style: &str,
    drop_empty_list: bool,
) -> Result<Plan<'s>, EditError> {
    let wanted = snippet::style(style)?;
    let element = cx.element(node)?;
    let list = List::new(cx.layout, element, node)?;
    let index = list
        .attrs()
        .iter()
        .rposition(|a| matches!(&a.kind, AttrKind::Spread { value } if value.span_eq(&wanted)))
        .ok_or_else(|| EditError::NoSuchAttr {
            element: node.name.clone(),
            path: node.path.clone(),
            attr: format!("..{style}"),
        })?;
    remove(cx, node, &list, index, drop_empty_list)
}
