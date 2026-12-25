//! The app, driven the way it runs: the project is read from this directory,
//! the program goes through the interpreter, `Http` answers from a local
//! server rather than the network, and taps land where a person would tap.

#![allow(dead_code)]

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::{Arc, Condvar, Mutex};

use byard_compiler::interp::eval::{Interpreter, RenderNode};
use byard_core::bridge::{ControllerRegistry, Dispatcher};
use byard_core::cap::Http;
use byard_core::frame::RenderFrame;
use byard_core::platform::{EventKind, InputEvent, InputPayload};
use byard_core::relay::Relay;

pub const W: f32 = 1280.0;
pub const H: f32 = 720.0;

/// A local server that answers each request from the first route whose key
/// its request line contains, and keeps the request lines it saw.
pub struct Server {
    port: u16,
    seen: Arc<Mutex<Vec<String>>>,
    /// Whether what was held back may go, and who waits for it.
    gate: Arc<(Mutex<bool>, Condvar)>,
}

/// A route: a substring of the request line, the status, and the body.
pub type Route = (&'static str, &'static str, &'static str);

impl Server {
    /// Answers every request with one response.
    pub fn serve(status: &'static str, body: &'static str) -> Self {
        Self::routes(vec![("", status, body)])
    }

    /// Answers each request from `routes`, by the first key its request line
    /// contains; anything unmatched is a 404.
    pub fn routes(routes: Vec<Route>) -> Self {
        Self::listen(routes, None, true)
    }

    /// Like [`Server::routes`], with the answer of the route `held` kept back
    /// until [`Server::let_go`], so a test can make one reply arrive after
    /// another. Each request is answered on its own thread.
    pub fn holding(held: &'static str, routes: Vec<Route>) -> Self {
        Self::listen(routes, Some(held), true)
    }

    /// Sends what [`Server::holding`] kept back.
    pub fn let_go(&self) {
        let (gone, tell) = &*self.gate;
        *gone.lock().unwrap() = true;
        tell.notify_all();
    }

    /// The memory runs include the server in their process RSS. Keep no
    /// request history across tours.
    pub fn unrecorded(routes: Vec<Route>) -> Self {
        Self::listen(routes, None, false)
    }

    fn listen(routes: Vec<Route>, kept: Option<&'static str>, record: bool) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().expect("addr").port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        let routes = Arc::new(routes);
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let shut = Arc::clone(&gate);
        std::thread::spawn(move || {
            while let Ok((mut stream, _)) = listener.accept() {
                let log = Arc::clone(&log);
                let routes = Arc::clone(&routes);
                let gate = Arc::clone(&shut);
                std::thread::spawn(move || {
                    let mut reader = BufReader::new(stream.try_clone().expect("clone"));
                    let mut line = String::new();
                    let mut request = String::new();
                    while reader.read_line(&mut line).unwrap_or(0) > 0 {
                        if request.is_empty() {
                            request = line.trim_end().to_string();
                        }
                        if line == "\r\n" {
                            break;
                        }
                        line.clear();
                    }
                    let (key, status, body) = routes
                        .iter()
                        .find(|(key, _, _)| request.contains(key))
                        .map_or(("", "404 Not Found", "{}"), |r| *r);
                    let tile_request = key.is_empty() && request.contains("/tiles/");
                    if record {
                        log.lock().unwrap().push(request);
                    }
                    if kept == Some(key) {
                        let (gone, told) = &*gate;
                        let waiting = told.wait_while(gone.lock().unwrap(), |gone| !*gone);
                        drop(waiting.unwrap());
                    }
                    // A map tile, unless a route of its own says otherwise:
                    // the map's controller asks this same server.
                    if tile_request {
                        let tile = tile_png();
                        let head = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\n\
                             Content-Length: {}\r\nConnection: close\r\n\r\n",
                            tile.len()
                        );
                        let _ = stream.write_all(head.as_bytes());
                        let _ = stream.write_all(tile);
                        let _ = stream.flush();
                        return;
                    }
                    let response = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\n\
                         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(response.as_bytes());
                    let _ = stream.flush();
                });
            }
        });
        Self { port, seen, gate }
    }

    pub fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    /// The request lines received so far, like `GET /v1/forecast?... HTTP/1.1`.
    pub fn requests(&self) -> Vec<String> {
        self.seen.lock().unwrap().clone()
    }

    /// Lets go of the request lines so far, for a test that counts memory:
    /// they are the harness's, and there are more with every tour of the app.
    pub fn forget_requests(&self) {
        drop(std::mem::take(&mut *self.seen.lock().unwrap()));
    }
}

/// One map tile, as the tile server would send it: a 256 by 256 PNG.
fn tile_png() -> &'static [u8] {
    static TILE: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    TILE.get_or_init(|| {
        let pixels = image::RgbaImage::from_pixel(256, 256, image::Rgba([200, 220, 240, 255]));
        let mut png = std::io::Cursor::new(Vec::new());
        pixels
            .write_to(&mut png, image::ImageFormat::Png)
            .expect("encode a tile");
        png.into_inner()
    })
}

