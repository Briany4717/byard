//! What answers for controllers in their place, for a whole program (RFC-0083
//! §15): which calls it is asked, how its answers arrive, and what the streams
//! that are open hear when it has more to say.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use byard_compiler::Symbol;
use byard_compiler::interp::env::Value;
use byard_compiler::interp::eval::{Interpreter, Reader, RenderNode, Said, StandIn};
use byard_compiler::preview;
use byard_compiler::resolve::{PackageProvider, SourceFile, resolve_program};
use byard_core::bridge::contract::MethodRef;
use byard_core::bridge::{ControllerRegistry, Dispatcher, HostValue};
use byard_core::frame::RenderFrame;
use byard_core::relay::Relay;

/// How long anything here may take before the test says it is stuck.
const PATIENCE: Duration = Duration::from_secs(10);

struct NoPackages;

impl PackageProvider for NoPackages {
    fn package_files(&mut self, _: &str, _: &str) -> Result<Vec<SourceFile>, String> {
        Err("no packages".into())
    }
}

/// Answers for `Radio`: what is on, by station, and what was asked.
#[derive(Clone, Default)]
struct Radio(Arc<Mutex<Heard>>);

#[derive(Default)]
struct Heard {
    playing: String,
    changed: bool,
    calls: Vec<String>,
}

impl Radio {
    fn plays(&self, song: &str) {
        let mut heard = self.0.lock().unwrap();
        heard.playing = song.into();
        heard.changed = true;
    }

    fn calls(&self) -> Vec<String> {
        std::mem::take(&mut self.0.lock().unwrap().calls)
    }
}

fn song(args: &[HostValue], playing: &str) -> HostValue {
    let Some(HostValue::Str(station)) = args.first() else {
        return HostValue::Unit;
    };
    HostValue::Str(format!("{station}: {playing}"))
}

impl StandIn for Radio {
    fn controllers(&self) -> Vec<&str> {
        vec!["Radio"]
    }

    fn call(&mut self, controller: &str, method: &str, args: &[HostValue]) -> Said {
        let mut heard = self.0.lock().unwrap();
        heard.calls.push(format!("{controller}.{method}"));
        match method {
            "song" => Said::Items(vec![song(args, &heard.playing)]),
            "tune" => Said::Once(Ok(HostValue::Str("tuned".into()))),
            _ => Said::Once(Err(HostValue::Record(vec![(
                "kind".into(),
                HostValue::Str("gone".into()),
            )]))),
        }
    }

    fn described(&self, _: &str, _: &str) -> Option<&'static MethodRef> {
        None
    }

    fn news(&mut self, readers: &[Reader]) -> Vec<(usize, HostValue)> {
        let mut heard = self.0.lock().unwrap();
        if !std::mem::take(&mut heard.changed) {
            return Vec::new();
        }
        let songs = readers.iter().map(|r| song(&r.args, &heard.playing));
        songs.enumerate().collect()
    }
}

const SOURCE: &str = r#"View Main() {
    inject Radio as radio
    inject Feed as feed
    var station = "one"
    var song = "-"
    var tuned = "-"
    var feeds = 0
    on mount => {
        latest radio.song(station) each s => song = s
        radio.tune(3) ok t => tuned = t
        feed.count() ok n => feeds = n
    }
    on change(station) => latest radio.song(station) each s => song = s
    Text("{song} {tuned} {feeds}")
}

preview "answered" {
    answer Radio.tune(_) => ok("by the preview")
    Main()
}
"#;

struct Run {
    interp: Interpreter,
    tree: Vec<RenderNode>,
    frame: RenderFrame,
    now: u32,
}

