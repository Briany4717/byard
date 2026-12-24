//! The ring around what has the focus is for the keyboard. It is a picture, so it
//! is looked for in pictures: a key draws it and a press does not.

use crate::example::{dir, picture};

fn boxes(flags: &[&str]) -> Option<image::RgbaImage> {
    let view = ["--view", "Boxes", "--size", "440x560", "--scale", "1"];
    picture(&dir("controls"), &[&view[..], flags].concat())
}

#[test]
fn a_key_draws_the_ring_and_a_press_does_not() {
    let Some(plain) = boxes(&["--at", "1500"]) else {
        return;
    };
    let tabbed = boxes(&["--at", "1500", "--key", "Tab"]).unwrap();
    assert!(plain != tabbed, "Tab draws the ring");

    // Turned off by a key and by a press: one state, and only one of them ringed.
    let by_key = boxes(&["--at", "1500", "--key", "Tab", "--key", "Space"]).unwrap();
    let by_press = boxes(&["--at", "1500", "--tap", "100,30"]).unwrap();
    assert!(by_key != by_press, "only the keyboard draws the ring");
}

/// Each state of one control is a picture of its own.
#[test]
fn rest_hover_hold_and_focus_are_four_pictures() {
    let shot = |flags: &[&str]| {
        let view = ["--view", "States", "--size", "440x560", "--scale", "1"];
        picture(&dir("components"), &[&view[..], flags].concat())
    };
    let Some(rest) = shot(&["--at", "300"]) else {
        return;
    };
    let states = [
        (
            "hover",
            shot(&["--at", "300", "--hover", "200,28"]).unwrap(),
        ),
        ("hold", shot(&["--at", "300", "--hold", "200,28"]).unwrap()),
        ("focus", shot(&["--at", "300", "--key", "Tab"]).unwrap()),
    ];
    for (i, (name, picture)) in states.iter().enumerate() {
        assert!(picture != &rest, "{name} draws something");
        for (other, before) in &states[..i] {
            assert!(picture != before, "{name} is not {other}");
        }
    }
}
