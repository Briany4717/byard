//! What is out of sight in a `ScrollView` is not painted, and what is written after it is
//! drawn in its own place all the same.

use byard_compiler::interp::eval::Interpreter;
use byard_compiler::parser::parse;
use byard_core::frame::RenderFrame;

/// Where the text "after" of `Main` is drawn, and in how large a font.
fn after(source: &str) -> (f32, f32, f32) {
    let parsed = parse(source);
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    let mut interp = Interpreter::new();
    interp.load_views(&parsed.views);
    let tree = interp.lower_view(&parsed.views[0], &["Main"]);
    assert!(interp.errors().is_empty(), "{:?}", interp.errors());
    let mut frame = RenderFrame::new();
    interp.tick();
    interp.render(&tree, &mut frame, 400.0, 300.0);
    let line = frame.texts().iter().find(|t| t.text == "after").unwrap();
    (line.x, line.y, line.font_size)
}

/// A list that builds only the rows in view, in a view as high as `height`.
fn list(rows: usize, height: u32) -> String {
    let rows = vec!["\"row\""; rows].join(", ");
    format!(
        "ScrollView #[height: {height}, windowed: true, row_height: 20] {{ Column {{ \
         for r in [{rows}] {{ Row #[height: 20] {{ Text(r) }} }} }} }}"
    )
}

/// `held` over a row whose text has to be where it would be under an empty box as high.
fn moves_nothing(held: &str, height: u32) {
    let main = |held: &str| {
        format!(
            "View Main() {{ Column {{ {held} \
             Row #[p: (left: 30)] {{ Box #[width: 50, height: 10] {{}} \
             Text(\"after\") #[size: 17] }} }} }}"
        )
    };
    let plain = main(&format!("Box #[height: {height}] {{}}"));
    assert_eq!(after(&main(held)), after(&plain), "{held}");
}

#[test]
fn a_list_with_no_rows_moves_nothing_after_it() {
    moves_nothing(&list(0, 100), 100);
    moves_nothing(&list(1, 100), 100);
}

#[test]
fn a_list_scrolled_out_of_sight_moves_nothing_after_it() {
    let held = format!(
        "ScrollView #[height: 60] {{ Column {{ Box #[height: 200] {{}} {} }} }}",
        list(40, 100)
    );
    moves_nothing(&held, 60);
}
