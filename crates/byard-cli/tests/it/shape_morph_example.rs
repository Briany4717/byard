//! Guards the committed RFC-0031 §S9–§S10 example through the real `byard`
//! binary: the `shape_morph` project, the `ngon` shape kind across its whole
//! parameter set, the Material 3 Expressive loading indicator as seven members
//! and one `anim.linear(…, repeat: infinite)` scalar, a morph between two
//! *different* shape kinds, and an interaction-state spring, must check clean
//! (parse, type-check, lower, validate with no diagnostics).

use std::path::PathBuf;
use std::process::Command;

fn example_dir() -> PathBuf {
    crate::example::dir("shape_morph")
}

/// `byard check <project-dir>` on the shape-morph example reports no errors.
#[test]
fn shape_morph_example_checks_clean() {
    let out = Command::new(env!("CARGO_BIN_EXE_byard-cli"))
        .arg("check")
        .arg(example_dir())
        .output()
        .expect("run `byard check`");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "check failed:\n{stdout}\n{stderr}");
    assert!(
        stdout.contains("0 errors"),
        "expected a clean check, got:\n{stdout}"
    );
}

/// The play/pause canvas (RFC-0031 §S11) draws one blended path, and tapping
/// it carries the outline from the triangle to the two bars.
///
/// Read off the frame's fills: the example has two body-path morphs, this one
/// and the resampled heart and star below it, and each draws one fill, so the
/// upper fill is this morph. The firefly in the page's masthead, above the
/// example, is drawn with fills too, and is left out. The triangle's tip reaches x = 92 on the canvas
/// and the bars stop at 90, which is how the two ends are told apart.
#[test]
fn the_play_pause_paths_morph_when_tapped() {
    use byard_compiler::interp::env::Value;
    use byard_compiler::interp::eval::Interpreter;
    use byard_compiler::symbol::Symbol;
    use byard_core::frame::RenderFrame;

    /// The bottom of the page's masthead.
    const MASTHEAD_BOTTOM: f32 = 57.0;

    let (mut interp, tree) = crate::example::start("shape_morph");
    assert!(interp.errors().is_empty(), "{:?}", interp.errors());

    let right_edge = |interp: &mut Interpreter, ms: u32| {
        interp.set_now_ms(ms);
        interp.tick();
        let mut frame = RenderFrame::new();
        interp.render(&tree, &mut frame, 720.0, 900.0);
        let fills: Vec<_> = frame
            .fills()
            .iter()
            .filter(|f| f.mesh.bounds[1] >= MASTHEAD_BOTTOM)
            .collect();
        assert_eq!(
            fills.len(),
            2,
            "each morph draws one path, not both of its own"
        );
        let b = fills
            .iter()
            .map(|f| f.mesh.bounds)
            .min_by(|a, b| a[1].total_cmp(&b[1]))
            .unwrap();
        (b[0], b[0] + b[2])
    };
    let (left, play) = right_edge(&mut interp, 1000);
    let sig = interp
        .var_signal(&Symbol::intern("playing"))
        .expect("`playing` is declared");
    interp.write_var(sig, Value::Bool(true));
    let _ = right_edge(&mut interp, 1016);
    let (_, pause) = right_edge(&mut interp, 5000);
    assert!(
        ((play - left) - 62.0).abs() < 0.5 && ((pause - left) - 60.0).abs() < 0.5,
        "the outline goes from the triangle (62 wide) to the bars (60 wide): {play} -> {pause}"
    );
}
