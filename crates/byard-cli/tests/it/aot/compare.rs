//! Compiled Byld held to the interpreter, a step at a time.
//!
//! # The script
//!
//! A program with no script of its own is explored: every control that takes
//! input is used in the order it is written, and then the clock moves to the
//! next timers, twice over (`Reference::explore`). What to press is read off the
//! interpreter's own layout, and is written down for the compiled view, so
//! both get one script and a failure can be read as one. A fixture may go
//! first with steps of its own, a line each:
//!
//! | Line | Step |
//! |------|------|
//! | `//# tap: Add` | Presses the first button labelled `Add`. |
//! | `//# toggle: 0` | Flips the first `Toggle` or `Checkbox`. |
//! | `//# append: 0 text` | Types at the end of the first `TextField`. |
//! | `//# clear: 0` | Deletes all the first `TextField` holds. |
//! | `//# submit: 0` | Presses Enter in it. |
//! | `//# slide: 0 0.25` | Presses the first `Slider` a quarter of the way along. |
//! | `//# wait: 300` | Lets that many milliseconds pass. |
//! | `//# window: width=480 dark=1` | Changes the window: `width`, `height`, and with 1 or 0 `focused`, `dark` and `calm` (less motion). |
//!
//! # What is compared
//!
//! After every step: the tree in order, with every text; the style of each
//! element, as layout read it; the value, the range and the state of each
//! control; whether a `var` changed; where an assignment overflowed; when the
//! next timer is due; and the integer state the module exposes. Fixtures write
//! what runs, and in what order, to a text. The compiled view is also held to
//! what it promises alone: a control that has left the screen no longer
//! answers, and a screen that moved was announced as a change.

use byard_compiler::resolve::ViewDeclaration;
use std::collections::{BTreeMap, HashSet};
use std::fmt::{self, Write as _};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use byard_compiler::aot::compile;
use byard_compiler::diagnostics::{CompileError, Span};
use byard_compiler::edition::Edition;
use byard_compiler::interp::env::Value;
use byard_compiler::interp::eval::Recorded;
use byard_compiler::interp::events::EventKind as Handled;
use byard_compiler::interp::theme::Theme;
use byard_compiler::resolve::{ResolvedProgram, SourceFile, resolve_program_in};

use super::harness::{Session, WINDOW, finished, rustc};
use super::picture::{Host, described};
use crate::guide::NoPackages;

/// The time of day every program starts at.
const CLOCK: &str = "2026-11-05T09:30:00";

/// How many controls an exploration uses in all, for a page that grows with
/// every press.
const MOST_USES: usize = 48;

// ── The programs ────────────────────────────────────────────────────────────

/// Where a program is read from.
pub(super) enum Source {
    /// A project, or a `.byd` file on its own.
    Path(PathBuf),
    /// One file's text.
    Text(String),
    Sample(String, Vec<ViewDeclaration>),
}

/// One program of the corpus.
pub(super) struct Entry {
    /// What the list calls it. It stays the same as the text around the
    /// program changes, which a line number would not.
    pub(super) name: String,
    /// The line a block of a document starts at, for a message.
    pub(super) line: Option<usize>,
    pub(super) source: Source,
    pub(super) editions: Vec<Edition>,
    pub(super) steps: Vec<Step>,
}

impl Entry {
    pub(super) fn file(name: String, path: PathBuf) -> Self {
        Self {
            name,
            line: None,
            source: Source::Path(path),
            editions: Vec::from(Edition::ALL),
            steps: Vec::new(),
        }
    }

    /// The program in `edition`, and the theme it is drawn in.
    fn resolve(&self, edition: Edition) -> (ResolvedProgram, Theme) {
        match &self.source {
            Source::Path(path) => {
                let mut manifest = byard_project::manifest::Manifest::discover(Some(path))
                    .unwrap_or_else(|e| panic!("{}: {e}", self.name));
                manifest.edition = edition;
                // The command that builds it links them.
                byard_desktop::link();
                let (program, _) = byard_project::deps::resolve_project(&manifest)
                    .unwrap_or_else(|e| panic!("{}: {e}", self.name));
                (program, manifest.theme)
            }
            Source::Text(text) | Source::Sample(text, _) => {
                let views = match &self.source {
                    Source::Sample(_, views) => views.as_slice(),
                    _ => &[],
                };
                let file = SourceFile {
                    name: "main.byd".to_owned(),
                    source: text.to_owned(),
                };
                let program = resolve_program_in(vec![file], &mut NoPackages(views), edition);
                (program, Theme::byard_base())
            }
        }
    }
}

