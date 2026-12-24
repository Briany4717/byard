//! RFC-0083's bar, which has no Rust in it: the `desk_bar` example checks and
//! runs from its scene on any system, and with the services of the system it
//! follows its configuration, survives a bad one and answers other programs.

use std::io::Read as _;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use byard_compiler::interp::eval::{Interpreter, RenderNode};
use byard_compiler::parser::ast::root_view;
use byard_core::bridge::{ControllerRegistry, Dispatcher};
use byard_core::relay::Relay;
use byard_core::{ScreenInfo, SurfaceChange};
use byard_project::extension::{Extension as _, Setup};
use byard_project::manifest::Manifest;

/// How long anything here may take before the test says it is stuck.
const PATIENCE: Duration = Duration::from_secs(20);

fn example() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/desk_bar")
}

fn byard(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_byard-cli"))
        .args(args)
        .output()
        .unwrap()
}

fn said(output: &Output) -> String {
    let mut said = String::from_utf8_lossy(&output.stdout).into_owned();
    said.push_str(&String::from_utf8_lossy(&output.stderr));
    said
}

#[test]
fn it_checks_and_its_scenarios_pass_with_the_desktop_played() {
    let dir = example();
    let dir = dir.to_str().unwrap();
    let checked = byard(&["check", dir]);
    assert!(checked.status.success(), "{}", said(&checked));
    let tested = byard(&["test", dir]);
    assert!(tested.status.success(), "{}", said(&tested));
    assert!(said(&tested).contains("4 passed; 0 failed"));
}

/// The example's own view with the services of this system, and no window.
struct Bar {
    dir: PathBuf,
    name: String,
    interp: Interpreter,
    tree: Vec<RenderNode>,
    relay: Relay,
    started: Instant,
    shown: Vec<String>,
}

impl Bar {
    fn new(test: &str) -> Self {
        let name = format!("byard-desk-bar-{test}-{}", std::process::id());
        let dir = std::env::temp_dir().join(&name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::copy(example().join("bar.json"), dir.join("bar.json")).unwrap();

        byard_desktop::link();
        let manifest = Manifest::discover(Some(&example())).unwrap();
        let (program, _) = byard_project::deps::resolve_project(&manifest).unwrap();
        assert!(program.errors.is_empty(), "{:?}", program.errors);
        let mut setup = Setup::new(&name, &dir, manifest.desktop.as_deref());
        Box::new(byard_desktop::services())
            .extend(&mut setup)
            .unwrap();
        let mut registry = ControllerRegistry::new();
        for service in setup.into_parts().0 {
            registry.insert(service);
        }

        let relay = Relay::new().unwrap();
        let mut interp = Interpreter::new();
        interp.set_dispatcher(Dispatcher::new(
            registry,
            relay.io_handle(),
            relay.io_result_sender(),
        ));
        interp.set_theme(manifest.theme);
        interp.load_views(&program.views);
        interp.enable_surfaces();
        interp.set_screens(vec![ScreenInfo::new("screen-1", 1280.0, 720.0)]);
        let known: Vec<&str> = program.views.iter().map(|v| v.name.as_str()).collect();
        let tree = interp.lower_view(root_view(&program.views).unwrap(), &known);
        assert!(interp.errors().is_empty(), "{:?}", interp.errors());
        Self {
            dir,
            name,
            interp,
            tree,
            relay,
            started: Instant::now(),
            shown: Vec::new(),
        }
    }

    fn save(&self, file: &str, text: &str) {
        std::fs::write(self.dir.join(file), text).unwrap();
    }

    /// Runs the bar until what it shows is as `wanted`.
    fn until(&mut self, wanted: impl Fn(&[String]) -> bool) {
        let limit = Instant::now() + PATIENCE;
        while !wanted(&self.shown) {
            assert!(Instant::now() < limit, "it shows {:?}", self.shown);
            match self.relay.try_recv_io_result() {
                Some(answer) => {
                    let _ = self.interp.apply_io_results(vec![answer]);
                }
                None => std::thread::sleep(Duration::from_millis(1)),
            }
            self.frame();
        }
    }

    fn frame(&mut self) {
        let now = self.started.elapsed().as_millis();
        self.interp.set_now_ms(u32::try_from(now).unwrap());
        self.interp.tick();
        let mut drawn = Vec::new();
        let relay = &self.relay;
        self.interp
            .render_surfaces(&self.tree, &mut || relay.acquire_recycled(), &mut drawn);
        // What a compositor does: a panel is told its size when it opens.
        for change in self.interp.take_surface_changes() {
            if let SurfaceChange::Create { id, .. } = change {
                self.interp.set_surface_size(id, (1280.0, 44.0));
            }
        }
        // A surface with nothing new is not drawn.
        if let Some((_, frame)) = drawn.first() {
            let texts = frame.texts().iter();
            self.shown = texts.map(|text| String::from(text.text.as_str())).collect();
        }
    }
}

impl Drop for Bar {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn shows(shown: &[String], text: &str) -> bool {
    shown.iter().any(|one| one == text)
}

/// `Tue 22 Dec, 09:41`
fn is_long(text: &str) -> bool {
    text.contains(", ") && text.as_bytes().iter().rev().nth(2) == Some(&b':')
}

/// `09:41`
fn is_short(text: &str) -> bool {
    text.len() == 5 && text.as_bytes()[2] == b':'
}

#[test]
fn it_follows_its_configuration_and_a_bad_one_leaves_it_as_it_was() {
    let mut bar = Bar::new("config");
    let any = |shown: &[String], is: fn(&str) -> bool| shown.iter().any(|text| is(text));
    bar.until(|shown| shows(shown, "Hello from the bar") && any(shown, is_long));

    bar.save("bar.json", r#"{ "greeting": "Saved", "clock": "HH:mm" }"#);
    bar.until(|shown| shows(shown, "Saved") && any(shown, is_short));

    bar.save("bar.json", r#"{ "greeting": "Lost" "clock": "" }"#);
    bar.until(|shown| any(shown, |text| text.starts_with("bar.json: ")));
    assert!(any(&bar.shown, is_short), "{:?}", bar.shown);
    assert!(!shows(&bar.shown, "Lost"), "{:?}", bar.shown);

    bar.save("bar.json", r#"{ "greeting": "Saved again" }"#);
    bar.until(|shown| shows(shown, "Saved again"));
}

#[test]
fn another_program_puts_its_words_on_the_bar_and_gets_an_answer() {
    let mut bar = Bar::new("command");
    bar.until(|shown| shows(shown, "Hello from the bar"));
    let mut caller = Command::new(env!("CARGO_BIN_EXE_byard-cli"))
        .args(["call", &bar.name, "say", "back", "in", "five"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    bar.until(|shown| shows(shown, "back in five"));
    let mut answer = String::new();
    let mut out = caller.stdout.take().unwrap();
    out.read_to_string(&mut answer).unwrap();
    assert!(caller.wait().unwrap().success());
    assert_eq!(answer.trim_end(), "Hello from the bar");
}

#[test]
fn what_it_keeps_is_heard_as_any_other_change() {
    let mut bar = Bar::new("state");
    bar.until(|shown| shows(shown, "+"));
    bar.save("state.json", r#"{ "tall": true }"#);
    bar.until(|shown| shows(shown, "-"));
}
