//! Guards the committed theme example's cross-fade (RFC-0016): it checks
//! clean, and flipping its scheme fades the background *and* the text
//! together, which the per-element springs it used to carry did not do.
//!
//! The theme is loaded from the example's own `byard.toml`, as the app loads
//! it (the kit's, with the example's colours and `transition` on top), so the
//! test measures the file a reader runs.

use byard_compiler::interp::eval::Interpreter;
use byard_core::frame::RenderFrame;
use byard_project::manifest::Manifest;
use std::path::PathBuf;
use std::process::Command;

fn example_dir() -> PathBuf {
    crate::example::dir("theme")
}

#[test]
fn theme_example_checks_clean() {
    let out = Command::new(env!("CARGO_BIN_EXE_byard-cli"))
        .arg("check")
        .arg(example_dir())
        .output()
        .expect("run `byard check`");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "check failed:\n{stdout}");
}

/// The cross-fade the example's manifest asks for, and that the theme loaded
/// from it carries.
#[test]
fn the_transition_is_the_manifests() {
    let manifest: toml::Table = std::fs::read_to_string(example_dir().join("byard.toml"))
        .unwrap()
        .parse()
        .unwrap();
    let written = manifest["theme"]["transition"]
        .as_integer()
        .expect("a transition");
    let loaded = Manifest::discover(Some(&example_dir())).expect("the example's byard.toml");
    assert_eq!(i64::from(loaded.theme.transition_ms), written);
}

/// Every text colour and every fill colour on the frame at `ms`.
fn colours_at(
    interp: &mut Interpreter,
    tree: &[byard_compiler::interp::eval::RenderNode],
    ms: u32,
) -> (Vec<[f32; 4]>, Vec<[f32; 4]>) {
    interp.set_now_ms(ms);
    interp.tick();
    let mut f = RenderFrame::new();
    interp.render(tree, &mut f, 520.0, 400.0);
    let texts = f.texts().iter().map(|t| t.color).collect();
    let fills = f
        .instances()
        .iter()
        .map(|b| b.color)
        .chain(f.decorated().iter().map(|d| d.base.color))
        .collect();
    (texts, fills)
}

#[test]
fn a_flip_fades_text_and_surfaces_together() {
    let (mut interp, tree) = crate::example::start("theme");
    assert!(interp.errors().is_empty(), "{:?}", interp.errors());
    // The manifest follows the system's scheme; the test starts from light.
    interp.set_theme_dark(false);

    let (text0, fill0) = colours_at(&mut interp, &tree, 1000);
    interp.set_theme_dark(true);
    let _ = colours_at(&mut interp, &tree, 1000);
    let (text_mid, fill_mid) = colours_at(&mut interp, &tree, 1150);
    let (text_end, fill_end) = colours_at(&mut interp, &tree, 2000);

    // Half way, *both* kinds are between their two ends: the text is not
    // snapping while the surfaces ease, which is what the example used to do.
    let between = |a: [f32; 4], m: [f32; 4], b: [f32; 4]| {
        let d = |x: [f32; 4], y: [f32; 4]| -> f32 {
            x.iter().zip(y).take(3).map(|(p, q)| (p - q).abs()).sum()
        };
        d(a, b) > 0.05 && d(m, a) > 1e-3 && d(m, b) > 1e-3
    };
    assert!(
        text0
            .iter()
            .zip(&text_mid)
            .zip(&text_end)
            .any(|((a, m), b)| between(*a, *m, *b)),
        "some text must be mid-fade half way through: {text0:?} {text_mid:?} {text_end:?}"
    );
    assert!(
        fill0
            .iter()
            .zip(&fill_mid)
            .zip(&fill_end)
            .any(|((a, m), b)| between(*a, *m, *b)),
        "some surface must be mid-fade half way through"
    );
}
