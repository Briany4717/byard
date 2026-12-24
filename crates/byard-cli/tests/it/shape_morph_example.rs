//! The `shape_morph` example picks a shape and everything drawn of it goes there
//! together.

use byard_compiler::interp::env::Value;
use byard_compiler::interp::eval::Interpreter;
use byard_compiler::symbol::Symbol;
use byard_core::frame::RenderFrame;

/// The body and the light on its edge are canvases of their own, and one spring
/// carries them all.
#[test]
fn picking_a_shape_moves_the_body_and_its_edge_together() {
    let (mut interp, tree) = crate::example::start("shape_morph", "Main");
    let phases = |interp: &mut Interpreter, ms: u32| -> Vec<f32> {
        interp.set_now_ms(ms);
        interp.tick();
        let mut frame = RenderFrame::new();
        interp.render(&tree, &mut frame, 1280.0, 720.0);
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
