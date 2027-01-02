//! Stopping a program of the project's to look inside it.
//!
//! It is built by `cargo`, and run by a debugger the computer has already
//! (`lldb-dap`, `gdb`), which Iris talks to by the protocol they share. What a
//! stop shows is asked for in steps, each when the one before is answered: the
//! threads, the calls one is in, and what those know. An answer about a stop
//! that is over is dropped.

mod adapter;
mod values;
mod wire;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::watch;

use crate::cargo::{Cargo, CargoAsk};
use crate::settings::Settings;
use crate::stops::{StopAt, Stops};
use crate::words::{self, Arg, Language};
use adapter::{Adapter, Launch};
use values::Node;
pub use values::ValueRow;
use wire::{Told, Wire};

/// How many calls of a thread are asked for.
const FRAMES: i64 = 200;
/// How long the answer to what is under the pointer is waited for.
const SOON: Duration = Duration::from_millis(700);

/// One of the threads of the program.
#[derive(Debug, Clone, Default, PartialEq, Eq, byard::IntoHostValue)]
pub struct ThreadRow {
    /// What the debugger calls it.
    pub id: i64,
    /// Its name.
    pub name: String,
}

/// One of the calls a thread is in, the innermost first.
#[derive(Debug, Clone, Default, PartialEq, Eq, byard::IntoHostValue)]
pub struct FrameRow {
    /// What the debugger calls it.
    pub id: i64,
    /// The function.
    pub name: String,
    /// The id of its file as Iris opens it, or the empty text for one whose
    /// code is not here.
    pub file: String,
    /// The line it is at, from 1.
    pub line: i64,
    /// Whether it is of the project, and not of a library.
    pub ours: bool,
}

/// What is debugged, as the views show it.
#[derive(Debug, Clone, Default, PartialEq, Eq, byard::IntoHostValue)]
pub struct DebugNow {
    /// `off`, `building`, `starting`, `running` or `paused`.
    pub state: String,
    /// Why it is paused, or how it ended.
    pub why: String,
    /// What is debugged, as a person calls it.
    pub program: String,
    /// How many times it was paused.
    pub pauses: i64,
    /// The threads.
    pub threads: Vec<ThreadRow>,
    /// The one that is shown.
    pub thread: i64,
    /// The calls it is in.
    pub frames: Vec<FrameRow>,
    /// The one that is shown.
    pub frame: i64,
    /// What it knows: the expressions that are watched, then its variables.
    pub values: Vec<ValueRow>,
    /// Where a program stops, in every file.
    pub stops: Vec<StopAt>,
}

/// The program that is debugged.
struct Session {
    wire: Arc<Wire>,
    launch: Value,
    /// What it stops at for a panic.
    panics: &'static [&'static str],
    /// The lines each file's stops were asked at, by what the debugger calls
    /// them.
    known: BTreeMap<i64, (PathBuf, i64)>,
    /// How many times it stopped: what is asked of one stop is not of another.
    times: u64,
    /// Whether the program reported an exit event before terminating.
    ended: bool,
    /// What is known of each frame that is shown.
    watched: Vec<Node>,
    locals: Vec<Node>,
}

#[derive(Default)]
struct Held {
    project: Option<PathBuf>,
    workspace: Option<PathBuf>,
    /// How many were begun: what one of before still says is of no one.
    turn: u64,
    now: DebugNow,
    session: Option<Session>,
    /// The expressions that are shown at every stop.
    watches: Vec<String>,
    /// The values that are open, by their paths, from one stop to the next.
    open: BTreeSet<String>,
}

/// The debugger of the open project.
pub struct Debugger {
    own: Weak<Debugger>,
    held: Mutex<Held>,
    told: watch::Sender<u64>,
    cargo: Arc<Cargo>,
    stops: Arc<Stops>,
    settings: Arc<Settings>,
    is_spanish: OnceLock<Arc<AtomicBool>>,
}

impl std::fmt::Debug for Debugger {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Debugger").finish_non_exhaustive()
    }
}

