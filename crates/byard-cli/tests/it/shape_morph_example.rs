//! Guards the committed RFC-0031 §S9 and §S10 example through the real `byard`
//! binary and the interpreter: `ngon` as a star, a polygon and a flower, morphing
//! by a spring, with a halo and a ramp.

use std::process::Command;

use byard_compiler::interp::env::Value;
use byard_compiler::interp::eval::Interpreter;
use byard_compiler::symbol::Symbol;
use byard_core::frame::RenderFrame;

/// `byard check <project-dir>` on the shape-morph example reports no errors.
#[test]
fn shape_morph_example_checks_clean() {
    let out = Command::new(env!("CARGO_BIN_EXE_byard-cli"))
        .arg("check")
        .arg(crate::example::dir("shape_morph"))
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "check failed:\n{stdout}\n{stderr}");
    assert!(
        stdout.contains("0 errors"),
        "expected a clean check, got:\n{stdout}"
    );
}

/// Picking a shape carries every canvas of it, the body and the light on its
/// edge, to the new one by the same spring, and they stop there together.
#[test]
fn picking_a_shape_moves_the_body_and_its_edge_together() {
    let (mut interp, tree) = crate::example::start("shape_morph");
    let phases = |interp: &mut Interpreter, ms: u32| -> Vec<f32> {
        interp.set_now_ms(ms);
        interp.tick();
        let mut frame = RenderFrame::new();
        interp.render(&tree, &mut frame, 440.0, 720.0);
        let heads = frame.canvas_shapes().iter();
        heads
            .filter(|s| s.group_mode == byard_core::frame::GROUP_MORPH)
            .map(|s| s.group_param)
            .collect()
    };
    let rest = phases(&mut interp, 1000);
    assert_eq!(rest.len(), 6, "a halo, a body and four lines: {rest:?}");
    let shape = interp.var_signal(&Symbol::intern("shape")).unwrap();
    interp.write_var(shape, Value::Int(0));
    phases(&mut interp, 1016);
    let moving = phases(&mut interp, 1100);
    assert!(moving.iter().all(|p| (p - moving[0]).abs() < 1e-4));
    assert!((moving[0] - rest[0]).abs() > 0.01, "{rest:?} {moving:?}");
    let there = phases(&mut interp, 9000);
    assert!(there.iter().all(|p| p.abs() < 0.01), "{there:?}");
}