impl Run {
    fn new(radio: &Radio, address: Option<&str>, prepare: impl FnOnce(&mut Interpreter)) -> Self {
        let source = SourceFile {
            name: "main.byd".into(),
            source: SOURCE.into(),
        };
        let program = resolve_program(vec![source], &mut NoPackages);
        assert!(program.errors.is_empty(), "{:?}", program.errors);
        let picked = address.map(|a| preview::find(&program.previews, a).unwrap());
        let mut interp = Interpreter::new();
        prepare(&mut interp);
        interp.declare_controllers(&["Feed"]);
        interp.use_stand_in(Box::new(Radio(Arc::clone(&radio.0))));
        interp.load_views(&program.views);
        if let Some(preview) = picked {
            interp.use_preview(preview);
        }
        let known: Vec<&str> = program.views.iter().map(|v| v.name.as_str()).collect();
        let root = picked.map_or(&program.views[0], |p| &p.root);
        let tree = interp.lower_view(root, &known);
        assert!(interp.errors().is_empty(), "{:?}", interp.errors());
        let mut run = Self {
            interp,
            tree,
            frame: RenderFrame::new(),
            now: 0,
        };
        run.frame();
        run
    }

    fn frame(&mut self) -> String {
        self.interp.set_now_ms(self.now);
        self.interp.tick();
        self.frame.clear();
        self.interp
            .render(&self.tree, &mut self.frame, 400.0, 400.0);
        self.now += 16;
        String::from(self.frame.texts()[0].text.as_str())
    }
}

#[test]
fn its_calls_are_answered_on_the_app_clock_and_no_other_is() {
    let radio = Radio::default();
    radio.plays("jazz");
    let mut run = Run::new(&radio, None, Interpreter::use_virtual_timers);
    assert_eq!(run.frame(), "one: jazz tuned 0");
    assert_eq!(radio.calls(), ["Radio.song", "Radio.tune"]);
}

#[test]
fn an_open_stream_hears_what_there_is_to_say_and_one_that_was_replaced_does_not() {
    let radio = Radio::default();
    let mut run = Run::new(&radio, None, Interpreter::use_virtual_timers);
    run.interp.hear_stand_in();
    run.frame();
    radio.plays("blues");
    run.interp.hear_stand_in();
    assert_eq!(run.frame(), "one: blues tuned 0");
    let station = run.interp.var_signal(&Symbol::intern("station")).unwrap();
    for tuned in ["two", "three"] {
        run.interp.write_var(station, Value::Str(tuned.into()));
        run.frame();
        assert_eq!(run.frame(), format!("{tuned}: blues tuned 0"));
    }
    // The one the mount opened, and the last of the other call.
    assert_eq!(run.interp.outstanding_continuations(), 2);
    radio.plays("rock");
    run.interp.hear_stand_in();
    assert_eq!(run.frame(), "three: rock tuned 0");
}

#[test]
fn what_a_preview_answers_is_taken_first() {
    let radio = Radio::default();
    radio.plays("jazz");
    let mut run = Run::new(&radio, Some("Main/answered"), |_| {});
    assert_eq!(run.frame(), "one: jazz by the preview 0");
    assert_eq!(radio.calls(), ["Radio.song"]);
    let missed = run.interp.not_run_in_preview();
    assert_eq!(missed.len(), 1);
    assert_eq!(missed[0].method, "count");
}

/// In a program that is running, an answer comes on the channel that wakes it.
#[test]
fn in_real_time_an_answer_arrives_as_those_of_the_pool_do() {
    let relay = Relay::new().unwrap();
    let radio = Radio::default();
    radio.plays("jazz");
    let mut run = Run::new(&radio, None, |interp| {
        interp.set_dispatcher(Dispatcher::new(
            ControllerRegistry::new(),
            relay.io_handle(),
            relay.io_result_sender(),
        ));
    });
    assert_eq!(run.frame(), "- - 0", "nothing arrives by itself");
    let started = Instant::now();
    let mut applied = 0;
    while applied < 2 {
        assert!(started.elapsed() < PATIENCE, "{applied} answers");
        if let Some(answer) = relay.try_recv_io_result() {
            assert!(run.interp.apply_io_results(vec![answer]));
            applied += 1;
        }
    }
    assert_eq!(run.frame(), "one: jazz tuned 0");
}