/// Where to find it, for a message.
impl fmt::Display for Entry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.name)?;
        match self.line {
            Some(line) => write!(f, " (line {line})"),
            None => Ok(()),
        }
    }
}

// ── The script ──────────────────────────────────────────────────────────────

/// A step a fixture asks for, by what a reader of it would call the control.
#[derive(Debug)]
pub(super) enum Step {
    Tap(String),
    Toggle(usize),
    Append(usize, String),
    Clear(usize),
    Submit(usize),
    Slide(usize, f32),
    Wait(u64),
    Window(Vec<(String, f32)>),
}

/// The steps and the editions a fixture's `//#` lines name.
pub(super) fn directives(place: &str, text: &str) -> (Vec<Step>, Vec<Edition>) {
    let mut steps = Vec::new();
    let mut editions = Vec::from(Edition::ALL);
    for line in text.lines().filter_map(|l| l.trim().strip_prefix("//# ")) {
        let wrong = || -> ! { panic!("{place}: `//# {line}` is no step this test knows") };
        let Some((verb, rest)) = line
            .split_once(": ")
            .or(line.strip_suffix(':').map(|v| (v, "")))
        else {
            wrong()
        };
        let (at, more) = rest.split_once(' ').unwrap_or((rest, ""));
        let index = || at.parse().unwrap_or_else(|_| wrong());
        steps.push(match verb {
            "tap" => Step::Tap(rest.to_owned()),
            "toggle" => Step::Toggle(index()),
            "append" => Step::Append(index(), more.to_owned()),
            "clear" => Step::Clear(index()),
            "submit" => Step::Submit(index()),
            "slide" => Step::Slide(index(), more.parse().unwrap_or_else(|_| wrong())),
            "wait" => Step::Wait(at.parse().unwrap_or_else(|_| wrong())),
            "window" => {
                let said = rest.split(' ').map(|word| {
                    let (what, value) = word.split_once('=').unwrap_or_else(|| wrong());
                    (what.to_owned(), value.parse().unwrap_or_else(|_| wrong()))
                });
                Step::Window(said.collect())
            }
            "edition" => {
                editions.retain(|e| e.as_str() == rest);
                continue;
            }
            _ => wrong(),
        });
    }
    (steps, editions)
}

/// What the interpreter shows after a step.
struct Expected {
    /// The step as the script has it.
    step: String,
    /// Whether anything ran, and whether a `var` changed.
    update: Option<bool>,
    /// The assignments that overflowed in this step.
    overflow: Vec<(u32, u32)>,
    wake: Option<u64>,
    /// The `Int` state of the scopes that are always mounted.
    state: Vec<i64>,
    lines: Vec<String>,
    /// The size of the window.
    size: (f32, f32),
    /// What the frame shows, unless the caret is in it: who has the keyboard
    /// is the window's to know, and no script takes the compiled view's.
    drawn: Option<Arc<Vec<String>>>,
}

/// A program in the interpreter, and what it has shown so far.
struct Reference<'a> {
    session: Session,
    program: &'a ResolvedProgram,
    /// How many of the `var`s were made before the first frame.
    fixed: usize,
    screen: Vec<Recorded>,
    shown: Vec<Expected>,
    /// Whether the window has the keyboard, the system is dark and the person
    /// asked it for less motion.
    is: [bool; 3],
}

impl<'a> Reference<'a> {
    fn mount(program: &'a ResolvedProgram, theme: Theme) -> Self {
        let mut session = Session::open_with(program, theme);
        session.interp.set_wall_clock(CLOCK).unwrap();
        let fixed = session.interp.recorded_state().len();
        let mut reference = Self {
            session,
            program,
            fixed,
            screen: Vec::new(),
            shown: Vec::new(),
            is: [true, false, false],
        };
        reference.show("mount".to_owned(), Some(()));
        reference
    }

