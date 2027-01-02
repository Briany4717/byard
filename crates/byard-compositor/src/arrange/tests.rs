use super::{Arrangement, Dress, Edges, Fill, LOOSE, Look, Part, Rect, Sharing, Side, WindowId};

const SCREEN: Rect = Rect::new(0, 0, 1000, 600);

fn screen() -> Arrangement {
    let mut a = Arrangement::default();
    a.dress(Dress {
        bar: 30,
        gap: 10,
        waiting: Side::Left,
    });
    a.set_screen(1, SCREEN, SCREEN);
    a
}

fn tiled(windows: u64) -> Arrangement {
    let mut a = screen();
    a.share(Sharing::Tile);
    for id in 1..=windows {
        a.open(id, (100, 100), None, false);
    }
    a
}

fn part(name: &str) -> Fill {
    Fill::Part(Part::named(name).expect("a part"))
}

/// Takes all of a window by a point of it and lets go at another.
fn carry(a: &mut Arrangement, id: WindowId, from: (i32, i32), to: (i32, i32)) {
    assert!(a.hold(id, None, from));
    a.pull(to.0 - from.0, to.1 - from.1);
    a.release();
}

#[test]
fn a_window_opens_in_the_middle_and_the_next_a_little_further() {
    let mut a = screen();
    a.open(1, (400, 300), None, true);
    assert_eq!(a.rect(1), Some(Rect::new(300, 165, 400, 300)));
    a.open(2, (400, 300), None, true);
    assert_eq!(a.rect(2), Some(Rect::new(330, 195, 400, 300)));
    assert_eq!(a.active(), Some(2));
    // One larger than the screen is asked to fit, under its bar.
    a.open(3, (4000, 3000), None, true);
    assert_eq!(a.rect(3), Some(Rect::new(0, 30, 1000, 570)));
}

#[test]
fn a_new_window_takes_half_of_the_one_in_use_across_its_longer_side() {
    let mut a = tiled(3);
    assert_eq!(a.rect(1), Some(Rect::new(10, 10, 485, 580)));
    assert_eq!(a.rect(2), Some(Rect::new(505, 10, 485, 285)));
    assert_eq!(a.rect(3), Some(Rect::new(505, 305, 485, 285)));
    assert_eq!(a.wanted(3), Some((485, 285)));
    a.focus(1);
    a.open(4, (100, 100), None, true);
    assert_eq!(a.rect(1), Some(Rect::new(10, 10, 485, 285)));
    assert_eq!(
        a.rect(4),
        Some(Rect::new(10, 335, 485, 255)),
        "under its bar"
    );
    a.close(4);
    a.promote(3);
    assert_eq!(a.rect(3), Some(Rect::new(10, 10, 485, 580)));
    a.promote(3);
    assert_eq!(a.rect(2), Some(Rect::new(10, 10, 485, 580)), "the next one");
}

#[test]
fn a_line_between_two_moves_both() {
    let mut a = tiled(2);
    assert!(a.hold(1, Some(Edges { x: 1, y: 0 }), (495, 300)));
    a.pull(98, 0);
    assert_eq!(a.rect(1).map(|r| r.w), Some(583));
    assert_eq!(a.rect(2).map(|r| (r.x, r.w)), Some((603, 387)));
    a.pull(0, 0);
    assert_eq!(
        a.rect(1).map(|r| r.w),
        Some(485),
        "it is from where it began"
    );
    a.release();
}

#[test]
fn a_window_that_is_carried_leaves_its_tile_and_takes_the_half_it_is_left_on() {
    let mut a = tiled(3);
    assert!(a.hold(3, None, (700, 320)));
    a.pull(LOOSE - 1, 0);
    assert_eq!(a.rect(3), Some(Rect::new(505, 305, 485, 285)), "not yet");
    a.pull(-650, 0);
    assert_eq!(
        a.rect(2),
        Some(Rect::new(505, 10, 485, 580)),
        "it has its room"
    );
    assert_eq!(a.hint(), Some(Rect::new(10, 10, 242, 580)));
    a.release();
    assert_eq!(a.hint(), None);
    assert_eq!(a.rect(3), Some(Rect::new(10, 10, 238, 580)));
    assert_eq!(a.rect(1), Some(Rect::new(258, 10, 237, 580)));
    // The only one goes back to all of the screen.
    let mut a = tiled(1);
    carry(&mut a, 1, (500, 20), (300, 300));
    assert_eq!(a.rect(1), Some(Rect::new(10, 10, 980, 580)));
}

