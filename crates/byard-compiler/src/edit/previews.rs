//! Writing a `preview` beside the view it draws, and taking one away
//! (RFC-0077 §7, RFC-0078 §1): what Glowjar's "write this preview" does with
//! the values it made up for a view that had none.
//!
//! A preview is a declaration of the file, not a member of a view, so it goes
//! after the view: after the previews already right after it, when there are
//! some, so a view's previews stay together in the order they were written.

use super::compose::Stages;
use super::error::{EditError, SourceKind, SourceProblem};
use super::path::{NodePath, NodeRef};
use super::plan::{Ctx, Plan, broke, pending};
use crate::diagnostics::Span;
use crate::fmt::Edit;
use crate::parser::ast::PreviewDecl;
use crate::parser::{ParsedFile, parse};
use crate::symbol::Symbol;

fn refuse(problem: SourceProblem) -> EditError {
    EditError::Source {
        kind: SourceKind::Preview,
        problem,
    }
}

/// The one preview `source` declares, which must draw `view`.
fn the_preview(source: &str, view: &Symbol) -> Result<PreviewDecl, EditError> {
    if source.trim().is_empty() {
        return Err(refuse(SourceProblem::Empty));
    }
    let ParsedFile {
        imports,
        views,
        fns,
        records,
        consts,
        enums,
        previews,
        errors,
    } = parse(source);
    if let Some(error) = errors.first() {
        return Err(refuse(SourceProblem::DoesNotParse(error.headline())));
    }
    let others = imports.len() + views.len() + fns.len() + records.len() + consts.len();
    let mut previews = previews.into_iter();
    match (previews.next(), previews.next()) {
        (Some(preview), None) if others + enums.len() == 0 && preview.call.name == *view => {
            Ok(preview)
        }
        _ => Err(refuse(SourceProblem::NotOne)),
    }
}

/// Where a new preview of `view` goes: after the view, and after the previews
/// written right after it with no other declaration between.
pub(super) fn insertion_point(file: &ParsedFile, view_span: Span) -> usize {
    // Every top-level declaration's start, but the previews'.
    let mut next = u32::MAX;
    let mut later = |span: Span| {
        if span.start >= view_span.end && span.start < next {
            next = span.start;
        }
    };
    file.imports.iter().for_each(|d| later(d.span));
    file.views.iter().for_each(|d| later(d.span));
    file.fns.iter().for_each(|d| later(d.span));
    file.records.iter().for_each(|d| later(d.span));
    file.consts.iter().for_each(|d| later(d.span));
    file.enums.iter().for_each(|d| later(d.span));
    let end = file
        .previews
        .iter()
        .filter(|p| p.span.start >= view_span.end && p.span.end <= next)
        .map(|p| p.span.end)
        .max()
        .unwrap_or(view_span.end);
    end as usize
}

/// Plans writing `source`, one `preview` of the view `view` names, after it.
pub(super) fn insert_preview<'s>(
    cx: &Ctx<'s, '_>,
    view: &NodeRef,
    source: &str,
) -> Result<Plan<'s>, EditError> {
    let Some(decl) = cx.file.views.iter().find(|v| v.name == view.path.view) else {
        return Err(EditError::Stale {
            node: view.name.clone(),
            path: view.path.clone(),
        });
    };
    if !view.path.steps.is_empty() || decl.span != view.span || decl.name != view.name {
        return Err(EditError::Stale {
            node: view.name.clone(),
            path: view.path.clone(),
        });
    }
    let preview = the_preview(source, &decl.name)?;
    let at = insertion_point(cx.file, decl.span);
    let body = source.trim();
    let text = format!("\n\n{body}");
    let mut stages = Stages::new(cx.text);
    let inserted = at + 2..at + text.len();
    stages.push_quiet(vec![Edit {
        start: at,
        end: at,
        text,
    }]);
    stages.touch(inserted);
    let index = cx
        .file
        .previews
        .iter()
        .filter(|p| (p.span.start as usize) < at)
        .count();
    let name = preview.name.clone();
    Ok(Plan {
        stages,
        expect: Box::new(move |file: &mut ParsedFile| {
            (index <= file.previews.len()).then(|| file.previews.insert(index, preview))
        }),
        inverse: super::Change::RemovePreview {
            view: pending(NodePath::view(decl.name.clone())),
            name,
            span: Span::new(0, 0),
        },
    })
}