    /// Draws a frame and keeps what it shows as the outcome of `step`. `ran`
    /// is `None` when the step reached nothing that answers.
    fn show(&mut self, step: String, ran: Option<()>) {
        let mut overflow = Vec::new();
        for fault in self.session.interp.take_faults() {
            if let CompileError::IntOverflow { span, .. } = &fault
                && self.assigns(*span)
            {
                overflow.push((span.start, span.end));
            }
        }
        let frame = self.session.frame();
        let drawn = frame.text_input().is_none().then(|| {
            let now = described(&frame);
            let last = self.shown.iter().rev().find_map(|s| s.drawn.as_ref());
            match last.filter(|last| ***last == now) {
                Some(same) => Arc::clone(same),
                None => Arc::new(now),
            }
        });
        let interp = &mut self.session.interp;
        let changed = interp.take_state_changed();
        self.screen = interp.take_layout_records();
        let lines = self
            .screen
            .iter()
            .map(|r| format!("{:1$}{2}", "", r.depth * 2, r.line))
            .collect();
        let state = interp
            .recorded_state()
            .iter()
            .take(self.fixed)
            .filter_map(Value::as_int)
            .collect();
        let wake = interp.next_virtual_timer_ms();
        self.shown.push(Expected {
            step,
            update: ran.map(|()| changed),
            overflow,
            wake,
            state,
            lines,
            size: self.session.size,
            drawn,
        });
    }

    /// Whether what is at `span` writes to a `var`: the overflow of any other
    /// value is one only the interpreter tells of.
    fn assigns(&self, span: Span) -> bool {
        self.program
            .source_map
            .locate(span)
            .is_some_and(|(file, at)| {
                let text = &file.source[at.start as usize..at.end as usize];
                ["+=", "-=", "++", "--"].iter().any(|op| text.contains(op))
            })
    }

    /// The place on screen of each control of these kinds, in order.
    fn controls(&self, kinds: &[&str]) -> Vec<usize> {
        self.screen
            .iter()
            .filter_map(|r| r.control.as_ref())
            .enumerate()
            .filter(|(_, c)| kinds.contains(&c.name))
            .map(|(at, _)| at)
            .collect()
    }

    /// The first button with this label.
    fn button(&self, label: &str) -> Option<usize> {
        let label = format!("Text {label:?} ");
        let mut at = 0;
        for (i, recorded) in self.screen.iter().enumerate() {
            let Some(control) = &recorded.control else {
                continue;
            };
            let inside = self.screen.get(i + 1);
            if control.name == "Button" && inside.is_some_and(|t| t.line.starts_with(&label)) {
                return Some(at);
            }
            at += 1;
        }
        None
    }

    /// Uses control `at` of the screen, or says why a person could not.
    fn act(&mut self, at: usize, verb: &str, text: &str, ratio: f32) -> Result<(), String> {
        let control = self
            .screen
            .iter()
            .filter_map(|r| r.control.as_ref())
            .nth(at)
            .ok_or_else(|| format!("there is no control {at}"))?;
        let (elem, enabled, range) = (control.elem, control.enabled, control.range);
        let name = control.name;
        let kind = match name {
            "TextField" => Handled::TextInput,
            "Slider" => Handled::PointerDrag,
            _ => Handled::Tap,
        };
        let mut step = format!("{verb} {at}");
        let mut along = 0.0;
        match (self.session.place_of(elem, kind), verb) {
            // What is typed at a disabled field goes to the one with focus.
            (Some(place), _) if !enabled => self.session.press(place),
            (Some(place), "append") => self.session.append(place, text),
            (Some(place), "clear") => self.session.clear(place),
            (Some(place), "submit") => self.session.submit(place),
            (Some(place), "slide") => along = self.session.slide(place, ratio),
            (Some(place), _) => self.session.press(place),
            // Some controls have nothing there to press while disabled.
            (None, _) if !enabled => {}
            (None, _) => {
                return Err(format!("control {at}, a {name}, is nowhere to press"));
            }
        }
        match verb {
            "append" => {
                let _ = write!(step, " {text}");
            }
            "slide" => {
                let (min, max) = range;
                let _ = write!(step, " {:?}", min + along * (max - min));
            }
            _ => {}
        }
        self.show(step, enabled.then_some(()));
        Ok(())
    }

