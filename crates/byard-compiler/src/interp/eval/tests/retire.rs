//! Scopes, pools and rows given back when a screen, a branch or a row goes away
//! (RFC-0018, RFC-0026): the arena stays the size of what is on screen, and
//! giving a slot back never lets a stale id reach the scope that took it.

use super::*;
use crate::interp::env::Value;
use byard_core::platform::EventKind as K;

const W: f32 = 400.0;
const H: f32 = 400.0;

fn render(interp: &mut Interpreter, tree: &[RenderNode]) -> Vec<String> {
    let mut frame = byard_core::frame::RenderFrame::new();
    interp.render(tree, &mut frame, W, H);
    frame.texts().iter().map(|t| t.text.clone()).collect()
}

fn set(interp: &mut Interpreter, name: &str, value: Value) {
    let sig = interp
        .var_signal(&crate::symbol::Symbol::intern(name))
        .unwrap_or_else(|| panic!("no `var {name}`"));
    interp.write_var(sig, value);
    interp.tick();
}

fn get(interp: &Interpreter, name: &str) -> Value {
    let sig = interp
        .var_signal(&crate::symbol::Symbol::intern(name))
        .unwrap_or_else(|| panic!("no `var {name}`"));
    interp.peek(sig)
}

fn nav(interp: &mut Interpreter, tree: &[RenderNode], path: &str) -> Vec<String> {
    set(interp, "navPath", Value::Str(path.to_string()));
    render(interp, tree)
}

fn strs(items: &[&str]) -> Value {
    Value::List(items.iter().map(|s| Value::Str((*s).to_string())).collect())
}

/// Only what has state is lowered again when it comes back, and the functions it
/// had go with it: their entries are used again.
#[test]
fn a_branch_with_no_state_is_kept_and_one_with_state_gives_all_back() {
    let run = |view: &str| {
        let (mut interp, tree) = lower_named(
            &format!(
                "{view}\nView App() {{ var on = true Column {{ when on {{ Card(done: {{ on = on }}) }} }} }}"
            ),
            "App",
        );
        interp.tick();
        let mut functions = 0;
        for n in 0..40 {
            set(&mut interp, "on", Value::Bool(false));
            assert_eq!(render(&mut interp, &tree), [] as [String; 0]);
            let kept = interp.when_pools[0].then.is_some();
            set(&mut interp, "on", Value::Bool(true));
            assert_eq!(render(&mut interp, &tree), ["a card"]);
            if n == 10 {
                functions = interp.fn_table.len();
            } else if n > 10 {
                assert_eq!(interp.fn_table.len(), functions);
            }
            if n == 39 {
                return kept;
            }
        }
        false
    };
    assert!(run(
        "View Card(done: Fn()) { Text(\"a card\") #[tap => done()] }"
    ));
    assert!(!run(
        "View Card(done: Fn()) { var n = 0 let more = () => { n += 1 } \
         Text(\"a card\") #[tap => { more() done() }] }"
    ));
}

/// A home screen and a detail screen that opens a scope of every kind a route
/// can: a `let`, an argument memo, a `when` and a `for` with their branches and
/// rows, and a lifecycle effect.
const APP: &str = r#"
View Detail(id: Str, bind seen: Str, bind gone: Str) {
    let label = "item {id}"
    var on = true
    var parts = ["a", "b"]
    on mount => { seen = label }
    on unmount => { gone = label }
    Column {
        Text(label)
        when on { Text("on {id}") } else { Text("off {id}") }
        for p in parts { Text("{p}{id}") }
    }
}
View App() {
    var navPath = "/"
    var seen = ""
    var gone = ""
    NavStack(path: navPath) {
        route "/" { Text("home") }
        route "/detail/:id" {|p| Detail(id: p.id, bind seen: seen, bind gone: gone) }
    }
}
"#;

