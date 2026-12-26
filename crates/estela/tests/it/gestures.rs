//! Drawing, moving and changing with the hand, and what the keys do.

use estela_core::doc::{Body, Node};
use estela_core::shape::Shape;
use kurbo::Rect;

use crate::common::open;
use crate::hand::Hand;

fn drawing(name: &str) -> Hand {
    Hand::on(open(name, "drawing"))
}

/// The nodes at the top, the one at the back first.
fn nodes(hand: &Hand) -> Vec<Node> {
    hand.look(|i| {
        let board = i.session.board().unwrap();
        board.nodes.iter().map(|n| Node::clone(n)).collect()
    })
}

fn rect_of(node: &Node) -> Rect {
    match &node.body {
        Body::Shape(Shape::Rect { rect, .. }) => *rect,
        other => panic!("not a rectangle: {other:?}"),
    }
}

fn near(a: Rect, b: Rect) -> bool {
    let off = [a.x0 - b.x0, a.y0 - b.y0, a.x1 - b.x1, a.y1 - b.y1];
    off.iter().all(|d| d.abs() < 1.5)
}

#[test]
fn a_shape_is_drawn_moved_resized_and_undone() {
    let mut hand = drawing("draws");
    hand.key("r");
    hand.draw_on((200.0, 200.0), (500.0, 400.0), "");
    let all = nodes(&hand);
    assert_eq!(all.len(), 1, "one rectangle");
    assert!(
        near(rect_of(&all[0]), Rect::new(200.0, 200.0, 500.0, 400.0)),
        "{:?}",
        all[0]
    );
    assert_eq!(
        hand.look(|i| i.session.view.chosen.len()),
        1,
        "it is chosen"
    );

    hand.draw_on((350.0, 300.0), (450.0, 350.0), "");
    let moved = rect_of(&nodes(&hand)[0]);
    assert!(
        near(moved, Rect::new(300.0, 250.0, 600.0, 450.0)),
        "{moved:?}"
    );

    hand.draw_on((600.0, 450.0), (700.0, 550.0), "");
    let larger = rect_of(&nodes(&hand)[0]);
    assert!(
        near(larger, Rect::new(300.0, 250.0, 700.0, 550.0)),
        "{larger:?}"
    );

    hand.key("mod+z");
    hand.key("mod+z");
    let back = rect_of(&nodes(&hand)[0]);
    assert!(
        near(back, Rect::new(200.0, 200.0, 500.0, 400.0)),
        "{back:?}"
    );
    hand.key("mod+z");
    assert!(nodes(&hand).is_empty(), "nothing was drawn yet");
    hand.key("mod+shift+z");
    assert_eq!(nodes(&hand).len(), 1);
}

#[test]
fn the_pen_draws_a_path_and_closes_it() {
    let mut hand = drawing("pen");
    hand.key("p");
    for (x, y) in [(200.0, 200.0), (600.0, 200.0), (400.0, 600.0)] {
        hand.press_on(x, y, "");
    }
    hand.press_on(200.0, 200.0, "");
    let all = nodes(&hand);
    assert_eq!(all.len(), 1);
    let Body::Shape(Shape::Path { subs, .. }) = &all[0].body else {
        panic!("{:?}", all[0]);
    };
    assert_eq!(
        (subs.len(), subs[0].knots.len(), subs[0].closed),
        (1, 3, true)
    );
}

#[test]
fn a_name_that_is_typed_is_no_tool() {
    let mut hand = drawing("typed");
    hand.key("r");
    hand.draw_on((200.0, 200.0), (500.0, 400.0), "");
    let name = hand.place("Name");
    hand.press(name, "");
    hand.key("mod+a");
    hand.types("pert");
    hand.key("Enter");
    assert_eq!(nodes(&hand)[0].name, "pert");
    assert_eq!(
        nodes(&hand).len(),
        1,
        "no key of it did a thing on the sheet"
    );
}

#[test]
fn a_number_is_worked_out_in_its_field() {
    let mut hand = drawing("number");
    hand.key("r");
    hand.draw_on((200.0, 200.0), (500.0, 400.0), "");
    hand.tap("W");
    hand.key("mod+a");
    hand.types("2*64+2");
    hand.key("Enter");
    let r = rect_of(&nodes(&hand)[0]);
    assert!((r.width() - 130.0).abs() < 1e-6, "{r:?}");
}

#[test]
fn layers_are_chosen_and_put_elsewhere_by_their_rows() {
    let mut hand = drawing("layers");
    for i in 0..3 {
        hand.key("r");
        let x = 100.0 + 200.0 * f64::from(i);
        hand.draw_on((x, 200.0), (x + 100.0, 300.0), "");
    }
    let ids: Vec<_> = nodes(&hand).iter().map(|n| n.id).collect();
    let rows = hand.look(|i| estela::layers::layers(i).rows);
    assert_eq!(rows.len(), 3);
    let row = |hand: &mut Hand, i: usize| {
        // All have the one name, and a row is 30 high.
        let at = hand.find(&rows[0].name)[0];
        #[allow(clippy::cast_precision_loss)]
        let down = 30.0 * i as f32;
        (at.x + 90.0, at.y + 15.0 + down)
    };
    let (first, last) = (row(&mut hand, 0), row(&mut hand, 2));
    hand.press(first, "");
    assert_eq!(hand.look(|i| i.session.view.chosen.clone()), [ids[2]]);
    hand.press(last, "shift");
    assert_eq!(
        hand.look(|i| i.session.view.chosen.len()),
        3,
        "all between them"
    );
    hand.press(first, "");
    // What is at the front goes under what is at the back.
    hand.drag(first, (last.0, last.1 + 12.0), "");
    let now: Vec<_> = nodes(&hand).iter().map(|n| n.id).collect();
    assert_eq!(now, [ids[2], ids[0], ids[1]]);
}

