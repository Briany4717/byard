//! The `windows` example draws its own title bar, clear of where the platform puts
//! its buttons.

use crate::example::{dir, line, picture, tree};

#[test]
fn the_bar_is_clear_of_the_platforms_buttons() {
    let dump = tree(&dir("windows"), &["--at", "0"]);
    let tab = line(&dump, "Tab \"Docs\"");
    // The traffic lights are on the left of a macOS window, and the caption on the
    // right of any other.
    let x = if cfg!(target_os = "macos") { 86 } else { 12 };
    assert!(tab.contains(&format!(" @ {x},10 ")), "{dump}");
}

#[test]
fn the_buttons_are_drawn_where_the_window_moved_them() {
    let Some(img) = picture(&dir("windows"), &["--at", "0", "--scale", "1", "--dark"]) else {
        return;
    };
    assert_eq!(img.dimensions(), (720, 405));
    // The first traffic light is at (20, 19), and `titlebar_buttons_offset` brings
    // it down by 9, to the middle of the example's bar.
    let red = img.get_pixel(20, 28).0;
    assert!(red[0] > 200 && red[1] < 200 && red[2] < 200, "{red:?}");
}
