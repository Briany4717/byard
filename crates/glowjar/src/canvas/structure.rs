//! Building a view's structure on the canvas (RFC-0078 §4): the palette,
//! where a drop lands, and the structural edits (place, move, wrap, unwrap,
//! delete, duplicate, copy, paste, extract a view).
//!
//! Everything starts from what the person sees: the selection and the drop
//! target are read from a cell's frame record and the file as that frame was
//! drawn from it, then found again in the file as it is now by their paths,
//! and an edit is made only when each node there is still the same text
//! (RFC-0078 Q3). Each gesture is one edit, checked before it is written.

use std::collections::HashMap;
use std::sync::Arc;

use byard_compiler::diagnostics::Span;
use byard_compiler::edit::{
    Change, Document, NodePath, NodeRef, Placement, Step, WrapLayout, Wrapper,
};
use byard_compiler::fmt::FmtError;
use byard_compiler::interp::intrinsics;
use byard_compiler::lexer::Token;
use byard_compiler::parser::ast::{Member, Type, ViewDecl};
use byard_core::inspect::{FrameRecord, RecordedElement};

use super::edits::{Editor, Refused};
use super::inspector::{Area, Inspector, area, slice};
use super::made_up;
use super::pick;
use super::project::Resolved;
use super::props;

/// One entry of the palette.
#[derive(Debug, Clone, Default, PartialEq, Eq, byard::IntoHostValue)]
pub struct PaletteItem {
    /// What it is called: `Row`, `Tile`, `kit.Card`.
    pub name: String,
    /// `Layout`, `Text`, `Input`, `Media`, `Shapes`, `Views` or a package's
    /// name.
    pub group: String,
    /// The byld a drop writes, or the empty text when it cannot be dropped.
    pub source: String,
    /// Why it cannot be dropped, or the empty text.
    pub needs: String,
}

/// The intrinsics the palette offers, by group, with what a drop writes or
/// why it writes nothing: an element that binds a `var`, or that needs a
/// picture or an icon, is set up in the editor.
const INTRINSICS: [(&str, &str, &str, &str); 17] = [
    ("Layout", "Column", "Column", ""),
    ("Layout", "Row", "Row", ""),
    ("Layout", "Box", "Box", ""),
    ("Layout", "ZStack", "ZStack", ""),
    ("Layout", "ScrollView", "ScrollView", ""),
    ("Layout", "Spacer", "Spacer", ""),
    ("Layout", "Grid", "Grid", ""),
    ("Text", "Text", "Text(\"Text\")", ""),
    ("Input", "Button", "Button(\"Button\")", ""),
    (
        "Input",
        "TextField",
        "",
        "binds a var: write it in the editor",
    ),
    ("Input", "Toggle", "", "binds a var: write it in the editor"),
    (
        "Input",
        "Checkbox",
        "",
        "binds a var: write it in the editor",
    ),
    ("Input", "Slider", "", "binds a var: write it in the editor"),
    (
        "Media",
        "Image",
        "",
        "needs a picture: write it in the editor",
    ),
    (
        "Media",
        "VectorIcon",
        "",
        "needs an icon: write it in the editor",
    ),
    (
        "Shapes",
        "Canvas",
        "",
        "draws with code: write it in the editor",
    ),
    ("Shapes", "Clip", "Clip", ""),
];

/// The palette for `program`: the intrinsics, the project's views, then each
/// package's.
#[must_use]
pub fn palette(program: &Resolved) -> Vec<PaletteItem> {
    let mut items: Vec<PaletteItem> = INTRINSICS
        .iter()
        .map(|(group, name, source, needs)| PaletteItem {
            name: (*name).to_string(),
            group: (*group).to_string(),
            source: (*source).to_string(),
            needs: (*needs).to_string(),
        })
        .collect();
    let mut views: Vec<&ViewDecl> = program
        .views
        .iter()
        .filter(|v| !v.private && !is_root(program, v))
        .collect();
    // The project's views first, by name, then each package's.
    views.sort_by(|a, b| {
        let (pa, pb) = (package_of(a), package_of(b));
        pa.is_some()
            .cmp(&pb.is_some())
            .then(pa.cmp(&pb))
            .then(a.name.as_str().cmp(b.name.as_str()))
    });
    for view in views {
        let (source, needs) = match made_up::call(view) {
            Ok(call) => (call, String::new()),
            Err(why) => (String::new(), why.to_string()),
        };
        items.push(PaletteItem {
            name: view.name.as_str().to_string(),
            group: package_of(view).map_or_else(|| "Views".to_string(), str::to_string),
            source,
            needs,
        });
    }
    items
}

/// The package a view is from, by its canonical name (`kit.Card`).
fn package_of(view: &ViewDecl) -> Option<&str> {
    view.name
        .as_str()
        .split_once('.')
        .map(|(package, _)| package)
}

/// Whether `view` is the program's root, which nothing calls.
fn is_root(program: &Resolved, view: &ViewDecl) -> bool {
    program
        .views
        .first()
        .is_some_and(|root| root.name == view.name)
}

