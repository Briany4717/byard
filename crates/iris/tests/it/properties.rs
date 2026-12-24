//! Selecting an element on the canvas and changing its properties and
//! layout (G10, RFC-0078 §2): one edit per change, checked before it is
//! written, undone byte for byte, with expressions locked.

use std::path::Path;
use std::sync::Arc;

use byard_core::inspect::ElementKey;
use iris::canvas::edits::Editor;
use iris::canvas::inspector::{Input, Inspector, InspectorState, PropRow};
use iris::canvas::selection::Selection;
use iris::canvas::{CanvasState, PreviewHost, pick};

use crate::canvas::{drawn, inventory_copy, project, show, wait};

/// The canvas on `file` of the project at `root`, drawn, with an inspector.
pub struct Bench {
    pub host: Arc<PreviewHost>,
    pub selection: Arc<Selection>,
    pub inspector: Inspector,
    pub editor: Editor,
    pub state: CanvasState,
}

pub fn bench(root: &Path, file: &str) -> Bench {
    let host = Arc::new(PreviewHost::start().unwrap());
    host.show(show(root, file));
    let state = wait(&host, "the previews drew", drawn);
    let selection = Arc::new(Selection::new());
    let inspector = Inspector::new(Arc::clone(&host), Arc::clone(&selection));
    Bench {
        host,
        selection,
        inspector,
        editor: Editor::on_disk(root),
        state,
    }
}

impl Bench {
    /// The first light cell of `address`.
    pub fn cell(&self, address: &str) -> String {
        self.state
            .cells
            .iter()
            .find(|c| c.address == address && !c.dark)
            .unwrap_or_else(|| panic!("no cell of {address}: {:#?}", self.state.cells))
            .id
            .clone()
    }

    /// The key of the first element drawn in `cell` that is a `kind` whose
    /// text at its span starts with `starts`.
    pub fn key(&self, root: &Path, cell: &str, kind: &str, starts: &str) -> ElementKey {
        self.host
            .read_record(cell, |record| {
                record
                    .elements
                    .iter()
                    .find(|e| {
                        pick::kind_of(record, e) == kind
                            && pick::file_of(record, e).is_some_and(|(file, _)| {
                                let text = std::fs::read_to_string(root.join(file)).unwrap();
                                text[e.span.start as usize..].starts_with(starts)
                            })
                    })
                    .map(|e| e.key)
            })
            .flatten()
            .unwrap_or_else(|| panic!("no {kind} starting {starts:?} in {cell}"))
    }

    /// Selects that element alone.
    pub fn select(&self, root: &Path, cell: &str, kind: &str, starts: &str) -> ElementKey {
        let key = self.key(root, cell, kind, starts);
        self.selection.select(cell, Some(key), false);
        key
    }

    /// Where the element `key` is drawn in `cell`: x, y, width, height.
    pub fn rect(&self, cell: &str, key: ElementKey) -> [f32; 4] {
        self.host
            .read_record(cell, |record| pick::by_key(record, key).map(|e| e.rect))
            .flatten()
            .unwrap_or_else(|| panic!("{key:?} is not drawn in {cell}"))
    }

    pub fn state(&self) -> InspectorState {
        self.inspector.state(self.can_undo_redo())
    }

    /// Whether the canvas has an edit to undo, and one to redo.
    pub fn can_undo_redo(&self) -> (bool, bool) {
        let (undo, redo) = self.editor.undo_redo_steps();
        (undo.is_some(), redo.is_some())
    }

    /// Runs `edit`, then waits until `cell` drew again.
    pub fn redrawn<R>(&self, cell: &str, edit: impl FnOnce() -> R) -> R {
        let version = self.host.version_of(cell);
        let out = edit();
        wait(&self.host, "the edit redrew", |_| {
            self.host.version_of(cell) > version
        });
        out
    }
}

/// The attribute `name` in the panel.
fn row<'s>(state: &'s InspectorState, name: &str) -> &'s PropRow {
    state
        .groups
        .iter()
        .flat_map(|g| g.props.iter())
        .find(|p| p.name == name)
        .unwrap_or_else(|| panic!("no `{name}` in {state:#?}"))
}

/// What changed between `before` and `after`: the bytes before, the bytes
/// after, past their common start and end.
pub fn diff<'a>(before: &'a str, after: &'a str) -> (&'a str, &'a str) {
    let start = before
        .bytes()
        .zip(after.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    let end = before[start..]
        .bytes()
        .rev()
        .zip(after[start..].bytes().rev())
        .take_while(|(a, b)| a == b)
        .count();
    (
        &before[start..before.len() - end],
        &after[start..after.len() - end],
    )
}