/// Plans taking the preview `name` of the view `view` names out, with the
/// space between it and what is before it.
pub(super) fn remove_preview<'s>(
    cx: &Ctx<'s, '_>,
    view: &NodeRef,
    name: &str,
    span: Span,
) -> Result<Plan<'s>, EditError> {
    let stale = || EditError::Stale {
        node: Symbol::intern(name),
        path: view.path.clone(),
    };
    let index = cx
        .file
        .previews
        .iter()
        .position(|p| p.name == name && p.call.name == view.path.view && p.span == span)
        .ok_or_else(stale)?;
    let start = cx.text[..span.start as usize].trim_end().len();
    let mut stages = Stages::new(cx.text);
    let removed = cx
        .text
        .get(start..span.end as usize)
        .ok_or_else(|| broke(view))?;
    let source = removed.trim().to_string();
    stages.push_quiet(vec![Edit {
        start,
        end: span.end as usize,
        text: String::new(),
    }]);
    Ok(Plan {
        stages,
        expect: Box::new(move |file: &mut ParsedFile| {
            (index < file.previews.len()).then(|| {
                file.previews.remove(index);
            })
        }),
        inverse: super::Change::InsertPreview {
            view: pending(NodePath::view(view.path.view.clone())),
            source,
        },
    })
}

/// The span of the preview `name` of `view` in `file`, for an inverse.
pub(super) fn settle_preview(file: &ParsedFile, view: &Symbol, name: &str) -> Option<Span> {
    file.previews
        .iter()
        .find(|p| p.name == name && p.call.name == *view)
        .map(|p| p.span)
}

#[cfg(test)]
mod tests {
    use super::super::{Change, Document, NodePath, edit};
    use crate::fmt::format;
    use crate::parser::parse;
    use crate::symbol::Symbol;

    const FILE: &str = "\
// A tile.
View Tile(label: Str) {
    Text(label)
}

preview \"one\" { Tile(label: \"One\") }

// Next.
View Pill(text: Str) {
    Text(text)
}
";

    fn view(doc: &Document, name: &str) -> super::NodeRef {
        doc.node(&NodePath::view(Symbol::intern(name))).unwrap()
    }

    #[test]
    fn a_preview_goes_after_the_view_and_its_previews_and_undoes_byte_for_byte() {
        let mut doc = Document::new(FILE.to_string()).unwrap();
        let tile = view(&doc, "Tile");
        let applied = doc
            .apply(&Change::InsertPreview {
                view: tile,
                source: "preview \"two\" { Tile(label: \"Two\") }".to_string(),
            })
            .unwrap();
        let text = doc.source().to_string();
        assert_eq!(
            text,
            FILE.replace(
                "{ Tile(label: \"One\") }\n",
                "{ Tile(label: \"One\") }\n\npreview \"two\" { Tile(label: \"Two\") }\n"
            )
        );
        assert_eq!(format(&text).unwrap(), text, "fmt leaves it as written");
        let back = edit(&text, &applied.inverse).unwrap();
        assert_eq!(super::super::compose::splice(&text, &back.edits), FILE);
    }

    #[test]
    fn a_view_with_no_preview_gets_one_right_after_it() {
        let mut doc = Document::new(FILE.to_string()).unwrap();
        let pill = view(&doc, "Pill");
        doc.apply(&Change::InsertPreview {
            view: pill,
            source: "preview \"made up\" {\n    Pill(text: \"text\")\n}".to_string(),
        })
        .unwrap();
        assert!(
            doc.source().ends_with(
                "    Text(text)\n}\n\npreview \"made up\" {\n    Pill(text: \"text\")\n}\n"
            ),
            "{}",
            doc.source()
        );
        assert_eq!(parse(doc.source()).previews.len(), 2);
        assert_eq!(format(doc.source()).unwrap(), doc.source());
    }

    #[test]
    fn what_is_not_one_preview_of_the_view_is_refused() {
        let doc = Document::new(FILE.to_string()).unwrap();
        for wrong in [
            "",
            "preview \"x\" { Pill(text: \"a\") }",
            "preview \"x\" { Tile(label: \"a\") } preview \"y\" { Tile(label: \"b\") }",
            "View X() { Text(\"x\") }",
            "preview \"x\" { Tile(label: ",
        ] {
            let change = Change::InsertPreview {
                view: view(&doc, "Tile"),
                source: wrong.to_string(),
            };
            assert!(
                matches!(edit(FILE, &change), Err(super::EditError::Source { .. })),
                "{wrong:?}"
            );
        }
    }
}
