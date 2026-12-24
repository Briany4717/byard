//! The web shell's own budgets (RFC-0046, RFC-0069 section 12): an idle shell
//! does not wake its logic thread, its Byard half stays small with one tab
//! open, and a sleeping tab releases its page.
//!
//! The ceilings live under `[web_shell]` in `ci/budgets.toml`, and every run
//! prints what it measured next to them (`--nocapture` shows it). A ceiling
//! is lowered freely and raised only by a change that says why.
//!
//! The RSS returned by a sleeping tab's *web content process* is the one
//! budget that cannot be measured here: this machine links no web engine and
//! is not macOS. What is measured is the part the shell owns: the page view is
//! hidden when its tab sleeps and placed again when it wakes, and the tab's
//! address, title and history stay in Byard's state throughout.

use std::path::Path;
use std::time::{Duration, Instant};

use byard_compiler::interp::eval::{Interpreter, RenderNode};
use byard_core::frame::RenderFrame;
use byard_core::platform::{EventKind, InputEvent};
use byard_core::relay::Relay;

const W: f32 = 1280.0;
const H: f32 = 720.0;

/// One integer of `ci/budgets.toml`.
fn ceiling(section: &str, key: &str) -> u64 {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ci/budgets.toml");
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
    let budgets: toml::Table = text
        .parse()
        .unwrap_or_else(|e| panic!("{} is not valid TOML: {e}", path.display()));
    budgets
        .get(section)
        .and_then(|s| s.get(key))
        .and_then(toml::Value::as_integer)
        .and_then(|n| u64::try_from(n).ok())
        .unwrap_or_else(|| panic!("{} has no `{key}` under [{section}]", path.display()))
}

/// This process's resident set in bytes, where the OS says it.
fn rss_bytes() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|l| l.starts_with("VmRSS:"))?;
    let kb: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kb * 1024)
}

/// A running program with its window's tree, driven as the logic thread
/// would: the project as this directory has it, the interpreter, and the
/// relay the platform half would talk to.
struct Shell {
    interp: Interpreter,
    tree: Vec<RenderNode>,
    relay: Relay,
    changes: byard_core::relay::PlatformChangeSender,
    store_dir: std::path::PathBuf,
    now: u32,
}

impl Drop for Shell {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.store_dir);
    }
}

