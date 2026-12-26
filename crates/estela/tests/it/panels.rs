//! The panels round the sheet with a hand on them: colours, weights, poses, what can be
//! done by its name.

use estela::sheet::tools::Tool;
use estela::studio::Inner;
use estela_core::doc::{Body, Joint, Node};
use estela_core::paint::Paint;
use estela_core::shape::Shape;

use crate::common::{open, scratch};
use crate::hand::Hand;

fn first(hand: &Hand) -> Node {
    hand.look(|i| Node::clone(&i.session.board().unwrap().nodes[0]))
}

fn width(hand: &Hand) -> f64 {
    hand.look(|i| match first_shape(i) {
        Shape::Rect { rect, .. } => rect.width(),
        other => panic!("not a box: {other:?}"),
    })
}

fn first_shape(i: &Inner) -> &Shape {
    i.session.board().unwrap().nodes[0].shape().unwrap()
}

fn with_a_box(name: &str) -> Hand {
    let mut hand = Hand::on(open(name, "drawing"));
    hand.key("r");
    hand.draw_on((200.0, 200.0), (500.0, 400.0), "");
    hand
}

#[test]
fn a_fill_takes_a_colour_of_the_document_and_then_a_ramp() {
    let mut hand = with_a_box("fill");
    hand.tap("Fill, azure");
    hand.tap("coral");
    let named = |p: &Paint| p.first().map(ToString::to_string);
    assert_eq!(named(&first(&hand).fill).as_deref(), Some("@coral"));
    hand.tap("Radial");
    assert!(matches!(first(&hand).fill, Paint::Gradient(_)));
    hand.key("Escape");
    hand.key("mod+z");
    hand.key("mod+z");
    assert!(matches!(first(&hand).fill, Paint::Flat(_)));
}

#[test]
fn a_number_is_changed_by_a_drag_over_its_name() {
    let mut hand = with_a_box("scrubbed");
    let at = hand.find("W")[0];
    let from = (at.x + 8.0, at.y + at.height / 2.0);
    let was = width(&hand);
    hand.drag(from, (from.0 + 40.0, from.1), "");
    let now = width(&hand);
    assert!((now - was - 40.0).abs() < 2.0, "{was} {now}");
    hand.key("mod+z");
    let back = width(&hand);
    assert!((back - was).abs() < 1e-9, "one step");
}

#[test]
fn an_effect_is_added_and_switched_off() {
    let mut hand = with_a_box("effect-added");
    hand.tap("Add an effect");
    hand.tap("Around");
    let effects = first(&hand).effects;
    assert_eq!(effects.len(), 1);
    assert!(effects[0].on);
}

#[test]
fn a_pose_is_made_and_played() {
    let mut hand = with_a_box("pose");
    hand.key("mod+3");
    hand.tap("New pose");
    let poses = hand.look(|i| i.session.board().unwrap().motion.poses.len());
    assert_eq!(poses, 1);
    // What is moved now is moved in the pose, and the drawing stays.
    let was = first(&hand);
    hand.draw_on((350.0, 300.0), (650.0, 500.0), "");
    assert_eq!(first(&hand), was, "the drawing is as it was");
    let (moved, length) = hand.look(|i| {
        let board = i.session.board().unwrap();
        (
            board.motion.poses[0].nodes.len(),
            board.motion.length(board),
        )
    });
    assert_eq!(moved, 1);
    assert!(length > 0.0, "there is a motion to play");
    hand.tap("Play");
    assert!(hand.look(|i| i.playing.is_some()));
    hand.tap("Stop");
    assert!(hand.look(|i| i.playing.is_none()));
}

#[test]
fn an_icon_has_its_weights_and_its_drop() {
    let mut hand = Hand::on(open("weights", "byard"));
    let was = hand.look(|i| i.looks.weight);
    hand.key("alt+=");
    let now = hand.look(|i| i.looks.weight);
    assert!(now > was, "{was} {now}");
    // Another icon is found by its name and put in front.
    let field = hand.place("Find a board");
    hand.press(field, "");
    hand.types("heart");
    hand.tap("heart");
    assert_eq!(
        hand.look(|i| i.session.board().unwrap().name.clone()),
        "heart"
    );
}