#[test]
fn a_window_goes_to_a_side_of_the_screen_and_comes_back_to_its_size() {
    let mut a = screen();
    a.open(1, (400, 300), None, true);
    assert!(a.hold(1, None, (500, 150)));
    a.pull(-495, 200);
    assert_eq!(a.hint(), Some(Rect::new(10, 10, 485, 580)));
    a.release();
    assert_eq!(a.filling(1), part("left"));
    assert_eq!(a.rect(1), Some(Rect::new(10, 40, 485, 550)));
    a.drew(1, (485, 550), true);
    // Taken by a quarter of its bar, it stays so in the hand.
    assert!(a.hold(1, None, (131, 20)));
    a.pull(200, 100);
    assert_eq!(a.filling(1), Fill::Place);
    let rect = a.rect(1).expect("it is there");
    assert_eq!((rect.w, rect.h), (400, 300));
    assert!((331 - rect.x - 100).abs() <= 1, "{rect:?}");
    a.release();
    for (to, is) in [
        ((5, 5), part("top_left")),
        ((995, 590), part("bottom_right")),
        ((500, 3), Fill::Room),
        ((500, 300), Fill::Place),
    ] {
        a.fill(1, Fill::Place);
        let rect = a.rect(1).expect("it is there");
        carry(&mut a, 1, (rect.x + 50, rect.y - 10), to);
        assert_eq!(a.filling(1), is, "at {to:?}");
    }
}

#[test]
fn a_dialog_floats_over_its_window_and_goes_up_with_it() {
    let mut a = tiled(2);
    a.open(3, (200, 100), Some(1), true);
    assert_eq!(
        a.rect(1),
        Some(Rect::new(10, 10, 485, 580)),
        "no part of it"
    );
    assert_eq!(a.rect(3), Some(Rect::new(152, 265, 200, 100)));
    a.focus(2);
    assert_eq!(a.ids(), [1, 2, 3], "what floats is over what does not");
    a.share(Sharing::Float);
    a.focus(2);
    assert_eq!(a.ids(), [1, 3, 2]);
    a.focus(1);
    assert_eq!(a.ids(), [2, 1, 3]);
    assert_eq!(a.active(), Some(1));
    a.raise(2, true);
    assert_eq!(a.ids(), [1, 3, 2]);
}

#[test]
fn a_window_that_closes_gives_the_keyboard_to_the_one_behind() {
    let mut a = screen();
    for id in 1..=3 {
        a.open(id, (100, 100), None, true);
    }
    a.focus(1);
    a.close(1);
    assert_eq!(a.active(), Some(3));
    a.close(2);
    assert_eq!(a.active(), Some(3), "closing another changes nothing");
    a.hide(3);
    assert_eq!(a.active(), None);
    assert_eq!(a.seen(), []);
    a.cycle(false);
    assert_eq!(a.active(), None);
    a.focus(3);
    assert!(!a.is_hidden(3));
    assert_eq!(a.active(), Some(3));
}

#[test]
fn going_through_the_windows_comes_back_to_the_first() {
    let mut a = screen();
    for id in 1..=3 {
        a.open(id, (100, 100), None, true);
    }
    a.cycle(false);
    assert_eq!(a.active(), Some(1));
    a.cycle(true);
    assert_eq!(a.active(), Some(3));
    a.cycle(true);
    assert_eq!(a.active(), Some(2));
}