impl Drop for Debugger {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Debugger {
    /// Debugs what `cargo` builds, stopping at `stops`.
    #[must_use]
    pub fn new(cargo: Arc<Cargo>, stops: Arc<Stops>, settings: Arc<Settings>) -> Arc<Self> {
        Arc::new_cyclic(|own| Self {
            own: Weak::clone(own),
            held: Mutex::default(),
            told: watch::Sender::new(0),
            cargo,
            stops,
            settings,
            is_spanish: OnceLock::new(),
        })
    }

    /// Reads the UI language from `is_spanish`.
    pub fn follow_language(&self, is_spanish: Arc<AtomicBool>) {
        let _ = self.is_spanish.set(is_spanish);
    }

    fn language(&self) -> Language {
        if self
            .is_spanish
            .get()
            .is_some_and(|flag| flag.load(Ordering::Relaxed))
        {
            Language::Es
        } else {
            Language::En
        }
    }

    fn held(&self) -> MutexGuard<'_, Held> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Each time what is shown is another.
    #[must_use]
    pub fn changes(&self) -> watch::Receiver<u64> {
        self.told.subscribe()
    }

    fn changed(&self) {
        self.told.send_modify(|times| *times += 1);
    }

    /// Where the program stops.
    #[must_use]
    pub fn stops(&self) -> &Arc<Stops> {
        &self.stops
    }

    /// What is shown.
    #[must_use]
    pub fn now(&self) -> DebugNow {
        let mut now = {
            let held = self.held();
            let mut now = DebugNow::clone(&held.now);
            if let Some(session) = &held.session {
                values::rows(
                    &session.watched,
                    &session.locals,
                    &held.open,
                    &mut now.values,
                );
            } else {
                now.values = held.watches.iter().map(|w| ValueRow::watched(w)).collect();
            }
            now
        };
        now.stops = self.stops.all();
        now
    }

    /// Has it be that of the project in `root`: what was debugged ends.
    pub fn open_project(&self, root: Option<&Path>) {
        self.stop();
        {
            let mut held = self.held();
            let turn = held.turn + 1;
            *held = Held {
                project: root.map(Path::to_path_buf),
                workspace: root.and_then(crate::cargo::workspace_of),
                turn,
                now: DebugNow {
                    state: "off".to_owned(),
                    ..DebugNow::default()
                },
                ..Held::default()
            };
        }
        self.changed();
    }

    /// Whether something is debugged.
    #[must_use]
    pub fn is_on(&self) -> bool {
        !matches!(&*self.held().now.state, "" | "off")
    }

    /// Whether it is stopped somewhere, to be looked at.
    #[must_use]
    pub fn is_paused(&self) -> bool {
        self.held().now.state == "paused"
    }

    /// Changes what is held, when `turn` is the one that is debugged still.
    fn change<R>(&self, turn: u64, change: impl FnOnce(&mut Held) -> R) -> Option<R> {
        let done = {
            let mut held = self.held();
            (held.turn == turn).then(|| change(&mut held))
        };
        if done.is_some() {
            self.changed();
        }
        done
    }

    /// Builds what `ask` says and debugs it.
    ///
    /// # Errors
    ///
    /// When there is no debugger, or `cargo` cannot be run.
    pub fn start(&self, ask: CargoAsk) -> Result<(), String> {
        let lang = self.language();
        let adapter = Adapter::find(lang, &self.settings.prefs().debugger)?;
        self.stop();
        let turn = {
            let mut held = self.held();
            held.turn += 1;
            held.now = DebugNow {
                state: "building".to_owned(),
                program: ask.names_in(lang),
                ..DebugNow::default()
            };
            held.turn
        };
        self.changed();
        let words = ask.program_words();
        let own = Weak::clone(&self.own);
        let ask = CargoAsk { debug: true, ..ask };
        let built = move |program: Result<PathBuf, String>| {
            let Some(debugger) = own.upgrade() else {
                return;
            };
            match program {
                Ok(program) => debugger.launch(turn, &adapter, &program, &words),
                Err(why) => debugger.over(turn, &why),
            }
        };
        let started = self.cargo.start_then(ask, Box::new(built));
        if let Err(why) = &started {
            self.over(turn, why);
        }
        started
    }

