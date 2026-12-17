//! The shipped looping example keeps the promise its header makes.

use byard_compiler::interp::env::Value;
use byard_compiler::interp::eval::Interpreter;
use byard_compiler::symbol::Symbol;
use byard_core::frame::RenderFrame;

#[test]
fn stopping_the_looping_example_empties_the_active_set() {
    // Ties the shipped RFC-0025 example to the promise its header makes: with
    // `loading` off, *every* endless animation is unmounted, so the active set
    // empties and a host may park its event loop instead of spinning. A
    // stray infinite animation left outside the `when` would show up here as
    // an app that can never idle.
    let (mut interp, tree) = crate::example::start("crates/byard-cli/examples/looping_animations");
    assert!(interp.errors().is_empty(), "{:?}", interp.errors());
    interp.tick();
    let at = |interp: &mut Interpreter, ms: u32| {
        interp.set_now_ms(ms);
        let mut frame = RenderFrame::new();
        interp.render(&tree, &mut frame, 700.0, 750.0);
        interp.has_active_animations()
    };
    assert!(at(&mut interp, 0), "the loaders animate on mount");
    assert!(at(&mut interp, 2_000), "and keep animating");

    let loading = interp.var_signal(&Symbol::intern("loading")).unwrap();
    interp.write_var(loading, Value::Bool(false));
    interp.tick();
    for ms in [2_100_u32, 3_000, 9_000] {
        assert!(
            !at(&mut interp, ms),
            "nothing may still be animating at t={ms} after Stop"
        );
    }
    // Starting again brings the motion back (a fresh mount, from the top).
    interp.write_var(loading, Value::Bool(true));
    interp.tick();
    assert!(at(&mut interp, 9_100), "Start resumes the motion");
}