/// What a branch shows when it appears is decided by its conditions, which are
/// new too: the other branch of a `when` in it is never lowered, and its
/// `on mount` never runs.
#[test]
fn a_branch_that_appears_goes_straight_to_the_right_one_inside() {
    let (mut interp, tree) = lower_named(
        "View App() {
    var open = false
    var kind = 2
    var wrongs = 0
    Column {
        when open {
            when kind == 1 { Text(\"one\") } else when kind == 2 { Text(\"two\") } else {
                on mount => { wrongs += 1 }
                Text(\"wrong\")
            }
        }
    }
}",
        "App",
    );
    interp.tick();
    render(&mut interp, &tree);
    set(&mut interp, "open", Value::Bool(true));
    assert_eq!(render(&mut interp, &tree), ["two"]);
    assert_eq!(get(&interp, "wrongs"), Value::Int(0));
    assert!(
        interp
            .when_pools
            .iter()
            .skip(1)
            .all(|p| p.els.is_none() || p.then.is_none()),
        "one branch of each was lowered"
    );
}

fn app() -> (Interpreter, Vec<RenderNode>) {
    let (mut interp, tree) = lower_named(APP, "App");
    assert!(interp.errors().is_empty(), "{:?}", interp.errors());
    interp.tick();
    render(&mut interp, &tree);
    (interp, tree)
}

#[test]
fn popping_a_route_gives_every_scope_it_opened_back() {
    let (mut interp, tree) = app();
    let at_home = interp.live_scope_count();

    nav(&mut interp, &tree, "/detail/1");
    let on_detail = interp.live_scope_count();
    assert!(
        on_detail > at_home,
        "the detail screen opens scopes of its own"
    );
    nav(&mut interp, &tree, "/");
    assert_eq!(interp.live_scope_count(), at_home, "popped: all given back");
    let slots = interp.scope_slot_count();

    for i in 0..10 {
        let texts = nav(&mut interp, &tree, "/detail/2");
        assert_eq!(texts[0], "item 2", "cycle {i}");
        assert_eq!(interp.live_scope_count(), on_detail, "cycle {i}: same size");
        let texts = nav(&mut interp, &tree, "/");
        assert_eq!(texts, ["home"], "cycle {i}");
        assert_eq!(interp.live_scope_count(), at_home, "cycle {i}: back home");
    }
    assert_eq!(
        interp.scope_slot_count(),
        slots,
        "ten more visits reused the slots the first one freed"
    );
}

#[test]
fn the_pools_inside_a_popped_route_are_reused_too() {
    let (mut interp, tree) = app();
    nav(&mut interp, &tree, "/detail/1");
    nav(&mut interp, &tree, "/");
    let (whens, fors) = (interp.when_pools.len(), interp.for_pools.len());
    assert!(
        whens > 0 && fors > 0,
        "the detail screen has a when and a for"
    );
    for _ in 0..10 {
        nav(&mut interp, &tree, "/detail/3");
        nav(&mut interp, &tree, "/");
    }
    assert_eq!(
        interp.when_pools.len(),
        whens,
        "when pools do not accumulate"
    );
    assert_eq!(interp.for_pools.len(), fors, "for pools do not accumulate");
}

#[test]
fn a_popped_screens_unmount_still_reads_its_own_lets() {
    // The scopes are released after the effects settle, not before: this reads
    // `label` (a `let`) from the screen that is being popped.
    let (mut interp, tree) = app();
    nav(&mut interp, &tree, "/detail/7");
    assert_eq!(get(&interp, "seen"), Value::Str("item 7".into()));
    nav(&mut interp, &tree, "/");
    assert_eq!(get(&interp, "gone"), Value::Str("item 7".into()));
}

#[test]
fn the_unmount_of_a_row_that_left_reads_its_item_and_position() {
    let (mut interp, tree) = lower_named(
        r#"View App() {
            var navPath = "/"
            var gone = ""
            var items = ["a", "b", "c"]
            NavStack(path: navPath) {
                route "/" { Text("home") }
                route "/rows" {
                    Column {
                        for i, it in items key it {
                            on unmount => { gone = "{gone} {it}{i}" }
                            Text(it)
                        }
                        for it in items {
                            on unmount => { gone = "{gone} {it}" }
                            Text(it)
                        }
                    }
                }
            }
        }"#,
        "App",
    );
    assert!(interp.errors().is_empty(), "{:?}", interp.errors());
    interp.tick();
    render(&mut interp, &tree);
    nav(&mut interp, &tree, "/rows");

    // The keyed loop loses the row of `b`; the other one, its last row.
    set(&mut interp, "items", strs(&["a", "c"]));
    assert_eq!(render(&mut interp, &tree), ["a", "c", "a", "c"]);
    assert_eq!(get(&interp, "gone"), Value::Str(" b1 c".into()));

    // A popped screen takes its rows with it.
    set(&mut interp, "gone", Value::Str(String::new()));
    nav(&mut interp, &tree, "/");
    assert_eq!(get(&interp, "gone"), Value::Str(" a0 c1 a c".into()));
    let held = interp
        .for_pools
        .iter()
        .flat_map(|pool| &pool.item_slots)
        .any(|&slot| interp.peek(slot) != Value::Unit);
    assert!(!held, "nothing keeps the items of the rows that are gone");
}

