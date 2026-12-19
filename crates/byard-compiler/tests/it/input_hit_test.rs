//! Regression: a click must respect the button's bounds, clicking outside the
//! button does nothing; clicking inside it fires `count++` (RFC-0003 §4.2/E8,
//! topmost-wins, no ancestor bubbling).

use byard_compiler::interp::env::Value;
use byard_compiler::interp::eval::Interpreter;
use byard_compiler::interp::events::EventKind as CompKind;
use byard_compiler::parser::parse;
use byard_compiler::symbol::Symbol;
use byard_core::frame::RenderFrame;
use byard_core::platform::{EventKind, InputEvent};

const HELLO_WORLD: &str = include_str!("../../examples/hello_world.byd");

fn down(pos: (f32, f32), t: u64) -> InputEvent {
    InputEvent {
        surface: byard_core::SurfaceId::MAIN,
        kind: EventKind::PointerDown,
        pos,
        delta: (0.0, 0.0),
        payload: None,
        time_ms: t,
        mods: byard_core::KeyModifiers::default(),
        ..byard_core::InputEvent::default()
    }
}

fn up(pos: (f32, f32), t: u64) -> InputEvent {
    InputEvent {
        surface: byard_core::SurfaceId::MAIN,
        kind: EventKind::PointerUp,
        pos,
        delta: (0.0, 0.0),
        payload: None,
        time_ms: t,
        mods: byard_core::KeyModifiers::default(),
        ..byard_core::InputEvent::default()
    }
}

#[test]
fn click_respects_button_bounds() {
    let parsed = parse(HELLO_WORLD);
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    let view = parsed.views[0].clone();

    let mut interp = Interpreter::new();
    let tree = interp.lower_view(&view, &[]);
    interp.tick();

    // Render once so the event router registers the button's hit rect (the
    // engine dispatches tick T's input against tick T−1's geometry).
    let mut frame = RenderFrame::new();
    interp.render(&tree, &mut frame, 800.0, 600.0);

    let count = interp.var_signal(&Symbol::intern("count")).unwrap();
    assert_eq!(interp.peek(count), Value::Int(0));

    // The button's registered Tap hit rect.
    let rects = interp.router.handler_rects();
    let (_, _, br) = rects
        .iter()
        .copied()
        .find(|(_, k, _)| matches!(k, CompKind::Tap))
        .expect("the Button registered a Tap handler");

    // The hit rect must be a real sub-region, not the whole window.
    assert!(
        br.w < 800.0 || br.h < 600.0,
        "button hit rect should not cover the whole window: {br:?}"
    );

    // A click well outside the button (top-left corner) fires nothing.
    let outside = (2.0, 2.0);
    assert!(
        !contains(br, outside),
        "sanity: corner must be outside the button rect {br:?}"
    );
    interp.dispatch_events(&[down(outside, 0), up(outside, 50)]);
    interp.tick();
    assert_eq!(
        interp.peek(count),
        Value::Int(0),
        "a click outside the button must NOT increment (rect was {br:?})"
    );

    // A click at the button's center fires its action (the first registered
    // Tap button in the demo mutates `count`; sign is irrelevant here, what
    // matters is that an in-bounds click is delivered while the out-of-bounds
    // one above was not).
    let center = (br.x + br.w / 2.0, br.y + br.h / 2.0);
    interp.dispatch_events(&[down(center, 100), up(center, 150)]);
    interp.tick();
    assert_ne!(
        interp.peek(count),
        Value::Int(0),
        "a click inside the button must fire its action"
    );
}

fn contains(r: byard_compiler::interp::intrinsics::Rect, p: (f32, f32)) -> bool {
    p.0 >= r.x && p.0 <= r.x + r.w && p.1 >= r.y && p.1 <= r.y + r.h
}

