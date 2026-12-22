//! Structural edits on the canvas (G11, RFC-0078 §4): an entry placed from
//! the palette where the insertion line shows, an element moved with its
//! comments, wrap and unwrap, delete and duplicate, Copy as formatted byld
//! that pastes and checks, refusals that say why and write nothing, and a
//! view extracted from the selection.

use std::path::{Path, PathBuf};

use byard_compiler::edit::Wrapper;
use glowjar::canvas::structure;

use crate::canvas::{project, texts};
use crate::properties::{Bench, bench};

const MAIN: &str = "\
View Main() {
    Column #[p: 8, gap: 8] {
        // The title.
        Text(\"Title\")
        Row #[gap: 4] {
            Text(\"A\")
            Text(\"B\")
        }
        for item in [\"x\", \"y\"] key item {
            Text(item)
        }
    }
}

preview \"main\" #[size: (300, 200)] { Main() }
";

/// A project of `MAIN`, its canvas drawn, and the cell of its preview.
fn main_bench(name: &str) -> (PathBuf, Bench, String) {
    let root = project(name, &[("main.byd", MAIN)]);
    let bench = bench(&root, "src/main.byd");
    let cell = bench.cell("Main/main");
    (root, bench, cell)
}

fn read(root: &Path) -> String {
    std::fs::read_to_string(root.join("src/main.byd")).unwrap()
}

/// The middle of the rectangle `r`, moved by `dx` and `dy`.
fn mid(r: [f32; 4], dx: f32, dy: f32) -> (f32, f32) {
    (r[0] + r[2] / 2.0 + dx, r[1] + r[3] / 2.0 + dy)
}

#[test]
fn a_button_placed_between_the_texts_of_a_row_is_written_at_the_insertion_line() {
    let (root, bench, cell) = main_bench("structure-place");
    let a = bench.key(&root, &cell, "Text", "Text(\"A\")");
    let b = bench.key(&root, &cell, "Text", "Text(\"B\")");
    let (ra, rb) = (bench.rect(&cell, a), bench.rect(&cell, b));
    // Just right of A's middle: between A and B.
    let at = (ra[0] + ra[2] * 0.75, ra[1] + ra[3] / 2.0);
    let target = bench.inspector.target_at(&cell, at, false).unwrap();
    assert_eq!(target.index, 1, "{target:#?}");
    assert_eq!(target.container.name.as_str(), "Row");
    // The line is drawn between the two, upright, as tall as the row.
    let line = target.line;
    assert!(
        line.x >= f64::from(ra[0] + ra[2]) - 1.0 && line.x <= f64::from(rb[0]),
        "{line:?} {ra:?} {rb:?}"
    );
    assert!(line.w <= 2.0 && line.h >= f64::from(ra[3]), "{line:?}");

    // What the inspector sends while the entry is aimed there.
    bench
        .selection
        .set_placing(Some(glowjar::canvas::selection::Placing {
            name: "Button".to_string(),
            source: "Button(\"Button\")".to_string(),
        }));
    bench.selection.aim(Some(glowjar::canvas::selection::Aim {
        cell: cell.clone(),
        at,
        moving: false,
    }));
    let state = bench.state();
    assert_eq!(state.placing, "Button");
    assert_eq!(state.aim_cell, cell);
    assert_eq!(state.insertion.len(), 1);
    assert_eq!(state.into.len(), 1);

    let before = read(&root);
    bench.redrawn(&cell, || {
        bench
            .inspector
            .place(&bench.editor, &cell, at, "Button(\"Button\")")
            .unwrap();
    });
    assert_eq!(
        read(&root),
        before.replacen(
            "Text(\"A\")\n            Text(\"B\")",
            "Text(\"A\")\n            Button(\"Button\")\n            Text(\"B\")",
            1
        )
    );
    assert!(texts(&bench.host, &cell).contains(&"Button".to_string()));
    bench.editor.undo().unwrap();
    assert_eq!(read(&root), before);
}

#[test]
fn a_moved_element_takes_its_comment_and_undo_gives_back_the_bytes() {
    let (root, bench, cell) = main_bench("structure-move");
    bench.select(&root, &cell, "Text", "Text(\"Title\")");
    let b = bench.key(&root, &cell, "Text", "Text(\"B\")");
    // Right of B's middle: after B, at the end of the row.
    let at = mid(bench.rect(&cell, b), bench.rect(&cell, b)[2] * 0.3, 0.0);
    let before = read(&root);
    bench.redrawn(&cell, || {
        bench.inspector.move_to(&bench.editor, at).unwrap();
    });
    assert_eq!(
        read(&root),
        "\
View Main() {
    Column #[p: 8, gap: 8] {
        Row #[gap: 4] {
            Text(\"A\")
            Text(\"B\")
            // The title.
            Text(\"Title\")
        }
        for item in [\"x\", \"y\"] key item {
            Text(item)
        }
    }
}

preview \"main\" #[size: (300, 200)] { Main() }
"
    );
    bench.editor.undo().unwrap();
    assert_eq!(read(&root), before);
}