/// One integer of `ci/budgets.toml`, the resource budgets (RFC-0046). A
/// missing file, section or key fails the test and says which: a budget that
/// is not read is not a budget.
pub fn ceiling(section: &str, key: &str) -> u64 {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ci/budgets.toml");
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("cannot read the budgets file {}: {e}", path.display()));
    let budgets: toml::Table = text
        .parse()
        .unwrap_or_else(|e| panic!("{} is not valid TOML: {e}", path.display()));
    budgets
        .get(section)
        .and_then(|s| s.get(key))
        .and_then(toml::Value::as_integer)
        .and_then(|n| u64::try_from(n).ok())
        .unwrap_or_else(|| {
            panic!(
                "{} has no non-negative integer `{key}` under [{section}]",
                path.display()
            )
        })
}

/// Optional per-OS integer ceiling under `[section] key.<os>`, returning `None`
/// if this OS has no entry yet.
pub fn os_ceiling(section: &str, key: &str) -> Option<u64> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ci/budgets.toml");
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("cannot read the budgets file {}: {e}", path.display()));
    let budgets: toml::Table = text
        .parse()
        .unwrap_or_else(|e| panic!("{} is not valid TOML: {e}", path.display()));
    let value = budgets
        .get(section)
        .and_then(|s| s.get(key))
        .and_then(|t| t.get(std::env::consts::OS))?;
    let n = value
        .as_integer()
        .and_then(|v| u64::try_from(v).ok())
        .unwrap_or_else(|| {
            panic!(
                "{} has a non-integer `{key}.{}` under [{section}]",
                path.display(),
                std::env::consts::OS
            )
        });
    Some(n)
}

/// One integer under `[section.sub] key` in `ci/budgets.toml`.
pub fn sub_ceiling(section: &str, sub: &str, key: &str) -> u64 {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ci/budgets.toml");
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("cannot read the budgets file {}: {e}", path.display()));
    let budgets: toml::Table = text
        .parse()
        .unwrap_or_else(|e| panic!("{} is not valid TOML: {e}", path.display()));
    budgets
        .get(section)
        .and_then(|s| s.get(sub))
        .and_then(|t| t.get(key))
        .and_then(toml::Value::as_integer)
        .and_then(|n| u64::try_from(n).ok())
        .unwrap_or_else(|| {
            panic!(
                "{} has no non-negative integer `{key}` under [{section}.{sub}]",
                path.display()
            )
        })
}

pub struct App {
    pub interp: Interpreter,
    tree: Vec<RenderNode>,
    pub frame: RenderFrame,
    relay: Relay,
    now: u32,
    width: f32,
}

impl App {
    /// Starts the app with its `Http` answering from `server`, and a store
    /// of its own that nothing else uses.
    pub fn start(server: &Server) -> Self {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let store =
            std::env::temp_dir().join(format!("aura-store-{}-{n}.json", std::process::id()));
        let _ = std::fs::remove_file(&store);
        Self::start_with_store(server, &store)
    }

    /// Starts the app with its `Store` kept at `store`, so a second start can
    /// find what the first one kept.
    pub fn start_with_store(server: &Server, store: &std::path::Path) -> Self {
        // The app's own element, registered before the project is read, as
        // the app does: the manifest only declares it for tools that cannot
        // link it, and whichever is registered first is the one that draws.
        byard_core::render::registry::register::<aura_weather::map::Map>();
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let manifest = byard_project::manifest::Manifest::discover(Some(dir)).unwrap();
        assert_eq!(
            manifest.http.base_url.as_deref(),
            Some("https://api.open-meteo.com"),
            "the app itself talks to open-meteo; only the tests swap the host"
        );
        let (program, _) = byard_project::deps::resolve_project(&manifest).unwrap();
        assert!(program.errors.is_empty(), "{:?}", program.errors);

        let relay = Relay::new().expect("relay");
        let mut registry = ControllerRegistry::new();
        // Every origin the app declares goes to the one local server.
        let http = manifest
            .http
            .hosts
            .iter()
            .fold(Http::with_base_url(server.base_url()), |http, (name, _)| {
                http.with_host(name, server.base_url())
            });
        registry.insert(Arc::new(http));
        registry.insert(Arc::new(byard_core::cap::Store::at(store)));
        // The controller that fetches the map's tiles, here from the same
        // local server.
        registry.insert(Arc::new(aura_weather::map::Tiles::at(&format!(
            "{}/tiles",
            server.base_url()
        ))));
        let dispatcher = Dispatcher::new(registry, relay.io_handle(), relay.io_result_sender());

        let mut interp = Interpreter::new();
        interp.set_theme(manifest.theme);
        interp.set_dispatcher(dispatcher);
        interp.load_views(&program.views);
        let known: Vec<&str> = program.views.iter().map(|v| v.name.as_str()).collect();
        let root = byard_compiler::parser::ast::root_view(&program.views).unwrap();
        let tree = interp.lower_view(root, &known);
        assert!(interp.errors().is_empty(), "{:?}", interp.errors());
        let mut app = Self {
            interp,
            tree,
            frame: RenderFrame::new(),
            relay,
            now: 0,
            width: W,
        };
        app.step(&[]);
        app
    }