impl Shell {
    fn start() -> Self {
        // The app's own element, registered as the app registers it.
        assert!(
            byard_core::render::platform::register::<byard_webview::WebView>(),
            "WebView was registered already in this process"
        );
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let manifest = byard_project::manifest::Manifest::discover(Some(dir))
            .expect("this directory is a Byard project");
        let (program, _) =
            byard_project::deps::resolve_project(&manifest).expect("the project resolves");
        assert!(program.errors.is_empty(), "{:?}", program.errors);

        let store_dir =
            std::env::temp_dir().join(format!("web-shell-budget-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&store_dir);
        std::fs::create_dir_all(&store_dir).expect("temp store dir");

        let relay = Relay::new().expect("a relay");
        let mut registry = byard_core::bridge::ControllerRegistry::new();
        registry.insert(std::sync::Arc::new(byard_core::cap::Store::at(
            store_dir.join("store.json"),
        )));
        let dispatcher = byard_core::bridge::Dispatcher::new(
            registry,
            relay.io_handle(),
            relay.io_result_sender(),
        );
        let mut interp = Interpreter::new();
        interp.set_theme(manifest.theme);
        interp.set_dispatcher(dispatcher);
        interp.load_views(&program.views);
        let changes = byard_core::relay::PlatformChangeSender::new();
        let (input, _input_rx) = crossbeam_channel::unbounded();
        interp.set_platform_channels(changes.clone(), byard_core::relay::InputSender::new(input));
        let known: Vec<&str> = program.views.iter().map(|v| v.name.as_str()).collect();
        let root = byard_compiler::parser::ast::root_view(&program.views).expect("a root view");
        let tree = interp.lower_view(root, &known);
        assert!(interp.errors().is_empty(), "{:?}", interp.errors());
        let mut shell = Self {
            interp,
            tree,
            relay,
            changes,
            store_dir,
            now: 0,
        };
        shell.step(&[]);
        shell
    }

    /// One frame: the events, a tick, a full render.
    fn step(&mut self, events: &[InputEvent]) -> RenderFrame {
        self.interp.set_now_ms(self.now);
        self.interp.dispatch_events(events);
        self.interp.tick();
        let mut io = Vec::new();
        while let Some(result) = self.relay.try_recv_io_result() {
            io.push(result);
        }
        if !io.is_empty() {
            let _ = self.interp.apply_io_results(io);
            self.interp.tick();
        }
        let mut frame = RenderFrame::new();
        self.interp.render(&self.tree, &mut frame, W, H);
        self.now += 16;
        frame
    }

    /// One press and release at a point of the window, and the frame it drew.
    fn tap(&mut self, pos: (f32, f32)) -> RenderFrame {
        let at = |kind, t| InputEvent {
            kind,
            pos,
            time_ms: t,
            ..InputEvent::default()
        };
        let t = u64::from(self.now);
        self.step(&[
            at(EventKind::PointerDown, t),
            at(EventKind::PointerUp, t + 8),
        ])
    }

    /// Taps the centre of the first text containing `needle`, as a person
    /// taps what they read, and gives the frame the tap drew.
    fn tap_text(&mut self, needle: &str) -> RenderFrame {
        let frame = self.step(&[]);
        let line = frame
            .texts()
            .iter()
            .find(|t| t.text.contains(needle))
            .unwrap_or_else(|| {
                panic!(
                    "a text {needle}: {:?}",
                    frame.texts().iter().map(|t| &t.text).collect::<Vec<_>>()
                )
            });
        let at = (line.x + 2.0, line.y + line.font_size * 0.5);
        self.tap(at)
    }

    /// Presses the control a screen reader calls `name`, for one with no words.
    fn press(&mut self, name: &str) -> RenderFrame {
        let mut frame = RenderFrame::new();
        frame.set_access_wanted(true);
        self.interp.render(&self.tree, &mut frame, W, H);
        let at = frame
            .access()
            .and_then(|tree| tree.nodes.iter().find(|n| n.name.as_deref() == Some(name)))
            .unwrap_or_else(|| panic!("a control called {name}"))
            .bounds;
        self.tap((at.x + at.width / 2.0, at.y + at.height / 2.0))
    }

    /// Wakes the logic thread would get in `watch`, counting a frame it asks
    /// for itself as one: nothing in flight and nothing animating is 0.
    fn wakes_over(&mut self, watch: Duration) -> usize {
        let start = Instant::now();
        let mut wakes = 0;
        let mut next_frame = start;
        while start.elapsed() < watch {
            let (frame, view) = self.relay.take_wakes();
            if frame || view {
                wakes += 1;
                self.interp.on_wake(frame, view);
            }
            if self.interp.needs_another_frame() {
                wakes += 1;
                self.step(&[]);
                next_frame = Instant::now();
            } else if Instant::now() >= next_frame {
                // Time still passes for timers while nothing is in flight.
                self.now += 16;
                self.step(&[]);
                next_frame = Instant::now() + Duration::from_millis(16);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        wakes
    }
}

#[test]
fn an_idle_shell_keeps_its_budgets() {
    let mut shell = Shell::start();
    // Both starting tabs are settled: the first showing, the second asleep.
    let wakes = shell.wakes_over(Duration::from_secs(1));
    let limit = ceiling("web_shell", "idle_logic_wakes_per_second");
    eprintln!("web_shell idle logic wakes: {wakes} in 1 s, ceiling {limit}");
    assert!(
        u64::try_from(wakes).unwrap_or(u64::MAX) <= limit,
        "an idle Web Shell woke the logic thread {wakes} times in a second, over {limit}"
    );

    if let Some(rss) = rss_bytes() {
        let limit = ceiling("web_shell", "idle_rss_bytes");
        eprintln!("web_shell idle RSS: {rss} bytes, ceiling {limit}");
        assert!(
            rss <= limit,
            "an idle Web Shell kept {rss} bytes of RSS, over {limit}"
        );
    } else {
        eprintln!("web_shell idle RSS: not measured on this system");
    }

    // Sleep the showing tab: its page is hidden, and waking it places it
    // again. The address survives both, which is the point of keeping a
    // sleeping tab's state in Byard rather than in its engine.
    let _ = shell.changes.drain();
    shell.press("Menu");
    let slept = shell.tap_text("Sleep tab");
    let hidden = slept.placements().iter().filter(|p| !p.visible).count();
    let visible_after = slept.placements().iter().filter(|p| p.visible).count();
    let destroyed = shell
        .changes
        .drain()
        .iter()
        .filter(|c| matches!(c, byard_core::render::PlatformViewChange::Destroy { .. }))
        .count();
    let kept = slept
        .texts()
        .iter()
        .any(|t| t.text == "https://example.com/");
    let woken = shell.tap_text("example.com");
    let shown = woken.placements().iter().filter(|p| p.visible).count();

    let release: u64 = if visible_after == 0 && (destroyed > 0 || hidden > 0) {
        100
    } else {
        0
    };
    let limit = ceiling("web_shell", "hidden_tab_release_percent");
    eprintln!(
        "web_shell sleeping tab: {destroyed} destroyed, {hidden} hidden, {shown} shown again, \
         address kept: {kept}; {release}% released, ceiling {limit}%"
    );
    assert!(kept, "a sleeping tab lost its address");
    assert!(shown > 0, "waking the tab should show its page again");
    assert!(
        release >= limit,
        "sleeping the tab destroyed {destroyed} and hid {hidden} page placements"
    );
}