#[test]
fn a_screen_visited_again_shows_its_own_values_not_a_previous_visits() {
    let (mut interp, tree) = app();
    for id in ["1", "22", "333"] {
        let texts = nav(&mut interp, &tree, &format!("/detail/{id}"));
        assert_eq!(
            texts,
            [
                format!("item {id}"),
                format!("on {id}"),
                format!("a{id}"),
                format!("b{id}")
            ]
        );
        nav(&mut interp, &tree, "/");
    }
}

#[test]
fn a_for_that_shrinks_a_long_way_releases_its_rows() {
    let (mut interp, tree) = lower_named(
        "View App() {
            var items = []
            Column { for it in items { Text(\"row {it}\") } }
        }",
        "App",
    );
    interp.tick();
    let many: Vec<Value> = (0..1000)
        .map(|i| Value::Str(format!("long item number {i}")))
        .collect();
    set(&mut interp, "items", Value::List(many));
    let texts = render(&mut interp, &tree);
    assert_eq!(texts.len(), 1000);
    let peak = interp.live_scope_count();
    let slots = interp.for_pools[0].item_slots.clone();
    assert_eq!(slots.len(), 1000);

    set(&mut interp, "items", strs(&["only"]));
    assert_eq!(render(&mut interp, &tree), ["row only"]);

    // P1-03: the element values are let go the moment the rows leave...
    for slot in &slots[1..] {
        assert_eq!(
            interp.peek(*slot),
            Value::Unit,
            "a dead row's value is released"
        );
    }
    // ...and the bodies beyond a small bound are not kept lowered.
    assert!(
        interp.for_pools[0].bodies.len() <= 32,
        "kept {} bodies for a list of 1",
        interp.for_pools[0].bodies.len()
    );
    assert_eq!(
        interp.for_pools[0].slot_scopes.len(),
        interp.for_pools[0].bodies.len()
    );
    assert!(
        interp.live_scope_count() < peak / 10,
        "the trimmed rows gave their scopes back: {} of {peak}",
        interp.live_scope_count()
    );

    // Growing back lowers the rows again, with the same signals and the right text.
    let many: Vec<Value> = (0..1000)
        .map(|i| Value::Str(format!("again {i}")))
        .collect();
    set(&mut interp, "items", Value::List(many));
    let texts = render(&mut interp, &tree);
    assert_eq!(texts.len(), 1000);
    assert_eq!(texts[0], "row again 0");
    assert_eq!(texts[999], "row again 999");
    assert_eq!(interp.for_pools[0].item_slots, slots, "no new slot signals");
    assert_eq!(interp.live_scope_count(), peak);
}

#[test]
fn a_for_that_wobbles_keeps_its_rows_lowered() {
    let (mut interp, tree) = lower_named(
        "View App() {
            var items = []
            Column { for it in items { Text(\"row {it}\") } }
        }",
        "App",
    );
    interp.tick();
    for n in [90, 100, 90, 60, 95] {
        let items: Vec<Value> = (0..n).map(|i| Value::Str(format!("{i}"))).collect();
        set(&mut interp, "items", Value::List(items));
        assert_eq!(render(&mut interp, &tree).len(), n);
    }
    assert_eq!(
        interp.for_pools[0].bodies.len(),
        100,
        "grew once to the high-water mark and was never trimmed"
    );
}

/// What a retired slot can do to a screen that is not done with it: `when`,
/// `for` shrinking and growing, and a route pushed and popped, in a fixed
/// pseudo-random order, with the rendered text checked against a model after
/// every step. A stale id firing a recycled scope would show up here as a row
/// or a branch showing another's text.
#[test]
fn a_mix_of_when_for_and_routes_keeps_every_screen_right() {
    let src = r#"
View Item(id: Str, show: Bool, tags: List<Str>) {
    let tag = "item-{id}"
    when show { Text("{tag}!") } else { Text("{tag}?") }
    for n in tags { Text("{tag}:{n}") }
}
View App() {
    var show = true
    var tags = ["x"]
    var rows = ["a", "b", "c"]
    var navPath = "/"
    Column {
        for r in rows { Text("row {r}") }
        NavStack(path: navPath) {
            route "/" { Text("home") }
            route "/detail/:id" {|p| Item(id: p.id, show: show, tags: tags) }
        }
    }
}
"#;
    let (mut interp, tree) = lower_named(src, "App");
    assert!(interp.errors().is_empty(), "{:?}", interp.errors());
    interp.tick();

    let mut show = true;
    let mut tags: Vec<String> = vec!["x".into()];
    let mut rows: Vec<String> = vec!["a".into(), "b".into(), "c".into()];
    let mut path = "/".to_string();

    let mut seed = 0x2545_f491_u32;
    let mut next = move |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as usize % n
    };

    let mut settled_slots = 0;
    for step in 0..400 {
        match next(5) {
            0 => {
                show = !show;
                set(&mut interp, "show", Value::Bool(show));
            }
            1 => {
                let n = [0, 1, 3, 40, 2][next(5)];
                tags = (0..n).map(|i| format!("t{i}")).collect();
                set(
                    &mut interp,
                    "tags",
                    Value::List(tags.iter().cloned().map(Value::Str).collect()),
                );
            }
            2 => {
                let n = [0, 1, 5, 200, 2, 3][next(6)];
                rows = (0..n).map(|i| format!("r{i}")).collect();
                set(
                    &mut interp,
                    "rows",
                    Value::List(rows.iter().cloned().map(Value::Str).collect()),
                );
            }
            _ => {
                path = if next(3) == 0 {
                    "/".into()
                } else {
                    format!("/detail/{}", next(4))
                };
                set(&mut interp, "navPath", Value::Str(path.clone()));
            }
        }
        let mut want: Vec<String> = rows.iter().map(|r| format!("row {r}")).collect();
        if let Some(id) = path.strip_prefix("/detail/") {
            want.push(format!("item-{id}{}", if show { "!" } else { "?" }));
            want.extend(tags.iter().map(|t| format!("item-{id}:{t}")));
        } else {
            want.push("home".into());
        }
        assert_eq!(
            render(&mut interp, &tree),
            want,
            "step {step}: {path} show={show}"
        );
        if step == 200 {
            settled_slots = interp.scope_slot_count();
        }
    }
    // The arena settled: the last two hundred steps visited the same screens.
    assert!(
        interp.scope_slot_count() <= settled_slots + 40,
        "the arena kept growing: {settled_slots} -> {}",
        interp.scope_slot_count()
    );
}

#[test]
fn the_arguments_of_a_called_fn_do_not_add_a_scope_per_frame() {
    // A handler that calls a `fn` is lowered again every frame, and lowering the
    // call opens a scope for its argument.
    let (mut interp, tree) = lower_named(
        "View App() {
            var n = 0
            fn plus(k) => n + k
            Column {
                Button(\"Add\") #[width: 100, height: 40] => { n = plus(1) }
                Text(\"{n}\")
            }
        }",
        "App",
    );
    interp.tick();
    render(&mut interp, &tree);
    render(&mut interp, &tree);
    let (slots, live) = (interp.scope_slot_count(), interp.live_scope_count());
    for _ in 0..200 {
        render(&mut interp, &tree);
    }
    assert_eq!(interp.scope_slot_count(), slots, "the arena did not grow");
    assert_eq!(interp.live_scope_count(), live, "nor did the live set");

    // And the handler still works, frame after frame.
    for i in 1..=5 {
        interp.dispatch_events(&[
            pointer(K::PointerDown, 50.0, 20.0, 0),
            pointer(K::PointerUp, 50.0, 20.0, 10),
        ]);
        interp.tick();
        assert_eq!(render(&mut interp, &tree)[1], format!("{i}"));
    }
    assert_eq!(interp.scope_slot_count(), slots);
}