/// Where a drop lands: a block of a container element and an index in it,
/// with the line drawn there and the container's outline.
#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    /// The file the container is written in.
    pub file: String,
    /// The container, in the file as the frame was drawn from it.
    pub container: NodeRef,
    /// The place in its block.
    pub index: usize,
    /// The insertion line, in the preview's logical pixels.
    pub line: Area,
    /// The container's outline.
    pub around: Area,
}

/// The documents of the files of one frame's program, parsed once each.
struct Seen<'p> {
    program: &'p Resolved,
    docs: HashMap<String, Option<Document>>,
}

impl<'p> Seen<'p> {
    fn new(program: &'p Resolved) -> Self {
        Self {
            program,
            docs: HashMap::new(),
        }
    }

    /// The file `file` as the frame was drawn from it.
    fn doc(&mut self, file: &str) -> Option<&Document> {
        let program = self.program;
        self.docs
            .entry(file.to_string())
            .or_insert_with(|| {
                program
                    .text_of(file)
                    .and_then(|text| Document::new(text.to_string()).ok())
            })
            .as_ref()
    }
}

/// The node of `doc` written at `element`'s span, if it is one.
fn node_of(doc: &Document, element: &RecordedElement) -> Option<NodeRef> {
    props::node_at(doc, Span::new(element.span.start, element.span.end))
}

/// The drop target at `point` of a frame: the innermost container under it
/// that takes children (not one of `moving`, nor inside one), and the place
/// in it the point is at along its main axis.
#[must_use]
pub fn target(
    record: &FrameRecord,
    program: &Resolved,
    point: (f32, f32),
    moving: &[NodePath],
) -> Option<Target> {
    let mut seen = Seen::new(program);
    for element in record.elements.iter().rev() {
        let [left, top, width, height] = element.rect;
        if !(point.0 >= left && point.0 < left + width && point.1 >= top && point.1 < top + height)
        {
            continue;
        }
        let kind = pick::kind_of(record, element);
        let takes = intrinsics::lookup(kind)
            .is_some_and(|entry| entry.children && !intrinsics::is_nav_container(kind))
            && !matches!(
                kind,
                "Canvas" | "Overlay" | "Window" | "Panel" | "MenuBar" | "Menu"
            );
        if !takes {
            continue;
        }
        let Some((file, true)) = pick::file_of(record, element) else {
            continue;
        };
        let file = file.to_string();
        let Some(doc) = seen.doc(&file) else {
            continue;
        };
        let Some(container) = node_of(doc, element) else {
            continue;
        };
        if moving.iter().any(|m| container.path.starts_with(m)) {
            continue;
        }
        let Some(Member::Element(el)) = doc.member(&container.path) else {
            continue;
        };
        let count = el.children.len();
        let places = places(record, element, doc, &container.path);
        let along_x = kind == "Row";
        let at = if along_x { point.0 } else { point.1 };
        let around = area(element.rect);
        let (index, edge) = match places.iter().find(|(_, place)| {
            let middle = if along_x {
                place[0] + place[2] / 2.0
            } else {
                place[1] + place[3] / 2.0
            };
            middle > at
        }) {
            Some((index, place)) => (*index, if along_x { place[0] } else { place[1] }),
            None => (
                count,
                places
                    .last()
                    .map_or(if along_x { left } else { top }, |(_, place)| {
                        if along_x {
                            place[0] + place[2]
                        } else {
                            place[1] + place[3]
                        }
                    }),
            ),
        };
        let edge = f64::from(edge);
        let line = if along_x {
            Area {
                x: edge - 1.0,
                y: around.y,
                w: 2.0,
                h: around.h,
            }
        } else {
            Area {
                x: around.x,
                y: edge - 1.0,
                w: around.w,
                h: 2.0,
            }
        };
        return Some(Target {
            file,
            container,
            index,
            line,
            around,
        });
    }
    None
}

/// The children of `element` drawn in the frame, each as the index in the
/// block of `container` it is written at, in that order: a child drawn by a
/// `for` or a `when` is at the index of the `for` or the `when`, and one
/// drawn by a view call at the index of the call.
fn places(
    record: &FrameRecord,
    element: &RecordedElement,
    doc: &Document,
    container: &NodePath,
) -> Vec<(usize, [f32; 4])> {
    let depth = container.steps.len();
    let dictionary = record.dictionary.as_deref();
    let mut out: Vec<(usize, [f32; 4])> = Vec::new();
    for child in pick::children_of(record, element) {
        // Where the child is written, or the call that drew it.
        let path = node_of(doc, child)
            .map(|n| n.path)
            .filter(|p| p.starts_with(container))
            .or_else(|| {
                let mut inst = child.inst;
                while let Some(instance) = dictionary.and_then(|d| d.instance(inst)) {
                    let span = Span::new(instance.call.start, instance.call.end);
                    if let Some(node) =
                        props::node_at(doc, span).filter(|n| n.path.starts_with(container))
                    {
                        return Some(node.path);
                    }
                    inst = instance.parent;
                }
                None
            });
        let Some(Step::Child(index)) = path.as_ref().and_then(|p| p.steps.get(depth)) else {
            continue;
        };
        let index = *index as usize;
        match out.iter_mut().find(|(i, _)| *i == index) {
            // Several drawn from one member: their union.
            Some((_, rect)) => *rect = union(*rect, child.rect),
            None => out.push((index, child.rect)),
        }
    }
    out.sort_by_key(|(index, _)| *index);
    out
}