    fn wait_until(&mut self, ms: u64) {
        let due = self
            .session
            .interp
            .next_virtual_timer_ms()
            .is_some_and(|wake| wake <= ms);
        self.session.advance(ms);
        self.show(format!("wait {ms}"), due.then_some(()));
    }

    fn run(&mut self, step: &Step) -> Result<(), String> {
        let nth = |this: &Self, kinds: &[&str], n: usize| {
            this.controls(kinds)
                .get(n)
                .copied()
                .ok_or_else(|| format!("{step:?}: there are not that many on screen"))
        };
        let field = |this: &Self, n| nth(this, &["TextField"], n);
        match step {
            Step::Tap(label) => {
                let at = self
                    .button(label)
                    .ok_or_else(|| format!("no button is labelled {label:?}"))?;
                self.act(at, "tap", "", 0.0)
            }
            Step::Toggle(n) => {
                let at = nth(self, &["Toggle", "Checkbox"], *n)?;
                self.act(at, "toggle", "", 0.0)
            }
            Step::Append(n, text) => self.act(field(self, *n)?, "append", text, 0.0),
            Step::Clear(n) => self.act(field(self, *n)?, "clear", "", 0.0),
            Step::Submit(n) => self.act(field(self, *n)?, "submit", "", 0.0),
            Step::Slide(n, ratio) => {
                let at = nth(self, &["Slider"], *n)?;
                self.act(at, "slide", "", *ratio)
            }
            Step::Wait(ms) => {
                self.wait_until(self.session.now_ms() + ms);
                Ok(())
            }
            Step::Window(said) => {
                let was = self.is;
                for (what, value) in said {
                    match what.as_str() {
                        "width" => self.session.size.0 = *value,
                        "height" => self.session.size.1 = *value,
                        "focused" => self.is[0] = *value > 0.0,
                        "dark" => self.is[1] = *value > 0.0,
                        "calm" => self.is[2] = *value > 0.0,
                        _ => return Err(format!("a window has no {what:?}")),
                    }
                }
                self.tell_window(was);
                Ok(())
            }
        }
    }

    /// Tells the program what its window is like now, and was. A system says
    /// that it is dark as it goes dark, and no window says it again.
    fn tell_window(&mut self, was: [bool; 3]) {
        let [focused, dark, calm] = self.is;
        self.session.focus_window(focused);
        if was[1] != dark {
            self.session.interp.set_system_dark(dark);
        }
        self.session.interp.set_reduced_motion(calm);
        let (w, h) = self.session.size;
        let [focused, dark, calm] = self.is.map(u8::from);
        self.show(format!("window {w} {h} {focused} {dark} {calm}"), None);
    }

    /// Uses what is on screen, whatever it is: each control in its turn, by
    /// its place, so one that a press brings in is reached too, and then the
    /// clock. The second round starts from where the first one led.
    fn explore(&mut self) -> Result<(), String> {
        let mut uses = 0;
        for (typed, ratios) in [("7", [0.3, 1.0]), ("é b", [0.0, 0.55])] {
            let mut at = 0;
            while uses < MOST_USES {
                let mut controls = self.screen.iter().filter_map(|r| r.control.as_ref());
                let Some(control) = controls.nth(at) else {
                    break;
                };
                uses += 1;
                match control.name {
                    "TextField" => {
                        self.act(at, "append", typed, 0.0)?;
                        self.act(at, "submit", "", 0.0)?;
                    }
                    "Slider" => {
                        for ratio in ratios {
                            self.act(at, "slide", "", ratio)?;
                        }
                    }
                    "Button" => self.act(at, "tap", "", 0.0)?,
                    _ => self.act(at, "toggle", "", 0.0)?,
                }
                at += 1;
            }
            for _ in 0..3 {
                let now = self.session.now_ms();
                let wake = self.session.interp.next_virtual_timer_ms();
                self.wait_until(wake.unwrap_or(now + 1000).max(now + 1));
            }
        }
        for (width, away) in [(480.0, true), (1280.0, false)] {
            self.session.size.0 = width;
            let was = std::mem::replace(&mut self.is, [!away, away, away]);
            self.tell_window(was);
        }
        Ok(())
    }

