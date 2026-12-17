//! `textDocument/references`: every place a name is written that stands for
//! the same thing as the name under the cursor.
//!
//! A name is found by what it stands for, not by its text: a `var` called
//! like a view is not a use of the view, and a loop variable that shadows a
//! parameter is not a use of the parameter. A local of a view's body is
//! looked for in its file alone; a view, a function, a type, an enum, one of
//! their cases or a parameter of a view or function is looked for in every
//! file of the project and of the packages it reaches, since a call in any of
//! them names it.

use lsp_types::{Location, Position};

use crate::semantic::index::Target;
use crate::semantic::workspace::{FileView, Resolved, Workspace};

/// Every place the name at `pos` of the workspace's first file is written,
/// its declaration among them when `include_declaration` is set. `None` when
/// no name is written at `pos`.
#[must_use]
pub fn handle_references(
    workspace: &Workspace,
    pos: Position,
    include_declaration: bool,
) -> Option<Vec<Location>> {
    let file = workspace.view(0)?;
    let offset = file.line_index.position_to_offset(file.text, pos)?;
    let occurrence = file.index.at(offset)?;
    let target = workspace.target(0, occurrence)?;
    let mut locations = Vec::new();
    match &target {
        Resolved::Local { file: at, binding } => {
            let Some(view) = workspace.view(*at) else {
                return Some(locations);
            };
            let wanted = Target::Binding(*binding);
            for occurrence in view.index.occurrences() {
                if occurrence.target == wanted && (include_declaration || !occurrence.decl) {
                    locations.push(view.location(occurrence.span));
                }
            }
        }
        Resolved::Global(key) => {
            for at in 0..workspace.files().len() {
                let Some(view) = workspace.view(at) else {
                    continue;
                };
                for occurrence in view.index.occurrences() {
                    if occurrence.decl && !include_declaration {
                        continue;
                    }
                    // Only a name spelled like the declaration can stand for
                    // it, so the resolution, which walks the imports, is made
                    // for those alone.
                    if written(&view, &occurrence.target) != key.last() {
                        continue;
                    }
                    if workspace.target(at, occurrence).as_ref() == Some(&target) {
                        locations.push(view.location(occurrence.span));
                    }
                }
            }
        }
    }
    Some(locations)
}

/// The name as written at an occurrence of `view`.
fn written<'a>(view: &FileView<'a>, target: &'a Target) -> &'a byard_compiler::Symbol {
    match target {
        Target::Binding(binding) => &view.index.binding(*binding).name,
        Target::Name(name) => name.last(),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use lsp_types::Range;

    use super::*;
    use crate::semantic::workspace::{FileSource, PackageId, PackageSpec, WorkspaceFile};
    use crate::state::document::Document;

    fn doc(name: &str, text: &str) -> Arc<Document> {
        let path = std::env::temp_dir().join("refs").join(name);
        let uri = crate::semantic::workspace::uri_of(&path).unwrap();
        Arc::new(Document::new(uri, Some(1), text.to_string()))
    }

    fn workspace(files: &[Arc<Document>]) -> Workspace {
        Workspace::new(
            vec![PackageSpec::default()],
            files
                .iter()
                .map(|d| WorkspaceFile {
                    package: PackageId::ROOT,
                    source: FileSource::Open(Arc::clone(d)),
                })
                .collect(),
        )
    }

    /// The position of the `nth` (from 0) `needle` in `text`.
    fn at(text: &str, needle: &str, nth: usize) -> Position {
        let offset = text.match_indices(needle).nth(nth).unwrap().0;
        let line = text[..offset].matches('\n').count();
        let column = offset - text[..offset].rfind('\n').map_or(0, |n| n + 1);
        Position::new(line as u32, column as u32)
    }

    fn ranges(found: &[Location], uri_of: &Arc<Document>) -> Vec<Range> {
        found
            .iter()
            .filter(|l| l.uri == uri_of.uri)
            .map(|l| l.range)
            .collect()
    }

    #[test]
    fn a_view_is_found_in_every_file_that_calls_it() {
        let parts = doc(
            "parts.byd",
            "View Heading(text: Str) {\n    Text(text)\n}\n",
        );
        let list = doc(
            "list.byd",
            "View List() {\n    Heading(\"a\")\n    Heading(text: \"b\")\n}\n",
        );
        let main = doc(
            "main.byd",
            "View Main() {\n    var Heading = 1\n    List()\n}\n",
        );
        let ws = workspace(&[Arc::clone(&list), Arc::clone(&parts), Arc::clone(&main)]);
        let found = handle_references(&ws, at(&list.content, "Heading", 0), true).unwrap();
        assert_eq!(ranges(&found, &list).len(), 2);
        assert_eq!(ranges(&found, &parts).len(), 1);
        // The `var` spelled like the view is not the view.
        assert_eq!(ranges(&found, &main), []);

        let without = handle_references(&ws, at(&list.content, "Heading", 0), false).unwrap();
        assert_eq!(ranges(&without, &parts), []);
        assert_eq!(without.len(), 2);
    }

    #[test]
    fn a_var_is_found_without_the_view_it_is_spelled_like() {
        let main = doc(
            "main.byd",
            "View Main() {\n    var Heading = 1\n    Text(\"{Heading}\")\n    Heading(text: \"x\")\n}\nView Heading(text: Str) {\n    Text(text)\n}\n",
        );
        let ws = workspace(&[Arc::clone(&main)]);
        let found = handle_references(&ws, at(&main.content, "Heading", 0), true).unwrap();
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(found.iter().all(|l| l.range.start.line <= 2));
    }

    #[test]
    fn a_parameter_is_found_at_its_uses_and_at_the_labels_of_calls() {
        let card = doc("card.byd", "View Card(title: Str) {\n    Text(title)\n}\n");
        let main = doc(
            "main.byd",
            "View Main() {\n    let title = \"x\"\n    Card(title: title)\n}\n",
        );
        let ws = workspace(&[Arc::clone(&card), Arc::clone(&main)]);
        let found = handle_references(&ws, at(&card.content, "title", 0), true).unwrap();
        // The declaration, its use, and the label in main (not main's `let`).
        assert_eq!(ranges(&found, &card).len(), 2);
        let in_main = ranges(&found, &main);
        assert_eq!(
            in_main,
            vec![Range::new(Position::new(2, 9), Position::new(2, 14))]
        );
    }

    #[test]
    fn a_loop_variable_shadowing_a_local_is_its_own() {
        let main = doc(
            "main.byd",
            "View Main() {\n    let item = 1\n    for item in [1, 2] {\n        Text(\"{item}\")\n    }\n    Text(\"{item}\")\n}\n",
        );
        let ws = workspace(&[Arc::clone(&main)]);
        let outer = handle_references(&ws, at(&main.content, "item", 0), true).unwrap();
        let lines: Vec<u32> = outer.iter().map(|l| l.range.start.line).collect();
        assert_eq!(lines, vec![1, 5]);
        let inner = handle_references(&ws, at(&main.content, "item", 1), true).unwrap();
        let lines: Vec<u32> = inner.iter().map(|l| l.range.start.line).collect();
        assert_eq!(lines, vec![2, 3]);
    }

    #[test]
    fn nothing_is_found_where_no_name_is_written() {
        let main = doc("main.byd", "View Main() {\n    Text(\"x\")\n}\n");
        let ws = workspace(&[Arc::clone(&main)]);
        assert!(handle_references(&ws, Position::new(1, 10), true).is_none());
    }
}
