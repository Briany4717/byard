//! `byard --byard-inside`: an app with no window of its own, and the program
//! around it that shows it, which is the test (RFC-0097).

use std::io::{Read as _, Write as _};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use byard_core::frame::{Rect, RenderFrame};
use byard_core::platform::{EventKind, InputEvent, InputPayload};
use byard_core::render::NativeViewId;
use byard_core::scene::talk::{ToGuest, ToHost, length};
use byard_core::scene::{Guest, VERSION};

use crate::run::Project;

const LIMIT: Duration = Duration::from_secs(30);

/// An app that runs, and what it drew last.
struct App {
    program: Child,
    stream: UnixStream,
    guest: Guest,
    title: String,
}

impl App {
    fn start(project: &Project) -> Self {
        let (stream, theirs) = UnixStream::pair().unwrap();
        stream.set_read_timeout(Some(LIMIT)).unwrap();
        let program = Command::new(env!("CARGO_BIN_EXE_byard"))
            .arg("--byard-inside")
            .arg(&project.dir)
            .stdin(Stdio::from(OwnedFd::from(theirs)))
            .spawn()
            .unwrap();
        let mut app = Self {
            program,
            stream,
            guest: Guest::new(),
            title: String::new(),
        };
        assert_eq!(app.hear(), ToHost::Hello(VERSION));
        app.tell(&ToGuest::Size(300.0, 200.0, 1.0));
        app
    }

    fn tell(&mut self, said: &ToGuest) {
        let mut bytes = Vec::new();
        said.write(&mut bytes);
        self.stream.write_all(&bytes).unwrap();
    }

    fn hear(&mut self) -> ToHost {
        let mut head = [0; 4];
        self.stream.read_exact(&mut head).unwrap();
        let mut message = vec![0; length(head).unwrap()];
        self.stream.read_exact(&mut message).unwrap();
        ToHost::read(message).unwrap()
    }

    /// What is drawn, in a room at 1000, 100.
    fn texts(&mut self) -> Vec<(f32, String)> {
        let mut frame = RenderFrame::new();
        let room = Rect::new(1000.0, 100.0, 300.0, 200.0);
        let drawn = self.guest.draw(NativeViewId::new(0), room, &mut frame);
        drawn.unwrap();
        let of = |line: &byard_core::frame::TextLine| (line.x, String::from(line.text.as_str()));
        frame.texts().iter().map(of).collect()
    }

    /// Hears it until it draws `text`.
    fn shows(&mut self, text: &str) -> f32 {
        let end = Instant::now() + LIMIT;
        loop {
            let texts = self.texts();
            if let Some((x, _)) = texts.iter().find(|(_, line)| line == text) {
                return *x;
            }
            assert!(Instant::now() < end, "`{text}`: {texts:?}");
            match self.hear() {
                ToHost::Scene(scene) => {
                    self.guest.take(scene).unwrap();
                    self.tell(&ToGuest::Taken);
                }
                ToHost::Title(title) => self.title = title,
                _ => {}
            }
        }
    }

    fn press(&mut self, x: f32, y: f32) {
        for kind in [EventKind::PointerDown, EventKind::PointerUp] {
            self.tell(&ToGuest::Input(InputEvent {
                kind,
                pos: (x, y),
                clicks: 1,
                ..InputEvent::default()
            }));
        }
    }

    /// Its exit code, when it ends by itself.
    fn ends(&mut self) -> Option<i32> {
        let end = Instant::now() + LIMIT;
        loop {
            if let Some(status) = self.program.try_wait().unwrap() {
                return status.code();
            }
            assert!(Instant::now() < end, "it goes on");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        let _ = self.program.kill();
        let _ = self.program.wait();
    }
}

#[test]
fn an_app_inside_another_draws_hears_and_ends_with_its_window() {
    let project = Project::new(
        "inside",
        r#"View Main() {
    var count = 0
    var draft = ""
    var open = true
    when open {
        Window #[title: "Count {count}", width: 700, height: 500] {
            Column {
                Box #[width: 100, height: 40] => count += 1
                Box #[width: 100, height: 40] => open = false
                TextField #[bind: draft, width: 200, height: 40]
                Text("{count} {draft} {window.width}")
            }
        }
    }
}"#,
    );
    let mut app = App::start(&project);
    // As large as its room, and not as its window says.
    assert!(app.shows("0  300") >= 1000.0);
    assert_eq!(app.title, "Count 0");
    app.press(50.0, 20.0);
    app.shows("1  300");
    app.tell(&ToGuest::Size(250.0, 200.0, 1.0));
    app.shows("1  250");

    app.press(50.0, 100.0);
    app.tell(&ToGuest::Input(InputEvent {
        kind: EventKind::TextInput,
        payload: Some(InputPayload::Key("ñ".into())),
        ..InputEvent::default()
    }));
    app.shows("1 ñ 250");

    app.press(50.0, 60.0);
    assert_eq!(app.ends(), Some(0));
}

#[test]
fn an_app_that_nobody_shows_any_more_ends() {
    let project = Project::new("left", "View Main() { Text(\"alone\") }");
    let mut app = App::start(&project);
    app.shows("alone");
    app.stream.shutdown(std::net::Shutdown::Both).unwrap();
    assert_eq!(app.ends(), Some(0));
}

#[test]
fn a_project_that_does_not_check_says_why_and_ends() {
    let project = Project::new("wrong", "View Main() { Txt(\"bar\") }");
    let run = Command::new(env!("CARGO_BIN_EXE_byard"))
        .arg("--byard-inside")
        .arg(&project.dir)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&run.stderr);
    assert_eq!(run.status.code(), Some(1), "{said}");
    assert!(said.contains("Txt"), "{said}");
}