    /// Fails on a diagnostic the program was not meant to meet. A path no route
    /// matches and a row whose key another has are the page's own doing, and
    /// what is shown for them is compared.
    fn quiet(&self) -> Result<(), String> {
        let told = self.session.interp.errors().iter();
        let told: Vec<String> = told
            .filter(|e| {
                !matches!(
                    e,
                    CompileError::UnmatchedRoute { .. } | CompileError::DuplicateForKey { .. }
                )
            })
            .map(|e| self.program.source_map.render_line(e))
            .collect();
        if told.is_empty() {
            Ok(())
        } else {
            Err(format!("the interpreter reports\n  {}", told.join("\n  ")))
        }
    }
}

// ── The comparison ──────────────────────────────────────────────────────────

/// What a compiled view printed after a step.
#[derive(Default)]
struct Actual<'a> {
    step: &'a str,
    update: Option<bool>,
    overflow: Option<(u32, u32)>,
    wake: Option<u64>,
    state: Vec<i64>,
    lines: Vec<&'a str>,
    look: &'a str,
    /// Each element it sent, or nothing when they are those of the last step.
    picture: Option<&'a [&'a str]>,
    fault: Option<&'a str>,
}

/// Reads the steps of one entry from the lines the program printed for it.
fn actual<'a>(printed: &'a [&'a str]) -> Vec<Actual<'a>> {
    let mut steps: Vec<Actual<'a>> = Vec::new();
    let mut rest = printed;
    while let [line, after @ ..] = rest {
        rest = after;
        if let Some(step) = line.strip_prefix("@step ") {
            steps.push(Actual {
                step,
                ..Actual::default()
            });
            continue;
        }
        if steps.is_empty() {
            steps.push(Actual::default());
        }
        let Some(now) = steps.last_mut() else {
            continue;
        };
        if let Some(rest) = line.strip_prefix("@update ") {
            let mut words = rest.split(' ');
            now.update = words.next().and_then(|w| w.parse().ok());
            let mut at = words.map_while(|w| w.parse().ok());
            now.overflow = at.next().zip(at.next());
        } else if let Some(rest) = line.strip_prefix("@wake ") {
            now.wake = rest.parse().ok();
        } else if let Some(rest) = line.strip_prefix("@state") {
            now.state = rest.split(' ').filter_map(|n| n.parse().ok()).collect();
        } else if let Some(at) = line.strip_prefix("@look ") {
            now.look = at;
        } else if let Some(count) = line.strip_prefix("@picture ") {
            let (sent, after) = rest.split_at(count.parse().unwrap());
            now.picture = Some(sent);
            rest = after;
        } else if *line == "@still" {
        } else if let Some(rest) = line.strip_prefix("@fault ") {
            now.fault.get_or_insert(rest);
        } else {
            now.lines.push(line);
        }
    }
    steps
}

/// Whether `part` is in `whole` in the same order, perhaps with more between.
fn is_part_of(part: &[i64], whole: &[i64]) -> bool {
    let mut rest = whole.iter();
    part.iter().all(|n| rest.any(|m| m == n))
}

/// The first thing the two say differently, step by step.
fn difference(expected: &[Expected], actual: &[Actual<'_>], edition: Edition) -> Option<String> {
    fn line(l: Option<&str>) -> &str {
        l.map_or("nothing", str::trim)
    }
    let mut told: HashSet<(u32, u32)> = HashSet::new();
    let mut host = Host::new(WINDOW);
    let mut sent: &[&str] = &[];
    for (i, want) in expected.iter().enumerate() {
        let at = |what: String| Some(format!("step {i} (`{}`): {what}", want.step));
        let Some(got) = actual.get(i) else {
            return at("the compiled view stopped before it".to_owned());
        };
        if let Some(fault) = got.fault {
            return at(format!("the compiled view: {fault}"));
        }
        if got.step != want.step {
            return at(format!("the compiled view ran `{}`", got.step));
        }
        for n in 0..want.lines.len().max(got.lines.len()) {
            let (w, g) = (want.lines.get(n), got.lines.get(n));
            if w.map(String::as_str) != g.copied() {
                return at(format!(
                    "element {n}\n      interpreter: {}\n      native:      {}",
                    line(w.map(String::as_str)),
                    line(g.copied())
                ));
            }
        }
        // The mount has no update to answer with, and what a window says is
        // news to a view that reads it and to no other.
        let answers = i > 0 && !want.step.starts_with("window");
        if answers && got.update != want.update {
            let word = |u: Option<bool>| match u {
                None => "nothing to run",
                Some(true) => "a change",
                Some(false) => "no change",
            };
            return at(format!(
                "the interpreter saw {}, the compiled view says {}",
                word(want.update),
                word(got.update)
            ));
        }
        // The interpreter tells each place once, and all of a step's; an
        // update has room for one, and has it every time.
        told.extend(&want.overflow);
        let missed = got.overflow.is_none() && !want.overflow.is_empty();
        if missed || got.overflow.is_some_and(|place| !told.contains(&place)) {
            return at(format!(
                "in edition {} the interpreter overflowed at {:?}, the compiled view at {:?}",
                edition.as_str(),
                want.overflow,
                got.overflow
            ));
        }
        if got.wake != want.wake {
            return at(format!(
                "the next timer is due at {:?} in the interpreter and at {:?} natively",
                want.wake, got.wake
            ));
        }
        if !is_part_of(&got.state, &want.state) {
            return at(format!(
                "the module's state {:?} is not in the interpreter's {:?}",
                got.state, want.state
            ));
        }
        sent = got.picture.unwrap_or(sent);
        let drawn = host.draw(got.look, sent, want.size);
        let Some(want) = &want.drawn else {
            continue;
        };
        for n in 0..want.len().max(drawn.len()) {
            let (w, g) = (want.get(n), drawn.get(n));
            if w != g {
                return at(format!(
                    "piece {n} of the picture\n      interpreter: {}\n      native:      {}",
                    line(w.map(String::as_str)),
                    line(g.map(String::as_str))
                ));
            }
        }
    }
    (actual.len() > expected.len()).then(|| "the compiled view ran more steps".to_owned())
}

// ── Running it all ──────────────────────────────────────────────────────────

/// What became of a program in one edition.
enum Outcome {
    /// Refused, for this reason.
    Refused(String),
    /// Compiled, with what the interpreter shows for its script.
    Compiled {
        module: String,
        expected: Vec<Expected>,
    },
    /// Neither, which fails the test.
    Failed(String),
}

/// Runs `job` on each index below `count`, on as many threads as there are
/// cores, each with room for the recursion of a debug build.
fn in_parallel<T: Send>(count: usize, job: impl Fn(usize) -> T + Sync) -> Vec<T> {
    let next = AtomicUsize::new(0);
    let done = Mutex::new(Vec::with_capacity(count));
    let cores = std::thread::available_parallelism().map_or(4, std::num::NonZero::get);
    std::thread::scope(|scope| {
        for _ in 0..cores.min(count) {
            let work = || {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= count {
                        break;
                    }
                    let result = job(i);
                    done.lock().unwrap().push((i, result));
                }
            };
            std::thread::Builder::new()
                .stack_size(32 << 20)
                .spawn_scoped(scope, work)
                .unwrap();
        }
    });
    let mut done = done.into_inner().unwrap();
    done.sort_by_key(|(i, _)| *i);
    done.into_iter().map(|(_, result)| result).collect()
}

/// What a panic said.
fn said(panic: &(dyn std::any::Any + Send)) -> &str {
    panic
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| panic.downcast_ref::<&str>().copied())
        .unwrap_or("no message")
}

