//! Control flow and locked parts on the canvas (RFC-0078 §3): the `when`s a
//! preview draws and the branch each shows, the items of a `for` that copy
//! its first, the view a double click enters, and why an element cannot be
//! edited.
//!
//! Everything here is read from a frame record and the program it was drawn
//! from: no interpreter is asked.

use byard_compiler::diagnostics::Span;
use byard_compiler::interp::intrinsics;
use byard_compiler::parser::ast::Member;
use byard_compiler::resolve::ViewDeclaration;
use byard_core::inspect::{FileSpan, FrameRecord, RecordedElement, SourceOrigin};
use smallvec::SmallVec;

use super::inspector::Area;
use super::project::Resolved;
use super::seen::Seen;
use crate::words::{self, Arg, Language};

/// Where an element of a frame comes from: its own span and the calls of the
/// view instances it is drawn in, innermost first. Two elements of one frame
/// with the same origin are the same member drawn twice: items of a `for`.
fn origin(record: &FrameRecord, element: &RecordedElement) -> SmallVec<[FileSpan; 4]> {
    let mut out = SmallVec::new();
    out.push(element.span);
    let Some(dictionary) = record.dictionary.as_deref() else {
        return out;
    };
    let mut inst = element.inst;
    // A chain is as deep as the views nest; the bound only guards a record
    // whose parents loop.
    for _ in 0..dictionary.instances.len() {
        let Some(instance) = dictionary.instance(inst) else {
            break;
        };
        out.push(instance.call);
        inst = instance.parent;
    }
    out
}

/// The first element of `record` drawn from the same member as `element`,
/// when `element` is not it: `element` is then an item of a `for` after the
/// first, a copy of the template the first item stands for.
#[must_use]
pub fn first_copy<'r>(
    record: &'r FrameRecord,
    element: &RecordedElement,
) -> Option<&'r RecordedElement> {
    let own = origin(record, element);
    let first = record
        .elements
        .iter()
        .find(|e| e.span == element.span && origin(record, e) == own)?;
    (first.key != element.key).then_some(first)
}

/// Why `element` cannot be edited on the canvas, as RFC-0078 §3's table
/// words it, or `None` when it can be.
#[must_use]
pub fn lock_reason(
    record: &FrameRecord,
    element: &RecordedElement,
    kind: &str,
    declarations: &[ViewDeclaration],
) -> Option<String> {
    lock_reason_in(Language::En, record, element, kind, declarations)
}

/// [`lock_reason`] written in `lang`.
#[must_use]
pub fn lock_reason_in(
    lang: Language,
    record: &FrameRecord,
    element: &RecordedElement,
    kind: &str,
    declarations: &[ViewDeclaration],
) -> Option<String> {
    let dictionary = record.dictionary.as_deref()?;
    let file = usize::try_from(element.span.file)
        .ok()
        .and_then(|at| dictionary.files.get(at));
    match file.map(|f| &f.origin) {
        Some(SourceOrigin::Package(name)) => {
            return Some(words::say(
                lang,
                "in the package `{name}`",
                &[("name", Arg::from(name.as_str()))],
            ));
        }
        None => {
            return Some(words::tr(lang, "not written in a file of the program").to_owned());
        }
        Some(SourceOrigin::Project) => {}
    }
    if intrinsics::lookup_in(declarations, kind).is_none() {
        return Some(words::tr(lang, "drawn by Rust").to_owned());
    }
    if matches!(kind, "Canvas" | "Overlay") {
        return Some(words::tr(lang, "has its own editor, not in this version").to_owned());
    }
    if first_copy(record, element).is_some() {
        return Some(words::tr(lang, "inside a `for` item: edit the first").to_owned());
    }
    None
}

/// The view instance a double click on `element` enters: the view called by
/// the view the cell previews, which `element` is drawn in. `None` when
/// `element` is written in the previewed view itself.
#[must_use]
pub fn entered_view<'r>(record: &'r FrameRecord, element: &RecordedElement) -> Option<&'r str> {
    let dictionary = record.dictionary.as_deref()?;
    let mut inst = element.inst;
    let mut below = None;
    for _ in 0..dictionary.instances.len() {
        let instance = dictionary.instance(inst)?;
        if instance.parent == 0 {
            // `inst` is the previewed view; the one below it is entered.
            return below
                .and_then(|b: u32| dictionary.instance(b))
                .and_then(|i| dictionary.name(i.view));
        }
        below = Some(inst);
        inst = instance.parent;
    }
    None
}

