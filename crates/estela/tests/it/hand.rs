//! The window with a hand on it and no graphics card: the program through the
//! interpreter with its real controller, pressed where a person would press.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use byard_compiler::interp::eval::{Interpreter, RenderNode};
use byard_core::bridge::Dispatcher;
use byard_core::frame::{Rect, RenderFrame};
use byard_core::platform::{DropData, EventKind, InputEvent, InputPayload};
use byard_core::relay::Relay;
use byard_core::render::OwnedTextureSource;
use byard_core::{KeyModifiers, SurfaceId};
use estela::studio::Inner;
use estela::{Estela, Parts};
use kurbo::Point;

/// The window's size.
const SIZE: (f32, f32) = (1440.0, 860.0);

/// How long an answer may take on a busy machine.
const PATIENCE: Duration = Duration::from_secs(20);

pub struct Hand {
    pub parts: Parts,
    interp: Interpreter,
    tree: Vec<RenderNode>,
    frame: RenderFrame,
    spare: RenderFrame,
    relay: Relay,
    now: u32,
    /// The size of each picture its views sent to the GPU.
    pub uploads: Vec<(u32, u32)>,
    /// How many of their textures they gave back.
    pub released: usize,
}

fn register() {
    use byard_core::render::registry::register;
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        register::<estela::aurora::Aurora>();
        register::<estela::sheet::Easel>();
        register::<estela::sheet::Thumb>();
        register::<estela::layers::LayerPress>();
    });
}

impl Hand {
    /// On the window over `parts`.
    pub fn on(parts: Parts) -> Self {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let manifest = byard_project::manifest::Manifest::discover(Some(dir)).unwrap();
        let (program, _) = byard_project::deps::resolve_project(&manifest).unwrap();
        let told: Vec<_> = program
            .errors
            .iter()
            .filter(|e| !manifest.allows(e))
            .collect();
        assert!(told.is_empty(), "{told:?}");

        register();
        let relay = Relay::new().unwrap();
        let mut registry = byard_core::cap::default_registry(estela::APP_ID);
        registry.insert(Arc::new(Estela::new(
            Arc::clone(&parts.studio),
            Arc::clone(&parts.workshop),
            Arc::clone(&parts.shelf),
            Box::new(byard_core::clipboard::MemoryClipboard::new()),
        )));
        let mut shared = byard_core::render::Shared::new();
        shared.insert(Arc::clone(&parts.studio));
        shared.insert(Arc::clone(&parts.workshop));

        let mut interp = Interpreter::new();
        interp.set_native_shared(shared);
        interp.set_asset_root(&manifest.project_root);
        interp.set_theme(manifest.theme);
        interp.set_system_dark(true);
        interp.set_dispatcher(Dispatcher::new(
            registry,
            relay.io_handle(),
            relay.io_result_sender(),
        ));
        interp.enable_surfaces();
        interp.load_views(&program.views);
        let known: Vec<&str> = program.views.iter().map(|v| v.name.as_str()).collect();
        let root = byard_compiler::parser::ast::root_view(&program.views).unwrap();
        let tree = interp.lower_view(root, &known);
        assert!(interp.errors().is_empty(), "{:?}", interp.errors());
        let mut hand = Self {
            parts,
            interp,
            tree,
            frame: RenderFrame::new(),
            spare: RenderFrame::new(),
            relay,
            now: 0,
            uploads: Vec::new(),
            released: 0,
        };
        hand.step(&[]);
        hand.rest();
        hand
    }

    fn window(&self) -> SurfaceId {
        let open = self.interp.surface_ids();
        open.last().copied().unwrap_or(SurfaceId::MAIN)
    }

    fn draw(&mut self, access: bool) {
        for fresh in [true, false] {
            let id = self.window();
            if !fresh && self.interp.surface_size(id) == Some(SIZE) {
                break;
            }
            self.interp.set_surface_size(id, SIZE);
            self.interp.request_surface_paint(id);
            let mut drawn = Vec::new();
            let spare = &mut self.spare;
            self.interp.render_surfaces(
                &self.tree,
                &mut || {
                    let mut frame = std::mem::take(spare);
                    frame.clear();
                    frame.set_access_wanted(access);
                    frame
                },
                &mut drawn,
            );
            drop(self.interp.take_surface_changes());
            let id = self.window();
            for (surface, frame) in drawn {
                for request in frame.native_textures() {
                    match request.source {
                        OwnedTextureSource::Write { rect, .. } => {
                            self.uploads.push((rect.2, rect.3));
                        }
                        OwnedTextureSource::Release { .. } => self.released += 1,
                        _ => {}
                    }
                }
                self.spare = if surface == id {
                    std::mem::replace(&mut self.frame, frame)
                } else {
                    frame
                };
            }
        }
    }