#[test]
fn changing_the_radius_of_the_column_in_card_changes_that_one_value() {
    let root = inventory_copy("props-card-radius");
    let bench = bench(&root, "src/parts.byd");
    let cell = bench.cell("Card/made up");
    bench.select(&root, &cell, "Column", "Column #[bg: t.paper000");
    let state = bench.state();
    assert_eq!(state.kind, "Column");
    assert_eq!(state.view, "Card");
    assert_eq!(state.file, "src/parts.byd");
    assert_eq!(state.locked, "");
    let radius = row(&state, "radius");
    assert_eq!(
        (radius.form.as_str(), radius.value.as_str()),
        ("token", "radius0")
    );
    let p = row(&state, "p");
    assert_eq!((p.form.as_str(), p.number), ("literal", 16.0));

    let file = root.join("src/parts.byd");
    let before = std::fs::read_to_string(&file).unwrap();
    bench
        .redrawn(&cell, || {
            let set = bench
                .inspector
                .set(&bench.editor, "radius", Input::Number(18.0));
            // Until the preview draws the new file, an edit of what it drew
            // is refused rather than made on an element that changed
            // (RFC-0078 Q3).
            let early = bench.inspector.set(&bench.editor, "p", Input::Number(14.0));
            assert!(
                early
                    .unwrap_err()
                    .to_string()
                    .contains("changed since the preview drew it")
            );
            set
        })
        .unwrap();
    let after = std::fs::read_to_string(&file).unwrap();
    assert_eq!(diff(&before, &after), ("t.radius0", "18"));

    let before = after;
    bench
        .inspector
        .set(&bench.editor, "p", Input::Number(14.0))
        .unwrap();
    let after = std::fs::read_to_string(&file).unwrap();
    assert_eq!(diff(&before, &after), ("6", "4"));
    assert_eq!(after.matches("p: 14, gap: 8").count(), 1);
}

#[test]
fn dragging_the_gap_handle_writes_once_on_release_and_undo_restores_the_bytes() {
    let root = inventory_copy("props-gap-drag");
    let bench = bench(&root, "src/products.byd");
    let cell = bench.cell("ProductList/sample");
    bench.select(&root, &cell, "Column", "Column #[p: 32, gap: 16");
    let state = bench.state();
    let gap = state
        .handles
        .iter()
        .find(|h| h.name == "gap")
        .unwrap_or_else(|| panic!("no gap handle: {:#?}", state.handles));
    assert_eq!((gap.value, gap.axis.as_str()), (16, "y"));

    let file = root.join("src/products.byd");
    let original = std::fs::read_to_string(&file).unwrap();
    let modified = || std::fs::metadata(&file).unwrap().modified().unwrap();
    let stamp = modified();
    // The in-between values are drawn and not written. They snap to the
    // nearest multiple of 4 or gap the project already writes: 18 stays at
    // the 16 it began at, 21 is 20, 25 is 24, and 10.6 is the project's
    // own 10.
    let mut drawn_values = Vec::new();
    for delta in [2.0, 5.0, 9.0, -5.4] {
        drawn_values.push(
            bench
                .inspector
                .drag(&bench.editor, "gap", delta, 1)
                .unwrap(),
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), original);
    }
    assert_eq!(drawn_values, [16, 20, 24, 10]);
    assert_eq!(modified(), stamp);
    assert_eq!(bench.state().dragging, "gap");
    bench
        .inspector
        .release(&bench.editor, "gap", -5.4, 1)
        .unwrap();
    let after = std::fs::read_to_string(&file).unwrap();
    assert_eq!(diff(&original, &after), ("6", "0"));
    // A move of that drag arriving after it was let go changes nothing.
    bench.inspector.drag(&bench.editor, "gap", 30.0, 1).unwrap();
    assert_eq!(bench.state().dragging, "");
    assert!(after.contains("Column #[p: 32, gap: 10, grow: 1]"));
    assert_eq!(bench.can_undo_redo(), (true, false));

    bench.editor.undo().unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), original);
    bench.editor.redo().unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), after);
}

#[test]
fn a_handle_without_snapping_moves_a_whole_pixel_and_one_left_where_it_began_writes_nothing() {
    let root = inventory_copy("props-no-snap");
    let bench = bench(&root, "src/products.byd");
    let cell = bench.cell("ProductList/sample");
    bench.select(&root, &cell, "Column", "Column #[p: 32, gap: 16");
    bench.inspector.set_snap(false);
    assert_eq!(
        bench.inspector.drag(&bench.editor, "p", 3.4, 7).unwrap(),
        35
    );
    let file = root.join("src/products.byd");
    let original = std::fs::read_to_string(&file).unwrap();
    assert_eq!(
        bench.inspector.drag(&bench.editor, "p", 0.2, 7).unwrap(),
        32
    );
    bench.inspector.release(&bench.editor, "p", 0.2, 7).unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), original);
    assert_eq!(bench.can_undo_redo(), (false, false));
    // A release whose moves never arrived still writes where it let go.
    bench
        .redrawn(&cell, || {
            bench.inspector.release(&bench.editor, "p", 7.6, 8)
        })
        .unwrap();
    assert!(
        std::fs::read_to_string(&file)
            .unwrap()
            .contains("Column #[p: 40, gap: 16")
    );
}

