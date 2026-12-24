//! A volume slider in a view, held by a finger while its output goes away
//! (RFC-0083 §12).

use std::sync::Arc;
use std::time::Instant;

use byard_compiler::edition::Edition;
use byard_compiler::interp::eval::{Interpreter, RenderNode};
use byard_compiler::resolve::{PackageProvider, SourceFile, resolve_program_in};
use byard_core::bridge::{ControllerRegistry, Dispatcher};
use byard_core::frame::RenderFrame;
use byard_core::platform::{EventKind, InputEvent};
use byard_core::relay::Relay;

use super::pipewire::Server;
use super::*;
use crate::testing::LIMIT;

/// As the guide has it: the row is its output's, by its `id`.
const VIEW: &str = r#"
type AudioDevice = { id: Str, name: Str, volume: Float }

View Main() {
    inject Audio as audio
    var output: AudioDevice? = none
    on mount => { audio.output() each now => output = now }
    Column {
        when let now = output {
            for out in [now] key out.id { Volume(out: out) }
        } else {
            Text("nothing")
        }
    }
}

View Volume(out: AudioDevice) {
    inject Audio as audio
    Column {
        Slider #[
            value: out.volume,
            change(v) => audio.setVolume(out.id, v),
            width: 100,
            height: 20,
        ]
        Text(out.id)
        Text("{(out.volume * 100).round()}%")
    }
}
"#;

struct NoPackages;

impl PackageProvider for NoPackages {
    fn package_files(&mut self, name: &str, _: &str) -> Result<Vec<SourceFile>, String> {
        Err(format!("there is no `{name}` in this test"))
    }
}

/// The view with the service behind it, as a window has it.
struct App {
    interp: Interpreter,
    tree: Vec<RenderNode>,
    relay: Relay,
    frame: RenderFrame,
    /// What it said, each time it was another thing.
    said: Vec<String>,
}

impl App {
    fn new(audio: Audio) -> Self {
        let main = SourceFile {
            name: "main.byd".into(),
            source: VIEW.into(),
        };
        let program = resolve_program_in(vec![main], &mut NoPackages, Edition::E2027);
        assert!(program.errors.is_empty(), "{:?}", program.errors);
        let mut registry = ControllerRegistry::new();
        registry.insert(Arc::new(audio));
        let relay = Relay::new().unwrap();
        let mut interp = Interpreter::new();
        interp.set_dispatcher(Dispatcher::new(
            registry,
            relay.io_handle(),
            relay.io_result_sender(),
        ));
        interp.load_views(&program.views);
        let tree = interp.lower_view(&program.views[0], &["Main", "Volume"]);
        assert!(interp.errors().is_empty(), "{:?}", interp.errors());
        let mut app = Self {
            interp,
            tree,
            relay,
            frame: RenderFrame::new(),
            said: Vec::new(),
        };
        app.draw();
        app
    }

    fn draw(&mut self) {
        self.interp.tick();
        self.frame.clear();
        self.interp
            .render(&self.tree, &mut self.frame, 400.0, 300.0);
        let texts = self.frame.texts().iter();
        let said: Vec<&str> = texts.map(|text| text.text.as_str()).collect();
        let said = said.join(" ");
        if self.said.last() != Some(&said) {
            self.said.push(said);
        }
    }

    /// Draws what comes from the service until it says `wanted`.
    fn until(&mut self, wanted: &str) {
        let since = Instant::now();
        while self.said.last().is_none_or(|said| said != wanted) {
            assert!(since.elapsed() < LIMIT, "no `{wanted}` in {:?}", self.said);
            match self.relay.try_recv_io_result() {
                Some(answer) => drop(self.interp.apply_io_results(vec![answer])),
                None => std::thread::sleep(Duration::from_millis(1)),
            }
            self.draw();
        }
    }

    fn finger(&mut self, kind: EventKind, x: f32) {
        self.interp.dispatch_events(&[InputEvent {
            kind,
            pos: (x, 5.0),
            ..InputEvent::default()
        }]);
        self.draw();
    }
}

/// Drags the slider of `one`, at 40%, has it pulled out by `pull`, and drags on.
/// Then takes hold of the slider of `two`, which is at 80%.
fn drag_on_while(app: &mut App, pull: impl FnOnce()) {
    app.until("output:one 40%");
    app.said.clear();
    app.finger(EventKind::PointerDown, 50.0);
    app.finger(EventKind::PointerMove, 55.0);
    app.until("output:one 55%");
    pull();
    for x in [56.0, 57.0, 58.0] {
        app.finger(EventKind::PointerMove, x);
    }
    app.until("output:two 80%");
    for x in [60.0, 30.0, 10.0] {
        app.finger(EventKind::PointerMove, x);
    }
    app.finger(EventKind::PointerUp, 10.0);
    // The other one is as it was: nobody has touched its slider until now, and
    // what the finger was at is not what comes out of it.
    app.finger(EventKind::PointerDown, 70.0);
    app.until("output:two 70%");
    app.finger(EventKind::PointerUp, 70.0);

    // From the one to the other, with nothing in between.
    let of_one = app.said.iter().take_while(|s| s.starts_with("output:one"));
    let (of_one, of_two) = app.said.split_at(of_one.count());
    assert_eq!(of_two, ["output:two 80%", "output:two 70%"]);
    // As the finger went, and not once back.
    assert!(of_one.is_sorted(), "{of_one:?}");
    assert_eq!(
        app.interp.take_faults(),
        [],
        "a view that did nothing wrong"
    );
}

#[test]
fn the_slider_goes_with_its_output_and_the_other_one_is_left_alone() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let _in = runtime.enter();
    let (_scratch, fake, audio) = with_two_outputs("audio-slider");
    fake.state().slow = Duration::from_millis(5);
    let mut app = App::new(audio);
    drag_on_while(&mut app, || {
        fake.unplug(1);
        fake.choose("two");
    });
}

#[test]
fn the_slider_goes_with_the_output_of_a_real_server() {
    let Some(server) = Server::start("audio-slider-real") else {
        return;
    };
    let mut other = server.program();
    let one = other.plug("one", 0.4);
    other.plug("two", 0.8);
    let mut app = App::new(Audio::of(Place::Socket(server.socket())));
    other.choose("one");
    drag_on_while(&mut app, || other.pull(one));
}
