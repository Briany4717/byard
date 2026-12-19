//! Writing a new `View` after another, and taking one away (RFC-0078 §4):
//! what Glowjar's "extract view" writes before it puts calls of the new view
//! where the selection was.
//!
//! A view is a declaration of the file, so it goes after the view it was
//! extracted from, and after that view's previews, as a preview of it would.

use super::compose::Stages;
use super::error::{EditError, SourceKind, SourceProblem};
use super::path::{NodePath, NodeRef};
use super::plan::{Ctx, Plan, broke, pending};
use crate::fmt::Edit;
use crate::parser::ast::ViewDecl;
use crate::parser::{ParsedFile, parse};

fn refuse(problem: SourceProblem) -> EditError {
    EditError::Source {
        kind: SourceKind::View,
        problem,
    }
}

fn stale(node: &NodeRef) -> EditError {
    EditError::Stale {
        node: node.name.clone(),
        path: node.path.clone(),
    }
}

/// The one view `source` declares, whose name `file` does not have.
fn the_view(source: &str, file: &ParsedFile) -> Result<ViewDecl, EditError> {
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
    let others =
        imports.len() + fns.len() + records.len() + consts.len() + enums.len() + previews.len();
    let mut views = views.into_iter();
    match (views.next(), views.next()) {
        (Some(view), None) if others == 0 && !file.views.iter().any(|v| v.name == view.name) => {
            Ok(view)
        }
        _ => Err(refuse(SourceProblem::NotOne)),
    }
}

/// The view `node` names, as its body (a path with no steps).
fn view_of<'f>(file: &'f ParsedFile, node: &NodeRef) -> Result<(usize, &'f ViewDecl), EditError> {
    let found = file
        .views
        .iter()
        .enumerate()
        .find(|(_, v)| v.name == node.path.view)
        .ok_or_else(|| stale(node))?;
    if !node.path.steps.is_empty() || found.1.span != node.span || found.1.name != node.name {
        return Err(stale(node));
    }
    Ok(found)
}

/// Plans writing `source`, one new `View`, after the view `after` names and
/// its previews.
pub(super) fn insert_view<'s>(
    cx: &Ctx<'s, '_>,
    after: &NodeRef,
    source: &str,
) -> Result<Plan<'s>, EditError> {
    let (at_view, decl) = view_of(cx.file, after)?;
    let view = the_view(source, cx.file)?;
    let at = super::previews::insertion_point(cx.file, decl.span);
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
    let index = at_view + 1;
    let name = view.name.clone();
    Ok(Plan {
        stages,
        expect: Box::new(move |file: &mut ParsedFile| {
            (index <= file.views.len()).then(|| file.views.insert(index, view))
        }),
        inverse: super::Change::RemoveView {
            view: pending(NodePath::view(name)),
        },
    })
}

/// Plans taking the view `view` names out, with the space between it and
/// what is before it.
pub(super) fn remove_view<'s>(cx: &Ctx<'s, '_>, view: &NodeRef) -> Result<Plan<'s>, EditError> {
    let (index, decl) = view_of(cx.file, view)?;
    let before = cx
        .file
        .views
        .get(index.wrapping_sub(1))
        .filter(|_| index > 0)
        .ok_or_else(|| {
            // The view a removed view was written after is what its
            // inverse writes it after again; a file's first view has none.
            refuse(SourceProblem::NotOne)
        })?;
    let span = decl.span;
    let start = cx.text[..span.start as usize].trim_end().len();
    let source = cx
        .text
        .get(start..span.end as usize)
        .ok_or_else(|| broke(view))?
        .trim()
        .to_string();
    let mut stages = Stages::new(cx.text);
    stages.push_quiet(vec![Edit {
        start,
        end: span.end as usize,
        text: String::new(),
    }]);
    Ok(Plan {
        stages,
        expect: Box::new(move |file: &mut ParsedFile| {
            (index < file.views.len()).then(|| {
                file.views.remove(index);
            })
        }),
        inverse: super::Change::InsertView {
            after: pending(NodePath::view(before.name.clone())),
            source,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::super::{Change, Document, NodePath, edit};
    use crate::fmt::format;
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

    fn tile(doc: &Document) -> super::super::NodeRef {
        doc.node(&NodePath::view(Symbol::intern("Tile"))).unwrap()
    }

    #[test]
    fn a_view_goes_after_the_view_and_its_previews_and_undo_takes_it_away() {
        let mut doc = Document::new(FILE.to_string()).unwrap();
        let after = tile(&doc);
        let applied = doc
            .apply(&Change::InsertView {
                after,
                source: "View Badge(text: Str) {\n    Text(text)\n}".to_string(),
            })
            .unwrap();
        let text = doc.source().to_string();
        assert!(
            text.contains(
                "preview \"one\" { Tile(label: \"One\") }\n\nView Badge(text: Str) {\n    Text(text)\n}\n\n// Next."
            ),
            "{text}"
        );
        assert_eq!(format(&text).unwrap(), text);
        let mut inverse = applied.inverse;
        doc.apply(&inverse).unwrap();
        assert_eq!(doc.source(), FILE);
        // And the inverse of the removal writes it again.
        let mut again = Document::new(text.clone()).unwrap();
        inverse = again
            .apply(&Change::RemoveView {
                view: again
                    .node(&NodePath::view(Symbol::intern("Badge")))
                    .unwrap(),
            })
            .unwrap()
            .inverse;
        assert_eq!(again.source(), FILE);
        again.apply(&inverse).unwrap();
        assert_eq!(again.source(), text);
    }

    #[test]
    fn a_view_whose_name_is_taken_or_that_is_not_one_view_is_refused() {
        let doc = Document::new(FILE.to_string()).unwrap();
        for source in [
            "View Pill() { Text(\"again\") }",
            "View A() { Text(\"a\") }\nView B() { Text(\"b\") }",
            "fn f() -> Int => 1",
            "View Broken( {",
        ] {
            let change = Change::InsertView {
                after: tile(&doc),
                source: source.to_string(),
            };
            assert!(edit(doc.source(), &change).is_err(), "{source}");
        }
    }
}
