//! Guards the committed editing example (RFC-0041): it checks clean, and the
//! command its header gives, driven through the interpreter, selects what the
//! header says it does.
//!
//! The same command is `byard shot`'s job with a GPU; this is the part of it
//! that needs none, the part that decides what the picture shows.

use byard_compiler::interp::env::Value;
use byard_compiler::interp::eval::Interpreter;
use byard_compiler::symbol::Symbol;
use byard_core::frame::RenderFrame;
use byard_core::{EventKind, InputEvent, InputPayload, KeyModifiers};
use std::path::PathBuf;
use std::process::Command;

fn example_dir() -> PathBuf {
    crate::example::dir("text_editing")
}

#[test]
fn text_editing_example_checks_clean() {
    let out = Command::new(env!("CARGO_BIN_EXE_byard-cli"))
        .arg("check")
        .arg(example_dir())
        .output()
        .expect("run `byard check`");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "check failed:\n{stdout}");
}

#[test]
fn the_header_command_selects_the_typo_it_describes() {
    let (mut interp, tree) = crate::example::start("text_editing");
    assert!(interp.errors().is_empty(), "{:?}", interp.errors());

    let mut t = 0;
    // One frame, and how many decorated boxes it draws.
    let step = |interp: &mut Interpreter, events: Vec<InputEvent>| {
        interp.dispatch_events(&events);
        interp.tick();
        let mut frame = RenderFrame::new();
        interp.render(&tree, &mut frame, 440.0, 880.0);
        frame.decorated().len()
    };
    let event = |t: u64, kind, pos, payload, shift| InputEvent {
        surface: byard_core::SurfaceId::MAIN,
        kind,
        pos,
        delta: (0.0, 0.0),
        payload,
        time_ms: t,
        mods: KeyModifiers {
            shift,
            ..KeyModifiers::default()
        },
        ..byard_core::InputEvent::default()
    };
    step(&mut interp, vec![]);

    // `--tap 200,150`: the first field, which is where the header says.
    t += 16;
    step(
        &mut interp,
        vec![
            event(t, EventKind::PointerDown, (200.0, 150.0), None, false),
            event(t, EventKind::PointerUp, (200.0, 150.0), None, false),
        ],
    );
    // `--type "hello wrold"`.
    t += 16;
    let typed = "hello wrold"
        .chars()
        .map(|c| {
            event(
                t,
                EventKind::TextInput,
                (0.0, 0.0),
                Some(InputPayload::Key(c.to_string())),
                false,
            )
        })
        .collect();
    step(&mut interp, typed);
    // `--key Left` three times, then `--key shift+Left` twice.
    let mut drawn = Vec::new();
    for shift in [false, false, false, true, true] {
        t += 16;
        let boxes = step(
            &mut interp,
            vec![event(
                t,
                EventKind::KeyDown,
                (0.0, 0.0),
                Some(InputPayload::Key("ArrowLeft".into())),
                shift,
            )],
        );
        drawn.push(boxes);
    }

    let sig = interp.var_signal(&Symbol::intern("query")).unwrap();
    assert_eq!(interp.peek(sig), Value::Str("hello wrold".into()));
    // `wr`, selected backwards from the caret between `r` and `o`.
    assert_eq!(interp.focused_selection(), Some((8, 6)));
    // The page draws boxes of its own; the selection is one more than the
    // frame before it, where the caret only moved.
    assert_eq!(
        drawn[4],
        drawn[2] + 1,
        "the selection is drawn: the picture has something to show"
    );
}
