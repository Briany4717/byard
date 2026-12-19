//! G14's acceptance on the demo, built with `inspect` and run as a person
//! runs it: with a tool attached, every controller call the buttons make is
//! logged with its arguments and its answer, an `async` call stays pending
//! until it returns, and the injected controllers show their fields.

use std::process::Command;

use byard_inspect_protocol::{CallInfo, ClientMessage, Feature, ServerMessage, Watch};
use byard_test_attach::{Inspected, Tool};
use serde_json::json;

/// What [`next_call`] reads.
enum Seen {
    Call(CallInfo),
    /// The root view's `status`, from a state sent while waiting.
    Status(serde_json::Value),
}

/// The next call event, keeping every `status` the root view shows
/// meanwhile in `statuses`.
fn next_call(tool: &mut Tool, statuses: &mut Vec<serde_json::Value>) -> CallInfo {
    loop {
        let seen = tool
            .until("a call event", |_, m| match m {
                Some(ServerMessage::Call(call)) => Some(Seen::Call(call.clone())),
                Some(ServerMessage::State(s)) if s.inst == 0 => s
                    .bindings
                    .iter()
                    .find(|b| b.name == "status")
                    .map(|b| Seen::Status(b.value.clone())),
                _ => None,
            })
            .unwrap();
        match seen {
            Seen::Call(call) => return call,
            Seen::Status(status) => statuses.push(status),
        }
    }
}

/// The items of the `countdown(5)` stream just started, after checking its
/// dispatch, up to its `done`.
fn stream_items(tool: &mut Tool, statuses: &mut Vec<serde_json::Value>) -> Vec<serde_json::Value> {
    let stream = next_call(tool, statuses);
    assert_eq!(
        (stream.method.as_str(), stream.phase.as_str(), stream.stream),
        ("countdown", "dispatched", true)
    );
    assert_eq!(stream.args, Some(vec![json!(5)]));
    let mut items = Vec::new();
    loop {
        let event = next_call(tool, statuses);
        assert_eq!(event.call, stream.call);
        match event.phase.as_str() {
            "item" => items.push(event.value.unwrap()),
            "done" => return items,
            other => panic!("a stream's {other}"),
        }
    }
}

/// Presses the button whose label is `label`.
fn press(tool: &mut Tool, window: &byard_test_attach::Window, label: &'static str) {
    let button = tool
        .until(label, |t, _| t.find(|_, e| e.text == label))
        .unwrap();
    let (x, y) = tool.centre(button).unwrap();
    window.press(x, y).unwrap();
}

#[test]
#[ignore = "opens a window: run it under a display, as CI's inspect step does with xvfb-run"]
fn every_call_is_logged_with_its_arguments_and_answer_and_a_pending_one_stays_pending() {
    let app = Inspected::spawn(
        Command::new(env!("CARGO_BIN_EXE_controller-demo")),
        "controller-demo-calls",
    )
    .unwrap();
    let window = app.window().unwrap();
    let client = app
        .attach(
            "controller-demo-tests",
            vec![Feature::Tree, Feature::Calls, Feature::State],
        )
        .unwrap();
    let mut tool = Tool::new(client);
    for (id, what, key) in [
        (1, Watch::Tree, None),
        (2, Watch::Calls, None),
        (3, Watch::State, Some(0)),
    ] {
        tool.send(&ClientMessage::Watch { id, what, key }).unwrap();
    }

    // The injected controllers, a struct's fields by value (Q4).
    let injected = tool
        .until("the root view's state", |_, m| match m {
            Some(ServerMessage::State(s)) if s.inst == 0 => Some(
                s.bindings
                    .iter()
                    .filter(|b| b.kind == "inject" && b.name != "t")
                    .map(|b| (b.name.clone(), b.value.clone()))
                    .collect::<Vec<_>>(),
            ),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        injected,
        [
            (
                "greeter".to_owned(),
                json!({"controller": "Greeter", "fields": [["prefix", "Hello"]]})
            ),
            // A unit struct: nothing to show but its name.
            ("notes".to_owned(), json!({"controller": "Notes"})),
        ]
    );

    // `greet` takes half a second on the pool: pending until it returns.
    let mut statuses = Vec::new();
    press(&mut tool, &window, "Greet");
    let dispatched = next_call(&mut tool, &mut statuses);
    assert_eq!(
        (
            dispatched.controller.as_str(),
            dispatched.method.as_str(),
            dispatched.phase.as_str()
        ),
        ("Greeter", "greet", "dispatched")
    );
    assert_eq!(dispatched.args, Some(vec![json!("world")]));
    assert_eq!(dispatched.answered, Some(true));
    let done = next_call(&mut tool, &mut statuses);
    assert_eq!((done.call, done.phase.as_str()), (dispatched.call, "done"));
    assert_eq!(
        done.value,
        Some(json!({"record": [["text", "Hello, world!"], ["length", 5]]}))
    );
    // While it was pending the view said so, and the answer came after the
    // pool ran the call for its half second.
    assert!(statuses.contains(&json!("waiting")), "{statuses:?}");
    let [started, finished] = done.ran.expect("the pool's times");
    assert!(dispatched.at_us <= started && finished <= done.at_us);
    assert!(
        finished - started >= 450_000,
        "ran {} us",
        finished - started
    );

    // A stream: dispatched, an item a value, then done.
    press(&mut tool, &window, "Count down");
    let items = stream_items(&mut tool, &mut statuses);
    assert_eq!(items, (0..=5).rev().map(|n| json!(n)).collect::<Vec<_>>());

    // A synchronous method of the other controller, given the answer.
    press(&mut tool, &window, "Save the answer");
    let save = next_call(&mut tool, &mut statuses);
    assert_eq!(
        (save.controller.as_str(), save.method.as_str()),
        ("Notes", "saveNote")
    );
    assert_eq!(save.args, Some(vec![json!("Hello, world!")]));
    let saved = next_call(&mut tool, &mut statuses);
    assert_eq!((saved.call, saved.phase.as_str()), (save.call, "done"));
    let path = saved.value.unwrap();
    assert!(
        path.as_str()
            .is_some_and(|p| p.starts_with(&*app.home().to_string_lossy())),
        "{path}"
    );
}