    /// What was debugged as `turn` ended, or never began.
    fn over(&self, turn: u64, why: &str) {
        let ended = self.change(turn, |held| {
            held.turn += 1;
            held.now = DebugNow {
                state: "off".to_owned(),
                why: why.to_owned(),
                program: std::mem::take(&mut held.now.program),
                ..DebugNow::default()
            };
            held.session.take()
        });
        if let Some(session) = ended.flatten() {
            session.wire.end();
        }
    }

    /// Ends what is debugged.
    pub fn stop(&self) {
        let (turn, building) = {
            let held = self.held();
            if matches!(&*held.now.state, "" | "off") {
                return;
            }
            (held.turn, held.now.state == "building")
        };
        self.over(turn, words::tr(self.language(), "Stopped"));
        if building {
            self.cargo.stop();
        }
    }

    fn launch(&self, turn: u64, adapter: &Adapter, program: &Path, words: &[String]) {
        let folder = {
            let held = self.held();
            if held.turn != turn {
                return;
            }
            held.project.as_deref().map(Path::to_path_buf)
        };
        let Some(folder) = folder else {
            return;
        };
        let helpers = adapter::helpers(&folder);
        let what = Launch {
            program,
            words,
            folder: &folder,
        };
        let launch = adapter.launch(&what, helpers.as_deref());
        let stops = self.settings.prefs().debugger_panics;
        let panics = if stops { adapter.panics() } else { &[] };
        let mut command = adapter.command(helpers.as_deref());
        command.current_dir(&folder);
        let own = Weak::clone(&self.own);
        let hears = move |told| {
            if let Some(debugger) = own.upgrade() {
                debugger.hear(turn, told);
            }
        };
        let wire = match Wire::start(self.language(), command, hears) {
            Ok(wire) => wire,
            Err(why) => {
                let err = why.to_string();
                return self.over(
                    turn,
                    &words::say(
                        self.language(),
                        "the debugger cannot be started: {why}",
                        &[("why", Arg::from(err.as_str()))],
                    ),
                );
            }
        };
        let session = Session {
            wire: Arc::clone(&wire),
            launch,
            panics,
            known: BTreeMap::new(),
            times: 0,
            ended: false,
            watched: Vec::new(),
            locals: Vec::new(),
        };
        let taken = self.change(turn, |held| {
            "starting".clone_into(&mut held.now.state);
            held.session = Some(session);
        });
        if taken.is_none() {
            return wire.end();
        }
        let hello = json!({
            "clientID": "iris",
            "clientName": "Iris",
            "adapterID": "iris",
            "pathFormat": "path",
            "linesStartAt1": true,
            "columnsStartAt1": true,
            "supportsVariableType": true,
        });
        let own = Weak::clone(&self.own);
        wire.ask("initialize", &hello, move |answer| {
            let Some(debugger) = own.upgrade() else {
                return;
            };
            match answer {
                Ok(_) => debugger.begin(turn),
                Err(why) => debugger.over(turn, &why),
            }
        });
    }

    /// The debugger that was begun as `turn`, when it is there still.
    fn wire(&self, turn: u64) -> Option<Arc<Wire>> {
        let held = self.held();
        let session = held.session.as_ref().filter(|_| held.turn == turn)?;
        Some(Arc::clone(&session.wire))
    }

    /// Has the debugger that answered run the program. It says when it can be
    /// told where to stop, which may be before it answers this.
    fn begin(&self, turn: u64) {
        let Some(launch) = self.change(turn, |held| held.session.as_mut().map(|s| s.launch.take()))
        else {
            return;
        };
        let (Some(wire), Some(launch)) = (self.wire(turn), launch) else {
            return;
        };
        let own = Weak::clone(&self.own);
        wire.ask("launch", &launch, move |answer| {
            let Some(debugger) = own.upgrade() else {
                return;
            };
            if let Err(why) = answer {
                return debugger.over(
                    turn,
                    &words::say(
                        debugger.language(),
                        "the program cannot be debugged: {why}",
                        &[("why", Arg::from(why.as_str()))],
                    ),
                );
            }
            // Until then it does not run: a system may ask the person first
            // whether one program may look into another.
            debugger.change(turn, |held| {
                if held.now.state == "starting" {
                    "running".clone_into(&mut held.now.state);
                }
            });
        });
    }