/// Taps each point of `taps` in a 400 by 400 window running `src`, one tap a
/// second, and gives what its `Text("sel ...")` reads after each.
fn picks(src: &str, taps: &[(f32, f32)]) -> Vec<String> {
    let parsed = parse(src);
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    let mut interp = Interpreter::new();
    interp.load_views(&parsed.views);
    let known: Vec<&str> = parsed.views.iter().map(|v| v.name.as_str()).collect();
    let main = parsed
        .views
        .iter()
        .find(|v| v.name.as_str() == "Main")
        .unwrap();
    let tree = interp.lower_view(main, &known);
    assert!(interp.errors().is_empty(), "{:?}", interp.errors());
    let mut frame = RenderFrame::new();
    let mut draw = |interp: &mut Interpreter, events: &[InputEvent]| {
        interp.dispatch_events(events);
        interp.tick();
        frame.clear();
        interp.render(&tree, &mut frame, 400.0, 400.0);
        frame
            .texts()
            .iter()
            .find(|t| t.text.starts_with("sel"))
            .map(|t| t.text.clone())
            .unwrap_or_default()
    };
    draw(&mut interp, &[]);
    let mut t = 0;
    taps.iter()
        .map(|&at| {
            t += 1000;
            draw(&mut interp, &[down(at, t), up(at, t + 5)]);
            draw(&mut interp, &[])
        })
        .collect()
}

/// Six rows 25 high, shorter than the 44 a hit area grows to (RFC-0003 E8),
/// under a line 20 high: row `n` is drawn from `20 + 25 n` to `45 + 25 n`.
const ROWS: &str = r#"
View Main() {
    var sel = ""
    Column {
        Text("sel {sel}") #[height: 20]
        for r in ["a", "b", "c", "d", "e", "f"] key r {
            Row #[height: 25, tap => { sel = r }] {
                Text(r)
            }
        }
    }
}
"#;

#[test]
fn a_press_on_a_short_row_goes_to_that_row_and_not_to_a_neighbours_grown_area() {
    // The middle, the top and the bottom of every row. The last row's area
    // is moved up to stay inside the list; it must not take the row above.
    let mut taps = Vec::new();
    let mut want = Vec::new();
    for (n, name) in ["a", "b", "c", "d", "e", "f"].iter().enumerate() {
        let top = 20.0 + 25.0 * f32::from(u8::try_from(n).unwrap());
        for y in [top + 12.5, top + 1.0, top + 24.0] {
            taps.push((100.0, y));
            want.push(format!("sel {name}"));
        }
    }
    assert_eq!(picks(ROWS, &taps), want);
}

#[test]
fn a_press_on_a_short_row_that_takes_focus_goes_to_that_row() {
    // Rows with a role that takes focus are focusables too, and a press
    // focuses what it lands on: the row under the pointer owns it.
    let src = ROWS.replace(
        "Row #[height: 25, tap",
        "Row #[height: 25, a11y_role: list_item, a11y_label: r, tap",
    );
    let taps: Vec<(f32, f32)> = [32.5, 107.0, 132.5, 140.0].map(|y| (100.0, y)).to_vec();
    assert_eq!(picks(&src, &taps), ["sel a", "sel d", "sel e", "sel e"]);
}

#[test]
fn a_small_button_in_a_row_keeps_its_grown_area_inside_the_row() {
    // A 16 by 16 button at the left of a 25 high row: a press beside it, in
    // the row, still goes to the button; one further along goes to the row.
    let src = r#"
View Main() {
    var sel = ""
    Column {
        Text("sel {sel}") #[height: 20]
        Row #[height: 25, p: (left: 30), align: center, tap => { sel = "row" }] {
            Box #[width: 16, height: 16, tap => { sel = "button" }] {}
            Text("name") #[ml: 40]
        }
    }
}
"#;
    let got = picks(src, &[(38.0, 32.5), (50.0, 32.5), (200.0, 32.5)]);
    assert_eq!(got, ["sel button", "sel button", "sel row"]);
}

#[test]
fn a_short_target_still_takes_a_press_just_beside_it_where_nothing_else_is() {
    let src = r#"
View Main() {
    var sel = ""
    Column #[gap: 40] {
        Text("sel {sel}") #[height: 20]
        Box #[width: 100, height: 20, tap => { sel = "box" }] {}
    }
}
"#;
    // The box is drawn from 60 to 80; its area reaches 12 past each edge,
    // and no further.
    let got = picks(src, &[(50.0, 100.0), (50.0, 52.0), (50.0, 88.0)]);
    assert_eq!(got, ["sel ", "sel box", "sel box"]);
}
