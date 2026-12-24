//! RFC-0082 §7: a program written into a bundle is the program that was
//! checked, and draws what it drew.

use byard_compiler::interp::eval::Interpreter;
use byard_compiler::interp::theme::Theme;
use byard_compiler::parser::ast::root_view;
use byard_compiler::wire::{Reader, Views, Wire, Writer};
use byard_core::frame::RenderFrame;

/// The shipped examples: every project with a `byard.toml` in either place.
fn examples() -> Vec<String> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut found = Vec::new();
    for place in ["examples", "crates/byard-cli/examples"] {
        for entry in std::fs::read_dir(root.join(place)).unwrap() {
            let entry = entry.unwrap();
            if entry.path().join("byard.toml").is_file() {
                found.push(format!("{place}/{}", entry.file_name().to_string_lossy()));
            }
        }
    }
    found.sort();
    assert!(found.len() > 40, "only {} examples found", found.len());
    found
}

fn through_bytes<T: Wire>(value: &T) -> T {
    let mut out = Writer::default();
    value.write(&mut out);
    let bytes = out.finish();
    let mut input = Reader::new(&bytes);
    let back = T::read(&mut input).unwrap();
    assert!(input.is_done());
    back
}

#[test]
fn every_example_comes_back_as_it_was_written() {
    for example in examples() {
        let (manifest, mut program) = crate::example::load(&example);
        // A library, the examples' kit, has nothing to run.
        if manifest.library {
            continue;
        }
        // A native view keeps no declaration; a bundle is not made of one.
        if !manifest.native_views.is_empty() || !manifest.platform_views.is_empty() {
            continue;
        }
        // Nor of what the app's own controllers offer: a page has none.
        if manifest.project_root.join("controllers").is_dir() {
            continue;
        }
        let views = Views(std::mem::take(&mut program.views));
        let back = through_bytes(&views);
        assert!(back.0 == views.0, "{example}");
        assert!(
            through_bytes(&manifest.theme).same_tokens(&manifest.theme),
            "{example}"
        );
    }
}

#[test]
fn a_program_read_back_draws_the_same_frame() {
    let (manifest, program) = crate::example::load("examples/plan");
    let drawn = |views: &[byard_compiler::parser::ast::ViewDecl], theme: Theme| {
        let mut interp = Interpreter::new();
        interp.set_theme(theme);
        interp.load_views(views);
        let root = root_view(views).unwrap();
        let known: Vec<&str> = views.iter().map(|v| v.name.as_str()).collect();
        let tree = interp.lower_view(root, &known);
        interp.tick();
        let mut frame = RenderFrame::new();
        interp.render(&tree, &mut frame, 1320.0, 800.0);
        format!("{:?} {:?}", frame.instances(), frame.texts())
    };
    let theme = through_bytes(&manifest.theme);
    let views = Views(program.views);
    let back = through_bytes(&views);
    assert_eq!(drawn(&back.0, theme), drawn(&views.0, manifest.theme));
}
