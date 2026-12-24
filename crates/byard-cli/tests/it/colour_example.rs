//! The `colour` example's change of colour, as pictures: `--at` stops it part way,
//! and the same time is always the same picture.

use crate::example::{Scratch, byard, dir, picture};

#[test]
fn a_press_is_drawn_part_way_between_the_two_colours() {
    let at = |ms: &str| {
        let flags = ["--view", "Moving", "--size", "440x560", "--scale", "1"];
        picture(
            &dir("colour"),
            &[&flags[..], &["--tap", "220,272", "--at", ms]].concat(),
        )
    };
    let Some(start) = at("0") else { return };
    let (mid, end) = (at("120").unwrap(), at("2500").unwrap());
    assert!(start != mid, "the press has started something by 120 ms");
    assert!(mid != end, "and it has not finished");
    assert!(
        at("120").unwrap() == mid,
        "the same time is the same picture"
    );
}

#[test]
fn animating_into_a_gradient_of_another_kind_is_refused() {
    let project = Scratch::project(
        "View Main() {\n    var on = false\n    Box #[width: 40, height: 40, bg: 0x000000,\n \
         gradient: on ? (from: 0xFF0000, to: 0x0000FF)\n \
         : (kind: radial, radius: 0.8, from: 0xFF0000, to: 0x0000FF) with anim.spring()] {}\n}\n",
    );
    let (ok, said) = byard(&["check".as_ref(), project.as_os_str()]);
    assert!(!ok, "{said}");
    assert!(said.contains("GradientShapeMismatch"), "{said}");
}
