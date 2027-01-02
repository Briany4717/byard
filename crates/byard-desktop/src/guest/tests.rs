use std::os::unix::fs::PermissionsExt as _;
use std::sync::atomic::Ordering;
use std::time::Duration;

use byard_core::frame::BoxInstance;
use byard_core::relay::{WakeHub, WakeSlot};
use byard_core::render::{NativeHost, Shared};
use byard_core::scene::talk::{ToHost, length};
use byard_core::scene::{VERSION, Writer};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::UnixStream;

use super::*;
use crate::paths::tests::Scratch;
use crate::testing::{LIMIT, soon};

/// A panel in a box of 400 by 200, drawn by hand.
struct Shown {
    view: AppView,
    frame: RenderFrame,
    layout: Layout,
    focused: bool,
    raised: Vec<(&'static str, HostValue)>,
    wake: Wake,
    _slot: Arc<WakeSlot>,
}

impl Shown {
    fn new(project: &Path, allow: &[&str], src: &str) -> Self {
        let hub = Arc::new(WakeHub::standalone());
        let slot = Arc::new(WakeSlot::new());
        let wake = hub.wake_for(&slot);
        let entries: Vec<String> = allow.iter().map(|word| String::from(*word)).collect();
        let mut shared = Shared::new();
        shared.insert(Arc::new(Allowed(Programs::new(&entries, project))));
        let pool = Handle::current();
        let clipboard = SharedClipboard::default();
        let mut view = AppView {
            src: String::from(src),
            ..AppView::default()
        };
        view.attach(&AttachCtx::with_shared(&wake, &shared).on(&clipboard, Some(&pool)));
        Self {
            view,
            frame: RenderFrame::new(),
            layout: Layout::new([10.0, 20.0, 400.0, 200.0]),
            focused: false,
            raised: Vec::new(),
            wake,
            _slot: slot,
        }
    }

    /// One whose app is the test.
    fn of_test() -> (Self, App) {
        let mut shown = Self::new(Path::new("/"), &[], "test");
        let app = shown.start_test();
        (shown, app)
    }

    fn start_test(&mut self) -> App {
        let (live, attended, words) = Live::pair(Wake::clone(&self.wake));
        let (ours, theirs) = UnixStream::pair().unwrap();
        tokio::spawn(attended.attend(None, ours, words));
        self.view.live = Some(live);
        self.view.running = String::from("test");
        App(theirs)
    }

    fn draw(&mut self) {
        self.frame.clear();
        let host = NativeHost {
            focused: self.focused,
            dark: true,
            ..NativeHost::default()
        };
        let id = NativeViewId::new(3);
        let drawn = self
            .frame
            .render_native_in(id, &mut self.view, self.layout, host);
        let raised = drawn.raised.into_iter().map(|r| (r.event, r.value));
        self.raised.extend(raised);
    }