    /// One frame with `events` in it.
    pub fn step(&mut self, events: &[InputEvent]) {
        self.interp.set_now_ms(self.now);
        self.interp.dispatch_events(events);
        self.interp.tick();
        self.draw(false);
        self.now += 16;
        let faults = self.interp.take_faults();
        assert!(faults.is_empty(), "faults: {faults:?}");
    }

    fn answers(&mut self) -> bool {
        let mut results = Vec::new();
        while let Some(result) = self.relay.try_recv_io_result() {
            results.push(result);
        }
        let any = !results.is_empty();
        if any {
            let _ = self.interp.apply_io_results(results);
        }
        any
    }

    /// Goes on until every call is answered and nothing new has come for a while. A
    /// motion that plays has no end of news, so there it is only for a while.
    pub fn rest(&mut self) {
        let started = Instant::now();
        let mut quiet = Instant::now();
        let mut slowest = Duration::ZERO;
        loop {
            let plays = self.look(|i| i.playing.is_some());
            if (self.answers() && !plays) || self.interp.outstanding_replies() > 0 {
                quiet = Instant::now();
            }
            let frame = Instant::now();
            self.step(&[]);
            // A computer with much to do is given longer, and less than a caret takes
            // to blink, which is news too.
            slowest = slowest.max(frame.elapsed());
            if quiet.elapsed()
                > (slowest * 8).clamp(Duration::from_millis(60), Duration::from_millis(400))
            {
                return;
            }
            assert!(started.elapsed() < PATIENCE, "it never rests");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Goes on until `done`, which another thread or the disk takes a while to do.
    pub fn until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        let started = Instant::now();
        while !done(self) {
            assert!(started.elapsed() < PATIENCE, "never: {what}");
            std::thread::sleep(Duration::from_millis(5));
            self.answers();
            self.step(&[]);
        }
    }

    fn pointer(
        &self,
        kind: EventKind,
        (x, y): (f32, f32),
        clicks: u32,
        mods: KeyModifiers,
    ) -> InputEvent {
        InputEvent {
            surface: self.window(),
            kind,
            pos: (x, y),
            time_ms: u64::from(self.now),
            clicks: clicks.try_into().unwrap(),
            mods,
            ..InputEvent::default()
        }
    }

    /// Lets go of the file at `path` over the middle of the window.
    pub fn drop_file(&mut self, path: &std::path::Path) {
        let middle = (SIZE.0 / 2.0, SIZE.1 / 2.0);
        for kind in [EventKind::DragOver, EventKind::Drop] {
            let mut event = self.pointer(kind, middle, 0, KeyModifiers::default());
            event.payload = Some(InputPayload::Drop(DropData {
                files: vec![path.display().to_string()],
                ..DropData::default()
            }));
            self.step(&[event]);
        }
        self.rest();
    }

    /// Presses at `at` with `held` down, `mod+shift` or nothing.
    pub fn press(&mut self, at: (f32, f32), held: &str) {
        let mods = mods(held);
        let down = self.pointer(EventKind::PointerDown, at, 1, mods);
        self.step(&[down]);
        let up = self.pointer(EventKind::PointerUp, at, 1, mods);
        self.step(&[up]);
        self.rest();
    }

    /// Presses twice at `at`, quickly.
    pub fn double(&mut self, at: (f32, f32)) {
        for clicks in [1, 2] {
            for kind in [EventKind::PointerDown, EventKind::PointerUp] {
                let event = self.pointer(kind, at, clicks, KeyModifiers::default());
                self.step(&[event]);
            }
        }
        self.rest();
    }

    /// Drags from `from` to `to`, with `held` down.
    pub fn drag(&mut self, from: (f32, f32), to: (f32, f32), held: &str) {
        let mods = mods(held);
        let down = self.pointer(EventKind::PointerDown, from, 1, mods);
        self.step(&[down]);
        for i in 1..=8_u8 {
            let k = f32::from(i) / 8.0;
            let at = (from.0 + (to.0 - from.0) * k, from.1 + (to.1 - from.1) * k);
            let event = self.pointer(EventKind::PointerMove, at, 1, mods);
            self.step(&[event]);
        }
        let up = self.pointer(EventKind::PointerUp, to, 1, mods);
        self.step(&[up]);
        self.rest();
    }

    /// Presses the keys `chord`, as `mod+z`.
    pub fn key(&mut self, chord: &str) {
        let surface = self.window();
        let time_ms = u64::from(self.now);
        let event = |kind| {
            let (mods, name) = KeyModifiers::parse_chord(chord).unwrap();
            InputEvent {
                surface,
                kind,
                payload: Some(InputPayload::Key(name)),
                time_ms,
                mods,
                ..InputEvent::default()
            }
        };
        self.step(&[event(EventKind::KeyDown), event(EventKind::KeyUp)]);
        self.rest();
    }

    /// Types `text` as a keyboard does: each letter is a key and a text.
    pub fn types(&mut self, text: &str) {
        for c in text.chars() {
            let event = |kind| InputEvent {
                surface: self.window(),
                kind,
                payload: Some(InputPayload::Key(c.to_string())),
                time_ms: u64::from(self.now),
                ..InputEvent::default()
            };
            let all = [
                event(EventKind::KeyDown),
                event(EventKind::TextInput),
                event(EventKind::KeyUp),
            ];
            self.step(&all);
        }
        self.rest();
    }

    /// Where every control named `name` is, in the order they are drawn.
    pub fn find(&mut self, name: &str) -> Vec<Rect> {
        self.interp.set_now_ms(self.now);
        self.interp.tick();
        self.draw(true);
        self.now += 16;
        let tree = self.frame.access().unwrap();
        let named = tree
            .nodes
            .iter()
            .filter(|n| n.name.as_deref() == Some(name));
        named.map(|n| n.bounds).collect()
    }

    /// The names of all there is.
    pub fn names(&mut self) -> Vec<&str> {
        let _ = self.find("");
        let tree = self.frame.access().unwrap();
        tree.nodes
            .iter()
            .filter_map(|n| n.name.as_deref())
            .collect()
    }

    /// The middle of the last control named `name`.
    pub fn place(&mut self, name: &str) -> (f32, f32) {
        let found = self.find(name);
        let Some(at) = found.last() else {
            panic!("no `{name}` in {:?}", self.names());
        };
        (at.x + at.width / 2.0, at.y + at.height / 2.0)
    }

    /// Presses the control named `name`.
    pub fn tap(&mut self, name: &str) {
        let at = self.place(name);
        self.press(at, "");
    }

    /// Where the point (x, y) of the board is in the window.
    pub fn on_board(&mut self, x: f64, y: f64) -> (f32, f32) {
        let board = self.look(|i| format!("The board {}", i.session.board().unwrap().name));
        let sheet = self.find(&board)[0];
        let at = self.look(|i| i.camera.sheet(Point::new(x, y)));
        #[allow(clippy::cast_possible_truncation)]
        let at = (sheet.x + at.x as f32, sheet.y + at.y as f32);
        at
    }

    /// Drags on the board from one of its points to another.
    pub fn draw_on(&mut self, from: (f64, f64), to: (f64, f64), held: &str) {
        let (a, b) = (self.on_board(from.0, from.1), self.on_board(to.0, to.1));
        self.drag(a, b, held);
    }

    /// Presses a point of the board.
    pub fn press_on(&mut self, x: f64, y: f64, held: &str) {
        let at = self.on_board(x, y);
        self.press(at, held);
    }

    /// Reads the state.
    pub fn look<T>(&self, read: impl FnOnce(&Inner) -> T) -> T {
        read(&self.parts.studio.lock())
    }
}

fn mods(held: &str) -> KeyModifiers {
    if held.is_empty() {
        return KeyModifiers::default();
    }
    KeyModifiers::parse_chord(&format!("{held}+a")).unwrap().0
}
