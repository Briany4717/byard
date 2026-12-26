//! Search Everywhere, Recent Locations and the code view's sticky lines,
//! driven as a person drives them: the toolbar's buttons and shortcuts, the
//! letters typed, the arrows and Enter.

use std::time::Duration;

use byard_core::{EventKind, InputEvent};
use iris::Start;

use crate::common::{Glow, inventory};

const WAIT: Duration = Duration::from_secs(10);

/// The tabs of the search, which say it is open.
const SEARCH: &str = "What to look for";

fn open_inventory(name: &str) -> Glow {
    let mut glow = Glow::start(
        name,
        Start {
            project: Some(inventory()),
            attach: None,
        },
    );
    glow.wait_until("the project", WAIT, |g| g.shows("main.byd"));
    glow
}

/// Presses `chord` and lets the frame run. Not `Glow::key`: that waits for
/// every answer, and the field's caret blinks on a timer of the engine's
/// that answers again before a busy machine has drawn the last frame.
fn press(glow: &mut Glow, chord: &str) {
    glow.press_key(chord);
    glow.apply();
}

/// Clicks the control named `name`, without waiting for every answer.
fn click(glow: &mut Glow, name: &str) {
    let found = glow.controls(|n| n.name.as_deref() == Some(name));
    let Some((_, at)) = found.last() else {
        panic!("no control named {name:?}");
    };
    tap_point(glow, (at.x + at.width * 0.5, at.y + at.height * 0.5));
}

/// Presses and lets go at `pos`, without waiting for every answer.
fn tap_point(glow: &mut Glow, pos: (f32, f32)) {
    let surface = glow.window();
    let event = |kind| InputEvent {
        surface,
        kind,
        pos,
        ..InputEvent::default()
    };
    glow.step(&[event(EventKind::PointerDown), event(EventKind::PointerUp)]);
    glow.apply();
}

/// The texts of a result's name, as its pieces join up.
fn joined(glow: &Glow) -> String {
    glow.texts().join("")
}

#[test]
fn search_everywhere_ranks_views_by_their_letters_and_opens_the_one_picked() {
    let mut glow = open_inventory("finder-views");
    click(&mut glow, "Search everywhere");
    glow.wait_until("the search", WAIT, |g| g.has(SEARCH));
    glow.type_text("prodl");
    glow.wait_until("the views found", WAIT, |g| {
        g.shows("Views") && g.shows_containing("products.byd:")
    });
    // The letters typed are drawn apart from the rest of the name.
    assert!(
        glow.shows("Prod") && glow.shows("uct") && glow.shows("L"),
        "{:?}",
        glow.texts()
    );
    assert!(joined(&glow).contains("ProductList"));
    press(&mut glow, "Enter");
    glow.wait_until("the view open", WAIT, |g| {
        !g.has(SEARCH) && g.shows("products.byd")
    });
}

#[test]
fn a_tab_narrows_the_search_and_an_action_runs() {
    let mut glow = open_inventory("finder-actions");
    press(&mut glow, "mod+shift+p");
    glow.wait_until("the actions tab", WAIT, |g| {
        g.shows_containing("Find in the actions of")
    });
    glow.type_text("live");
    glow.wait_until("the action found", WAIT, |g| {
        g.has("Show or hide the running app")
    });
    // The tab's own name, and no heading over its results.
    assert_eq!(glow.places_of("Actions").len(), 1, "{:?}", glow.texts());
    press(&mut glow, "Enter");
    glow.wait_until("the live side", WAIT, |g| {
        g.shows("stockroom is not running")
    });

    // Ctrl+Tab goes round the tabs; the tokens tab finds the theme's.
    press(&mut glow, "mod+shift+n");
    glow.wait_until("the files tab", WAIT, |g| {
        g.shows_containing("Find in the files of")
    });
    press(&mut glow, "ctrl+tab");
    glow.wait_until("the views tab", WAIT, |g| {
        g.shows_containing("Find in the views of")
    });
    press(&mut glow, "ctrl+tab");
    press(&mut glow, "ctrl+tab");
    glow.wait_until("the tokens tab", WAIT, |g| {
        g.shows_containing("Find in the tokens of")
    });
    glow.wait_until("a token of the theme", WAIT, |g| g.shows_containing("#"));
    press(&mut glow, "ctrl+tab");
    press(&mut glow, "ctrl+tab");
    // The bar's own search field says the same behind it.
    glow.wait_until("back round to All", WAIT, |g| {
        g.places_of("Find a view, a file or an action").len() == 2
    });
    press(&mut glow, "escape");
    glow.wait_until("closed", WAIT, |g| !g.has(SEARCH));
}

