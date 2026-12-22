//! The previews written next to Stockroom's views (RFC-0077 §7): each one
//! checks, runs headlessly with none of the app's Rust, as Glowjar runs it,
//! and draws one picture a preview, at its own size.

use std::path::Path;

/// The project read as `byard check` reads it, with its manifest.
fn project() -> (
    byard_project::manifest::Manifest,
    byard_compiler::resolve::ResolvedProgram,
) {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let manifest = byard_project::manifest::Manifest::discover(Some(dir)).expect("the manifest");
    let (program, _) = byard_project::deps::resolve_project(&manifest).expect("the project");
    let errors: Vec<_> = program.errors.iter().filter(|e| !e.is_warning()).collect();
    assert!(errors.is_empty(), "{errors:?}");
    (manifest, program)
}

/// The project's previews.
fn previews() -> Vec<byard_compiler::preview::Preview> {
    project().1.previews
}

/// Each preview run the way Glowjar runs one: its own interpreter, the
/// project's theme in the preview's scheme, the preview's answers in place
/// of the app's controllers, a second of the app clock, then one frame at
/// the preview's size. No GPU and none of Stockroom's Rust is needed, and
/// each one draws text and faults nowhere.
#[test]
fn every_preview_runs_headlessly_and_draws() {
    use byard_compiler::interp::eval::Interpreter;
    use byard_core::frame::RenderFrame;

    let (manifest, program) = project();
    let known: Vec<&str> = program.views.iter().map(|v| v.name.as_str()).collect();
    for preview in &program.previews {
        let mut interp = Interpreter::new();
        interp.set_theme(manifest.theme.clone());
        if let Some(scheme) = preview.scheme {
            interp.set_theme_dark(scheme.is_dark());
        }
        interp
            .set_wall_clock("2026-11-05T09:00:00")
            .expect("a fixed clock");
        interp.load_views(&program.views);
        interp.use_preview(preview);
        let tree = interp.lower_view(&preview.root, &known);
        assert!(
            interp.errors().is_empty(),
            "{}: {:?}",
            preview.address,
            interp.errors()
        );
        let mut frame = RenderFrame::new();
        let (w, h) = preview.size;
        #[allow(
            clippy::cast_precision_loss,
            reason = "a preview's side is at most 16384"
        )]
        let (w, h) = (w as f32, h as f32);
        for ms in (0..=1000).step_by(16) {
            interp.set_now_ms(ms);
            interp.tick();
            frame.clear();
            interp.render(&tree, &mut frame, w, h);
        }
        assert!(
            !frame.texts().is_empty(),
            "{} drew no text",
            preview.address
        );
        let faults = interp.take_faults();
        assert!(faults.is_empty(), "{}: {faults:?}", preview.address);
    }
}

#[test]
fn the_parts_and_the_product_list_have_previews() {
    let views: std::collections::BTreeSet<String> = previews()
        .iter()
        .map(|p| p.view.as_str().to_string())
        .collect();
    for view in ["Tile", "Pill", "Chip", "ProductList"] {
        assert!(views.contains(view), "no preview of {view}: {views:?}");
    }
}

#[test]
fn every_preview_draws_one_picture_at_its_own_size() {
    let previews = previews();
    let dir = std::env::temp_dir().join(format!("stockroom-previews-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for preview in &previews {
        let out = dir.join(byard_compiler::preview::picture_path(&preview.address));
        std::fs::create_dir_all(out.parent().expect("a folder")).expect("the folder");
        let plan = byard::Shot::after(500)
            .now("2026-11-05T09:00:00")
            .preview(&preview.address);
        match stockroom::shot_app().shot(&out, &plan) {
            Ok(()) => {
                let picture = image::open(&out).expect("the picture");
                // Two device pixels to a logical one.
                assert_eq!(
                    (picture.width(), picture.height()),
                    (preview.size.0 * 2, preview.size.1 * 2),
                    "{}",
                    preview.address
                );
            }
            Err(byard::ByardError::Platform(e)) if e.contains("no GPU adapter") => {
                eprintln!("previews: skipped, {e}");
                let _ = std::fs::remove_dir_all(&dir);
                return;
            }
            Err(e) => panic!("{}: {e}", preview.address),
        }
    }
    let pictures = walk(&dir);
    assert_eq!(pictures, previews.len(), "one picture a preview");
    let _ = std::fs::remove_dir_all(&dir);
}

/// How many files are under `dir`.
fn walk(dir: &Path) -> usize {
    std::fs::read_dir(dir)
        .expect("the folder")
        .map(|entry| {
            let path = entry.expect("an entry").path();
            if path.is_dir() { walk(&path) } else { 1 }
        })
        .sum()
}
