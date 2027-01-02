use std::time::Duration;

use byard_core::frame::RenderFrame;
use byard_core::relay::{WakeHub, WakeSlot};
use byard_core::render::{NativeHost, NativeViewId, Shared};

use super::*;
use crate::testing::LIMIT;

/// A terminal in a box of 400 by 200, drawn by hand.
struct Shown {
    view: TerminalView,
    frame: RenderFrame,
    layout: Layout,
    focused: bool,
    raised: Vec<(&'static str, HostValue)>,
    _slot: Arc<WakeSlot>,
}

impl Shown {
    fn new(allow: &[&str], command: &[&str]) -> Self {
        let hub = Arc::new(WakeHub::standalone());
        let slot = Arc::new(WakeSlot::new());
        let wake = hub.wake_for(&slot);
        let entries: Vec<String> = allow.iter().map(|word| String::from(*word)).collect();
        let mut shared = Shared::new();
        shared.insert(Arc::new(Allowed {
            programs: Programs::new(&entries, std::path::Path::new("/")),
            project: "/".into(),
        }));
        let pool = Handle::current();
        let clipboard = SharedClipboard::default();
        let mut view = TerminalView {
            command: command.iter().map(|word| String::from(*word)).collect(),
            cwd: String::from("/"),
            ..TerminalView::default()
        };
        view.attach(&AttachCtx::with_shared(&wake, &shared).on(&clipboard, Some(&pool)));
        Self {
            view,
            frame: RenderFrame::new(),
            layout: Layout::new([10.0, 20.0, 400.0, 200.0]),
            focused: true,
            raised: Vec::new(),
            _slot: slot,
        }
    }

    /// `sh -c script`.
    fn script(script: &str) -> Self {
        Self::new(&["sh"], &["sh", "-c", script])
    }

    fn draw(&mut self) {
        self.frame.clear();
        let host = NativeHost {
            focused: self.focused,
            ..NativeHost::default()
        };
        let id = NativeViewId::new(0);
        let drawn = self
            .frame
            .render_native_in(id, &mut self.view, self.layout, host);
        let raised = drawn.raised.into_iter().map(|r| (r.event, r.value));
        self.raised.extend(raised);
    }

    /// The letters that are drawn, by their lines.
    fn lines(&self) -> Vec<String> {
        let mut lines: Vec<(f32, String)> = Vec::new();
        for run in self.frame.texts() {
            match lines.iter_mut().find(|(y, _)| (*y - run.y).abs() < 0.5) {
                Some((_, line)) => *line = format!("{line}|{}", run.text),
                None => lines.push((run.y, String::from(run.text.as_str()))),
            }
        }
        lines.sort_by(|a, b| a.0.total_cmp(&b.0));
        lines.into_iter().map(|(_, line)| line).collect()
    }