#[test]
fn two_siblings_wrapped_in_a_column_and_unwrapped_give_back_the_bytes() {
    let (root, bench, cell) = main_bench("structure-wrap");
    let a = bench.key(&root, &cell, "Text", "Text(\"A\")");
    let b = bench.key(&root, &cell, "Text", "Text(\"B\")");
    bench.selection.select(&cell, Some(a), false);
    bench.selection.select(&cell, Some(b), true);
    let before = read(&root);
    bench.redrawn(&cell, || {
        bench
            .inspector
            .wrap(&bench.editor, Wrapper::Column)
            .unwrap();
    });
    assert_eq!(
        read(&root),
        before.replacen(
            "            Text(\"A\")\n            Text(\"B\")\n",
            "            Column {\n                Text(\"A\")\n                Text(\"B\")\n            }\n",
            1
        )
    );
    bench.select(&root, &cell, "Column", "Column {");
    bench.redrawn(&cell, || {
        bench.inspector.unwrap(&bench.editor).unwrap();
    });
    assert_eq!(read(&root), before);
    assert_eq!(
        bench.selection.get().keys.len(),
        0,
        "an unwrapped element is gone"
    );
}

#[test]
fn duplicate_writes_a_copy_after_the_element_and_delete_takes_it_away() {
    let (root, bench, cell) = main_bench("structure-duplicate");
    bench.select(&root, &cell, "Text", "Text(\"Title\")");
    let before = read(&root);
    bench.redrawn(&cell, || {
        bench.inspector.duplicate(&bench.editor).unwrap();
    });
    let twice = before.replacen(
        "        // The title.\n        Text(\"Title\")\n",
        "        // The title.\n        Text(\"Title\")\n        // The title.\n        Text(\"Title\")\n",
        1,
    );
    assert_eq!(read(&root), twice);
    bench.select(&root, &cell, "Text", "Text(\"Title\")");
    bench.redrawn(&cell, || {
        bench.inspector.delete(&bench.editor).unwrap();
    });
    assert_eq!(read(&root), before);
}

#[test]
fn copy_gives_formatted_byld_that_pastes_and_checks() {
    let (root, bench, cell) = main_bench("structure-copy");
    bench.select(&root, &cell, "Row", "Row #[gap: 4]");
    let copied = bench.inspector.copy().unwrap();
    assert_eq!(
        copied,
        "Row #[gap: 4] {\n    Text(\"A\")\n    Text(\"B\")\n}"
    );
    // An element and its comment, from column 0.
    bench.select(&root, &cell, "Text", "Text(\"Title\")");
    assert_eq!(
        bench.inspector.copy().unwrap(),
        "// The title.\nText(\"Title\")"
    );
    // Pasted after the title, indented where it lands.
    let before = read(&root);
    bench.redrawn(&cell, || {
        bench.inspector.paste(&bench.editor, &copied).unwrap();
    });
    let pasted = read(&root);
    assert_eq!(byard_compiler::fmt::format(&pasted).unwrap(), pasted);
    assert_eq!(
        pasted,
        before.replacen(
            "        Text(\"Title\")\n",
            "        Text(\"Title\")\n        Row #[gap: 4] {\n            Text(\"A\")\n            \
             Text(\"B\")\n        }\n",
            1
        )
    );
    assert_eq!(
        texts(&bench.host, &cell)
            .iter()
            .filter(|t| t.as_str() == "A")
            .count(),
        2
    );
    // Text from an editor that is not byld writes nothing, and says why.
    bench.select(&root, &cell, "Text", "Text(\"Title\")");
    let refused = bench
        .inspector
        .paste(&bench.editor, "Row #[gap: 4 {")
        .unwrap_err();
    assert!(
        refused.to_string().starts_with("not byld members"),
        "{refused}"
    );
    assert_eq!(read(&root), pasted);
}