    fn hear(&self, turn: u64, told: Told) {
        let (event, mut body) = match told {
            Told::Event(event, body) => (event, body),
            Told::Ended(said) => {
                let why = if said.is_empty() {
                    words::tr(self.language(), "Ended")
                } else {
                    &said
                };
                return self.over(turn, why);
            }
        };
        match event.as_str() {
            "initialized" => self.configure(turn),
            "stopped" => self.stopped(turn, &body),
            "continued" => self.goes_on(turn),
            "output" => {
                let of = body["category"].as_str().unwrap_or("console");
                if let (true, Some(text)) = (
                    matches!(of, "stdout" | "stderr"),
                    body["output"]
                        .as_str()
                        .filter(|_| self.wire(turn).is_some()),
                ) {
                    self.cargo.add_output(text);
                }
            }
            "exited" => {
                let lang = self.language();
                let code = body["exitCode"].as_i64().unwrap_or(0);
                let why = match code {
                    0 => words::tr(lang, "Ended").to_owned(),
                    code => {
                        words::say(lang, "Ended with code {code}", &[("code", Arg::from(code))])
                    }
                };
                self.change(turn, |held| {
                    held.now.why = why;
                    if let Some(session) = &mut held.session {
                        session.ended = true;
                    }
                });
            }
            "terminated" => {
                let why = self.change(turn, |held| {
                    let ended = held.session.as_ref().is_some_and(|s| s.ended);
                    let why = std::mem::take(&mut held.now.why);
                    ended.then_some(why)
                });
                let why = why.flatten();
                self.over(
                    turn,
                    why.as_deref()
                        .unwrap_or_else(|| words::tr(self.language(), "Ended")),
                );
            }
            "breakpoint" => {
                let stop = body["breakpoint"].take();
                self.found(turn, &[stop]);
            }
            _ => {}
        }
    }

    // ── Where it stops ──────────────────────────────────────────────────

    /// Says where to stop, and that all is said.
    fn configure(&self, turn: u64) {
        let Some(wire) = self.wire(turn) else {
            return;
        };
        for path in self.stops.files() {
            self.send_stops(turn, &path);
        }
        let panics = {
            let held = self.held();
            held.session.as_ref().map_or(&[][..], |s| s.panics)
        };
        if !panics.is_empty() {
            // Before the program is taken apart.
            let names = panics.iter().map(|name| json!({ "name": name }));
            let at = json!({ "breakpoints": names.collect::<Vec<_>>() });
            wire.ask("setFunctionBreakpoints", &at, |_| {});
        }
        wire.ask("configurationDone", &json!({}), |_| {});
    }

    /// Tells the debugger where to stop in the file at `path`, as it is by now.
    pub fn follow_stops(&self, path: &Path) {
        let turn = self.held().turn;
        self.send_stops(turn, path);
        self.changed();
    }

    fn send_stops(&self, turn: u64, path: &Path) {
        let Some(wire) = self.wire(turn) else {
            return;
        };
        let mut lines = Vec::new();
        let mut asked = Vec::new();
        for stop in self.stops.of(path).iter().filter(|s| s.on) {
            lines.push(stop.line);
            asked.push(if stop.when.is_empty() {
                json!({ "line": stop.line })
            } else {
                json!({ "line": stop.line, "condition": stop.when })
            });
        }
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let at = json!({
            "source": { "path": path, "name": name },
            "breakpoints": asked,
        });
        let own = Weak::clone(&self.own);
        let path = path.to_path_buf();
        wire.ask("setBreakpoints", &at, move |answer| {
            let (Some(debugger), Ok(mut answer)) = (own.upgrade(), answer) else {
                return;
            };
            let Value::Array(stops) = answer["breakpoints"].take() else {
                return;
            };
            debugger.change(turn, |held| {
                let Some(session) = &mut held.session else {
                    return;
                };
                session.known.retain(|_, at| at.0 != path);
                for (stop, line) in stops.iter().zip(lines) {
                    if let Some(id) = stop["id"].as_i64() {
                        let at = (path.as_path().to_owned(), line);
                        session.known.insert(id, at);
                    }
                }
            });
            debugger.found(turn, &stops);
        });
    }

