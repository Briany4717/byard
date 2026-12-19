//! RFC-0077 §3 and §4 on a real program: a watched element's layout and the
//! style it resolved to, each value with its tier and where it is written;
//! picking in the window; and the outline the app draws over what a tool
//! points at, gone when the tool goes.

use std::sync::Arc;
use std::time::{Duration, Instant};

use byard_core::inspect::InspectChannel;
use byard_core::platform::{EventKind, InputEvent, InputPayload};
use byard_inspect::{InspectServer, ServerConfig};
use byard_inspect_protocol::{
    ClientMessage, ElementInfo, Feature, Mirror, Picked, ServerMessage, Watch, discovery,
};

use crate::common::{TempDir, hello, recv, set_timeout, watch_tree};
use crate::program::{Drawn, Logic, project};

const MAIN: &str = "View Main() {
    let card = style {
        radius: 8
        bg: 0x202020
        on hover { bg: 0x00FF00 }
    }
    var taps = 0
    Column #[p: 10, gap: 6] {
        Box #[..card, width: 120, height: 40, p: (horizontal: 12), tap => taps++] {
            Text(\"Battery\")
        }
        Text(\"Below\") #[color: 0xFF0000]
        Text(\"taps {taps}\")
    }
}
";

/// The program running with a server, and a client attached to it that has
/// the first tree.
struct Session {
    _dir: TempDir,
    _server: InspectServer,
    logic: Logic,
    channel: Arc<InspectChannel>,
    client: byard_inspect_protocol::Client,
    mirror: Mirror,
    source: String,
}

fn session(name: &str) -> Session {
    let dir = TempDir::new(name);
    let root = dir.path().join("demo");
    project(&root, MAIN);
    let channel = Arc::new(InspectChannel::detached());
    let server = InspectServer::start(
        ServerConfig::new("demo", &root, "src/main.byd").in_dir(dir.run()),
        Arc::clone(&channel),
    )
    .unwrap();
    let logic = Logic::start(&root, &channel);
    let found = discovery::list(&dir.run());
    let mut client = byard_inspect_protocol::Client::attach(
        &found[0].discovery,
        &hello(vec![Feature::Tree, Feature::Pick]),
    )
    .unwrap();
    set_timeout(&client);
    watch_tree(&mut client, 1);
    let ServerMessage::Files { .. } = recv(&mut client) else {
        panic!("files");
    };
    let ServerMessage::Tree(tree) = recv(&mut client) else {
        panic!("tree");
    };
    let mut mirror = Mirror::new();
    mirror.set_tree(tree).unwrap();
    Session {
        _dir: dir,
        _server: server,
        logic,
        channel,
        client,
        mirror,
        source: std::fs::read_to_string(root.join("src/main.byd")).unwrap(),
    }
}

impl Session {
    /// The handle of the element of kind `kind` whose text is `text` (or the
    /// first of that kind for an empty `text`).
    fn handle(&self, kind: &str, text: &str) -> u32 {
        self.mirror
            .walk()
            .find(|e| self.mirror.name(e.kind) == Some(kind) && (text.is_empty() || e.text == text))
            .map_or_else(|| panic!("no {kind} {text:?}"), |e| e.handle)
    }

    /// The next message that is not a change to the tree, which is kept.
    fn next(&mut self) -> ServerMessage {
        loop {
            match recv(&mut self.client) {
                ServerMessage::Ops(ops) => self.mirror.apply(ops).unwrap(),
                other => return other,
            }
        }
    }

    fn element(&mut self) -> ElementInfo {
        match self.next() {
            ServerMessage::Element(info) => info,
            other => panic!("not an element: {other:?}"),
        }
    }

    fn picked(&mut self) -> Picked {
        match self.next() {
            ServerMessage::Picked(picked) => picked,
            other => panic!("not a pick: {other:?}"),
        }
    }

    fn send(&mut self, message: &ClientMessage) {
        self.client.send(message).unwrap();
    }

    fn input(&self, kind: EventKind, pos: (f32, f32), payload: Option<InputPayload>) {
        self.logic.input.lock().unwrap().push(InputEvent {
            surface: byard_core::SurfaceId::MAIN,
            kind,
            pos,
            payload,
            ..InputEvent::default()
        });
    }