fn union(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    let x = a[0].min(b[0]);
    let y = a[1].min(b[1]);
    [
        x,
        y,
        (a[0] + a[2]).max(b[0] + b[2]) - x,
        (a[1] + a[3]).max(b[1] + b[3]) - y,
    ]
}

/// `node`, seen in `seen_text`, found in `doc` by its path: only when the
/// node there is the same text.
fn rebase(seen_text: &str, node: &NodeRef, doc: &Document) -> Result<NodeRef, Refused> {
    doc.node(&node.path)
        .filter(|now| {
            now.name == node.name && slice(doc.source(), now.span) == slice(seen_text, node.span)
        })
        .ok_or_else(|| {
            Refused::Nothing(
                "the file changed since the preview drew it; try again once it redraws".to_string(),
            )
        })
}

/// The selected elements as the frame drew them: their file and their nodes
/// in it, in the order they are written, all in one file.
struct Picked {
    file: String,
    program: Arc<Resolved>,
    nodes: Vec<NodeRef>,
}

impl Picked {
    fn seen_text(&self) -> Result<&str, Refused> {
        self.program
            .text_of(&self.file)
            .ok_or_else(|| Refused::Nothing(format!("{} is not a file of the program", self.file)))
    }
}

/// How many spaces `text` has before byte `at` on its line.
fn column_of(text: &str, at: usize) -> usize {
    let start = text[..at].rfind('\n').map_or(0, |n| n + 1);
    at - start
}

/// The comment lines right above byte `at` of `text`, which travel with the
/// member that starts there, as their own text with no indent.
fn comments_above(text: &str, at: usize) -> Vec<&str> {
    let start = text[..at].rfind('\n').map_or(0, |n| n + 1);
    let mut lines = Vec::new();
    for line in text[..start].lines().rev() {
        let trimmed = line.trim();
        if trimmed.starts_with("//") {
            lines.push(trimmed);
        } else {
            break;
        }
    }
    lines.reverse();
    lines
}

/// `text`, a member written at `column`, with that indent taken from each
/// line after its first.
fn dedent(text: &str, column: usize) -> String {
    let mut out = String::with_capacity(text.len());
    for (n, line) in text.split('\n').enumerate() {
        if n > 0 {
            out.push('\n');
            let indent = line.len() - line.trim_start_matches(' ').len();
            out.push_str(&line[indent.min(column)..]);
        } else {
            out.push_str(line);
        }
    }
    out
}

/// `members`, byld text, laid out as `byard fmt` lays out a view's body,
/// from column 0.
///
/// # Errors
///
/// When it is not members of a view body.
pub fn formatted_members(members: &str) -> Result<String, Refused> {
    let wrapped = format!("View Copied() {{\n{members}\n}}\n");
    let formatted = byard_compiler::fmt::format(&wrapped).map_err(|e| match e {
        // The line in the text itself, not in the view it was wrapped in.
        FmtError::Syntax {
            line,
            column,
            message,
        } => Refused::Edit(format!(
            "not byld members: {}:{column}: {message}",
            line.saturating_sub(1).max(1)
        )),
        FmtError::ChangedMeaning => Refused::Edit(format!("not byld members: {e}")),
    })?;
    let body = formatted
        .strip_prefix("View Copied() {\n")
        .and_then(|b| b.strip_suffix("}\n"))
        .ok_or_else(|| Refused::Edit("not byld members".to_string()))?;
    Ok(body
        .lines()
        .map(|line| line.strip_prefix("    ").unwrap_or(line))
        .collect::<Vec<_>>()
        .join("\n"))
}

/// The members of `text`, each as its own text with its comments.
fn split_members(text: &str) -> Result<Vec<String>, Refused> {
    let formatted = formatted_members(text)?;
    let wrapped = format!("View Pasted() {{\n{formatted}\n}}\n");
    let doc = Document::new(wrapped).map_err(|e| Refused::Edit(e.to_string()))?;
    let source = doc.source();
    let count = doc.parsed().views.first().map_or(0, |view| view.body.len());
    let mut out = Vec::new();
    // Each member's path is the view's, one step down; the view's name is
    // shared (a symbol), not copied.
    let view = byard_compiler::symbol::Symbol::intern("Pasted");
    for at in 0..count {
        let Some(node) = doc.node(&NodePath::view(view.clone()).child(at)) else {
            continue;
        };
        let start = node.span.start as usize;
        let mut member = comments_above(source, start).join("\n");
        if !member.is_empty() {
            member.push('\n');
        }
        member.push_str(&dedent(slice(source, node.span), column_of(source, start)));
        out.push(member);
    }
    if out.is_empty() {
        return Err(Refused::Nothing(
            "the clipboard holds no element".to_string(),
        ));
    }
    Ok(out)
}