#[test]
fn the_arrows_move_through_the_results() {
    let mut glow = open_inventory("finder-arrows");
    press(&mut glow, "mod+shift+n");
    glow.wait_until("the files tab", WAIT, |g| {
        g.shows_containing("Find in the files of")
    });
    glow.type_text("byd");
    glow.wait_until("the files found", WAIT, |g| g.shows_containing(".byd"));
    // The result chosen: a file, and not the buttons that are on round it.
    let selected = |g: &mut Glow| {
        g.controls(|n| {
            n.role == byard_core::access::AccessRole::Button
                && n.flags.contains(byard_core::access::AccessFlags::SELECTED)
                && n.name.as_deref().is_some_and(|name| name.contains(".byd"))
        })
        .into_iter()
        .map(|(name, _)| name)
        .collect::<Vec<_>>()
    };
    let first = selected(&mut glow);
    press(&mut glow, "Down");
    press(&mut glow, "Down");
    let third = selected(&mut glow);
    assert_eq!(first.len(), 1, "{first:?}");
    assert_ne!(first, third);
    press(&mut glow, "Up");
    press(&mut glow, "Up");
    press(&mut glow, "Up");
    assert_eq!(selected(&mut glow), first, "the first stays the first");
}

#[test]
fn recent_locations_lists_where_the_caret_was_with_its_lines() {
    let mut glow = open_inventory("finder-recent");
    // Open a view, which puts the caret on its line.
    click(&mut glow, "Search everywhere");
    glow.type_text("ProductRow");
    glow.wait_until("the view found", WAIT, |g| {
        g.shows_containing("products.byd:")
    });
    press(&mut glow, "Enter");
    glow.wait_until("the view open", WAIT, |g| !g.has(SEARCH));

    press(&mut glow, "mod+shift+e");
    glow.wait_until("the places", WAIT, |g| {
        g.has("Recent locations") && g.shows("products.byd:115")
    });
    // The lines around the place are drawn, coloured.
    assert!(
        glow.shows("115") && glow.shows("114") && glow.shows("116"),
        "{:?}",
        glow.texts()
    );
    // Ctrl+Tab in the field shows the changed places only: none yet.
    press(&mut glow, "ctrl+tab");
    glow.wait_until("the changed places", WAIT, |g| {
        g.shows("Nothing was changed from the canvas yet.")
    });
    click(&mut glow, "Show changed only");
    glow.wait_until("every place again", WAIT, |g| g.shows("products.byd:115"));
    click(&mut glow, "Filter the locations");
    glow.type_text("nothing like it");
    glow.wait_until("filtered", WAIT, |g| g.shows("No place matches that."));
    press(&mut glow, "escape");
    glow.wait_until("closed", WAIT, |g| !g.has("Recent locations"));
}

#[test]
fn the_blocks_of_the_first_line_shown_stay_at_the_top() {
    let mut glow = open_inventory("finder-sticky");
    click(&mut glow, "Code");
    click(&mut glow, "Search everywhere");
    glow.type_text("ProductList");
    glow.wait_until("the view found", WAIT, |g| g.shows("products.byd:4"));
    press(&mut glow, "Enter");
    glow.wait_until("the view open", WAIT, |g| {
        g.shows("query") && g.shows("ProductList")
    });
    glow.settle();
    // The code's gutter starts right of the numbers' column; at the top,
    // the view's line is drawn where it is, under the first lines.
    let (gutter, first) = glow.place_of("1");
    let (_, fourth) = glow.place_of("4");
    assert!(fourth > first, "{first} {fourth}");
    // The preview "empty" is written just after the view, so opening it
    // scrolls the code to show the view's last lines, inside its column.
    click(&mut glow, "Search everywhere");
    glow.type_text("empty");
    glow.wait_until("the preview found", WAIT, |g| {
        g.shows("ProductList, products.byd:106")
    });
    press(&mut glow, "Enter");
    glow.wait_until("the preview's line", WAIT, |g| {
        !g.has(SEARCH) && g.shows("106")
    });
    glow.settle();
    // The view's line is kept at the top of the code, above every line
    // shown, its number in the gutter.
    let (_, preview) = glow.place_of("106");
    let kept: Vec<f32> = glow
        .frame
        .texts()
        .iter()
        .filter(|t| t.text == "ProductList" && t.x > gutter && t.y + t.font_size < preview)
        .map(|t| t.y)
        .collect();
    assert_eq!(kept.len(), 1, "{:?}", glow.texts());
    let (x, top) = glow.place_of("4");
    assert!(top < preview && x < gutter + 40.0, "{x} {top}");
    // A press on it goes to it: the view's line at the top, nothing kept.
    glow.tap_at((gutter + 120.0, top));
    glow.settle();
    glow.wait_until("the view's line", WAIT, |g| {
        !g.shows("106") && g.shows("12")
    });
    let (_, line) = glow.place_of("4");
    let (_, twelfth) = glow.place_of("12");
    assert!(line < twelfth);
}