    /// Waits until the program has drawn a frame that `done` holds for.
    fn drawn(&self, what: &str, done: impl Fn(&Drawn) -> bool) {
        let start = Instant::now();
        while !done(&self.logic.drawn.lock().unwrap()) {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "{what}: {:?}",
                self.logic.drawn.lock().unwrap()
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// Whether a box with a 2 pixel border was drawn at `rect`: the outline.
fn outlined(drawn: &Drawn, rect: [f32; 4]) -> bool {
    drawn.boxes.iter().any(|(r, border)| {
        (*border - 2.0).abs() < f32::EPSILON && r.iter().zip(rect).all(|(a, b)| (a - b).abs() < 0.5)
    })
}

#[test]
fn a_watched_element_names_its_layout_and_the_tier_and_place_of_each_value() {
    let mut app = session("element");
    let card = app.handle("Box", "");
    app.send(&ClientMessage::Watch {
        id: 7,
        what: Watch::Element,
        key: Some(card),
    });
    let info = app.element();
    assert_eq!(info.id, Some(7));
    assert_eq!(info.handle, card);
    assert_eq!(info.layout.size, [120.0, 40.0]);
    assert_eq!(info.layout.padding, [0.0, 12.0, 0.0, 12.0]);
    let inputs: Vec<(&str, &str)> = info
        .layout
        .inputs
        .iter()
        .map(|(n, v)| (n.as_str(), v.as_str()))
        .collect();
    assert!(inputs.contains(&("width", "120")), "{inputs:?}");
    assert!(inputs.contains(&("height", "40")), "{inputs:?}");
    let value = |name: &str| {
        info.style
            .iter()
            .find(|v| v.name == name)
            .unwrap_or_else(|| panic!("no {name}: {:?}", info.style))
    };
    // From the spread style, written in `style { }`.
    let radius = value("radius");
    assert_eq!(
        (radius.tier.as_str(), radius.value.as_str()),
        ("style", "8")
    );
    let bg = value("bg");
    assert_eq!((bg.tier.as_str(), bg.value.as_str()), ("style", "#202020"));
    // Written on the element.
    let width = value("width");
    assert_eq!(width.tier, "inline");
    // A tuple is shown as it is written.
    assert_eq!(value("p").value, "(horizontal: 12)");
    for v in &info.style {
        let span = v.span.unwrap_or_else(|| panic!("{} has no place", v.name));
        let written = &app.source[span.start as usize..span.end as usize];
        assert!(
            written.starts_with(&v.name),
            "{} is written as {written:?}",
            v.name
        );
    }

    // Hovered, its `on hover` block sets `bg`: sent again, as a state.
    let [x, y, w, h] = app.mirror.get(card).unwrap().rect;
    app.input(EventKind::PointerMove, (x + w / 2.0, y + h / 2.0), None);
    let hovered = app.element();
    let bg = hovered.style.iter().find(|v| v.name == "bg").unwrap();
    assert_eq!(bg.tier, "state");
    assert_eq!(bg.state.as_deref(), Some("hover"));
    assert_eq!(bg.value, "#00FF00");
    assert!(hovered.states.contains(&"hover".to_owned()));
}

#[test]
fn a_text_names_the_theme_colour_it_draws_with_when_nothing_sets_one() {
    let mut app = session("theme");
    let label = app.handle("Text", "Battery");
    app.send(&ClientMessage::Watch {
        id: 2,
        what: Watch::Element,
        key: Some(label),
    });
    let info = app.element();
    let colour = info.style.iter().find(|v| v.name == "color").unwrap();
    assert_eq!(colour.tier, "theme");
    assert_eq!(colour.span, None);
    let below = app.handle("Text", "Below");
    app.send(&ClientMessage::Watch {
        id: 3,
        what: Watch::Element,
        key: Some(below),
    });
    let info = app.element();
    let colour = info.style.iter().find(|v| v.name == "color").unwrap();
    assert_eq!(
        (colour.tier.as_str(), colour.value.as_str()),
        ("inline", "#FF0000")
    );
}

#[test]
fn picking_names_what_is_under_the_pointer_and_a_press_picks_it_without_reaching_the_app() {
    let mut app = session("pick");
    let label = app.handle("Text", "Battery");
    let [x, y, w, h] = app.mirror.get(label).unwrap().rect;
    app.send(&ClientMessage::Pick { id: 4, on: true });
    // Give the app the request before the pointer moves.
    app.drawn("a frame", |_| true);
    std::thread::sleep(Duration::from_millis(50));
    app.input(EventKind::PointerMove, (x + w / 2.0, y + h / 2.0), None);
    let hover = app.picked();
    assert_eq!(hover.handle, label);
    assert!(!hover.press);
    // The app outlines it, with a label naming it and its size.
    app.drawn("the outline", |d| outlined(d, [x, y, w, h]));
    app.drawn("the label", |d| {
        d.texts.iter().any(|t| t.starts_with("Text "))
    });
    app.input(EventKind::PointerDown, (x + w / 2.0, y + h / 2.0), None);
    app.input(EventKind::PointerUp, (x + w / 2.0, y + h / 2.0), None);
    let pick = app.picked();
    assert_eq!((pick.handle, pick.press), (label, true));
    // Picking ended with the press, and the outline with it; the press never
    // reached the app.
    app.drawn("no outline", |d| !outlined(d, [x, y, w, h]));
    assert!(
        app.logic
            .drawn
            .lock()
            .unwrap()
            .texts
            .contains(&"taps 0".to_owned())
    );
    // Picking over, a press is the app's again.
    app.input(EventKind::PointerDown, (x + w / 2.0, y + h / 2.0), None);
    app.input(EventKind::PointerUp, (x + w / 2.0, y + h / 2.0), None);
    app.drawn("the app's tap", |d| d.texts.contains(&"taps 1".to_owned()));
}

#[test]
fn escape_ends_picking() {
    let mut app = session("escape");
    app.send(&ClientMessage::Pick { id: 4, on: true });
    std::thread::sleep(Duration::from_millis(50));
    app.input(
        EventKind::KeyDown,
        (0.0, 0.0),
        Some(InputPayload::Key("Escape".into())),
    );
    let ended = app.picked();
    assert!(ended.ended);
}

#[test]
fn a_highlight_is_drawn_until_the_tool_detaches() {
    let mut app = session("light");
    let card = app.handle("Box", "");
    let rect = app.mirror.get(card).unwrap().rect;
    app.send(&ClientMessage::Highlight {
        id: 5,
        keys: vec![card],
        layout: true,
    });
    app.drawn("the outline", |d| outlined(d, rect));
    assert!(app.channel.is_active());
    // The tool goes: the next frame has no outline.
    app.send(&ClientMessage::Bye);
    assert_eq!(app.next(), ServerMessage::Bye);
    app.drawn("no outline", |d| !outlined(d, rect));
}