#[test]
fn edits_that_cannot_be_made_say_why_and_write_nothing() {
    let (root, bench, cell) = main_bench("structure-refused");
    let before = read(&root);

    // A text that reads the loop's `item`, moved out of the loop, would
    // read a name not in scope: the check refuses it.
    bench.select(&root, &cell, "Text", "Text(item)");
    let title = bench.key(&root, &cell, "Text", "Text(\"Title\")");
    let at = mid(
        bench.rect(&cell, title),
        0.0,
        -bench.rect(&cell, title)[3] * 0.3,
    );
    let refused = bench.inspector.move_to(&bench.editor, at).unwrap_err();
    assert!(refused.to_string().contains("item"), "{refused}");
    assert_eq!(read(&root), before);

    // Elements that are not siblings are not wrapped together.
    let a = bench.key(&root, &cell, "Text", "Text(\"A\")");
    bench.selection.select(&cell, Some(title), false);
    bench.selection.select(&cell, Some(a), true);
    let refused = bench
        .inspector
        .wrap(&bench.editor, Wrapper::Row)
        .unwrap_err();
    assert!(refused.to_string().contains("can be wrapped"), "{refused}");
    assert_eq!(read(&root), before);

    // An entry that cannot be dropped, and a drop on no container.
    let refused = bench
        .inspector
        .place(&bench.editor, &cell, (2.0, 2.0), "")
        .unwrap_err();
    assert!(
        refused.to_string().contains("cannot be dropped"),
        "{refused}"
    );
    let refused = bench
        .inspector
        .place(&bench.editor, &cell, (299.0, 199.0), "Spacer")
        .unwrap_err();
    assert!(refused.to_string().contains("takes children"), "{refused}");
    assert_eq!(read(&root), before);
}

#[test]
fn a_view_extracted_from_two_rows_takes_the_differing_text_as_a_parameter() {
    let list = "\
View List() {
    inject Theme as t

    Column #[p: 8, gap: 8] {
        // First line.
        Row #[gap: 4] {
            Text(\"A\") #[color: t.primary]
            Text(\"x\")
        }
        Row #[gap: 4] {
            Text(\"B\") #[color: t.primary]
            Text(\"x\")
        }
    }
}

preview \"list\" #[size: (300, 200)] { List() }
";
    let root = project(
        "structure-extract",
        &[
            ("main.byd", "View Main() { Text(\"main\") }\n"),
            ("list.byd", list),
        ],
    );
    let bench = bench(&root, "src/list.byd");
    let cell = bench.cell("List/list");
    let read = || std::fs::read_to_string(root.join("src/list.byd")).unwrap();
    let drawn_before = texts(&bench.host, &cell);
    let first = bench.key(
        &root,
        &cell,
        "Row",
        "Row #[gap: 4] {\n            Text(\"A\")",
    );
    let second = bench.key(
        &root,
        &cell,
        "Row",
        "Row #[gap: 4] {\n            Text(\"B\")",
    );
    bench.selection.select(&cell, Some(first), false);
    bench.selection.select(&cell, Some(second), true);

    // A name that is not a view's is refused before anything is read.
    let refused = bench.inspector.extract(&bench.editor, "line").unwrap_err();
    assert!(
        refused.to_string().contains("not a view's name"),
        "{refused}"
    );

    bench.redrawn(&cell, || {
        bench.inspector.extract(&bench.editor, "Line").unwrap();
    });
    assert_eq!(
        read(),
        "\
View List() {
    inject Theme as t

    Column #[p: 8, gap: 8] {
        // First line.
        Line(text: \"A\")
        Line(text: \"B\")
    }
}

preview \"list\" #[size: (300, 200)] { List() }

View Line(text: Str) {
    inject Theme as t

    Row #[gap: 4] {
        Text(text) #[color: t.primary]
        Text(\"x\")
    }
}
"
    );
    // Written as `byard fmt` writes it, and the preview draws the same
    // texts as before.
    assert_eq!(byard_compiler::fmt::format(&read()).unwrap(), read());
    assert_eq!(texts(&bench.host, &cell), drawn_before);
    // One edit: undo gives back the file.
    bench.editor.undo().unwrap();
    assert_eq!(read(), list);
}

#[test]
fn the_palette_lists_the_intrinsics_and_the_project_views() {
    let root = project(
        "structure-palette",
        &[
            ("main.byd", "View Main() { Text(\"main\") }\n"),
            (
                "parts.byd",
                "View Badge(label: Str) {\n    Text(label)\n}\n\n\
                 preview \"badge\" { Badge(label: \"New\") }\n",
            ),
        ],
    );
    let bench = bench(&root, "src/parts.byd");
    let program = bench.host.program().unwrap();
    let items = structure::palette(&program);
    let find = |name: &str| {
        items
            .iter()
            .find(|i| i.name == name)
            .unwrap_or_else(|| panic!("no {name} in {items:#?}"))
    };
    assert_eq!(find("Row").group, "Layout");
    assert_eq!(find("Button").source, "Button(\"Button\")");
    let badge = find("Badge");
    assert_eq!(badge.group, "Views");
    assert!(badge.source.starts_with("Badge(label: "), "{badge:#?}");
    // The root view, which nothing calls, is not offered.
    assert!(items.iter().all(|i| i.name != "Main"), "{items:#?}");
    // An input that binds a `var` is set up in the editor.
    let field = find("TextField");
    assert!(
        field.source.is_empty() && !field.needs.is_empty(),
        "{field:#?}"
    );
}
