//! The `performance` example says at its top which line of the terminal each of its
//! controls moves. Nothing else checks that text, so a line that is renamed, or one
//! that was never named, is found here.

use crate::example::dir;

fn source() -> String {
    std::fs::read_to_string(dir("performance").join("src/main.byd")).unwrap()
}

#[test]
fn the_header_names_every_line_of_the_profile() {
    let source = source();
    for scope in [
        "interp.dispatch_events",
        "interp.tick",
        "interp.render",
        "layout.taffy",
        "encode.glyphs",
        "encode.scissor",
        "encode.bookkeeping",
        "encode.finish",
        "encode.frame",
        "relay.publish",
        "present.acquire",
    ] {
        assert!(source.contains(scope), "the header does not name {scope}");
    }
}

/// What moves on every frame is only how it is drawn: a size that did would lay the
/// window out again each time, and the example would show the opposite of what it
/// says.
#[test]
fn what_never_stops_moving_is_never_layout() {
    let source = source();
    let moving: Vec<&str> = source
        .lines()
        .filter(|line| line.contains("repeat: infinite"))
        .collect();
    assert!(!moving.is_empty(), "something moves on every frame");
    for line in moving {
        assert!(line.trim_start().starts_with("rotate:"), "{line}");
    }
}