    /// What the debugger found out of where it is to stop: a line of a library
    /// that is not loaded yet, or one with no code, has nothing to stop at.
    fn found(&self, turn: u64, said: &[Value]) {
        let mut of: BTreeMap<PathBuf, Vec<i64>> = BTreeMap::new();
        {
            let held = self.held();
            let Some(session) = held.session.as_ref().filter(|_| held.turn == turn) else {
                return;
            };
            for stop in said {
                let known = stop["id"].as_i64().and_then(|id| session.known.get(&id));
                if let Some((path, line)) = known {
                    let lost = of.entry(path.as_path().to_owned()).or_insert_with(|| {
                        let rows = self.stops.of(path).into_iter();
                        rows.filter(|r| r.lost).map(|r| r.line).collect()
                    });
                    lost.retain(|l| l != line);
                    if stop["verified"] == false {
                        lost.push(*line);
                    }
                }
            }
        }
        for (path, lost) in of {
            self.stops.lose(&path, &lost);
        }
        self.changed();
    }

    // ── A stop ──────────────────────────────────────────────────────────

    fn goes_on(&self, turn: u64) {
        self.change(turn, |held| {
            if held.now.state == "paused" {
                held.go_on();
                held.now.frames.clear();
                held.now.threads.clear();
            }
        });
    }

    fn stopped(&self, turn: u64, body: &Value) {
        let thread = body["threadId"].as_i64().unwrap_or(0);
        let text = |name: &str| body[name].as_str().filter(|t| !t.is_empty());
        let lang = self.language();
        let why = match text("reason").unwrap_or_default() {
            "step" => words::tr(lang, "After a step").to_owned(),
            "breakpoint" | "function breakpoint" => words::tr(lang, "At a stop").to_owned(),
            "pause" => words::tr(lang, "Paused").to_owned(),
            reason => text("description")
                .or_else(|| text("text"))
                .unwrap_or(reason)
                .to_owned(),
        };
        let times = self.change(turn, |held| {
            held.now.thread = thread;
            held.now.why = why;
            let session = held.session.as_mut()?;
            session.times += 1;
            Some(session.times)
        });
        let Some((times, wire)) = times.flatten().zip(self.wire(turn)) else {
            return;
        };
        let own = Weak::clone(&self.own);
        wire.ask("threads", &json!({}), move |answer| {
            let (Some(debugger), Ok(answer)) = (own.upgrade(), answer) else {
                return;
            };
            let threads = answer["threads"].as_array().into_iter().flatten();
            let threads = threads.map(|t| ThreadRow {
                id: t["id"].as_i64().unwrap_or(0),
                name: t["name"].as_str().unwrap_or_default().to_owned(),
            });
            let threads: Vec<ThreadRow> = threads.collect();
            debugger.change_stop(turn, times, |held, _| held.now.threads = threads);
        });
        self.look_at(turn, times, thread);
    }

    /// Changes what is held of the stop `times` of `turn`, when it is there
    /// still.
    fn change_stop<R>(
        &self,
        turn: u64,
        times: u64,
        change: impl FnOnce(&mut Held, &Arc<Wire>) -> R,
    ) -> Option<R> {
        let session = |held: &Held| {
            let session = held.session.as_ref()?;
            (session.times == times).then(|| Arc::clone(&session.wire))
        };
        self.change(turn, |held| {
            let wire = session(held)?;
            Some(change(held, &wire))
        })
        .flatten()
    }