#[test]
fn an_expression_is_shown_locked_with_its_text_and_nothing_writes_it() {
    let root = inventory_copy("props-locked");
    let bench = bench(&root, "src/parts.byd");
    let cell = bench.cell("Tile/stock value");
    bench.select(&root, &cell, "Text", "Text(value)");
    let state = bench.state();
    let color = row(&state, "color");
    assert_eq!(color.form, "locked");
    assert_eq!(color.text, "tone == 0 ? t.ink100 : tone");
    assert!(color.line > 0 && color.column > 0);
    let file = root.join("src/parts.byd");
    let before = std::fs::read_to_string(&file).unwrap();
    for input in [
        Input::Color(0x12_3456),
        Input::Token("ink200".to_string()),
        Input::Number(3.0),
    ] {
        let refused = bench
            .inspector
            .set(&bench.editor, "color", input)
            .unwrap_err();
        assert!(
            refused.to_string().contains("set by an expression"),
            "{refused}"
        );
    }
    // The positional `value` is an expression too.
    assert_eq!(row(&state, "text").form, "locked");
    assert!(
        bench
            .inspector
            .set(&bench.editor, "text", Input::Text("x".to_string()))
            .is_err()
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), before);
}

const SWATCH: &str = "View Main() { Swatch() }

View Swatch() {
    inject Theme as t
    Box #[bg: 0x1E8E3E, width: 40, height: 40] {}
}

preview \"green\" #[size: (60, 60)] { Swatch() }
";

#[test]
fn picking_a_token_for_a_literal_colour_writes_the_token() {
    let root = project("props-token", &[("main.byd", SWATCH)]);
    let bench = bench(&root, "src/main.byd");
    let cell = bench.cell("Swatch/green");
    bench.select(&root, &cell, "Box", "Box #[bg: 0x1E8E3E");
    let state = bench.state();
    let bg = row(&state, "bg");
    assert_eq!((bg.form.as_str(), bg.swatch), ("literal", 0x1E_8E3E));
    assert!(
        bg.options.iter().any(|o| o == "primary"),
        "{:?}",
        bg.options
    );
    bench
        .redrawn(&cell, || {
            bench
                .inspector
                .set(&bench.editor, "bg", Input::Token("primary".to_string()))
        })
        .unwrap();
    let text = std::fs::read_to_string(root.join("src/main.byd")).unwrap();
    assert!(text.contains("Box #[bg: t.primary, width: 40"), "{text}");
    // Back to a literal, in the form the file used.
    let back = bench.state();
    assert_eq!(row(&back, "bg").form, "token");
    bench
        .inspector
        .set(&bench.editor, "bg", Input::Color(0x0A_140F))
        .unwrap();
    let text = std::fs::read_to_string(root.join("src/main.byd")).unwrap();
    assert!(text.contains("Box #[bg: 0x0A140F, width: 40"), "{text}");
}

#[test]
fn a_change_that_would_not_check_is_refused_and_nothing_is_written() {
    let root = project("props-check", &[("main.byd", SWATCH)]);
    let bench = bench(&root, "src/main.byd");
    let cell = bench.cell("Swatch/green");
    bench.select(&root, &cell, "Box", "Box #[bg: 0x1E8E3E");
    let file = root.join("src/main.byd");
    let before = std::fs::read_to_string(&file).unwrap();
    let refused = bench
        .inspector
        .set(
            &bench.editor,
            "bg",
            Input::Token("noSuchColour".to_string()),
        )
        .unwrap_err();
    assert!(refused.to_string().contains("noSuchColour"), "{refused}");
    // A value of the wrong kind never reaches the file either.
    assert!(
        bench
            .inspector
            .set(&bench.editor, "width", Input::Text("wide".to_string()))
            .is_err()
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), before);
    assert_eq!(bench.can_undo_redo(), (false, false));
}

#[test]
fn a_selection_follows_its_element_across_a_save_and_the_parent_can_be_selected() {
    let root = inventory_copy("props-follow");
    let bench = bench(&root, "src/parts.byd");
    let cell = bench.cell("Tile/stock value");
    let key = bench.select(&root, &cell, "Text", "Text(label)");
    let before = bench.state();
    assert_eq!(before.kind, "Text");
    // A save that moves it keeps it selected, by its key.
    let file = root.join("src/parts.byd");
    let text = std::fs::read_to_string(&file).unwrap();
    let version = bench.host.version_of(&cell);
    std::fs::write(
        &file,
        text.replacen("p: 16,\n        gap: 4,", "p: 24,\n        gap: 4,", 1),
    )
    .unwrap();
    wait(&bench.host, "the save redrew", |_| {
        bench.host.version_of(&cell) > version
    });
    let after = bench.state();
    assert_eq!(bench.selection.get().primary(), Some(key));
    assert_eq!(after.kind, "Text");
    assert!(after.x > before.x, "{} then {}", before.x, after.x);
    bench.inspector.select_parent();
    let parent = bench.state();
    assert_eq!(parent.kind, "Column");
    assert_eq!(row(&parent, "p").number, 24.0);
}