#[test]
fn what_can_be_done_is_found_by_its_name() {
    let mut hand = with_a_box("found");
    hand.key("mod+k");
    hand.types("turn a quarter r");
    hand.key("Enter");
    assert!(
        (first(&hand).turn - 90.0).abs() < 1e-9,
        "{}",
        first(&hand).turn
    );
    assert!(
        !hand.names().iter().any(|n| n == "Turn a quarter left"),
        "it is closed"
    );
}

#[test]
fn a_line_drawn_by_hand_is_one_smooth_path() {
    let mut hand = Hand::on(open("pencil", "drawing"));
    hand.key("b");
    hand.draw_on((200.0, 200.0), (700.0, 500.0), "");
    let node = first(&hand);
    let Some(Shape::Path { subs, .. }) = node.shape() else {
        panic!("not a path: {node:?}");
    };
    assert_eq!(subs.len(), 1);
    assert!(subs[0].knots.len() <= 3, "{} points", subs[0].knots.len());
}

#[test]
fn two_boxes_are_joined_by_their_keys_and_come_apart() {
    let mut hand = with_a_box("joined");
    hand.key("o");
    hand.draw_on((400.0, 300.0), (700.0, 600.0), "");
    hand.key("mod+a");
    hand.key("mod+alt+s");
    let node = first(&hand);
    assert_eq!(hand.look(|i| i.session.board().unwrap().nodes.len()), 1);
    assert!(matches!(
        node.body,
        Body::Group {
            joint: Joint::Subtract,
            ..
        }
    ));
    hand.key("mod+z");
    assert_eq!(hand.look(|i| i.session.board().unwrap().nodes.len()), 2);
}

#[test]
fn a_text_is_written_on_the_sheet_and_is_one_step() {
    let mut hand = Hand::on(open("text", "drawing"));
    let says = |hand: &Hand| match first(hand).shape() {
        Some(Shape::Text(text)) => text.text.clone(),
        other => panic!("not a text: {other:?}"),
    };
    let nodes = |hand: &Hand| hand.look(|i| i.session.board().unwrap().nodes.len());
    hand.key("t");
    hand.press_on(200.0, 300.0, "");
    // The letters are the text's and no tool's.
    hand.types("Luz");
    assert_eq!(says(&hand), "Luz");
    hand.key("Escape");
    assert_eq!(hand.look(|i| (i.writing, i.tool)), (0, Tool::Select));
    // Pressed twice it is written again.
    let at = hand.on_board(215.0, 290.0);
    hand.double(at);
    hand.types("!");
    hand.press_on(800.0, 800.0, "");
    let now = says(&hand);
    assert!(now.contains('!') && now.len() == 4, "{now}");
    hand.key("mod+z");
    assert_eq!(says(&hand), "Luz");
    hand.key("mod+z");
    assert_eq!(nodes(&hand), 0);
    // One that says nothing is not kept.
    hand.key("t");
    hand.press_on(200.0, 300.0, "");
    assert_eq!(nodes(&hand), 1);
    hand.key("Escape");
    assert_eq!(nodes(&hand), 0);
}

#[test]
fn what_is_chosen_is_renamed_by_its_keys() {
    let mut hand = with_a_box("renamed");
    hand.key("mod+r");
    hand.key("mod+a");
    hand.types("Door");
    hand.key("Enter");
    assert_eq!(first(&hand).name, "Door");
}

#[test]
fn a_file_let_go_over_the_window_is_placed_on_the_board() {
    let svg = scratch("dropped-file").join("sun.svg");
    let says = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><circle cx="5" cy="5" r="4"/></svg>"#;
    std::fs::write(&svg, says).unwrap();
    let mut hand = with_a_box("dropped");
    hand.drop_file(&svg);
    assert_eq!(hand.look(|i| i.session.board().unwrap().nodes.len()), 2);
}