    /// Asks for the calls `thread` is in.
    fn look_at(&self, turn: u64, times: u64, thread: i64) {
        let Some(wire) = self.wire(turn) else {
            return;
        };
        let of = json!({ "threadId": thread, "startFrame": 0, "levels": FRAMES });
        let own = Weak::clone(&self.own);
        wire.ask("stackTrace", &of, move |answer| {
            let Some(debugger) = own.upgrade() else {
                return;
            };
            let answer = answer.unwrap_or_default();
            let frames = answer["stackFrames"].as_array().into_iter().flatten();
            let frame = debugger.change_stop(turn, times, |held, _| {
                let frames: Vec<FrameRow> = frames.map(|f| held.frame(f)).collect();
                // A panic, or a stop inside a library, is shown where the
                // project called it.
                let shown = frames.iter().find(|f| f.ours).or(frames.first());
                held.now.frame = shown.map_or(0, |f| f.id);
                // The debuggers call it a stop as any other.
                if frames
                    .first()
                    .is_some_and(|f| f.name.ends_with("rust_panic"))
                {
                    words::tr(debugger.language(), "It panicked").clone_into(&mut held.now.why);
                }
                held.now.frames = frames;
                if held.now.state != "paused" {
                    held.now.pauses += 1;
                    "paused".clone_into(&mut held.now.state);
                }
                held.now.frame
            });
            if let Some(frame) = frame {
                debugger.read_frame(turn, times, frame);
            }
        });
    }

    /// Asks for what the call `frame` knows, and for what is watched.
    fn read_frame(&self, turn: u64, times: u64, frame: i64) {
        let watches = self.change_stop(turn, times, |held, _| {
            let watched: Vec<Node> = held.watches.iter().map(|w| Node::named(w)).collect();
            if let Some(session) = &mut held.session {
                // What there was stays until its new value is known, so a step
                // does not blink.
                session.watched = watched;
            }
            held.watches
                .iter()
                .map(|w| w.as_str().to_owned())
                .collect::<Vec<_>>()
        });
        let (Some(watches), Some(wire)) = (watches, self.wire(turn)) else {
            return;
        };
        for (at, expression) in watches.into_iter().enumerate() {
            let of = json!({ "expression": expression, "frameId": frame, "context": "watch" });
            let own = Weak::clone(&self.own);
            wire.ask("evaluate", &of, move |answer| {
                let Some(debugger) = own.upgrade() else {
                    return;
                };
                let node = Node::evaluated(&expression, answer);
                let path = format!("={expression}");
                let asks = debugger.change_stop(turn, times, |held, _| {
                    let reference = node.reference;
                    if let Some(place) = held.session.as_mut().and_then(|s| s.watched.get_mut(at)) {
                        *place = node;
                    }
                    (held.open.contains(&path) && reference > 0).then_some(reference)
                });
                if let Some(reference) = asks.flatten() {
                    debugger.read_values(turn, times, &path, reference);
                }
            });
        }
        let own = Weak::clone(&self.own);
        wire.ask("scopes", &json!({ "frameId": frame }), move |answer| {
            let (Some(debugger), Ok(answer)) = (own.upgrade(), answer) else {
                return;
            };
            let scopes = answer["scopes"].as_array().into_iter().flatten();
            // The globals and the registers are many, and seldom why somebody
            // stopped here.
            let scopes = scopes.filter(|s| {
                let is = |what: &str| s["presentationHint"] == what;
                let name = s["name"].as_str().unwrap_or_default().to_lowercase();
                is("locals") || is("arguments") || name.contains("local") || name.contains("arg")
            });
            let scopes: Vec<i64> = scopes
                .filter_map(|s| s["variablesReference"].as_i64())
                .filter(|r| *r > 0)
                .collect();
            debugger.read_scopes(turn, times, scopes, Vec::new());
        });
    }

    /// Asks for the variables of `scopes`, one after another, after `had`.
    fn read_scopes(&self, turn: u64, times: u64, mut scopes: Vec<i64>, mut had: Vec<Node>) {
        if scopes.is_empty() {
            let asks = self.change_stop(turn, times, |held, _| {
                let asks = values::to_open(&had, "", &held.open);
                if let Some(session) = &mut held.session {
                    session.locals = had;
                }
                asks
            });
            for (path, reference) in asks.into_iter().flatten() {
                self.read_values(turn, times, &path, reference);
            }
            return;
        }
        let Some(wire) = self.wire(turn) else {
            return;
        };
        let of = json!({ "variablesReference": scopes.remove(0) });
        let own = Weak::clone(&self.own);
        wire.ask("variables", &of, move |answer| {
            if let Some(debugger) = own.upgrade() {
                had.extend(values::nodes(answer));
                debugger.read_scopes(turn, times, scopes, had);
            }
        });
    }