/// The reason in a refusal, with the word it points at, which says which
/// attribute or element it is about. `None` when it is no refusal.
fn reason(program: &ResolvedProgram, refusal: &str) -> Option<String> {
    let (at, reason) = refusal.split_once(": error[aot]: ")?;
    let mut parts = at.rsplitn(3, ':');
    let column: usize = parts.next().and_then(|n| n.parse().ok()).unwrap_or(1);
    let line: usize = parts.next().and_then(|n| n.parse().ok()).unwrap_or(1);
    let file = parts.next().unwrap_or("");
    let entries = program.source_map.entries();
    let source = entries.iter().find(|e| e.file == file)?;
    let from = source.source.lines().nth(line - 1)?.get(column - 1..)?;
    let word = from
        .find(|c: char| !c.is_alphanumeric() && c != '_')
        .map_or(from, |end| &from[..end]);
    Some(if word.is_empty() {
        reason.to_owned()
    } else {
        format!("{reason}: `{word}`")
    })
}

fn outcome(entry: &Entry, edition: Edition) -> Outcome {
    let (program, theme) = entry.resolve(edition);
    let made = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        compile(&program, &theme).map(|view| view.module())
    }));
    let module = match made {
        Ok(Ok(module)) => module,
        Ok(Err(refusal)) => {
            return reason(&program, &refusal).map_or_else(
                || Outcome::Failed(format!("refused with no `error[aot]`: {refusal}")),
                Outcome::Refused,
            );
        }
        Err(panic) => {
            return Outcome::Failed(format!("the native backend panicked: {}", said(&*panic)));
        }
    };
    let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut reference = Reference::mount(&program, theme);
        for step in &entry.steps {
            reference.run(step)?;
        }
        reference.explore()?;
        reference.quiet()?;
        Ok::<_, String>(reference.shown)
    }));
    match ran {
        Ok(Ok(expected)) => Outcome::Compiled { module, expected },
        Ok(Err(why)) => Outcome::Failed(why),
        Err(panic) => Outcome::Failed(format!("the interpreter panicked: {}", said(&*panic))),
    }
}