#[test]
fn a_window_is_never_pulled_out_of_reach() {
    let mut a = screen();
    a.open(1, (400, 300), None, true);
    assert!(a.hold(1, None, (500, 150)));
    a.pull(-5000, -5000);
    assert_eq!(a.rect(1), Some(Rect::new(48 - 400, 30, 400, 300)));
    a.pull(9000, 9000);
    assert_eq!(a.rect(1), Some(Rect::new(952, 552, 400, 300)));
    a.pull(3, 0);
    assert_eq!(
        a.rect(1),
        Some(Rect::new(303, 165, 400, 300)),
        "the hand came back, and so did it"
    );
    a.release();
    a.pull(0, 0);
    assert_eq!(a.held(), None);
    // A smaller screen brings it in.
    let small = Rect::new(0, 0, 320, 200);
    assert_eq!(a.set_screen(1, small, small), [1]);
    assert_eq!(a.rect(1).map(|one| (one.x, one.y)), Some((0, 30)));
}

#[test]
fn the_side_that_is_not_pulled_stays_still_while_the_program_catches_up() {
    let mut a = screen();
    a.open(1, (400, 300), None, true);
    assert!(a.hold(1, Some(Edges { x: -1, y: 0 }), (300, 300)));
    a.pull(-50, 20);
    assert_eq!(a.wanted(1), Some((450, 300)));
    assert_eq!(
        a.rect(1),
        Some(Rect::new(300, 165, 400, 300)),
        "it has not drawn it yet"
    );
    a.drew(1, (450, 300), true);
    assert_eq!(a.rect(1), Some(Rect::new(250, 165, 450, 300)));
    // A terminal draws whole letters: its right side is the one that is kept.
    a.drew(1, (444, 300), true);
    assert_eq!(a.rect(1), Some(Rect::new(256, 165, 444, 300)));
    a.release();
    a.hold(1, None, (300, 150));
    a.pull(10, 0);
    assert_eq!(a.rect(1), Some(Rect::new(266, 165, 444, 300)));
}

#[test]
fn a_resize_keeps_to_what_the_program_allows() {
    let mut a = screen();
    a.open(1, (400, 300), None, true);
    a.hold(1, Some(Edges { x: 1, y: 1 }), (700, 465));
    a.pull(-1000, -1000);
    assert_eq!(a.wanted(1), Some((160, 90)));
    a.limit(1, (200, 120), (500, 0));
    a.pull(-1000, -1000);
    assert_eq!(a.wanted(1), Some((200, 120)));
    a.pull(1000, 1000);
    assert_eq!(a.wanted(1), Some((500, 1300)));
}

#[test]
fn one_of_a_single_size_does_not_split_the_screen() {
    let mut a = tiled(2);
    a.limit(2, (100, 100), (100, 100));
    assert!(a.is_floating(2));
    assert_eq!(a.rect(1), Some(Rect::new(10, 10, 980, 580)));
    a.loosen(2, false);
    assert_eq!(
        a.rect(2),
        Some(Rect::new(505, 10, 485, 580)),
        "it was asked"
    );
    a.loosen(1, true);
    assert_eq!(a.rect(2), Some(Rect::new(10, 10, 980, 580)));
    assert!(a.is_loose(1) && a.ids() == [2, 1]);
}

#[test]
fn filling_the_screen_covers_the_bars_and_goes_back() {
    let mut a = screen();
    a.set_screen(1, SCREEN, Rect::new(50, 0, 950, 600));
    a.open(1, (400, 300), None, true);
    let was = a.rect(1);
    a.fill(1, Fill::Room);
    assert_eq!(a.rect(1), Some(Rect::new(50, 30, 950, 570)));
    a.fill(1, Fill::Screen);
    assert_eq!(a.rect(1), Some(SCREEN));
    assert_eq!(a.bar_of(1), 0);
    assert!(!a.hold(1, None, (500, 0)), "there is nowhere to pull it");
    a.drew(1, (1000, 600), true);
    a.fill(1, Fill::Place);
    a.drew(1, (400, 300), true);
    assert_eq!(a.rect(1), was);
    assert_eq!(a.bar_of(1), 30);
}

#[test]
fn a_program_that_changes_its_own_size_keeps_it() {
    let mut a = screen();
    a.open(1, (400, 300), None, true);
    a.drew(1, (420, 280), false);
    assert_eq!(a.rect(1), Some(Rect::new(300, 165, 420, 280)));
    assert_eq!(a.wanted(1), Some((420, 280)));
}