    /// Asks for what the value at `path` is made of.
    fn read_values(&self, turn: u64, times: u64, path: &str, reference: i64) {
        let Some(wire) = self.wire(turn) else {
            return;
        };
        let own = Weak::clone(&self.own);
        let path = path.to_owned();
        let of = json!({ "variablesReference": reference });
        wire.ask("variables", &of, move |answer| {
            let Some(debugger) = own.upgrade() else {
                return;
            };
            let inside = values::nodes(answer);
            // What a reference is to is what somebody opens it for.
            if let Some(to) = values::only_step(&inside) {
                return debugger.read_values(turn, times, &path, to);
            }
            let asks = debugger.change_stop(turn, times, |held, _| {
                let asks = values::to_open(&inside, &path, &held.open);
                let session = held.session.as_mut()?;
                let node = values::at(&mut session.watched, &mut session.locals, &path)?;
                node.inside = Some(inside);
                Some(asks)
            });
            for (path, reference) in asks.flatten().into_iter().flatten() {
                debugger.read_values(turn, times, &path, reference);
            }
        });
    }

    // ── What a person asks ──────────────────────────────────────────────

    /// Has the program go on (`go`), over a call (`over`), into it (`into`) or
    /// out of the one it is in (`out`), or stop where it is (`pause`).
    ///
    /// # Errors
    ///
    /// When it is not to be done now.
    pub fn step(&self, what: &str) -> Result<(), String> {
        let request = match what {
            "go" => "continue",
            "over" => "next",
            "into" => "stepIn",
            "out" => "stepOut",
            _ => "pause",
        };
        let lang = self.language();
        let (turn, wire, thread) = {
            let mut held = self.held();
            let paused = held.now.state == "paused";
            if paused == (request == "pause") {
                return Err(words::tr(
                    lang,
                    if paused {
                        "it is paused"
                    } else {
                        "it is not paused"
                    },
                )
                .to_owned());
            }
            let session = held
                .session
                .as_ref()
                .ok_or_else(|| words::tr(lang, "nothing is debugged"))?;
            let wire = Arc::clone(&session.wire);
            if paused {
                held.go_on();
                if request == "continue" {
                    held.now.frames.clear();
                    held.now.threads.clear();
                }
            }
            (held.turn, wire, held.now.thread)
        };
        self.changed();
        let own = Weak::clone(&self.own);
        // Nothing has stopped yet to say which thread there is: any will do.
        let of = json!({ "threadId": thread.max(1) });
        wire.ask(request, &of, move |answer| {
            if let (Err(why), Some(debugger)) = (answer, own.upgrade()) {
                // It is where it was.
                debugger.change(turn, |held| {
                    if !held.now.frames.is_empty() {
                        "paused".clone_into(&mut held.now.state);
                    }
                    held.now.why = why;
                });
            }
        });
        Ok(())
    }

    /// Shows the call `frame` of the thread that is shown.
    pub fn show_frame(&self, frame: i64) {
        let known = {
            let mut held = self.held();
            let turn = held.turn;
            let times = held.session.as_ref().map(|s| s.times);
            let is_one = held.now.frames.iter().any(|f| f.id == frame);
            if is_one {
                held.now.frame = frame;
            }
            times.filter(|_| is_one).map(|times| (turn, times))
        };
        if let Some((turn, times)) = known {
            self.changed();
            self.read_frame(turn, times, frame);
        }
    }

    /// Shows the calls that `thread` is in.
    pub fn show_thread(&self, thread: i64) {
        let known = {
            let mut held = self.held();
            let paused = held.now.state == "paused";
            let times = held.session.as_ref().map(|s| s.times);
            if paused {
                held.now.thread = thread;
            }
            let turn = held.turn;
            times.filter(|_| paused).map(|times| (turn, times))
        };
        if let Some((turn, times)) = known {
            self.look_at(turn, times, thread);
        }
    }

