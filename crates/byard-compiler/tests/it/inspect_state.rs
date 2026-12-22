//! RFC-0077 §5 on the interpreter: the bindings of a watched view instance
//! and their values, a tool's write to a `var`, the pages of a long value,
//! and the call log, each asked for and answered over the inspect channel.

use std::sync::Arc;
use std::time::{Duration, Instant};

use byard_compiler::interp::eval::Interpreter;
use byard_compiler::parser::parse;
use byard_core::bridge::{
    BoxFuture, Controller, ControllerRegistry, Dispatcher, FieldsWriter, HostValue,
};
use byard_core::frame::RenderFrame;
use byard_core::inspect::{
    Answer, BindingKind, CallPhase, InspectChannel, InstanceState, PageRequest, Request, Shown,
    VarWrite,
};
use byard_core::platform::{EventKind, InputEvent};
use byard_core::relay::Relay;

/// Answers `say(x)` with `x` and `fail()` with an error, and shows its one
/// field to an inspect tool as `#[byard_controller]` writes them.
struct Echo {
    greeting: String,
}

impl Controller for Echo {
    fn type_name(&self) -> &'static str {
        "Echo"
    }

    fn inspect_fields(&self, out: &mut FieldsWriter) {
        out.field("greeting", &self.greeting);
    }

    fn invoke(
        &self,
        method: &str,
        args: Vec<HostValue>,
    ) -> BoxFuture<'static, Result<HostValue, HostValue>> {
        let out = match method {
            "say" => Ok(args.into_iter().next().unwrap_or(HostValue::Unit)),
            _ => Err(HostValue::Str("nope".into())),
        };
        Box::pin(async move { out })
    }
}

const MAIN: &str = r#"
View Main() {
    inject Echo as echo
    var count = 0
    var said = ""
    var changes = 0
    let double = count * 2
    on change(count) => { changes = changes + 1 }
    Column {
        Text("count {count} said {said} changes {changes}")
        Box #[width: 100, height: 50, tap => {
            count = count + 1
            echo.say("hi {count}")
                ok v => { said = v }
        }] {}
        Box #[width: 100, height: 50, tap => {
            echo.fail()
                err e => { said = "failed" }
        }] {}
        Item(name: "Cable")
    }
}

View Item(name: Str) {
    var open = false
    Text(name)
}
"#;

struct App {
    interp: Interpreter,
    tree: Vec<byard_compiler::interp::eval::RenderNode>,
    frame: RenderFrame,
    relay: Relay,
    channel: Arc<InspectChannel>,
}

impl App {
    fn new(src: &str) -> Self {
        let parsed = parse(src);
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        let relay = Relay::new().expect("relay");
        let mut registry = ControllerRegistry::new();
        registry.insert(Arc::new(Echo {
            greeting: "hi".to_owned(),
        }));
        let dispatcher = Dispatcher::new(registry, relay.io_handle(), relay.io_result_sender());
        let channel = Arc::new(InspectChannel::detached());
        let mut interp = Interpreter::new();
        interp.set_dispatcher(dispatcher);
        interp.enable_inspect(Arc::clone(&channel));
        interp.load_views(&parsed.views);
        let known: Vec<&str> = parsed.views.iter().map(|v| v.name.as_str()).collect();
        let main = parsed
            .views
            .iter()
            .find(|v| v.name.as_str() == "Main")
            .unwrap();
        let tree = interp.lower_view(main, &known);
        assert!(interp.errors().is_empty(), "{:?}", interp.errors());
        let mut app = Self {
            interp,
            tree,
            frame: RenderFrame::new(),
            relay,
            channel,
        };
        app.frame(&[]);
        app
    }

    fn frame(&mut self, events: &[InputEvent]) {
        self.interp.dispatch_events(events);
        self.interp.tick();
        self.frame.clear();
        self.interp
            .render(&self.tree, &mut self.frame, 400.0, 400.0);
    }

    fn tap(&mut self, y: f32) {
        let at = |kind| InputEvent {
            surface: byard_core::SurfaceId::MAIN,
            kind,
            pos: (50.0, y),
            ..InputEvent::default()
        };
        self.frame(&[at(EventKind::PointerDown), at(EventKind::PointerUp)]);
    }