/// A compiled program, by its place in the corpus.
struct Built<'a> {
    entry: &'a Entry,
    edition: Edition,
    module: String,
    expected: Vec<Expected>,
}

impl Built<'_> {
    /// The program's name as a Rust module, which `rustc` puts in a message.
    fn module_name(&self, i: usize) -> String {
        let name: String = self
            .entry
            .name
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        format!("p{i}_{}_{}", name.to_lowercase(), self.edition.as_str())
    }
}

/// Writes the crate that holds `programs`, builds it, runs it, and compares.
/// Building many at once is what makes this take seconds: one `rustc` and one
/// link for each would take minutes.
fn check_crate(dir: &Path, programs: &[Built<'_>]) -> Vec<String> {
    fs::create_dir_all(dir).unwrap();
    fs::write(dir.join("host.rs"), include_str!("native_host.rs")).unwrap();
    let mut main = String::from("#[macro_use]\npub mod host;\n");
    let mut table = String::new();
    let mut scripts = String::new();
    let mut names = Vec::with_capacity(programs.len());
    for (i, program) in programs.iter().enumerate() {
        let name = program.module_name(i);
        fs::write(dir.join(format!("{name}.rs")), &program.module).unwrap();
        let _ = writeln!(main, "pub mod {name};\nmounted!({name});");
        let _ = writeln!(
            table,
            "    host::Entry {{ name: {name:?}, edition: {name}::EDITION, schema: {name}::SCHEMA, mount: |clock| {name}::View::with_wall_clock(clock).map(|v| Box::new(v) as _) }},"
        );
        let _ = writeln!(scripts, "= {name} {} {CLOCK}", program.edition.as_str());
        for step in program.expected.iter().skip(1) {
            let _ = writeln!(scripts, "{}", step.step);
        }
        names.push(name);
    }
    let _ = writeln!(
        main,
        "const SCHEMA: u32 = 10;\nfn main() {{\n    host::run(&[\n{table}    ]);\n}}"
    );
    let main_path = dir.join("main.rs");
    fs::write(&main_path, main).unwrap();
    let script_path = dir.join("scripts.txt");
    fs::write(&script_path, scripts).unwrap();
    let exe = dir.join(format!("host{}", std::env::consts::EXE_SUFFIX));
    if let Err(errors) = rustc(&main_path, &exe) {
        return vec![format!("rustc rejects generated code:\n{errors}")];
    }
    let printed = finished(&exe, &[&script_path]);
    let lines: Vec<&str> = printed.lines().collect();
    let starts: BTreeMap<&str, usize> = lines
        .iter()
        .enumerate()
        .filter_map(|(at, line)| Some((line.strip_prefix("@entry ")?, at + 1)))
        .collect();
    let mut problems = Vec::new();
    for (name, program) in names.iter().zip(programs) {
        let from = starts.get(name.as_str()).copied().unwrap_or(lines.len());
        let len = lines[from..]
            .iter()
            .take_while(|l| !l.starts_with("@entry "))
            .count();
        let steps = actual(&lines[from..from + len]);
        if let Some(what) = difference(&program.expected, &steps, program.edition) {
            problems.push(format!(
                "{} (edition {}): {what}",
                program.entry,
                program.edition.as_str()
            ));
        }
    }
    problems
}

/// A directory of this run, removed when it is dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("byard-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// What came of the whole corpus.
pub(super) struct Tally<'a> {
    /// Each reason, and what it keeps from compiling, in which editions.
    pub(super) refused: BTreeMap<String, BTreeMap<&'a str, Vec<Edition>>>,
    /// How many programs compiled, for each edition.
    pub(super) compiled: BTreeMap<&'static str, usize>,
    pub(super) problems: Vec<String>,
}