    /// Opens or closes the value at `path`.
    pub fn open(&self, path: &str) {
        let asks = {
            let mut held = self.held();
            let turn = held.turn;
            if held.open.remove(path) {
                None
            } else {
                held.open.insert(path.to_owned());
                held.session.as_mut().and_then(|s| {
                    let times = s.times;
                    let node = values::at(&mut s.watched, &mut s.locals, path)?;
                    let asks = node.inside.is_none() && node.reference > 0;
                    asks.then_some((turn, times, node.reference))
                })
            }
        };
        if let Some((turn, times, reference)) = asks {
            self.read_values(turn, times, path, reference);
        }
        self.changed();
    }

    /// Shows `expression` at every stop from now on.
    pub fn watch(&self, expression: &str) {
        let expression = expression.trim();
        {
            let mut held = self.held();
            if expression.is_empty() || held.watches.iter().any(|w| w == expression) {
                return;
            }
            held.watches.push(expression.to_owned());
        }
        self.look_again();
    }

    /// Shows `expression` no more.
    pub fn unwatch(&self, expression: &str) {
        self.held().watches.retain(|w| w != expression);
        self.look_again();
    }

    /// Asks again for what is shown of the call that is.
    fn look_again(&self) {
        self.changed();
        let frame = self.held().now.frame;
        self.show_frame(frame);
    }

    /// What `expression` is in the call that is shown, with its type, or `None`
    /// when the program is not paused or the debugger does not know.
    #[must_use]
    pub fn value_of(&self, expression: &str) -> Option<String> {
        let (wire, frame) = {
            let held = self.held();
            if held.now.state != "paused" || expression.is_empty() {
                return None;
            }
            (Arc::clone(&held.session.as_ref()?.wire), held.now.frame)
        };
        let of = json!({ "expression": expression, "frameId": frame, "context": "hover" });
        let said = wire.ask_now("evaluate", &of, SOON)?;
        let value = said["result"].as_str()?;
        let kind = said["type"].as_str().filter(|k| !k.is_empty());
        Some(kind.map_or_else(
            || format!("{expression} = {value}"),
            |kind| format!("{expression}: {kind} = {value}"),
        ))
    }
}

impl Held {
    /// The program runs again: what was known of its stop is old.
    fn go_on(&mut self) {
        "running".clone_into(&mut self.now.state);
        self.now.why.clear();
        if let Some(session) = &mut self.session {
            session.times += 1;
        }
    }

    fn frame(&self, said: &Value) -> FrameRow {
        let path = said["source"]["path"].as_str().map(Path::new);
        let path = path.and_then(|p| p.canonicalize().ok());
        let inside = |root: &Option<PathBuf>| {
            let (path, root) = (path.as_deref()?, root.as_deref()?);
            path.strip_prefix(root).ok()
        };
        let own = inside(&self.project);
        let file = own.or(path.as_deref()).map(crate::tree::slashed);
        let name = said["name"].as_str().unwrap_or_default();
        FrameRow {
            id: said["id"].as_i64().unwrap_or(0),
            name: values::short(name),
            file: file.unwrap_or_default(),
            line: said["line"].as_i64().unwrap_or(0),
            ours: own.is_some() || inside(&self.workspace).is_some(),
        }
    }
}

/// What is debugged in the open project, now and each time it changes.
pub fn stream(debugger: Weak<Debugger>) -> impl byard::Stream<Item = DebugNow> {
    /// How long passes between two times the views are told: a step is many
    /// answers.
    const PAUSE: Duration = Duration::from_millis(30);
    byard::feed(move |tx| async move {
        let mut told: Option<DebugNow> = None;
        let (mut changes, mut stops) = match debugger.upgrade() {
            Some(d) => (d.changes(), d.stops().changes()),
            None => return,
        };
        loop {
            changes.borrow_and_update();
            stops.borrow_and_update();
            let Some(now) = debugger.upgrade().map(|d| d.now()) else {
                return;
            };
            if told.as_ref() != Some(&now) {
                if tx.send(DebugNow::clone(&now)).await.is_err() {
                    return;
                }
                told = Some(now);
            }
            tokio::time::sleep(PAUSE).await;
            let going = tokio::select! {
                now = changes.changed() => now,
                now = stops.changed() => now,
            };
            if going.is_err() {
                return;
            }
        }
    })
}

#[cfg(test)]
mod tests;