/// A `when` of the views a cell draws, and the branch it shows.
#[derive(Debug, Clone, Default, PartialEq, byard::IntoHostValue)]
pub struct Branches {
    /// Names it: its file and where it starts there, `src/parts.byd:812`.
    pub id: String,
    /// The file it is written in.
    pub file: String,
    /// Where its `when` starts in the file, in bytes.
    pub at: i64,
    /// Its line in the file, from 1.
    pub line: i64,
    /// Its condition, as written.
    pub label: String,
    /// Whether the preview draws its `then` branch.
    #[host(rename = "thenDrawn")]
    pub then_drawn: bool,
    /// Whether it has an `else`.
    #[host(rename = "hasElse")]
    pub has_else: bool,
    /// The branch the canvas forces, `then` or `else`, or the empty text
    /// when the condition decides.
    pub forced: String,
    /// Where the drawn branch is, in the preview: none when it draws
    /// nothing, or one area.
    pub area: Vec<Area>,
}

/// A `when` the canvas draws with a branch of its choosing, by where it is
/// written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Forced {
    /// The file, as a record names it (`src/parts.byd`).
    pub file: String,
    /// Where the `when` starts in it, in bytes.
    pub at: u32,
    /// `true` for its `then` branch.
    pub take: bool,
}

/// One place a frame drew from: a span in a file, and the element drawn.
struct Drawn<'r> {
    path: &'r str,
    start: u32,
    end: u32,
    rect: [f32; 4],
}

/// The `when`s of the views `record` draws, each with the branch it shows
/// and where, in written order of each file; `forced` says which the canvas
/// forces.
#[must_use]
pub fn whens(record: &FrameRecord, program: &Resolved, forced: &[Forced]) -> Vec<Branches> {
    let Some(dictionary) = record.dictionary.as_deref() else {
        return Vec::new();
    };
    let path_of = |file: u32| {
        usize::try_from(file)
            .ok()
            .and_then(|at| dictionary.files.get(at))
            .filter(|f| f.origin == SourceOrigin::Project)
            .map(|f| f.path.as_str())
    };
    let mut drawn: Vec<Drawn<'_>> = Vec::new();
    for element in &record.elements {
        for span in origin(record, element) {
            if let Some(path) = path_of(span.file) {
                drawn.push(Drawn {
                    path,
                    start: span.start,
                    end: span.end,
                    rect: element.rect,
                });
            }
        }
    }
    // The views the frame runs: every instance's, wherever it drew.
    let mut views: Vec<(String, Span)> = Vec::new();
    for instance in &dictionary.instances {
        let Some(name) = dictionary.name(instance.view) else {
            continue;
        };
        let Some(decl) = program.views.iter().find(|v| v.name.as_str() == name) else {
            continue;
        };
        if let Some(place) = program.path_of(decl.span) {
            if !views.contains(&place) {
                views.push(place);
            }
        }
    }
    views.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.start.cmp(&b.1.start)));
    let mut seen = Seen::new(program);
    let mut out = Vec::new();
    for (path, span) in views {
        let Some(doc) = seen.doc(&path) else {
            continue;
        };
        let source = doc.source();
        let Some(view) = doc.parsed().views.iter().find(|v| v.span == span) else {
            continue;
        };
        let mut found = Vec::new();
        collect_whens(&view.body, &mut found);
        for (at, cond, then, els) in found {
            let inside = |range: Option<Span>| {
                range.map(|r| {
                    drawn
                        .iter()
                        .filter(|d| d.path == path && d.start >= r.start && d.end <= r.end)
                        .map(|d| d.rect)
                        .collect::<Vec<_>>()
                })
            };
            let then_rects = inside(then).unwrap_or_default();
            let else_rects = inside(els).unwrap_or_default();
            let then_drawn = !then_rects.is_empty();
            let rects = if then_drawn { then_rects } else { else_rects };
            let (line, _) = byard_compiler::resolve::line_col(source, at as usize);
            out.push(Branches {
                id: format!("{path}:{at}"),
                file: path.clone(),
                at: i64::from(at),
                line: i64::try_from(line).unwrap_or(0),
                label: source
                    .get(cond.start as usize..cond.end as usize)
                    .unwrap_or("")
                    .to_string(),
                then_drawn,
                has_else: els.is_some(),
                forced: forced
                    .iter()
                    .find(|f| f.file == path && f.at == at)
                    .map(|f| if f.take { "then" } else { "else" })
                    .unwrap_or_default()
                    .to_string(),
                area: union(&rects).into_iter().collect(),
            });
        }
    }
    out
}

