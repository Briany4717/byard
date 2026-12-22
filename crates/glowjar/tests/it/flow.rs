//! Control flow, user views and code-only parts on the canvas (G12,
//! RFC-0078 §3): every element of a real file selectable with the reason
//! it is locked, a `when` drawn with either branch without a write, a
//! `for`'s template edited through its first item, the view a double click
//! enters, events given a handler, the code strip, and a file that stops
//! parsing.

use std::path::Path;

use glowjar::canvas::code::code_lines;
use glowjar::canvas::inspector::Input;
use glowjar::canvas::pick;

use crate::canvas::{inventory_copy, texts, wait};
use crate::properties::bench;

/// The reasons RFC-0078 §3 gives an element that cannot be edited.
const REASONS: [&str; 4] = [
    "in the package `",
    "drawn by Rust",
    "has its own editor, not in this version",
    "inside a `for` item: edit the first",
];

#[test]
fn every_element_of_products_is_selectable_and_a_locked_one_says_why() {
    let root = inventory_copy("flow-products");
    let bench = bench(&root, "src/products.byd");
    assert_eq!(bench.state.problem, "", "{:#?}", bench.state);
    let mut editable = 0;
    let mut copies = 0;
    for cell in bench.state.cells.iter().filter(|c| !c.dark) {
        assert!(
            cell.fault.is_empty() && cell.stopped.is_empty(),
            "{cell:#?}"
        );
        let keys: Vec<_> = bench
            .host
            .read_record(&cell.id, |r| r.elements.iter().map(|e| e.key).collect())
            .unwrap();
        assert_ne!(keys.len(), 0);
        for key in keys {
            bench.selection.select(&cell.id, Some(key), false);
            let state = bench.state();
            assert!(state.selected, "{key:?} in {} is not selectable", cell.id);
            if state.locked.is_empty() {
                editable += 1;
            } else {
                assert!(
                    REASONS.iter().any(|r| state.locked.starts_with(r)),
                    "{} in {}: {}",
                    state.kind,
                    cell.id,
                    state.locked
                );
                if state.locked.starts_with("inside a `for`") {
                    assert!(state.first);
                    copies += 1;
                }
            }
        }
    }
    assert!(
        editable > 20 && copies > 10,
        "{editable} editable, {copies} copies"
    );
}

#[test]
fn a_when_draws_either_branch_without_changing_the_file() {
    let root = inventory_copy("flow-when");
    let bench = bench(&root, "src/parts.byd");
    let cell = bench.cell("StockBadge/made up");
    let file = root.join("src/parts.byd");
    let before = std::fs::read_to_string(&file).unwrap();
    bench.selection.press(&cell);
    let state = bench.state();
    assert_eq!(state.branch_cell, cell);
    let labels: Vec<&str> = state.whens.iter().map(|w| w.label.as_str()).collect();
    assert_eq!(
        labels,
        [
            "stockState(qty, min) == \"out\"",
            "stockState(qty, min) == \"low\""
        ]
    );
    // The made-up values are out of stock: the first draws, the second
    // does not.
    let (out, low) = (&state.whens[0], &state.whens[1]);
    assert!(out.then_drawn && !low.then_drawn, "{:#?}", state.whens);
    assert_eq!(out.area.len(), 1);
    assert!(texts(&bench.host, &cell).contains(&"Out".to_string()));

    // The other branch of each: the second `when` drawn, the first not.
    let (out_id, low_id) = (out.id.clone(), low.id.clone());
    let (out_at, low_at) = (out.at, low.at);
    bench.redrawn(&cell, || {
        bench.inspector.force_branch(
            &cell,
            "src/parts.byd",
            u32::try_from(out_at).unwrap(),
            Some(false),
        );
        bench.inspector.force_branch(
            &cell,
            "src/parts.byd",
            u32::try_from(low_at).unwrap(),
            Some(true),
        );
    });
    wait(&bench.host, "the low branch drew", |_| {
        texts(&bench.host, &cell) == ["Low"]
    });
    let state = bench.state();
    let forced: Vec<(&str, &str)> = state
        .whens
        .iter()
        .map(|w| (w.id.as_str(), w.forced.as_str()))
        .collect();
    assert_eq!(
        forced,
        [(out_id.as_str(), "else"), (low_id.as_str(), "then")]
    );
    assert!(!state.whens[0].then_drawn && state.whens[1].then_drawn);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), before);

    // Given back to their conditions.
    bench
        .inspector
        .force_branch(&cell, "src/parts.byd", u32::try_from(out_at).unwrap(), None);
    bench
        .inspector
        .force_branch(&cell, "src/parts.byd", u32::try_from(low_at).unwrap(), None);
    wait(&bench.host, "the conditions drew again", |_| {
        texts(&bench.host, &cell) == ["Out"]
    });
    assert_eq!(std::fs::read_to_string(&file).unwrap(), before);
}