    /// Draws until it raised `event`, and gives what it raised it with.
    async fn until(&mut self, event: &str) -> HostValue {
        let end = tokio::time::Instant::now() + LIMIT;
        loop {
            self.draw();
            if let Some(at) = self.raised.iter().position(|(name, _)| *name == event) {
                return self.raised.swap_remove(at).1;
            }
            let raised = &self.raised;
            assert!(tokio::time::Instant::now() < end, "`{event}`: {raised:?}");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    async fn fails(&mut self) -> String {
        match self.until("failed").await {
            HostValue::Str(why) => why,
            other => panic!("{other:?}"),
        }
    }

    fn event(&mut self, event: &Event) -> Handled {
        self.view
            .on_event(event, self.layout, &mut EventCtx::default())
    }
}

/// The end an app has.
struct App(UnixStream);

impl App {
    async fn says(&mut self, said: &ToHost) {
        let mut bytes = Vec::new();
        said.write(&mut bytes);
        soon("room", self.0.write_all(&bytes)).await.unwrap();
    }

    async fn hears(&mut self) -> ToGuest {
        let mut head = [0; 4];
        soon("a word", self.0.read_exact(&mut head)).await.unwrap();
        let mut message = vec![0; length(head).unwrap()];
        soon("it all", self.0.read_exact(&mut message))
            .await
            .unwrap();
        ToGuest::read(&message).unwrap()
    }
}

/// A drawing with one box, at `x`.
fn drawing(writer: &mut Writer, x: f32) -> ToHost {
    let mut frame = RenderFrame::new();
    frame.push_instance(BoxInstance {
        rect: [x, 5.0, 30.0, 10.0],
        ..BoxInstance::default()
    });
    ToHost::Scene(writer.write(&frame).to_vec())
}

fn event(kind: EventKind) -> Event {
    let of = InputEvent::default();
    Event {
        kind,
        local: (7.0, 9.0),
        delta: of.delta,
        payload: None,
        modifiers: of.mods,
        button: of.button,
        pointer: of.pointer,
        clicks: 1,
        phase: of.gesture().0,
        precise: false,
        physical: of.physical,
        repeat: false,
    }
}

/// A project with the script `app`.
fn project(name: &str, script: &str) -> Scratch {
    let dir = Scratch::new(&format!("guest-{name}"));
    let path = dir.file("app", &format!("#!/bin/sh\n{script}\n"));
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    dir
}

#[tokio::test]
async fn what_an_app_draws_is_drawn_in_its_box() {
    let (mut shown, mut app) = Shown::of_test();
    app.says(&ToHost::Hello(VERSION)).await;
    app.says(&ToHost::Title("Notes".into())).await;
    let mut writer = Writer::new();
    app.says(&drawing(&mut writer, 3.0)).await;

    assert_eq!(shown.until("title").await, HostValue::Str("Notes".into()));
    assert_eq!(app.hears().await, ToGuest::Size(400.0, 200.0, 1.0));
    let look = ToGuest::Look {
        dark: true,
        still: false,
    };
    assert_eq!(app.hears().await, look);
    while !shown.view.guest.has_drawn() {
        shown.draw();
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    assert_eq!(app.hears().await, ToGuest::Taken);
    let [drawn] = shown.frame.instances() else {
        panic!("one box");
    };
    let corner = [drawn.transform.translate, [drawn.rect[0], drawn.rect[1]]];
    assert_eq!(corner, [[10.0, 20.0], [3.0, 5.0]]);

    // It stays as it was when the app is over.
    drop(app);
    assert_eq!(shown.until("ended").await, HostValue::Int(0));
    shown.draw();
    assert_eq!(shown.frame.instances().len(), 1);
}

#[tokio::test]
async fn an_app_is_told_what_happens_over_it() {
    let (mut shown, mut app) = Shown::of_test();
    app.says(&ToHost::Hello(VERSION)).await;
    shown.draw();
    app.hears().await;
    app.hears().await;

    shown.focused = true;
    shown.draw();
    let ToGuest::Input(said) = app.hears().await else {
        panic!("not an event");
    };
    assert_eq!(said.kind, EventKind::WindowFocus);

    assert_eq!(shown.event(&event(EventKind::PointerDown)), Handled::Yes);
    let ToGuest::Input(said) = app.hears().await else {
        panic!("not an event");
    };
    assert_eq!((said.kind, said.pos), (EventKind::PointerDown, (7.0, 9.0)));

    // The keys of the desktop are not the app's.
    let mut key = event(EventKind::KeyDown);
    key.modifiers.meta = true;
    if byard_core::keyboard::is_mac() {
        // Command belongs to the app on macOS.
        assert_eq!(shown.event(&key), Handled::Yes);
        let ToGuest::Input(input) = app.hears().await else {
            panic!("not a key")
        };
        assert_eq!(input.kind, EventKind::KeyDown);
        assert!(input.mods.meta);
    } else {
        assert_eq!(shown.event(&key), Handled::No);
    }

    shown.view.on_visibility(false);
    shown.view.on_visibility(false);
    shown.view.on_visibility(true);
    assert_eq!(app.hears().await, ToGuest::Shown(false));
    assert_eq!(app.hears().await, ToGuest::Shown(true));
}

#[tokio::test]
async fn the_clipboard_is_the_one_around_it() {
    let (mut shown, mut app) = Shown::of_test();
    app.says(&ToHost::Hello(VERSION)).await;
    app.says(&ToHost::Copy("milk".into())).await;
    app.says(&ToHost::Title("copied".into())).await;
    shown.until("title").await;
    let there = shown.view.clipboard.borrow_mut().read_text();
    assert_eq!(there.as_deref(), Some("milk"));

    app.says(&ToHost::Paste).await;
    app.says(&ToHost::Title("pasted".into())).await;
    shown.until("title").await;
    app.hears().await;
    app.hears().await;
    assert_eq!(app.hears().await, ToGuest::Pasted(Some("milk".into())));
}

#[tokio::test]
async fn one_that_does_not_speak_as_an_app_is_let_go() {
    let (mut shown, mut app) = Shown::of_test();
    app.says(&ToHost::Paste).await;
    assert!(shown.fails().await.contains("no app"));
    assert!(shown.view.live.is_none());

    let mut app = shown.start_test();
    app.says(&ToHost::Hello(VERSION + 1)).await;
    assert!(shown.fails().await.contains("another version"));

    let mut app = shown.start_test();
    app.says(&ToHost::Hello(VERSION)).await;
    app.says(&ToHost::Scene(vec![250, 1, 2])).await;
    assert!(shown.fails().await.contains("no app does"));

    // Two drawings where one may be.
    let mut app = shown.start_test();
    app.says(&ToHost::Hello(VERSION)).await;
    let mut writer = Writer::new();
    app.says(&drawing(&mut writer, 1.0)).await;
    app.says(&drawing(&mut writer, 2.0)).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(shown.fails().await.contains("its turn"));
}

#[tokio::test]
async fn one_that_does_not_listen_is_not_told_where_the_pointer_goes() {
    let (shown, _app) = Shown::of_test();
    let live = shown.view.live.as_ref().unwrap();
    live.unheard.store(1 << 20, Ordering::Relaxed);
    let before = live.unheard.load(Ordering::Relaxed);
    let of = |kind| InputEvent {
        kind,
        ..InputEvent::default()
    };
    live.pass(of(EventKind::PointerMove));
    assert_eq!(live.unheard.load(Ordering::Relaxed), before);
    live.pass(of(EventKind::PointerUp));
    assert!(live.unheard.load(Ordering::Relaxed) > before);
}

#[tokio::test]
async fn an_app_that_ends_says_how_and_runs_again_when_asked() {
    let dir = project("again", "echo \"$1\" >> \"$0.ran\"; exit 3");
    let mut shown = Shown::new(&dir.0, &[], "app");
    // It did not speak, and ended by itself.
    assert_eq!(shown.until("ended").await, HostValue::Int(3));
    shown.draw();
    assert_eq!(shown.raised.len(), 0);
    shown.view.restart();
    assert_eq!(shown.until("ended").await, HostValue::Int(3));
    let ran = std::fs::read_to_string(dir.0.join("app.ran")).unwrap();
    assert_eq!(ran, "--byard-inside\n--byard-inside\n");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn one_that_stays_is_ended_with_its_element() {
    let dir = project(
        "stays",
        "trap '' TERM HUP; echo $$ > \"$0.pid\"; while :; do sleep 1; done",
    );
    let mut shown = Shown::new(&dir.0, &[], "app");
    let file = dir.0.join("app.pid");
    let end = tokio::time::Instant::now() + LIMIT;
    let pid = loop {
        shown.draw();
        let said = std::fs::read_to_string(&file).unwrap_or_default();
        if said.ends_with('\n') {
            break said;
        }
        assert!(tokio::time::Instant::now() < end, "it did not start");
        tokio::time::sleep(Duration::from_millis(5)).await;
    };
    let there = Path::new("/proc").join(pid.trim());
    assert!(there.exists());
    drop(shown);
    while there.exists() {
        assert!(tokio::time::Instant::now() < end, "it is still there");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn an_app_from_elsewhere_has_to_be_in_the_list() {
    let elsewhere = project("elsewhere", "exit 0");
    let own = project("own", "exit 0");
    let src = elsewhere.0.join("app");
    let src = src.to_string_lossy();
    let mut shown = Shown::new(&own.0, &[], &src);
    assert!(shown.fails().await.contains("does not allow"));

    let mut shown = Shown::new(&own.0, &[&src], &src);
    assert_eq!(shown.until("ended").await, HostValue::Int(0));

    let mut shown = Shown::new(&own.0, &[], "nowhere");
    assert!(shown.fails().await.contains("there is no app"));
}