#[test]
fn the_point_is_of_the_front_one() {
    let mut a = screen();
    a.open(1, (400, 300), None, true);
    a.open(2, (400, 300), None, true);
    assert_eq!(a.at(500.0, 300.0).map(|(id, _)| id), Some(2));
    assert_eq!(a.at(310.0, 300.0).map(|(id, _)| id), Some(1));
    assert_eq!(a.at(10.0, 10.0), None);
}

#[test]
fn the_neighbour_is_the_nearest_that_way_and_a_window_trades_with_it() {
    let mut a = tiled(3);
    assert_eq!(a.neighbour(1, Side::Right), Some(2));
    assert_eq!(a.neighbour(3, Side::Top), Some(2));
    assert_eq!(a.neighbour(2, Side::Left), Some(1));
    assert_eq!(a.neighbour(1, Side::Left), None);
    a.shift(3, Side::Left);
    assert_eq!(a.rect(3), Some(Rect::new(10, 10, 485, 580)));
    a.shift(3, Side::Left);
    assert_eq!(
        a.rect(3),
        Some(Rect::new(10, 10, 485, 580)),
        "it is the last"
    );
}

#[test]
fn a_window_that_floats_goes_by_halves_and_corners() {
    let mut a = screen();
    a.open(1, (400, 300), None, true);
    let mut go = |side| {
        a.shift(1, side);
        a.filling(1)
    };
    assert_eq!(go(Side::Left), part("left"));
    assert_eq!(go(Side::Top), part("top_left"));
    assert_eq!(go(Side::Right), part("right"));
    assert_eq!(go(Side::Bottom), part("bottom_right"));
    assert_eq!(go(Side::Top), part("top"));
    assert_eq!(go(Side::Top), Fill::Room);
    assert_eq!(go(Side::Bottom), Fill::Place);
    assert_eq!(go(Side::Top), Fill::Room);
}

#[test]
fn each_desktop_has_its_windows_and_remembers_how_they_share_it() {
    let mut a = screen();
    a.open(1, (400, 300), None, true);
    let first = a.space_of(1).expect("it is on one");
    let second = a.add_space(None).expect("a second one");
    a.step(false);
    assert_eq!(a.active(), None, "nothing is open there");
    assert_eq!(a.seen(), []);
    a.share(Sharing::Tile);
    a.open(2, (100, 100), None, false);
    a.step(false);
    assert_eq!(a.active(), Some(2), "it was the last");
    a.step(true);
    assert_eq!((a.active(), a.sharing()), (Some(1), Sharing::Float));
    a.send(1, second);
    assert_eq!(a.active(), None);
    a.focus(1);
    assert_eq!(a.sharing(), Sharing::Tile, "its desktop is shown");
    assert_eq!(a.rect(1), Some(Rect::new(505, 40, 485, 550)));
    // The one that goes leaves its windows to the one beside it.
    a.drop_space(second);
    assert_eq!(a.spaces().count(), 1);
    assert_eq!(a.space_of(2), Some(first));
    assert_eq!(a.active(), Some(1));
    a.drop_space(first);
    assert_eq!(a.spaces().count(), 1, "there is always one");
}

#[test]
fn a_window_is_carried_to_another_screen_and_stays_when_it_is_gone() {
    let mut a = screen();
    let other = Rect::new(1000, 0, 800, 600);
    a.set_screen(2, other, other);
    a.open(1, (400, 300), None, true);
    carry(&mut a, 1, (500, 150), (1400, 250));
    assert_eq!(a.front(), Some(2));
    assert_eq!(a.rect(1), Some(Rect::new(1200, 265, 400, 300)));
    a.open(2, (100, 100), None, true);
    assert_eq!(a.space_of(2), a.space_of(1), "it opens where one works");
    a.drop_screen(2);
    assert_eq!(a.spaces().count(), 2, "their desktop came with them");
    assert!(a.rect(1).is_some_and(|r| r.x < 1000));
    a.focus(1);
    assert_eq!(a.active(), Some(1));
    a.drop_screen(1);
    assert!(a.front().is_some(), "the last one waits for the next");
}

fn looks(a: &Arrangement) -> Vec<(WindowId, Look)> {
    a.seen()
        .into_iter()
        .map(|(id, seen)| (id, seen.look))
        .collect()
}

