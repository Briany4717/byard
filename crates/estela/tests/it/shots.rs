//! The window drawn by the engine, with a hand on it.

use byard::Shot;

use crate::common::{open, scratch, shot, shot_at};
use estela::Parts;

fn after(ms: u32) -> Shot {
    Shot::after(ms).system_dark(true).scale(2.0)
}

#[test]
fn the_start_screen_draws() {
    let parts = Parts::new(scratch("start"));
    shot(&parts, "start", &after(900));
}

#[test]
fn a_drawing_draws() {
    let parts = open("wake", "wake");
    shot(&parts, "wake", &after(1500));
}

#[test]
fn a_family_draws() {
    let parts = open("byard", "byard");
    shot(&parts, "byard", &after(2500));
}

/// The middle of the sheet, in the window's own pixels.
const MIDDLE: (f32, f32) = (690.0, 420.0);

fn opened() -> Shot {
    after(500).wait(900)
}

#[test]
fn what_is_chosen_shows_its_attributes_and_its_handles() {
    let parts = open("chosen", "wake");
    let plan = opened().tap(MIDDLE.0 - 110.0, MIDDLE.1 - 20.0).wait(300);
    if shot(&parts, "chosen", &plan) {
        assert_eq!(parts.studio.lock().session.view.chosen.len(), 1);
    }
}

#[test]
fn every_part_of_the_window_opens() {
    for (name, at) in [("motion", 1377.0), ("code", 1343.0), ("export", 1270.0)] {
        let parts = open(name, "wake");
        shot(&parts, name, &opened().tap(at, 24.0).wait(1200));
    }
    let parts = open("actions", "wake");
    let find = opened()
        .tap(700.0, 24.0)
        .wait(400)
        .type_text("mir")
        .wait(500);
    shot(&parts, "actions", &find);
}

#[test]
fn the_sheets_of_an_attribute_open() {
    let light = |shot: Shot| shot.tap(MIDDLE.0 - 110.0, MIDDLE.1 - 20.0).wait(300);
    let parts = open("paint", "wake");
    shot(
        &parts,
        "paint",
        &light(opened()).tap(1305.0, 457.0).wait(500),
    );
    let parts = open("effect", "wake");
    shot(
        &parts,
        "effect",
        &light(opened()).tap(1225.0, 645.0).wait(500),
    );
    let parts = open("shapes", "drawing");
    shot(&parts, "shapes", &opened().tap(686.0, 816.0).wait(500));
}

#[test]
fn an_empty_board_draws() {
    let parts = open("empty", "drawing");
    shot(&parts, "empty", &opened());
}

#[test]
fn menus_and_the_light_ground_draw() {
    let parts = open("menu", "wake");
    shot(&parts, "menu", &opened().tap(100.0, 24.0).wait(500));
    let parts = open("light", "byard");
    let light = Shot::after(700).system_dark(false).scale(2.0).wait(1500);
    parts.studio.change(|i| i.run("view.dark"));
    shot(&parts, "light", &light);
    let parts = open("knots", "byard");
    parts.studio.change(|i| {
        let boards = &i.session.document().boards;
        let heart = boards.iter().find(|b| b.name == "heart").unwrap().id;
        i.bring(heart);
        let id = i.session.board().unwrap().nodes[0].id;
        i.session.look(|v, _| v.choose(vec![id]));
    });
    shot(&parts, "knots", &opened().key("a").wait(1500));
}

#[test]
fn a_small_window_has_room_for_the_sheet() {
    let parts = open("small", "wake");
    shot_at(
        &parts,
        "small",
        (760, 560),
        &opened().tap(733.0, 20.0).wait(400),
    );
}

#[test]
fn a_text_is_written_beside_where_it_stands() {
    let parts = open("text", "drawing");
    let plan = opened()
        .key("t")
        .tap(MIDDLE.0 - 160.0, MIDDLE.1)
        .wait(300)
        .type_text("Estela")
        .wait(300);
    if shot(&parts, "text", &plan) {
        let i = parts.studio.lock();
        assert_eq!(i.written().map(|t| &*t.text), Some("Estela"));
    }
}