    /// Draws until `test` holds of it.
    async fn until(&mut self, what: &str, test: impl Fn(&Self) -> bool) {
        let end = tokio::time::Instant::now() + LIMIT;
        loop {
            self.draw();
            if test(self) {
                return;
            }
            assert!(
                tokio::time::Instant::now() < end,
                "{what}: {:?} {:?}",
                self.lines(),
                self.raised
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    async fn says(&mut self, text: &str) {
        self.until(text, |s| s.lines().iter().any(|line| line.contains(text)))
            .await;
    }

    async fn ends(&mut self, code: i64) {
        self.until("it ends", |s| {
            s.raised.contains(&("exited", HostValue::Int(code)))
        })
        .await;
    }

    fn event(&mut self, event: &Event) -> Handled {
        let layout = self.layout;
        self.view.on_event(event, layout, &mut EventCtx::new())
    }

    fn key(&mut self, name: &str, mods: KeyModifiers) {
        let event = Event {
            payload: Some(InputPayload::Key(String::from(name))),
            modifiers: mods,
            ..event(EventKind::KeyDown, (0.0, 0.0))
        };
        assert_eq!(self.event(&event), Handled::Yes);
    }

    fn types(&mut self, text: &str) {
        for letter in text.chars() {
            self.key(&letter.to_string(), KeyModifiers::default());
            let typed = Event {
                payload: Some(InputPayload::Key(letter.to_string())),
                ..event(EventKind::TextInput, (0.0, 0.0))
            };
            assert_eq!(self.event(&typed), Handled::Yes);
        }
    }

    /// The middle of the cell in `column` and `line`.
    fn at(&self, column: u16, line: u16) -> (f32, f32) {
        let (width, height) = self.view.shown.cell;
        (
            (f32::from(column) + 0.4) * width,
            (f32::from(line) + 0.5) * height,
        )
    }
}

fn event(kind: EventKind, local: (f32, f32)) -> Event {
    Event {
        kind,
        local,
        delta: (0.0, 0.0),
        payload: None,
        modifiers: KeyModifiers::default(),
        button: Some(PointerButton::Left),
        pointer: byard_core::platform::PointerId::default(),
        clicks: 1,
        phase: byard_core::GesturePhase::default(),
        precise: false,
        physical: byard_core::platform::PhysicalKey::default(),
        repeat: false,
    }
}

const CTRL: KeyModifiers = KeyModifiers {
    shift: false,
    ctrl: true,
    alt: false,
    meta: false,
};

#[tokio::test(flavor = "multi_thread")]
async fn a_program_has_a_terminal_of_the_size_of_the_element() {
    let mut shown = Shown::script("stty size; tty >/dev/null && echo yes; echo $TERM; read x");
    shown.draw();
    let size = shown.view.shown;
    assert_eq!(size.columns, 47, "a letter is guessed to be 8.4 wide here");
    shown
        .says(&format!("{} {}", size.lines, size.columns))
        .await;
    shown.says("yes").await;
    shown.says("xterm-256color").await;

    shown.layout = Layout::new([0.0, 0.0, 200.0, 100.0]);
    shown.view.command[2] =
        String::from("trap 'stty size' WINCH; echo on; while :; do sleep 0.01; done");
    shown.says("on").await;
    shown.layout = Layout::new([0.0, 0.0, 300.0, 100.0]);
    shown.draw();
    let size = shown.view.shown;
    shown
        .says(&format!("{} {}", size.lines, size.columns))
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_is_typed_reaches_it_and_its_end_is_told() {
    let mut shown = Shown::script("stty -echo; read name; echo \"hi $name\"; cat; exit 3");
    shown.draw();
    shown.types("ana");
    shown.key("Enter", KeyModifiers::default());
    shown.says("hi ana").await;
    shown.key("d", CTRL);
    shown.ends(3).await;
    assert_eq!(
        shown.lines().last().map(String::as_str),
        Some("hi ana"),
        "what it said stays"
    );

    shown.view.restart();
    shown.raised.clear();
    shown.draw();
    shown.types("eva");
    shown.key("Enter", KeyModifiers::default());
    shown.says("hi eva").await;
    shown.key("c", CTRL);
    shown.ends(130).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_what_the_manifest_allows_runs() {
    let mut shown = Shown::new(&["sh"], &["env"]);
    shown.ends(126).await;
    shown.says("[desktop.processes] allow").await;
    let mut shown = Shown::new(&["*"], &["no-such-program"]);
    shown.ends(127).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn letters_keep_to_their_cells() {
    let script = r"printf 'a\033[31mb\033[0mc  d\033[1me\033[0m\n'; printf '\342\224\200x\344\270\255y\n'; printf '\033[7mz\033[0m\033[4mu\033[0m'; read x";
    let mut shown = Shown::script(script);
    // Use the project-font path. A system monospace can have only one weight.
    shown.view.font = "ByardTerminalFixture".into();
    shown.says("u").await;
    let cell = shown.view.shown.cell;
    let placed: Vec<(u32, u32, &str, u16)> = shown
        .frame
        .texts()
        .iter()
        .map(|t| {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let count = |at: f32, one: f32| (at / one).round() as u32;
            (
                count(t.x - 10.0, cell.0),
                count(t.y - 20.0, cell.1),
                t.text.as_str(),
                t.weight,
            )
        })
        .collect();
    let of = |line: u32| -> Vec<(u32, &str, u16)> {
        placed
            .iter()
            .filter(|p| p.1 == line)
            .map(|p| (p.0, p.2, p.3))
            .collect()
    };
    // What is of one colour is one run, over what is not.
    assert_eq!(of(0), [(0, "a c  d", 400), (1, "b", 400), (6, "e", 700)]);
    // The line is boxes, and a letter two cells wide goes alone.
    assert_eq!(of(1), [(1, "x  y", 400), (2, "中", 400)]);
    assert_eq!(of(2), [(0, "z", 400), (1, "u", 400)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_pointer_selects_and_copies() {
    let mut shown = Shown::script("echo one two; echo three; read x");
    shown.says("three").await;
    let (from, to) = (shown.at(4, 0), shown.at(2, 1));
    shown.event(&event(EventKind::PointerDown, from));
    shown.event(&event(EventKind::PointerMove, to));
    shown.event(&event(EventKind::PointerUp, to));
    assert!(shown.view.copy());
    let copied = shown.view.clipboard.borrow_mut().read_text();
    assert_eq!(copied.as_deref(), Some("two\nth"));

    let twice = Event {
        clicks: 2,
        ..event(EventKind::PointerDown, shown.at(1, 1))
    };
    shown.event(&twice);
    shown.event(&event(EventKind::PointerUp, twice.local));
    assert!(shown.view.copy());
    let copied = shown.view.clipboard.borrow_mut().read_text();
    assert_eq!(copied.as_deref(), Some("three"), "a word");

    shown.event(&event(EventKind::PointerDown, from));
    shown.event(&event(EventKind::PointerUp, from));
    assert!(!shown.view.copy(), "a press alone selects nothing");
}

#[tokio::test(flavor = "multi_thread")]
async fn what_went_by_can_be_gone_back_to() {
    let mut shown = Shown::script("seq 1 100; read x");
    shown.says("100").await;
    let wheel = Event {
        delta: (0.0, 40.0),
        button: None,
        ..event(EventKind::Wheel, (5.0, 5.0))
    };
    shown.event(&wheel);
    shown.draw();
    assert_eq!(shown.lines()[0], "1");
    shown.types("k");
    shown.draw();
    assert_ne!(shown.lines()[0], "1", "typing goes back to where it types");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_program_that_follows_the_pointer_is_told_of_it() {
    let script = r"printf '\033[?1000h\033[?1006h'; stty raw -echo; echo ready; head -c 9 | od -An -tx1 | tr -d ' '; read x";
    let mut shown = Shown::script(script);
    shown.says("ready").await;
    let at = shown.at(2, 1);
    shown.event(&event(EventKind::PointerDown, at));
    shown.says("1b5b3c303b333b324d").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn it_ends_with_the_element() {
    let mut shown = Shown::script("trap '' HUP; sleep 60 & echo $$; wait; sleep 60");
    shown
        .until("a number", |s| {
            s.lines().iter().any(|line| line.parse::<i32>().is_ok())
        })
        .await;
    let pid = shown.lines()[0].parse::<i32>().unwrap();
    let pid = rustix::process::Pid::from_raw(pid).unwrap();
    drop(shown);
    let end = tokio::time::Instant::now() + LIMIT;
    while rustix::process::test_kill_process(pid).is_ok() {
        assert!(tokio::time::Instant::now() < end, "it is still there");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_flood_does_not_keep_the_keys_waiting() {
    let mut shown = Shown::new(&["yes"], &["yes"]);
    shown.says("y").await;
    shown.key("c", CTRL);
    shown.ends(130).await;
}

#[tokio::test(flavor = "multi_thread")]
#[allow(unsafe_code)]
async fn a_key_that_interrupts_does_where_the_app_was_told_to_ignore_it() {
    // SAFETY: neither of the two that are set runs any code.
    let before = unsafe { libc::signal(libc::SIGINT, libc::SIG_IGN) };
    let mut shown = Shown::script("echo ready; cat");
    shown.says("ready").await;
    shown.key("c", CTRL);
    shown.ends(130).await;
    // SAFETY: as above. It is what it had.
    unsafe { libc::signal(libc::SIGINT, before) };
}

#[tokio::test(flavor = "multi_thread")]
async fn a_title_a_bell_and_a_copy_are_told() {
    let script = r"stty raw -echo; printf '\033]2;editing\007\007\033]52;c;aGk=\007'; printf '\033]11;?\033\\'; head -c 8 | od -An -tx1 | tr -d ' '; read x";
    let mut shown = Shown::script(script);
    shown.view.background = 0x10_20_30;
    shown.until("both", |s| s.raised.len() == 2).await;
    let title = HostValue::Str(String::from("editing"));
    assert_eq!(shown.raised, [("title", title), ("bell", HostValue::Unit)]);
    let copied = shown.view.clipboard.borrow_mut().read_text();
    assert_eq!(copied.as_deref(), Some("hi"));
    shown.says("1b5d31313b726762").await;
}