#[test]
fn in_a_stage_the_one_in_use_is_large_and_the_rest_wait_at_the_side() {
    let mut a = screen();
    a.share(Sharing::Stage);
    for id in 1..=3 {
        a.open(id, (400, 300), None, true);
    }
    assert_eq!(
        looks(&a),
        [(2, Look::Waiting), (1, Look::Waiting), (3, Look::Own)]
    );
    let room = a.room();
    assert!(room.x > 100, "the strip has its place: {room:?}");
    for (_, seen) in a.seen().iter().take(2) {
        assert!(seen.zoom < 0.4 && seen.rect.x < room.x);
    }
    a.focus(1);
    assert_eq!(a.active(), Some(1));
    assert_eq!(
        looks(&a),
        [(3, Look::Waiting), (2, Look::Waiting), (1, Look::Own)]
    );
    // One that is brought is used with the other, and they wait together.
    a.bring(2);
    assert_eq!(
        looks(&a),
        [(3, Look::Waiting), (1, Look::Own), (2, Look::Own)]
    );
    a.focus(3);
    assert_eq!(
        looks(&a),
        [(1, Look::Waiting), (2, Look::Waiting), (3, Look::Own)]
    );
    a.focus(2);
    // Left at the strip it waits alone, and the other goes on.
    let rect = a.rect(2).expect("it is there");
    carry(&mut a, 2, (rect.x + 20, rect.y - 5), (40, 300));
    assert_eq!(a.active(), Some(1));
    assert_eq!(
        looks(&a),
        [(2, Look::Waiting), (3, Look::Waiting), (1, Look::Own)]
    );
    a.close(1);
    assert_eq!(a.active(), Some(2), "one that waited comes");
    assert_eq!(looks(&a), [(3, Look::Waiting), (2, Look::Own)]);
}

#[test]
fn all_are_seen_apart_to_choose_one() {
    let mut a = tiled(3);
    a.spread(true);
    let seen = a.seen();
    assert_eq!(seen.len(), 3);
    assert!(
        seen.iter()
            .all(|(_, s)| s.look == Look::Spread && s.zoom < 1.0)
    );
    assert!(
        seen.iter().all(|(_, s)| s.rect.y >= 150),
        "the desktops are over them"
    );
    assert!(!a.hold(1, None, (0, 0)));
    assert_eq!(a.at(500.0, 400.0), None, "they are not for their programs");
    a.focus(2);
    assert!(!a.is_spread());
    assert_eq!(a.active(), Some(2));
}

#[test]
fn what_it_would_fill_is_known_before() {
    let mut a = tiled(2);
    assert_eq!(
        a.would_be(1, part("left")),
        Some(Rect::new(10, 10, 485, 580))
    );
    a.fill(1, part("right"));
    assert!(a.is_loose(1), "it is by hand from now on");
    assert_eq!(a.rect(2), Some(Rect::new(10, 10, 980, 580)));
}

#[test]
fn windows_go_along_with_a_screen_that_changes() {
    let mut a = screen();
    a.open(1, (400, 300), None, true);
    a.open(2, (900, 500), None, true);
    carry(&mut a, 1, (310, 140), (110, 140));
    assert_eq!(a.rect(1), Some(Rect::new(100, 165, 400, 300)));
    // Twice as large, at the right of another.
    let large = Rect::new(500, 0, 2000, 1200);
    assert_eq!(a.set_screen(1, large, large), Vec::<WindowId>::new());
    let one = a.rect(1).expect("it is there");
    assert_eq!((one.w, one.h), (400, 300));
    assert_eq!(one.x, 500 + 1600 * 100 / 600, "as far from the sides");
    // And smaller than the second is.
    let small = Rect::new(0, 0, 800, 400);
    assert_eq!(a.set_screen(1, small, small), [2]);
    assert_eq!(a.wanted(2), Some((800, 370)), "under its bar");
    assert_eq!(a.rect(2).map(|two| (two.x, two.y)), Some((0, 30)));
    // A bar that comes moves none of them.
    let was = a.rect(1);
    a.set_screen(1, small, Rect::new(0, 0, 800, 340));
    assert_eq!(a.rect(1), was);
}