pub(super) fn run<'a>(name: &str, entries: &'a [Entry]) -> Tally<'a> {
    let runs: Vec<(&Entry, Edition)> = entries
        .iter()
        .flat_map(|entry| entry.editions.iter().map(move |&edition| (entry, edition)))
        .collect();
    let outcomes = in_parallel(runs.len(), |i| outcome(runs[i].0, runs[i].1));
    let mut tally = Tally {
        refused: BTreeMap::new(),
        compiled: BTreeMap::new(),
        problems: Vec::new(),
    };
    let mut built = Vec::new();
    for ((entry, edition), outcome) in runs.into_iter().zip(outcomes) {
        match outcome {
            Outcome::Refused(reason) => tally
                .refused
                .entry(reason)
                .or_default()
                .entry(&entry.name)
                .or_default()
                .push(edition),
            Outcome::Failed(why) => {
                tally
                    .problems
                    .push(format!("{entry} (edition {}): {why}", edition.as_str()));
            }
            Outcome::Compiled { module, expected } => {
                *tally.compiled.entry(edition.as_str()).or_default() += 1;
                built.push(Built {
                    entry,
                    edition,
                    module,
                    expected,
                });
            }
        }
    }
    let scratch = Scratch::new(name);
    // Crates of about the same size, by how much code is in each.
    let cores = std::thread::available_parallelism().map_or(4, std::num::NonZero::get);
    let crates = cores.min(built.len().div_ceil(4)).max(1);
    built.sort_by_key(|b| std::cmp::Reverse(b.module.len()));
    let mut shares: Vec<(usize, Vec<Built<'_>>)> = (0..crates).map(|_| (0, Vec::new())).collect();
    for program in built {
        if let Some((size, share)) = shares.iter_mut().min_by_key(|(size, _)| *size) {
            *size += program.module.len();
            share.push(program);
        }
    }
    let found = in_parallel(shares.len(), |i| {
        check_crate(&scratch.0.join(format!("crate{i}")), &shares[i].1)
    });
    tally.problems.extend(found.into_iter().flatten());
    tally.problems.sort();
    tally
}

/// Compares one program in both editions, after `steps` of its own.
pub(super) fn assert_equivalent(name: &str, source: &str) {
    let (steps, editions) = directives(name, source);
    let entry = Entry {
        name: name.to_owned(),
        line: None,
        source: Source::Text(source.to_owned()),
        editions,
        steps,
    };
    let entries = [entry];
    let tally = run(name, &entries);
    assert!(tally.problems.is_empty(), "{}", tally.problems.join("\n"));
    assert!(tally.refused.is_empty(), "{:?}", tally.refused);
}