    pub fn step(&mut self, events: &[InputEvent]) {
        self.interp.set_now_ms(self.now);
        self.interp.dispatch_events(events);
        self.interp.tick();
        self.frame.clear();
        self.interp
            .render(&self.tree, &mut self.frame, self.width, H);
        self.now += 16;
    }

    /// Types `text` into whatever has the focus, one character at a time, as
    /// a keyboard would.
    pub fn type_text(&mut self, text: &str) {
        for c in text.chars() {
            let t = u64::from(self.now);
            self.step(&[InputEvent {
                surface: byard_core::SurfaceId::MAIN,
                kind: EventKind::TextInput,
                pos: (0.0, 0.0),
                delta: (0.0, 0.0),
                payload: Some(InputPayload::Key(c.to_string())),
                time_ms: t,
                mods: byard_core::KeyModifiers::default(),
                ..byard_core::InputEvent::default()
            }]);
        }
    }

    /// Presses and releases at a point of the window.
    pub fn tap_at(&mut self, pos: (f32, f32)) {
        let at = |kind, t| InputEvent {
            surface: byard_core::SurfaceId::MAIN,
            kind,
            pos,
            delta: (0.0, 0.0),
            payload: None,
            time_ms: t,
            mods: byard_core::KeyModifiers::default(),
            ..byard_core::InputEvent::default()
        };
        let t = u64::from(self.now);
        self.step(&[
            at(EventKind::PointerDown, t),
            at(EventKind::PointerUp, t + 8),
        ]);
        self.settle();
    }

    /// Resizes the window and lets the layout settle.
    pub fn resize(&mut self, width: f32) {
        self.width = width;
        self.settle();
    }

    /// Runs long enough for a transition to finish.
    pub fn settle(&mut self) {
        for _ in 0..60 {
            self.step(&[]);
        }
    }

    /// Waits for the next reply from the server, applies it and settles.
    pub fn answer(&mut self) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut results = Vec::new();
        while results.is_empty() && std::time::Instant::now() < deadline {
            while let Some(result) = self.relay.try_recv_io_result() {
                results.push(result);
            }
            if results.is_empty() {
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        }
        assert!(!results.is_empty(), "no reply arrived within 5s");
        let _ = self.interp.apply_io_results(results);
        self.settle();
    }

    /// Takes what arrives until `text` is on the screen. The first thing to
    /// arrive may be another's.
    pub fn answer_until(&mut self, text: &str) {
        while !self.shows(text) {
            self.answer();
        }
    }

    /// Waits until nothing the app asked is still unanswered, by a view
    /// written in `byld` or by the map. Typing three letters asks twice, and
    /// the answers come back in either order.
    pub fn answer_all(&mut self) {
        while self.interp.outstanding_continuations() > 0
            || self.interp.outstanding_native_requests() > 0
        {
            self.answer();
        }
    }

    /// Whatever would wake the logic thread now, applied as the logic thread
    /// would, and how many wakes that was: each reply the pool delivered, and
    /// a tick the interpreter asked for because something is still animating.
    /// Nothing in flight and nothing animating is `0`.
    pub fn wakes(&mut self) -> usize {
        let mut results = Vec::new();
        while let Some(result) = self.relay.try_recv_io_result() {
            results.push(result);
        }
        let mut wakes = results.len();
        if !results.is_empty() {
            let _ = self.interp.apply_io_results(results);
            self.step(&[]);
        } else if self.interp.needs_another_frame() {
            wakes += 1;
            self.step(&[]);
        }
        wakes
    }

    pub fn texts(&self) -> Vec<String> {
        self.frame.texts().iter().map(|t| t.text.clone()).collect()
    }

    pub fn shows(&self, text: &str) -> bool {
        self.frame.texts().iter().any(|t| t.text == text)
    }

    /// Taps the first text drawn as `label`, wherever the layout put it. The
    /// bar is drawn before the screen, so a screen's name wins over a text in
    /// one with the same words.
    pub fn tap(&mut self, label: &str) {
        let line = self
            .frame
            .texts()
            .iter()
            .find(|t| t.text == label)
            .unwrap_or_else(|| panic!("a text {label}: {:?}", self.texts()));
        self.tap_at((line.x + 4.0, line.y + line.font_size * 0.5));
    }

    /// Where the element a reader calls `name` is, `[x, y, width, height]`. A
    /// frame is drawn to look for it.
    pub fn named(&mut self, name: &str) -> [f32; 4] {
        self.frame.clear();
        self.frame.set_access_wanted(true);
        self.interp
            .render(&self.tree, &mut self.frame, self.width, H);
        self.frame.set_access_wanted(false);
        self.frame
            .access()
            .and_then(|tree| {
                tree.nodes
                    .iter()
                    .find(|n| n.name.as_deref() == Some(name))
                    .map(|n| n.bounds)
            })
            .map_or_else(
                || panic!("an element named {name:?}"),
                |b| [b.x, b.y, b.width, b.height],
            )
    }
}