#[test]
fn a_drag_goes_on_out_of_the_sheet() {
    let mut hand = drawing("out");
    hand.key("r");
    hand.draw_on((200.0, 200.0), (500.0, 400.0), "");
    let from = hand.on_board(350.0, 300.0);
    // Over the attributes, and let go there.
    hand.drag(from, (1300.0, from.1), "");
    let zoom = hand.look(|i| i.camera.zoom);
    let r = rect_of(&nodes(&hand)[0]);
    let by = f64::from(1300.0 - from.0) / zoom;
    assert!((r.x0 - 200.0 - by).abs() < 6.0, "{r:?} {by}");
    // The pointer is free again: the attributes are pressed as always.
    hand.tap("Name");
    assert_eq!(nodes(&hand).len(), 1);
    assert_eq!(rect_of(&nodes(&hand)[0]), r);
}

#[test]
fn the_points_of_a_path_are_bent_by_hand() {
    let mut hand = drawing("bend");
    hand.key("p");
    for (x, y) in [(200.0, 200.0), (600.0, 200.0), (400.0, 600.0)] {
        hand.press_on(x, y, "");
    }
    hand.key("Enter");
    hand.key("a");
    let id = nodes(&hand)[0].id;
    assert_eq!(
        hand.look(|i| i.session.view.bent),
        id,
        "what is chosen is bent"
    );
    hand.draw_on((600.0, 200.0), (700.0, 300.0), "");
    let Body::Shape(Shape::Path { subs, .. }) = &nodes(&hand)[0].body else {
        panic!("a path");
    };
    let at = subs[0].knots[1].at;
    assert!(
        (at.x - 700.0).abs() < 1.5 && (at.y - 300.0).abs() < 1.5,
        "{at:?}"
    );
    // A side is taken where it is pressed, and bends.
    hand.draw_on((450.0, 250.0), (450.0, 100.0), "");
    let Body::Shape(Shape::Path { subs, .. }) = &nodes(&hand)[0].body else {
        panic!("a path");
    };
    assert!(
        subs[0].knots[0].after.hypot() > 10.0,
        "{:?}",
        subs[0].knots[0]
    );
}

#[test]
fn a_group_is_gone_into_and_out_of() {
    let mut hand = drawing("inside");
    for x in [200.0, 600.0] {
        hand.key("r");
        hand.draw_on((x, 200.0), (x + 100.0, 300.0), "");
    }
    hand.key("mod+a");
    hand.key("mod+g");
    let group = nodes(&hand);
    assert_eq!(group.len(), 1);
    assert_eq!(hand.look(|i| i.session.view.chosen.clone()), [group[0].id]);
    let at = hand.on_board(250.0, 250.0);
    hand.double(at);
    let (inside, chosen) = hand.look(|i| (i.session.view.inside, i.session.view.chosen.clone()));
    assert_eq!(inside, group[0].id);
    assert_eq!(chosen, [group[0].children()[0].id]);
    hand.key("Escape");
    hand.key("Escape");
    hand.key("Escape");
    assert_eq!(hand.look(|i| i.session.view.inside), 0);
}

#[test]
fn what_is_copied_is_pasted_and_an_svg_too() {
    let mut hand = drawing("copies");
    hand.key("r");
    hand.draw_on((200.0, 200.0), (300.0, 300.0), "");
    hand.key("mod+c");
    hand.key("mod+v");
    hand.key("mod+d");
    let all = nodes(&hand);
    assert_eq!(all.len(), 3);
    assert_ne!(all[0].id, all[1].id);
    hand.key("mod+shift+c");
    hand.key("mod+v");
    assert_eq!(
        nodes(&hand).len(),
        4,
        "the copy as an SVG is pasted as a shape"
    );
}

#[test]
fn a_drawing_is_saved_and_found_again() {
    let mut hand = drawing("saves");
    let file = crate::common::scratch("saves-to").join("one.estela");
    hand.key("r");
    hand.draw_on((200.0, 200.0), (300.0, 300.0), "");
    assert!(hand.look(|i| i.session.is_changed()));
    // Where it goes is asked by the system, so it is given one here.
    hand.parts.studio.change(|i| i.file = Some(file.clone()));
    hand.rest();
    hand.key("mod+s");
    assert!(!hand.look(|i| i.session.is_changed()), "it is saved");
    let text = std::fs::read_to_string(&file).unwrap();
    let (document, _) = estela_core::format::read(&text).unwrap();
    assert_eq!(document.boards[0].nodes.len(), 1);
    // Nothing is lost by closing it, so nothing is asked.
    hand.key("mod+w");
    assert!(!hand.look(|i| i.open));
    assert!(
        hand.names().iter().any(|n| n.contains("one")),
        "it is in what was drawn before"
    );
}

#[test]
fn closing_what_is_not_saved_asks_first() {
    let mut hand = drawing("asks");
    hand.key("r");
    hand.draw_on((200.0, 200.0), (300.0, 300.0), "");
    hand.key("mod+w");
    assert!(hand.look(|i| i.open), "it is still there");
    hand.tap("Stay");
    assert!(hand.look(|i| i.open));
    assert_eq!(nodes(&hand).len(), 1);
    hand.key("mod+w");
    hand.tap("Do not save");
    assert!(!hand.look(|i| i.open), "it was let go");
}