/// The sizes `cell`'s last frame drew the texts of the elements `keys` at.
fn sizes_of(
    bench: &crate::properties::Bench,
    cell: &str,
    keys: &[byard_core::inspect::ElementKey],
) -> Vec<f32> {
    let wanted: Vec<String> = bench
        .host
        .read_record(cell, |record| {
            keys.iter()
                .filter_map(|k| pick::by_key(record, *k))
                .map(|e| record.text_of(e).to_string())
                .collect()
        })
        .unwrap_or_default();
    bench
        .host
        .frame_after(cell, 0)
        .map(|shown| {
            shown
                .frame
                .texts()
                .iter()
                .filter(|t| wanted.contains(&t.text))
                .map(|t| t.font_size)
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn the_first_item_of_a_for_edits_its_template_once_and_every_item_follows() {
    let root = inventory_copy("flow-for");
    let bench = bench(&root, "src/products.byd");
    let cell = bench.cell("ProductList/sample");
    // Every row's SKU, drawn from one `Text` of `ProductRow`.
    let rows: Vec<_> = bench
        .host
        .read_record(&cell, |record| {
            let text = std::fs::read_to_string(root.join("src/products.byd")).unwrap();
            record
                .elements
                .iter()
                .filter(|e| {
                    pick::kind_of(record, e) == "Text"
                        && text[e.span.start as usize..].starts_with("Text(p.sku)")
                })
                .map(|e| e.key)
                .collect()
        })
        .unwrap();
    assert!(rows.len() > 3, "{rows:?}");
    let before = sizes_of(&bench, &cell, &rows);
    assert_eq!(before.len(), rows.len());

    // An item after the first is locked, and points at the first.
    bench.selection.select(&cell, Some(rows[2]), false);
    let state = bench.state();
    assert_eq!(state.locked, "inside a `for` item: edit the first");
    assert!(state.first);
    bench.inspector.select_first().unwrap();
    assert_eq!(bench.selection.get().primary(), Some(rows[0]));
    let state = bench.state();
    assert_eq!(state.locked, "");

    let file = root.join("src/products.byd");
    let text = std::fs::read_to_string(&file).unwrap();
    bench.redrawn(&cell, || {
        bench
            .inspector
            .set(
                &bench.editor,
                "typo",
                Input::Token("headlineSm".to_string()),
            )
            .unwrap();
    });
    let written = std::fs::read_to_string(&file).unwrap();
    assert_eq!(
        written,
        text.replacen(
            "Text(p.sku) #[typo: t.monoSm,",
            "Text(p.sku) #[typo: t.headlineSm,",
            1
        )
    );
    // Every row drew the new size, the same for each.
    let after = sizes_of(&bench, &cell, &rows);
    assert_eq!(after.len(), rows.len());
    assert!(after.iter().all(|s| (s - after[0]).abs() < 0.01));
    assert!((after[0] - before[0]).abs() > 0.5, "{before:?} {after:?}");
}

#[test]
fn an_element_drawn_in_a_called_view_offers_to_enter_it() {
    let root = inventory_copy("flow-enter");
    let bench = bench(&root, "src/dashboard.byd");
    let cell = bench.cell("Dashboard/made up");
    let key = bench.select(&root, &cell, "Text", "Text(label)");
    let state = bench.state();
    assert_eq!(state.view, "Tile");
    assert_eq!(state.enter, "Tile");
    assert_eq!(state.enter_file, "src/parts.byd");
    assert_eq!(state.key, key.0.to_string());
    // An element written in the previewed view itself enters nothing.
    bench.select(&root, &cell, "Column", "Column #[p: 32, gap: 24]");
    assert_eq!(bench.state().enter, "");
}

#[test]
fn add_handler_writes_an_empty_handler_where_the_editor_opens() {
    let root = inventory_copy("flow-handler");
    let bench = bench(&root, "src/parts.byd");
    let cell = bench.cell("Tile/stock value");
    bench.select(&root, &cell, "Column", "Column #[\n        bg: t.paper000");
    let state = bench.state();
    let events: Vec<(&str, &str)> = state
        .groups
        .iter()
        .filter(|g| g.title == "Events")
        .flat_map(|g| g.props.iter())
        .map(|p| (p.name.as_str(), p.form.as_str()))
        .collect();
    assert!(events.contains(&("tap", "unset")), "{events:?}");
    let file = root.join("src/parts.byd");
    let before = std::fs::read_to_string(&file).unwrap();
    let (written_in, line, column) = bench.redrawn(&cell, || {
        bench.inspector.add_handler(&bench.editor, "tap").unwrap()
    });
    assert_eq!(written_in, "src/parts.byd");
    let after = std::fs::read_to_string(&file).unwrap();
    let at = after
        .lines()
        .nth(usize::try_from(line - 1).unwrap())
        .unwrap();
    assert_eq!(
        &at[usize::try_from(column - 1).unwrap()..],
        "tap => {},",
        "{after}"
    );
    assert_eq!(after.len(), before.len() + at.len() + 1);
    // Asked again, it says the handler is there.
    let state = bench.state();
    let tap = state
        .groups
        .iter()
        .flat_map(|g| g.props.iter())
        .find(|p| p.name == "tap")
        .unwrap();
    assert_eq!(tap.form, "locked");
    assert!(bench.inspector.add_handler(&bench.editor, "tap").is_err());
}

#[test]
fn the_code_strip_lists_products_declarations() {
    let text = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/inventory/src/products.byd"),
    )
    .unwrap();
    let lines = code_lines(&text).unwrap();
    let of = |kind: &str| lines.iter().filter(|l| l.kind == kind).count();
    assert!(
        of("var") >= 5 && of("let") >= 3 && of("on change") >= 2,
        "{lines:#?}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.view == "ProductList" && l.text == "var query: Str = \"\"")
    );
}

#[test]
fn a_file_that_stops_parsing_keeps_its_last_render_and_selection() {
    let root = inventory_copy("flow-parse");
    let bench = bench(&root, "src/parts.byd");
    let cell = bench.cell("Tile/stock value");
    let key = bench.select(&root, &cell, "Column", "Column #[\n        bg: t.paper000");
    let file = root.join("src/parts.byd");
    let good = std::fs::read_to_string(&file).unwrap();
    let frames = bench.host.version_of(&cell);
    std::fs::write(&file, good.replacen("View Tile(", "View Tile((", 1)).unwrap();
    let broken = wait(&bench.host, "the error showed", |s| !s.problem.is_empty());
    assert!(broken.problem_line > 0, "{broken:#?}");
    // The last render stays, and the selection with it; nothing is written.
    assert_eq!(bench.host.version_of(&cell), frames);
    assert_eq!(bench.selection.get().primary(), Some(key));
    assert!(
        bench
            .inspector
            .set(&bench.editor, "gap", Input::Number(12.0))
            .is_err()
    );
    std::fs::write(&file, &good).unwrap();
    wait(&bench.host, "the canvas came back", |s| {
        s.problem.is_empty()
    });
    assert_eq!(bench.selection.get().primary(), Some(key));
    let state = bench.state();
    assert!(state.selected && state.kind == "Column", "{state:#?}");
}

#[test]
fn a_selection_names_the_same_element_when_its_file_is_shown_again() {
    let root = inventory_copy("flow-probe");
    let bench = bench(&root, "src/dashboard.byd");
    let cell = bench.cell("Dashboard/made up");
    let key = bench.select(&root, &cell, "Text", "Text(label)");
    let before = bench.state();
    bench.host.show(crate::canvas::show(&root, "src/parts.byd"));
    wait(&bench.host, "parts", |s| {
        s.file == "src/parts.byd" && crate::canvas::drawn(s)
    });
    bench
        .host
        .show(crate::canvas::show(&root, "src/dashboard.byd"));
    wait(&bench.host, "dash", |s| {
        s.file == "src/dashboard.byd" && crate::canvas::drawn(s)
    });
    std::thread::sleep(std::time::Duration::from_millis(500));
    bench.selection.select(&cell, Some(key), false);
    let after = bench.state();
    assert_eq!(
        (before.kind, before.view, before.line),
        (after.kind, after.view, after.line)
    );
}