    /// Asks, then draws two frames: one takes the request, the next applies
    /// a write.
    fn ask(&mut self, request: Request) {
        assert!(self.channel.request(request));
        self.frame(&[]);
        self.frame(&[]);
    }

    /// Applies the controller's answers as they arrive until `done` holds.
    fn settle(&mut self, done: impl Fn(&Self) -> bool) {
        let start = Instant::now();
        while !done(self) {
            let mut results = Vec::new();
            while let Some(r) = self.relay.try_recv_io_result() {
                results.push(r);
            }
            if !results.is_empty() {
                let _ = self.interp.apply_io_results(results);
            }
            self.frame(&[]);
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "{:?}",
                self.texts()
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn texts(&self) -> Vec<String> {
        self.frame.texts().iter().map(|t| t.text.clone()).collect()
    }

    fn answers(&self) -> Vec<Answer> {
        std::iter::from_fn(|| self.channel.take_answer()).collect()
    }

    fn states(&self) -> Vec<InstanceState> {
        self.answers()
            .into_iter()
            .filter_map(|a| match a {
                Answer::State(s) => Some(*s),
                _ => None,
            })
            .collect()
    }
}

fn value<'a>(state: &'a InstanceState, name: &str) -> (&'a Shown, BindingKind) {
    state
        .bindings
        .iter()
        .find(|b| b.name == name)
        .map_or_else(|| panic!("no {name}: {state:?}"), |b| (&b.value, b.kind))
}

#[test]
fn a_watched_instance_sends_its_bindings_and_again_when_one_changes() {
    let mut app = App::new(MAIN);
    app.ask(Request::State(vec![0]));
    let states = app.states();
    assert_eq!(states.len(), 1, "sent once, then only on a change");
    let root = &states[0];
    assert_eq!(root.inst, 0);
    assert_eq!(value(root, "count"), (&Shown::Int(0), BindingKind::Var));
    assert_eq!(value(root, "double"), (&Shown::Int(0), BindingKind::Let));
    assert_eq!(
        value(root, "echo"),
        (
            &Shown::Controller {
                name: "Echo".into(),
                fields: vec![("greeting".into(), Shown::text("hi"))]
            },
            BindingKind::Inject
        )
    );
    // Nothing changed: nothing more is sent.
    app.frame(&[]);
    assert_eq!(app.states(), []);
    app.tap(45.0);
    let states = app.states();
    let last = states.last().expect("a change is sent");
    assert_eq!(value(last, "count").0, &Shown::Int(1));
    assert_eq!(value(last, "double").0, &Shown::Int(2));
}

#[test]
fn an_instance_of_a_view_names_its_parameters_and_vars() {
    let mut app = App::new(MAIN);
    app.ask(Request::State(vec![1]));
    let row = &app.states()[0];
    assert_eq!(
        value(row, "name"),
        (&Shown::text("Cable"), BindingKind::Param)
    );
    assert_eq!(value(row, "open"), (&Shown::Bool(false), BindingKind::Var));
}

#[test]
fn a_written_var_is_applied_as_an_action_would_and_a_let_or_a_wrong_type_is_refused() {
    let mut app = App::new(MAIN);
    let write = |id, name: &str, value| {
        Request::Write(Box::new(VarWrite {
            id,
            inst: 0,
            name: name.into(),
            value,
        }))
    };
    app.ask(write(1, "count", Shown::Int(5)));
    assert!(app.answers().contains(&Answer::Wrote {
        id: 1,
        refused: None
    }));
    app.frame(&[]);
    // `on change` ran, and what reads it follows.
    assert!(
        app.texts().contains(&"count 5 said  changes 1".to_owned()),
        "{:?}",
        app.texts()
    );
    app.ask(write(2, "double", Shown::Int(1)));
    let refused = app.answers().into_iter().find_map(|a| match a {
        Answer::Wrote { id: 2, refused } => refused,
        _ => None,
    });
    assert_eq!(
        refused.as_deref(),
        Some("`double` is a let: only a `var` can be written")
    );
    app.ask(write(3, "count", Shown::text("five")));
    let refused = app.answers().into_iter().find_map(|a| match a {
        Answer::Wrote { id: 3, refused } => refused,
        _ => None,
    });
    assert_eq!(refused.as_deref(), Some("the value is not a Int"));
}

#[test]
fn a_long_list_is_sent_as_its_first_page_and_paged_with_more() {
    let items: Vec<String> = (0..250).map(|n| n.to_string()).collect();
    let src = format!(
        "View Main() {{\n    var items = [{}]\n    Text(\"{{items.len}}\")\n}}\n",
        items.join(", ")
    );
    let mut app = App::new(&src);
    app.ask(Request::State(vec![0]));
    let root = &app.states()[0];
    let Shown::List { items, len } = value(root, "items").0 else {
        panic!("a list");
    };
    assert_eq!((items.len(), *len), (200, 250));
    app.ask(Request::More(Box::new(PageRequest {
        id: 9,
        inst: 0,
        name: "items".into(),
        from: 200,
    })));
    let page = app
        .answers()
        .into_iter()
        .find_map(|a| match a {
            Answer::Page(p) => Some(p),
            _ => None,
        })
        .expect("a page");
    assert_eq!((page.id, page.from), (9, 200));
    let Some(Shown::List { items, len }) = &page.page else {
        panic!("a list page");
    };
    assert_eq!((items.len(), *len), (50, 250));
    assert_eq!(items[0], Shown::Int(200));
}

#[test]
fn calls_are_logged_with_their_arguments_and_answers_only_while_watched() {
    let mut app = App::new(MAIN);
    // Not watched: a call leaves nothing.
    app.tap(45.0);
    app.settle(|a| a.texts().iter().any(|t| t.contains("said hi 1")));
    assert!(app.answers().iter().all(|a| !matches!(a, Answer::Call(_))));

    app.ask(Request::Calls(true));
    app.tap(45.0);
    app.settle(|a| a.texts().iter().any(|t| t.contains("said hi 2")));
    app.tap(95.0);
    app.settle(|a| a.texts().iter().any(|t| t.contains("said failed")));
    let calls: Vec<_> = app
        .answers()
        .into_iter()
        .filter_map(|a| match a {
            Answer::Call(c) => Some(*c),
            _ => None,
        })
        .collect();
    let phases: Vec<(&str, &CallPhase)> = calls
        .iter()
        .map(|c| (c.method.as_str(), &c.phase))
        .collect();
    assert_eq!(
        phases,
        [
            (
                "say",
                &CallPhase::Dispatched {
                    args: vec![Shown::text("hi 2")],
                    answered: true,
                    stream: false
                }
            ),
            ("say", &CallPhase::Done(Shown::text("hi 2"))),
            (
                "fail",
                &CallPhase::Dispatched {
                    args: vec![],
                    answered: true,
                    stream: false
                }
            ),
            ("fail", &CallPhase::Failed(Shown::text("nope"))),
        ]
    );
    assert!(calls.iter().all(|c| c.controller == "Echo"));
    assert_eq!(calls[0].call, calls[1].call, "the answer names its call");
    assert!(calls[1].at_us >= calls[0].at_us);
    assert!(calls[0].span.is_some());
    // An answer says when the pool ran the call: after it was dispatched and
    // before the logic thread applied what it gave back.
    assert_eq!(calls[0].ran, None, "a dispatch has no pool times");
    for (dispatched, answer) in [(&calls[0], &calls[1]), (&calls[2], &calls[3])] {
        let [started, finished] = answer.ran.expect("an answer has its pool times");
        assert!(
            dispatched.at_us <= started && started <= finished && finished <= answer.at_us,
            "dispatched {} ran {started}..{finished} applied {}",
            dispatched.at_us,
            answer.at_us
        );
    }

    app.ask(Request::Calls(false));
    app.tap(45.0);
    app.settle(|a| a.texts().iter().any(|t| t.contains("said hi 3")));
    assert!(app.answers().iter().all(|a| !matches!(a, Answer::Call(_))));
}