/// A name that is a byld view name: a capital, then letters and digits.
fn is_view_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(char::is_uppercase) && chars.all(|c| c.is_alphanumeric() || c == '_')
}

impl Inspector {
    /// The drop target at `point` of `cell`, for a drop of something new
    /// (`moving` empty) or of the selected elements.
    #[must_use]
    pub fn target_at(&self, cell: &str, point: (f32, f32), moving: bool) -> Option<Target> {
        let moved = if moving {
            self.picked()
                .map(|p| p.nodes.into_iter().map(|n| n.path).collect())
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        self.host
            .read_drawn(cell, |record, program| {
                target(record, program, point, &moved)
            })
            .flatten()
    }

    /// The selected elements, as the frame drew them, in written order.
    fn picked(&self) -> Result<Picked, Refused> {
        let selected = self.selection.get();
        if selected.keys.is_empty() {
            return Err(Refused::Nothing("nothing is selected".to_string()));
        }
        self.host
            .read_drawn(&selected.cell, |record, program| {
                let mut seen = Seen::new(program);
                let mut file: Option<String> = None;
                let mut nodes = Vec::new();
                for key in &selected.keys {
                    let element = pick::by_key(record, *key).ok_or_else(|| {
                        Refused::Nothing("the selection is not drawn".to_string())
                    })?;
                    let (path, project) = pick::file_of(record, element).ok_or_else(|| {
                        Refused::Nothing("the selection is not written in a file".to_string())
                    })?;
                    if !project {
                        return Err(Refused::Nothing(format!("{path} is a package's file")));
                    }
                    if file.as_deref().is_some_and(|f| f != path) {
                        return Err(Refused::Nothing(
                            "the selection is in two files".to_string(),
                        ));
                    }
                    file = Some(path.to_string());
                    let doc = seen
                        .doc(path)
                        .ok_or_else(|| Refused::Nothing(format!("{path} does not parse")))?;
                    let node = node_of(doc, element).ok_or_else(|| {
                        Refused::Nothing(format!(
                            "a {} drawn by code is not one element of the file",
                            pick::kind_of(record, element)
                        ))
                    })?;
                    if !nodes.contains(&node) {
                        nodes.push(node);
                    }
                }
                nodes.sort_by_key(|n: &NodeRef| n.span.start);
                Ok(Picked {
                    file: file.unwrap_or_default(),
                    program: Arc::clone(program),
                    nodes,
                })
            })
            .ok_or_else(|| Refused::Nothing("the selection is not drawn".to_string()))?
    }

    /// Writes `source` (a palette entry's byld) where `point` of `cell` is:
    /// the drop target there.
    ///
    /// # Errors
    ///
    /// Why nothing was written: no container there, or the check.
    pub fn place(
        &self,
        editor: &Editor,
        cell: &str,
        point: (f32, f32),
        source: &str,
    ) -> Result<(), Refused> {
        if source.is_empty() {
            return Err(Refused::Nothing("this entry cannot be dropped".to_string()));
        }
        let target = self
            .target_at(cell, point, false)
            .ok_or_else(|| Refused::Nothing("nothing there takes children".to_string()))?;
        let seen = self.seen_text(cell, &target.file)?;
        editor.apply_with(&target.file, |doc| {
            let container = rebase(&seen, &target.container, doc)?;
            doc.apply(&Change::InsertChild {
                container,
                index: target.index,
                source: source.to_string(),
                placement: Placement::Auto,
            })
            .map(|_| ())
            .map_err(|e| Refused::Edit(e.to_string()))
        })?;
        self.host.refresh();
        Ok(())
    }

    /// The text of `file` as `cell`'s last frame was drawn from it.
    fn seen_text(&self, cell: &str, file: &str) -> Result<String, Refused> {
        self.host
            .read_drawn(cell, |_, program| program.text_of(file).map(str::to_string))
            .flatten()
            .ok_or_else(|| Refused::Nothing(format!("{file} is not drawn")))
    }

    /// Moves the selected elements to the drop target at `point` of the
    /// selection's cell, in their order: one edit.
    ///
    /// # Errors
    ///
    /// Why nothing was written: no target, a target in another view or
    /// inside what moves, or the check (an element that reads a name not in
    /// scope there).
    pub fn move_to(&self, editor: &Editor, point: (f32, f32)) -> Result<(), Refused> {
        let picked = self.picked()?;
        let cell = self.selection.get().cell;
        let target = self
            .target_at(&cell, point, true)
            .ok_or_else(|| Refused::Nothing("nothing there takes children".to_string()))?;
        let view = picked.nodes.first().map(|n| n.path.view.clone());
        if target.file != picked.file || Some(&target.container.path.view) != view.as_ref() {
            return Err(Refused::Nothing(
                "a move goes within its view; moves across views are copy and paste".to_string(),
            ));
        }
        let seen = picked.seen_text()?;
        editor.apply_with(&picked.file, |doc| {
            let container = rebase(seen, &target.container, doc)?;
            let mut nodes = picked
                .nodes
                .iter()
                .map(|n| rebase(seen, n, doc))
                .collect::<Result<Vec<_>, _>>()?;
            let mut index = target.index;
            let mut container_path = container.path;
            // One at a time, in written order; each move shifts the paths of
            // what is after it.
            while !nodes.is_empty() {
                let node = nodes.remove(0);
                let (block, at) = node
                    .path
                    .parent()
                    .ok_or_else(|| Refused::Nothing("only an element moves".to_string()))?;
                // The place in the target once the element left its block.
                let to = if block == container_path && at < index {
                    index - 1
                } else {
                    index
                };
                let container = doc
                    .node(&container_path)
                    .ok_or_else(|| Refused::Nothing("the target is gone".to_string()))?;
                let applied = doc
                    .apply(&Change::MoveTo {
                        element: node.clone(),
                        container,
                        index: to,
                        placement: Placement::Auto,
                        drop_empty_block: true,
                    })
                    .map_err(|e| Refused::Edit(e.to_string()))?;
                // Where the moved element is now, from the inverse: the next
                // goes after it.
                let moved = match &applied.inverse {
                    Change::MoveTo { element, .. } => element.path.clone(),
                    _ => return Err(Refused::Edit("a move gave no place".to_string())),
                };
                let (now_block, now_at) = moved
                    .parent()
                    .ok_or_else(|| Refused::Edit("a move gave no place".to_string()))?;
                container_path = now_block;
                index = now_at + 1;
                for other in &mut nodes {
                    let shifted = other
                        .path
                        .after_removal(&node.path)
                        .map(|p| p.after_insertion(&moved))
                        .ok_or_else(|| {
                            Refused::Nothing("an element moves into another that moves".to_string())
                        })?;
                    *other = doc
                        .node(&shifted)
                        .ok_or_else(|| Refused::Edit("a moved element is gone".to_string()))?;
                }
            }
            Ok(())
        })?;
        self.host.refresh();
        Ok(())
    }

    /// Wraps the selected siblings in `wrapper`: one edit.
    ///
    /// # Errors
    ///
    /// Why nothing was written: elements that are not siblings, or the
    /// check.
    pub fn wrap(&self, editor: &Editor, wrapper: Wrapper) -> Result<(), Refused> {
        let picked = self.picked()?;
        let seen = picked.seen_text()?;
        editor.apply_with(&picked.file, |doc| {
            let elements = picked
                .nodes
                .iter()
                .map(|n| rebase(seen, n, doc))
                .collect::<Result<Vec<_>, _>>()?;
            doc.apply(&Change::Wrap {
                elements,
                wrapper,
                layout: WrapLayout::Auto,
            })
            .map(|_| ())
            .map_err(|e| Refused::Edit(e.to_string()))
        })?;
        self.host.refresh();
        Ok(())
    }

    /// Replaces the selected container with its children: one edit.
    ///
    /// # Errors
    ///
    /// Why nothing was written: several selected, an element that cannot
    /// be unwrapped, or the check.
    pub fn unwrap(&self, editor: &Editor) -> Result<(), Refused> {
        let picked = self.picked()?;
        let [node] = picked.nodes.as_slice() else {
            return Err(Refused::Nothing("unwrap takes one element".to_string()));
        };
        let seen = picked.seen_text()?;
        editor.apply_with(&picked.file, |doc| {
            let element = rebase(seen, node, doc)?;
            doc.apply(&Change::Unwrap { element })
                .map(|_| ())
                .map_err(|e| Refused::Edit(e.to_string()))
        })?;
        self.selection.clear();
        self.host.refresh();
        Ok(())
    }

    /// Deletes the selected elements, with the comments that travel with
    /// them: one edit.
    ///
    /// # Errors
    ///
    /// Why nothing was written: the check (a name another element reads).
    pub fn delete(&self, editor: &Editor) -> Result<(), Refused> {
        let picked = self.picked()?;
        let seen = picked.seen_text()?;
        editor.apply_with(&picked.file, |doc| {
            let nodes = picked
                .nodes
                .iter()
                .map(|n| rebase(seen, n, doc))
                .collect::<Result<Vec<_>, _>>()?;
            // The last first, so the paths of the ones before stay right.
            for node in nodes.into_iter().rev() {
                let element = doc
                    .node(&node.path)
                    .ok_or_else(|| Refused::Edit("an element to delete is gone".to_string()))?;
                doc.apply(&Change::Remove {
                    element,
                    drop_empty_block: true,
                })
                .map_err(|e| Refused::Edit(e.to_string()))?;
            }
            Ok(())
        })?;
        self.selection.clear();
        self.host.refresh();
        Ok(())
    }

    /// Writes a copy of the selected element after it, its anchor renamed
    /// (RFC-0078 Q10): one edit.
    ///
    /// # Errors
    ///
    /// Why nothing was written.
    pub fn duplicate(&self, editor: &Editor) -> Result<(), Refused> {
        let picked = self.picked()?;
        let [node] = picked.nodes.as_slice() else {
            return Err(Refused::Nothing("duplicate takes one element".to_string()));
        };
        let seen = picked.seen_text()?;
        let source = copy_of(seen, node)?;
        editor.apply_with(&picked.file, |doc| {
            let node = rebase(seen, node, doc)?;
            let source = rename_anchor(doc, &node, &source);
            let (block, at) = node
                .path
                .parent()
                .ok_or_else(|| Refused::Nothing("only an element is duplicated".to_string()))?;
            let container = doc
                .node(&block)
                .ok_or_else(|| Refused::Edit("its block is gone".to_string()))?;
            doc.apply(&Change::InsertChild {
                container,
                index: at + 1,
                source,
                placement: Placement::Auto,
            })
            .map(|_| ())
            .map_err(|e| Refused::Edit(e.to_string()))
        })?;
        self.host.refresh();
        Ok(())
    }

    /// The selected elements as byld, with the comments that travel with
    /// them, formatted from column 0: what Copy puts on the clipboard.
    ///
    /// # Errors
    ///
    /// When nothing is selected or it cannot be read.
    pub fn copy(&self) -> Result<String, Refused> {
        let picked = self.picked()?;
        let seen = picked.seen_text()?;
        let members = picked
            .nodes
            .iter()
            .map(|n| copy_of(seen, n))
            .collect::<Result<Vec<_>, _>>()?;
        formatted_members(&members.join("\n"))
    }

    /// Writes the members `text` holds (what Copy, or an editor, put on the
    /// clipboard) after the selected element: one edit.
    ///
    /// # Errors
    ///
    /// When nothing is selected, the text is not byld members, or the
    /// check.
    pub fn paste(&self, editor: &Editor, text: &str) -> Result<(), Refused> {
        let picked = self.picked()?;
        let Some(last) = picked.nodes.last() else {
            return Err(Refused::Nothing("select where to paste".to_string()));
        };
        let members = split_members(text)?;
        let seen = picked.seen_text()?;
        editor.apply_with(&picked.file, |doc| {
            let node = rebase(seen, last, doc)?;
            let (block, at) = node
                .path
                .parent()
                .ok_or_else(|| Refused::Nothing("paste after an element".to_string()))?;
            for (n, source) in members.into_iter().enumerate() {
                let container = doc
                    .node(&block)
                    .ok_or_else(|| Refused::Edit("its block is gone".to_string()))?;
                doc.apply(&Change::InsertChild {
                    container,
                    index: at + 1 + n,
                    source,
                    placement: Placement::Auto,
                })
                .map_err(|e| Refused::Edit(e.to_string()))?;
            }
            Ok(())
        })?;
        self.host.refresh();
        Ok(())
    }

    /// Makes a new view `name` of the selected elements and puts a call of
    /// it where each was (RFC-0078 §4, "Extract view"). The literals that
    /// differ between the elements become the view's parameters, each call
    /// passing its own; comments go with what they were written beside.
    /// One edit.
    ///
    /// # Errors
    ///
    /// When the name is not a new view name, the elements are not the same
    /// shape, or the check (an element that reads a name of its view).
    pub fn extract(&self, editor: &Editor, name: &str) -> Result<(), Refused> {
        if !is_view_name(name) {
            return Err(Refused::Nothing(format!(
                "`{name}` is not a view's name: a capital letter, then letters and digits"
            )));
        }
        let picked = self.picked()?;
        let seen = picked.seen_text()?;
        let texts: Vec<&str> = picked.nodes.iter().map(|n| slice(seen, n.span)).collect();
        let shape = Extraction::of(&texts)?;
        let first = picked
            .nodes
            .first()
            .ok_or_else(|| Refused::Nothing("nothing is selected".to_string()))?;
        let view = first.path.view.clone();
        let inject = picked
            .program
            .views
            .iter()
            .find(|v| v.name == view)
            .and_then(theme_alias);
        let body = shape.body(column_of(seen, first.span.start as usize));
        let mut source = format!("View {name}({}) {{\n", shape.params());
        if let Some(alias) = inject.filter(|a| body.contains(&format!("{a}."))) {
            source.push_str("    inject Theme as ");
            source.push_str(alias);
            source.push_str("\n\n");
        }
        for line in body.lines() {
            if line.is_empty() {
                source.push('\n');
            } else {
                source.push_str("    ");
                source.push_str(line);
                source.push('\n');
            }
        }
        source.push('}');
        let calls: Vec<String> = (0..texts.len()).map(|k| shape.call(name, k)).collect();
        editor.apply_with(&picked.file, |doc| {
            let nodes = picked
                .nodes
                .iter()
                .map(|n| rebase(seen, n, doc))
                .collect::<Result<Vec<_>, _>>()?;
            let after = doc
                .node(&NodePath::view(view.clone()))
                .ok_or_else(|| Refused::Edit("the view is gone".to_string()))?;
            doc.apply(&Change::InsertView { after, source })
                .map_err(|e| Refused::Edit(e.to_string()))?;
            // The last first: a call replaces each element in its place,
            // with the comments that were above it.
            for (node, call) in nodes.iter().zip(&calls).rev() {
                let (block, at) = node
                    .path
                    .parent()
                    .ok_or_else(|| Refused::Nothing("only elements are extracted".to_string()))?;
                let start = node.span.start as usize;
                let mut member = comments_above(doc.source(), start).join("\n");
                if !member.is_empty() {
                    member.push('\n');
                }
                member.push_str(call);
                let element = doc
                    .node(&node.path)
                    .ok_or_else(|| Refused::Edit("an element is gone".to_string()))?;
                doc.apply(&Change::Remove {
                    element,
                    drop_empty_block: false,
                })
                .map_err(|e| Refused::Edit(e.to_string()))?;
                let container = doc
                    .node(&block)
                    .ok_or_else(|| Refused::Edit("its block is gone".to_string()))?;
                doc.apply(&Change::InsertChild {
                    container,
                    index: at,
                    source: member,
                    placement: Placement::Auto,
                })
                .map_err(|e| Refused::Edit(e.to_string()))?;
            }
            Ok(())
        })?;
        self.selection.clear();
        self.host.refresh();
        Ok(())
    }
}

/// The name `view` gives the theme.
fn theme_alias(view: &ViewDecl) -> Option<&str> {
    view.body.iter().find_map(|m| match m {
        Member::Inject {
            ty: Type::Named { name, .. },
            name: alias,
            ..
        } if name.as_str() == "Theme" => Some(alias.as_str()),
        _ => None,
    })
}

/// `node`'s member as byld with the comments above it, from column 0.
fn copy_of(seen: &str, node: &NodeRef) -> Result<String, Refused> {
    let start = node.span.start as usize;
    let text = slice(seen, node.span);
    if text.is_empty() {
        return Err(Refused::Nothing(
            "the element is not in the file".to_string(),
        ));
    }
    let mut out = comments_above(seen, start).join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    out.push_str(&dedent(text, column_of(seen, start)));
    Ok(out)
}

/// `source`, a copy of `node`, with its anchor (`as name`) renamed to the
/// first `name2`, `name3`, ... the view does not use.
fn rename_anchor(doc: &Document, node: &NodeRef, source: &str) -> String {
    let Some(Member::Element(el)) = doc.member(&node.path) else {
        return source.to_string();
    };
    let Some(anchor) = el.anchor_name.as_ref().map(|a| a.as_str().to_string()) else {
        return source.to_string();
    };
    let view_text = doc
        .parsed()
        .views
        .iter()
        .find(|v| v.name == node.path.view)
        .map_or("", |v| slice(doc.source(), v.span));
    // One of the first `used + 1` numbered names is free: the view
    // anchors `used` names at most.
    let used = view_text.matches("as ").count();
    let free = (2..=used + 2)
        .map(|n| format!("{anchor}{n}"))
        .find(|candidate| !view_text.contains(&format!("as {candidate}")))
        .unwrap_or_else(|| format!("{anchor}2"));
    source.replacen(&format!("as {anchor}"), &format!("as {free}"), 1)
}

/// What the selected elements have in common, and the literals in which
/// they differ: the parameters of an extracted view.
struct Extraction {
    /// The first element's text, cut at each differing literal: the parts
    /// between them.
    pieces: Vec<String>,
    /// For each differing literal: the parameter's name, its type, and its
    /// text in each element.
    params: Vec<(String, &'static str, Vec<String>)>,
}

impl Extraction {
    /// The extraction of `texts`, elements that must be the same tokens but
    /// for literals.
    fn of(texts: &[&str]) -> Result<Self, Refused> {
        let lexed: Vec<Vec<(Token, Span)>> = texts
            .iter()
            .map(|t| byard_compiler::lexer::lex(t).tokens)
            .collect();
        let first = lexed
            .first()
            .ok_or_else(|| Refused::Nothing("nothing is selected".to_string()))?;
        if lexed.iter().any(|l| l.len() != first.len()) {
            return Err(Refused::Nothing(
                "the elements are not the same shape: only their literals may differ".to_string(),
            ));
        }
        let mut pieces = Vec::new();
        let mut params: Vec<(String, &'static str, Vec<String>)> = Vec::new();
        let mut cut = 0usize;
        for (at, (token, span)) in first.iter().enumerate() {
            let texts_here: Vec<&str> = lexed
                .iter()
                .zip(texts)
                .map(|(l, t)| &t[l[at].1.start as usize..l[at].1.end as usize])
                .collect();
            let literal = literal_type(token, texts_here[0]);
            let same = lexed
                .iter()
                .all(|l| std::mem::discriminant(&l[at].0) == std::mem::discriminant(token));
            if !same {
                return Err(Refused::Nothing(
                    "the elements are not the same shape: only their literals may differ"
                        .to_string(),
                ));
            }
            let differs = texts_here.iter().any(|t| *t != texts_here[0]);
            match (literal, differs) {
                (Some(ty), true) => {
                    pieces.push(texts[0][cut..span.start as usize].to_string());
                    cut = span.end as usize;
                    let name = param_name(first, at, &params);
                    params.push((
                        name,
                        ty,
                        texts_here.iter().map(|t| (*t).to_string()).collect(),
                    ));
                }
                (None, true) => {
                    return Err(Refused::Nothing(
                        "the elements are not the same shape: only their literals may differ"
                            .to_string(),
                    ));
                }
                (_, false) => {}
            }
        }
        pieces.push(texts[0][cut..].to_string());
        Ok(Self { pieces, params })
    }

    /// The view's parameters, `label: Str, gap: Int`.
    fn params(&self) -> String {
        self.params
            .iter()
            .map(|(name, ty, _)| format!("{name}: {ty}"))
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// The view's body: the first element with each differing literal
    /// replaced by its parameter, from column 0. `column` is where the
    /// first element was written.
    fn body(&self, column: usize) -> String {
        let mut out = String::new();
        for (n, piece) in self.pieces.iter().enumerate() {
            out.push_str(piece);
            if let Some((name, _, _)) = self.params.get(n) {
                out.push_str(name);
            }
        }
        dedent(&out, column)
    }

    /// The call of the view `name` for element `k`.
    fn call(&self, name: &str, k: usize) -> String {
        let args = self
            .params
            .iter()
            .map(|(param, _, values)| format!("{param}: {}", values[k]))
            .collect::<Vec<_>>()
            .join(", ");
        format!("{name}({args})")
    }
}

/// The type a literal token has as a parameter, if it is a literal.
fn literal_type(token: &Token, text: &str) -> Option<&'static str> {
    match token {
        Token::IntLit(_) => Some("Int"),
        Token::FloatLit(_) => Some("Float"),
        // A text with an interpolation reads names: it is not a literal.
        Token::StrLit if !text.replace("\\{", "").contains('{') => Some("Str"),
        _ => None,
    }
}

/// A name for the literal at token `at`: the attribute or argument name
/// before it (`gap: 4` is `gap`), or `text` for an element's content, made
/// unique among `taken`.
fn param_name(
    tokens: &[(Token, Span)],
    at: usize,
    taken: &[(String, &'static str, Vec<String>)],
) -> String {
    let base = match (
        at.checked_sub(2).map(|i| &tokens[i].0),
        at.checked_sub(1).map(|i| &tokens[i].0),
    ) {
        (Some(Token::Ident(name)), Some(Token::Colon)) => name.as_str().to_string(),
        _ => "text".to_string(),
    };
    if !taken.iter().any(|(n, _, _)| *n == base) {
        return base;
    }
    // One of the first `taken.len() + 1` numbered names is free.
    (2..=taken.len() + 2)
        .map(|n| format!("{base}{n}"))
        .find(|candidate| !taken.iter().any(|(n, _, _)| n == candidate))
        .unwrap_or(base)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn members_are_split_and_formatted_from_column_zero() {
        let members =
            split_members("// the title\nText(\"a\")   #[color: 0x1]\n  Row {\n Spacer\n}")
                .unwrap();
        assert_eq!(
            members,
            [
                "// the title\nText(\"a\") #[color: 0x1]",
                "Row {\n    Spacer\n}"
            ]
        );
        assert!(split_members("").is_err());
        assert!(split_members("View X() {}").is_err());
    }

    #[test]
    fn literals_that_differ_become_parameters_named_after_their_attribute() {
        let shape = Extraction::of(&[
            "Row #[gap: 4] {\n    Text(\"One\")\n    Text(\"x\") #[size: 12]\n}",
            "Row #[gap: 8] {\n    Text(\"Two\")\n    Text(\"x\") #[size: 12]\n}",
        ])
        .unwrap();
        assert_eq!(shape.params(), "gap: Int, text: Str");
        assert_eq!(shape.call("Line", 1), "Line(gap: 8, text: \"Two\")");
        assert_eq!(
            shape.body(0),
            "Row #[gap: gap] {\n    Text(text)\n    Text(\"x\") #[size: 12]\n}"
        );
        // Not the same shape: a name differs.
        assert!(Extraction::of(&["Text(a)", "Text(b)"]).is_err());
        assert!(Extraction::of(&["Text(\"a\")", "Row {}"]).is_err());
        // An interpolation is not a literal.
        assert!(Extraction::of(&["Text(\"{a}\")", "Text(\"{b}\")"]).is_err());
    }

    #[test]
    fn a_view_name_is_capitalised() {
        assert!(is_view_name("Badge2"));
        assert!(!is_view_name("badge"));
        assert!(!is_view_name("Bad ge"));
        assert!(!is_view_name(""));
    }
}