/// The `when`s among `members` and in what they hold, in written order:
/// where each starts, its condition's span, and its branches' spans.
fn collect_whens(members: &[Member], out: &mut Vec<(u32, Span, Option<Span>, Option<Span>)>) {
    for member in members {
        match member {
            Member::When {
                cond,
                then,
                els,
                span,
                ..
            } => {
                out.push((
                    span.start,
                    cond.span(),
                    block_span(then),
                    els.as_deref().and_then(block_span),
                ));
                collect_whens(then, out);
                if let Some(els) = els {
                    collect_whens(els, out);
                }
            }
            Member::Element(el) => collect_whens(&el.children, out),
            Member::For { body, .. } => collect_whens(body, out),
            Member::Match { arms, .. } => {
                for arm in arms {
                    collect_whens(&arm.body, out);
                }
            }
            _ => {}
        }
    }
}

/// From the first of `members` to the end of the last.
fn block_span(members: &[Member]) -> Option<Span> {
    let first = members.first()?.span();
    let last = members.last()?.span();
    Some(Span::new(first.start, last.end))
}

/// The smallest area that holds every rect of `rects`.
fn union(rects: &[[f32; 4]]) -> Option<Area> {
    let mut it = rects.iter();
    let first = it.next()?;
    let (mut x0, mut y0, mut x1, mut y1) =
        (first[0], first[1], first[0] + first[2], first[1] + first[3]);
    for r in it {
        x0 = x0.min(r[0]);
        y0 = y0.min(r[1]);
        x1 = x1.max(r[0] + r[2]);
        y1 = y1.max(r[1] + r[3]);
    }
    Some(Area {
        x: f64::from(x0),
        y: f64::from(y0),
        w: f64::from(x1 - x0),
        h: f64::from(y1 - y0),
    })
}

impl super::inspector::Inspector {
    /// Selects, in place of the selected item of a `for`, the same element
    /// in its first item: the one an edit of the template is made through.
    ///
    /// # Errors
    ///
    /// When nothing is selected, or the selection is not an item after the
    /// first.
    pub fn select_first(&self) -> Result<(), super::edits::Refused> {
        let lang = self.language();
        let selected = self.selection.get();
        let key = selected.primary().ok_or_else(|| {
            super::edits::Refused::Nothing(words::tr(lang, "nothing is selected").to_owned())
        })?;
        let first = self
            .host
            .read_record(&selected.cell, |record| {
                let element = super::pick::by_key(record, key)?;
                first_copy(record, element).map(|e| e.key)
            })
            .flatten()
            .ok_or_else(|| {
                super::edits::Refused::Nothing(
                    words::tr(lang, "the selection is not a copy of a `for`'s first item")
                        .to_owned(),
                )
            })?;
        self.selection.select(&selected.cell, Some(first), false);
        Ok(())
    }

    /// Draws the `when` written at `at` of `file` in `cell` with its `then`
    /// branch for `Some(true)`, its `else` for `Some(false)`, or as its
    /// condition reads for `None`. The file does not change.
    pub fn force_branch(&self, cell: &str, file: &str, at: u32, take: Option<bool>) {
        let mut forced: Vec<Forced> = self
            .host
            .forced(cell)
            .iter()
            .filter(|f| !(f.file == file && f.at == at))
            .cloned()
            .collect();
        if let Some(take) = take {
            forced.push(Forced {
                file: file.to_string(),
                at,
                take,
            });
        }
        self.host.force(cell, forced);
        self.selection.touch();
    }
}
