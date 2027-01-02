//! RFC-0083's bar, which has no Rust in it: with the services of the system it
//! follows its configuration, survives a bad one and answers other programs.
//! `examples` runs its scenarios, where the desktop is played.

use std::io::Read as _;
use std::path::PathBuf;
use std::process::{Command, Stdio};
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

/// The example's own view with the services of this system, and no window.
struct Bar {
    dir: PathBuf,
    name: String,
    interp: Interpreter,
    tree: Vec<RenderNode>,
    relay: Relay,
    started: Instant,
    shown: Vec<String>,
    height: f32,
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
        for service in setup.into_parts().controllers {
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
            height: 0.0,
        }
    }

    fn save(&self, file: &str, text: &str) {
        std::fs::write(self.dir.join(file), text).unwrap();
    }

    /// Runs the bar until what it shows is as `wanted`.
    fn until(&mut self, wanted: impl Fn(&[String]) -> bool) {
        self.run_until(|bar| wanted(&bar.shown));
    }

    /// Runs the bar until it is as `wanted`.
    fn run_until(&mut self, wanted: impl Fn(&Self) -> bool) {
        let limit = Instant::now() + PATIENCE;
        while !wanted(self) {
            assert!(
                Instant::now() < limit,
                "it is {} high and shows {:?}",
                self.height,
                self.shown
            );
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
        // What a compositor does: a panel is told its size when it opens and
        // when it asks for another.
        for change in self.interp.take_surface_changes() {
            if let SurfaceChange::Create { id, spec } | SurfaceChange::Configure { id, spec } =
                change
            {
                self.height = spec.size.1;
                self.interp.set_surface_size(id, (1280.0, self.height));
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
    let tall = |bar: &Bar, height: f32| (bar.height - height).abs() < 0.5;
    bar.run_until(|bar| tall(bar, 44.0) && shows(&bar.shown, "Hello from the bar"));
    bar.save("state.json", r#"{ "tall": true }"#);
    bar.run_until(|bar| tall(bar, 64.0));
}
