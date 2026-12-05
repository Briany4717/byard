//! A relative path given to `Image` or `VectorIcon` is looked for in the
//! project's directory, not in the one the program was started from.

use byard_compiler::interp::eval::Interpreter;
use byard_compiler::parser::parse;
use byard_core::frame::RenderFrame;

const SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><path d="M0 0H10V10Z"/></svg>"#;

#[test]
fn pictures_and_icons_are_found_in_the_projects_directory() {
    let root = std::env::temp_dir().join(format!("byard-asset-root-{}", std::process::id()));
    std::fs::create_dir_all(root.join("art")).unwrap();
    std::fs::write(root.join("art/mark.svg"), SVG).unwrap();

    let parsed = parse(
        r#"View Main() {
            Column {
                Image("art/photo.png") #[width: 20, height: 20]
                Image("") #[width: 20, height: 20]
                VectorIcon("art/mark.svg") #[size: 20]
            }
        }"#,
    );
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    let mut interp = Interpreter::new();
    interp.set_asset_root(&root);
    interp.load_views(&parsed.views);
    let tree = interp.lower_view(&parsed.views[0], &["Main"]);
    assert!(interp.errors().is_empty(), "{:?}", interp.errors());

    let mut frame = RenderFrame::new();
    interp.tick();
    interp.render(&tree, &mut frame, 200.0, 200.0);
    let sources: Vec<&str> = frame.textures().iter().map(|t| t.src.as_str()).collect();
    let photo = root.join("art/photo.png");
    assert_eq!(sources, [photo.to_str().unwrap(), ""]);

    // The icon was read, so it has a field to draw.
    interp.wait_for_background_work(std::time::Duration::from_secs(30));
    let mut frame = RenderFrame::new();
    interp.tick();
    interp.render(&tree, &mut frame, 200.0, 200.0);
    assert!(
        frame.vector_instances().iter().any(|v| v.color[3] > 0.0),
        "{:?}",
        frame.vector_instances()
    );
    // And a save of that file is recognised as it.
    assert!(interp.invalidate_vector_asset(&root.join("art/mark.svg")));
    let _ = std::fs::remove_dir_all(&root);
}
