//! The design canvas's previews (G09): drawn on Iris's preview thread,
//! each in its variants, redrawn on a save keeping their state, with faults
//! shown in place, values made up for a view with none, a matrix of one
//! preview and pinned previews.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use byard_core::platform::{EventKind, InputEvent};
use iris::canvas::edits::Editor;
use iris::canvas::{CanvasState, PreviewHost, Show, VariantSet};

use crate::common::{inventory, scratch};

/// Waits until `done` holds of the canvas, or fails saying `what`.
pub fn wait(host: &PreviewHost, what: &str, done: impl Fn(&CanvasState) -> bool) -> CanvasState {
    let started = Instant::now();
    loop {
        let state = host.state();
        if done(&state) {
            return state;
        }
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "{what} did not happen: {state:#?}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Every cell that can be drawn has drawn.
pub fn drawn(state: &CanvasState) -> bool {
    !state.cells.is_empty()
        && state
            .cells
            .iter()
            .all(|c| c.frames > 0 || !c.fault.is_empty() || !c.stopped.is_empty())
}

pub fn show(root: &Path, file: &str) -> Show {
    Show {
        root: root.to_path_buf(),
        file: file.to_string(),
        variants: VariantSet::default(),
        matrix: None,
        pinned: Vec::new(),
    }
}

/// The texts of `cell`'s last frame.
pub fn texts(host: &PreviewHost, cell: &str) -> Vec<String> {
    host.frame_after(cell, 0)
        .map(|shown| shown.frame.texts().iter().map(|t| t.text.clone()).collect())
        .unwrap_or_default()
}

/// A copy of the inventory of the test's own, its paths pointing back at the
/// repository.
pub fn inventory_copy(name: &str) -> PathBuf {
    let dir = scratch(name).join("inventory");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    let from = inventory();
    for entry in std::fs::read_dir(from.join("src")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|x| x == "byd") {
            std::fs::copy(&path, dir.join("src").join(path.file_name().unwrap())).unwrap();
        }
    }
    let absolute = |path: &str| from.join(path).canonicalize().unwrap();
    std::fs::write(dir.join("byard.toml"), inventory_manifest(absolute)).unwrap();
    dir.canonicalize().unwrap()
}

/// The inventory's manifest, with every path in it as `absolute` makes it.
fn inventory_manifest(absolute: impl Fn(&str) -> PathBuf) -> String {
    let mut manifest: toml::Table = std::fs::read_to_string(inventory().join("byard.toml"))
        .unwrap()
        .parse()
        .unwrap();
    let set = |value: &mut toml::Value| {
        let path = absolute(value.as_str().unwrap());
        // In a quoted TOML string a Windows separator starts an escape.
        *value = toml::Value::try_from(path).unwrap();
    };
    set(&mut manifest["dependencies"]["kit"]["path"]);
    let fonts = manifest["assets"]["fonts"].as_table_mut().unwrap();
    fonts.iter_mut().for_each(|(_, font)| set(font));
    toml::to_string(&manifest).unwrap()
}

#[test]
fn a_copied_inventory_keeps_windows_paths_in_its_manifest() {
    let absolute = |path: &str| PathBuf::from(path.replace("../", r"\\?\C:\Users\runner\"));
    let table: toml::Table = inventory_manifest(absolute).parse().unwrap();
    let kit = table["dependencies"]["kit"]["path"].as_str();
    assert_eq!(kit, Some(r"\\?\C:\Users\runner\kit"));
}

/// A project of the test's own: `files` under `src/`, `main.byd` first.
pub fn project(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = scratch(name);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("byard.toml"),
        "[project]\nname = \"canvas-test\"\nentry = \"src/main.byd\"\n",
    )
    .unwrap();
    for (file, text) in files {
        std::fs::write(dir.join("src").join(file), text).unwrap();
    }
    // Iris keys a project by its real path; macOS's temporary folder is
    // under a link.
    dir.canonicalize().unwrap()
}

#[test]
fn opening_parts_shows_tile_pill_and_chip_each_at_two_sizes_light_and_dark() {
    let host = PreviewHost::start().unwrap();
    host.show(show(&inventory(), "src/parts.byd"));
    let state = wait(&host, "the previews of parts.byd drew", drawn);
    assert_eq!(state.problem, "", "{state:#?}");
    for address in [
        "Tile/stock value",
        "Tile/out of stock, dark",
        "Pill/out",
        "Pill/low, dark",
        "Chip/off",
        "Chip/on, dark",
    ] {
        let cells: Vec<_> = state
            .cells
            .iter()
            .filter(|c| c.address == address)
            .collect();
        let labels: Vec<&str> = cells.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(cells.len(), 4, "{address}: {labels:?}");
        assert_eq!(cells.iter().filter(|c| c.dark).count(), 2, "{address}");
        let widths: std::collections::BTreeSet<i64> = cells.iter().map(|c| c.width).collect();
        assert_eq!(widths.len(), 2, "{address} at two sizes: {labels:?}");
        assert!(
            cells.iter().all(|c| c.fault.is_empty() && c.frames > 0),
            "{cells:#?}"
        );
    }
    let tile = &state
        .cells
        .iter()
        .find(|c| c.address == "Tile/stock value" && !c.dark)
        .unwrap()
        .id;
    assert_eq!(texts(&host, tile), ["48 210 kr", "Stock value"]);
    // The views of the file with no preview are drawn with values made up.
    let card = state.cells.iter().find(|c| c.view == "Card").unwrap();
    assert!(card.made_up, "{card:#?}");
    assert_eq!(
        card.made_up_source,
        "preview \"made up\" { Card() { Text(\"content\") } }"
    );
    let label = state
        .cells
        .iter()
        .find(|c| c.address == "Label/made up")
        .unwrap();
    assert_eq!(texts(&host, &label.id), ["text"]);
}

#[test]
fn the_previews_draw_the_same_on_one_lane_as_on_four() {
    let draw = |lanes: usize| {
        let host = PreviewHost::with_lanes(lanes).unwrap();
        host.show(show(&inventory(), "src/parts.byd"));
        let state = wait(&host, "the previews of parts.byd drew", drawn);
        state
            .cells
            .iter()
            .map(|c| (c.id.clone(), c.fault.clone(), texts(&host, &c.id)))
            .collect::<Vec<_>>()
    };
    let one = draw(1);
    assert!(one.len() > 4, "{one:?}");
    assert_eq!(one, draw(4));
}

#[test]
fn a_native_and_a_platform_view_of_the_project_draw_their_stand_ins() {
    let root = project(
        "canvas-stand-ins",
        &[
            ("main.byd", "View Main() { Text(\"main\") }\n"),
            (
                "parts.byd",
                "View Place() {\n    Column {\n        Gauge() #[value: 0.5, width: 40, height: 20]\n        \
                 MapView() #[lat: 1.0, width: 40, height: 20]\n        Text(\"near\")\n    }\n}\n\n\
                 preview \"with both\" #[size: (200, 120)] { Place() }\n",
            ),
        ],
    );
    let manifest = root.join("byard.toml");
    let mut text = std::fs::read_to_string(&manifest).unwrap();
    text.push_str(
        "\n[native_views.Gauge]\nvalue = \"float\"\n\n[platform_views.MapView]\nlat = \"float\"\n",
    );
    std::fs::write(&manifest, text).unwrap();
    let host = PreviewHost::start().unwrap();
    host.show(show(&root, "src/parts.byd"));
    let state = wait(&host, "the preview drew", drawn);
    assert_eq!(state.problem, "", "{state:#?}");
    for cell in &state.cells {
        assert!(
            cell.fault.is_empty() && cell.stopped.is_empty(),
            "{cell:#?}"
        );
        // The platform view's headless placeholder names it (RFC-0069
        // §11); the native view's stand-in is a faint panel.
        assert_eq!(texts(&host, &cell.id), ["MapView", "near"]);
    }
}

/// The text `cell` drew at the left, with its x.
fn first_text_x(host: &PreviewHost, cell: &str) -> f32 {
    let shown = host.frame_after(cell, 0).expect("a frame");
    shown.frame.texts()[0].x
}

#[test]
fn saving_a_change_to_a_padding_redraws_only_from_that_save() {
    let root = inventory_copy("canvas-save");
    let host = PreviewHost::start().unwrap();
    host.show(show(&root, "src/parts.byd"));
    let state = wait(&host, "parts.byd drew", drawn);
    let tile = state
        .cells
        .iter()
        .find(|c| c.address == "Tile/stock value" && !c.dark)
        .unwrap()
        .id
        .clone();
    let x = first_text_x(&host, &tile);
    let version = host.frame_after(&tile, 0).unwrap().version;

    let file = root.join("src/parts.byd");
    let text = std::fs::read_to_string(&file).unwrap();
    let tile_at = text.find("View Tile(").unwrap();
    let p_at = tile_at + text[tile_at..].find("p: 16,").unwrap();
    let changed = format!("{}p: 24,{}", &text[..p_at], &text[p_at + "p: 16,".len()..]);
    let saved = Instant::now();
    std::fs::write(&file, changed).unwrap();
    let started = Instant::now();
    loop {
        if let Some(shown) = host.frame_after(&tile, version) {
            let moved = shown.frame.texts()[0].x;
            if (moved - x - 8.0).abs() < 0.01 {
                break;
            }
        }
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "the save was not redrawn"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    let took = saved.elapsed();
    println!("a save of parts.byd redrew Tile's previews in {took:?} (debug build)");
}

#[test]
fn a_preview_that_faults_shows_it_where_it_was_and_the_others_keep_drawing() {
    let root = project(
        "canvas-fault",
        &[
            ("main.byd", "View Main() { Text(\"main\") }\n"),
            (
                "parts.byd",
                "View Good() {\n    Text(\"fine\")\n}\n\n\
                 preview \"fine\" #[size: (120, 40)] { Good() }\n\n\
                 View Bad() {\n    var n = 0\n    Text(\"got {10 / n}\")\n}\n\n\
                 preview \"divides\" #[size: (120, 40)] { Bad() }\n",
            ),
        ],
    );
    let host = PreviewHost::start().unwrap();
    host.show(show(&root, "src/parts.byd"));
    let state = wait(&host, "a fault was told", |s| {
        s.cells
            .iter()
            .filter(|c| c.view == "Bad" && !c.fault.is_empty())
            .count()
            == 4
            && s.cells
                .iter()
                .filter(|c| c.view == "Good")
                .all(|c| c.frames > 0)
    });
    let bad = state.cells.iter().find(|c| c.view == "Bad").unwrap();
    assert!(
        bad.fault.contains("cannot be divided by nothing"),
        "{bad:#?}"
    );
    let good: Vec<_> = state.cells.iter().filter(|c| c.view == "Good").collect();
    assert_eq!(good.len(), 4);
    for cell in good {
        assert_eq!(cell.fault, "");
        assert_eq!(texts(&host, &cell.id), ["fine"]);
    }

    let mut next = show(&root, "src/parts.byd");
    next.matrix = Some("Good/fine".to_owned());
    host.show(next);
    let after = wait(&host, "the matrix was published", |s| {
        s.matrix == "Good/fine"
    });
    let same = after.cells.iter().find(|c| c.id == bad.id).unwrap();
    assert_eq!(same.fault, bad.fault);
}

const SWITCH: &str = "View Switch() {\n    var on = false\n    \
    Box #[width: 100, height: 40, bg: 0x202020, tap => on = !on] {\n        \
    Text(on ? \"on\" : \"off\")\n    }\n}\n\n\
    preview \"plain\" #[size: (120, 60)] { Switch() }\n";

fn tap(host: &PreviewHost, cell: &str, at: (f32, f32)) {
    let event = |kind| InputEvent {
        surface: byard_core::SurfaceId::MAIN,
        kind,
        pos: at,
        ..InputEvent::default()
    };
    host.input(
        cell,
        vec![event(EventKind::PointerDown), event(EventKind::PointerUp)],
    );
}

#[test]
fn a_live_preview_keeps_a_toggled_var_across_a_save_that_keeps_its_shape() {
    let root = project(
        "canvas-live",
        &[
            ("main.byd", "View Main() { Text(\"main\") }\n"),
            ("switch.byd", SWITCH),
        ],
    );
    let host = PreviewHost::start().unwrap();
    let mut asked = show(&root, "src/switch.byd");
    asked.variants = VariantSet::parse("own", "light").unwrap();
    host.show(asked);
    let state = wait(&host, "the switch drew", drawn);
    let cell = state.cells[0].id.clone();
    assert_eq!(texts(&host, &cell), ["off"]);

    tap(&host, &cell, (20.0, 20.0));
    wait(&host, "the tap toggled it", |_| {
        texts(&host, &cell) == ["on"]
    });

    // A colour changes: the view's shape does not, and the state stays.
    let file = root.join("src/switch.byd");
    let before = host.frame_after(&cell, 0).unwrap().version;
    std::fs::write(&file, SWITCH.replace("0x202020", "0x2A2A2A")).unwrap();
    wait(&host, "the save redrew", |_| {
        host.frame_after(&cell, before).is_some_and(|shown| {
            shown
                .frame
                .instances()
                .iter()
                .any(|b| b.color.iter().any(|c| c.abs() > f32::EPSILON))
                && shown.frame.texts().iter().any(|t| t.text == "on")
        })
    });
    assert_eq!(texts(&host, &cell), ["on"]);

    // A new `var` changes its shape: it starts again.
    std::fs::write(
        &file,
        SWITCH.replace("var on = false", "var on = false\n    var taps = 0"),
    )
    .unwrap();
    wait(&host, "the new shape started over", |_| {
        texts(&host, &cell) == ["off"]
    });
}

#[test]
fn writing_a_made_up_preview_gives_a_file_that_checks_and_is_formatted() {
    let root = project(
        "canvas-made-up",
        &[
            ("main.byd", "View Main() { Text(\"main\") }\n"),
            (
                "badge.byd",
                "// A count beside a word.\nView Badge(text: Str, count: Int, on_tap: Fn() = {}) {\n    \
                 Row #[gap: 4] {\n        Text(text)\n        Text(\"{count}\")\n    }\n}\n",
            ),
        ],
    );
    let host = PreviewHost::start().unwrap();
    host.show(show(&root, "src/badge.byd"));
    let state = wait(&host, "the made-up preview drew", drawn);
    let cell = state.cells.iter().find(|c| c.view == "Badge").unwrap();
    assert!(cell.made_up);
    assert_eq!(texts(&host, &cell.id), ["text", "0"]);

    let editor = Editor::on_disk(&root);
    iris::canvas::edits::write_made_up_preview(&editor, "src/badge.byd", "Badge").unwrap();
    let written = std::fs::read_to_string(root.join("src/badge.byd")).unwrap();
    assert!(
        written.ends_with("}\n\npreview \"made up\" { Badge(text: \"text\", count: 0) }\n"),
        "{written}"
    );
    assert_eq!(byard_compiler::fmt::format(&written).unwrap(), written);
    let manifest = byard_project::manifest::Manifest::discover(Some(&root)).unwrap();
    let (program, _) = byard_project::deps::resolve_project(&manifest).unwrap();
    let errors = byard_project::check::check_program_at(&program, manifest.theme.clone(), &root);
    assert!(
        errors.iter().all(byard_compiler::CompileError::is_warning),
        "{errors:?}"
    );

    // Now it is the view's own preview.
    host.refresh();
    wait(&host, "the written preview is the view's own", |s| {
        s.cells
            .iter()
            .any(|c| c.view == "Badge" && !c.made_up && c.frames > 0)
    });
    // And undo takes it out again, byte for byte.
    editor.undo().unwrap();
    assert!(
        !std::fs::read_to_string(root.join("src/badge.byd"))
            .unwrap()
            .contains("preview")
    );
}

#[test]
fn a_matrix_shows_one_preview_in_every_size_and_both_schemes() {
    let host = PreviewHost::start().unwrap();
    let mut asked = show(&inventory(), "src/parts.byd");
    asked.matrix = Some("Tile/stock value".to_string());
    host.show(asked);
    let state = wait(&host, "the matrix drew", drawn);
    let matrix: Vec<_> = state
        .cells
        .iter()
        .filter(|c| c.address == "Tile/stock value")
        .collect();
    assert_eq!(matrix.len(), 12, "6 sizes, light and dark");
    let labels: std::collections::BTreeSet<&str> =
        matrix.iter().map(|c| c.label.as_str()).collect();
    assert_eq!(labels.len(), 12, "each labelled apart: {labels:?}");
    assert!(labels.contains("390 \u{d7} 844, dark"));
    assert!(matrix.iter().all(|c| c.frames > 0 && c.fault.is_empty()));
    assert_eq!(
        state
            .cells
            .iter()
            .filter(|c| c.address == "Pill/out")
            .count(),
        4,
        "the others keep the canvas's variants"
    );
}

#[test]
fn a_pinned_preview_stays_while_another_file_is_in_focus() {
    let host = PreviewHost::start().unwrap();
    let mut asked = show(&inventory(), "src/parts.byd");
    asked.pinned = vec!["ProductList/sample".to_string()];
    host.show(asked);
    let state = wait(&host, "the pinned preview drew", drawn);
    let pinned: Vec<_> = state.cells.iter().filter(|c| c.group == "pinned").collect();
    assert_eq!(pinned.len(), 1, "its own variant: {pinned:#?}");
    assert_eq!(pinned[0].address, "ProductList/sample");
    assert_eq!(pinned[0].file, "src/products.byd");
    assert_eq!(state.cells[0].group, "pinned", "pinned ones come first");
    assert!(pinned[0].frames > 0);
}

#[test]
fn opening_another_project_starts_its_own_switch() {
    let files = [
        ("main.byd", "View Main() { Text(\"main\") }\n"),
        ("switch.byd", SWITCH),
    ];
    let first = project("first-switch", &files);
    let second = project("second-switch", &files);
    let host = PreviewHost::start().unwrap();
    host.show(show(&first, "src/switch.byd"));
    let state = wait(&host, "the first switch drew", drawn);
    let cell = &state.cells[0].id;
    tap(&host, cell, (20.0, 20.0));
    wait(&host, "the first switch turned on", |_| {
        texts(&host, cell) == ["on"]
    });
    let seen = host.version_of(cell);
    host.show(show(&second, "src/switch.byd"));
    wait(&host, "the second switch drew", |s| {
        Path::new(&s.root) == second && drawn(s)
    });
    assert_eq!(texts(&host, cell), ["off"]);
    assert!(host.frame_after(cell, seen).is_some());
}

#[test]
fn refreshing_the_project_finds_new_sources_and_forgets_removed_ones() {
    let root = project(
        "canvas-sources",
        &[("main.byd", "View Main() { Text(\"main\") }\n")],
    );
    let host = PreviewHost::start().unwrap();
    host.show(show(&root, "src/main.byd"));
    wait(&host, "main drew", drawn);
    let file = root.join("src/switch.byd");
    std::fs::write(&file, SWITCH).unwrap();
    host.refresh();
    host.show(show(&root, "src/switch.byd"));
    let added = wait(&host, "the new file opened", |s| s.file == "src/switch.byd");
    assert!(
        added.cells.iter().any(|c| c.address == "Switch/plain"),
        "{added:#?}"
    );
    std::fs::remove_file(file).unwrap();
    host.refresh();
    host.show(show(&root, "src/main.byd"));
    let back = wait(&host, "main opened again", |s| {
        s.file == "src/main.byd" || !s.problem.is_empty()
    });
    assert_eq!(back.problem, "");
    assert!(back.cells.iter().all(|c| c.file == "src/main.byd"));
}

#[test]
fn fixing_an_initially_invalid_manifest_starts_the_previews() {
    let root = project(
        "canvas-repair",
        &[("main.byd", "View Main() { Text(\"main\") }\n")],
    );
    let path = root.join("byard.toml");
    let manifest = std::fs::read(&path).unwrap();
    std::fs::write(&path, "[project").unwrap();
    let host = PreviewHost::start().unwrap();
    host.show(show(&root, "src/main.byd"));
    wait(&host, "the manifest error appeared", |s| {
        !s.problem.is_empty()
    });
    std::fs::write(path, manifest).unwrap();
    let state = wait(&host, "the repaired project drew", drawn);
    assert_eq!(state.problem, "");
    assert_eq!(texts(&host, &state.cells[0].id), ["main"]);
}

#[test]
fn external_sibling_edit_redraws_the_active_preview() {
    let root = project(
        "canvas-sibling",
        &[
            (
                "main.byd",
                "View Main() { Badge() }\n\npreview \"plain\" #[size: (200, 60)] { Main() }\n",
            ),
            ("badge.byd", "View Badge() { Text(\"v1\") }\n"),
        ],
    );
    let host = PreviewHost::start().unwrap();
    host.show(show(&root, "src/main.byd"));
    let state = wait(&host, "main preview drew", drawn);
    let id = &state.cells.iter().find(|c| !c.dark).unwrap().id;
    let first = host.frame_after(id, 0).unwrap();
    assert!(first.frame.texts().iter().any(|t| t.text == "v1"));
    std::fs::write(
        root.join("src/badge.byd"),
        "View Badge() { Text(\"v2\") }\n",
    )
    .unwrap();
    let started = Instant::now();
    loop {
        if let Some(next) = host
            .frame_after(id, first.version)
            .filter(|next| next.frame.texts().iter().any(|t| t.text == "v2"))
        {
            assert!(!next.frame.texts().iter().any(|t| t.text == "v1"));
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "sibling save was not redrawn"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}
