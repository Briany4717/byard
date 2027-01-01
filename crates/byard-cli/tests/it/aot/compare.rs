//! Compiled Byld held to the interpreter, a step at a time.
//!
//! # The script
//!
//! A program with no script of its own is explored: every control that takes
//! input is used in the order it is written, and then the clock moves to the
//! next timers, twice over; then the pointer goes over all that shows it, a
//! press is held on each and let go, and Tab goes round (`Reference::explore`). What to press is read off the
//! interpreter's own layout, and the window of the compiled view is sent the
//! same events, press by press and key by key. A fixture may go
//! first with steps of its own, a line each:
//!
//! | Line | Step |
//! |------|------|
//! | `//# tap: Add` | Presses the first button labelled `Add`. |
//! | `//# toggle: 0` | Flips the first `Toggle` or `Checkbox`, or picks a `RadioButton`. |
//! | `//# append: 0 text` | Types at the end of the first `TextField`. |
//! | `//# clear: 0` | Deletes all the first `TextField` holds. |
//! | `//# submit: 0` | Presses Enter in it. |
//! | `//# slide: 0 0.25` | Presses the first `Slider` a quarter of the way along. |
//! | `//# hover: 20 30` | Moves the pointer to that point. |
//! | `//# hold: 20 30` | Presses there and does not let go. |
//! | `//# release: 20 30` | Lets go there. |
//! | `//# twice: 20 30` | Presses there twice, as fast as a double press is. |
//! | `//# thrice: 20 30` | Presses there three times, as fast as that. |
//! | `//# wheel: 20 30 0 -3` | Turns the wheel there: no lines sideways, and three down. |
//! | `//# trackpad: 20 30 1 -3` | Scrolls in pixels. |
//! | `//# pinch: 20 30 1.5` | Pinches at that point by the given scale. |
//! | `//# rotate: 20 30 -15` | Rotates there by that many degrees. |
//! | `//# smart_zoom: 20 30` | Taps twice with two fingers. |
//! | `//# swipe: 20 30 0 0.4 1` | Goes back with two fingers there, that far each time. The first begins and the last lets go. |
//! | `//# key: Tab` | Presses that key and lets it go. |
//! | `//# wait: 300` | Lets that many milliseconds pass. |
//! | `//# window: width=480 dark=1` | Changes the window: `width`, `height`, and with 1 or 0 `focused`, `dark` and `calm` (less motion). |
//!
//! # What is compared
//!
//! After every step: the tree in order, with every text; the style of each
//! element, as layout read it; the value, the range and the state of each
//! control; the picture, with who has the keyboard and what is under the
//! pointer in it; whether another frame is asked for though nothing happens;
//! whether a `var` changed; where an assignment overflowed; when the next timer
//! is due; and the integer state the module exposes. Fixtures write what runs,
//! and in what order, to a text. The compiled view is also held to
//! what it promises alone: a control that has left the screen no longer
//! answers, and a screen that moved was announced as a change.

use byard_compiler::resolve::ViewDeclaration;
use std::collections::{BTreeMap, HashSet};
use std::fmt::{self, Write as _};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use byard_compiler::aot::compile_with_vectors;
use byard_compiler::diagnostics::{CompileError, Span};
use byard_compiler::edition::Edition;
use byard_compiler::interp::env::Value;
use byard_compiler::interp::eval::Recorded;
use byard_compiler::interp::events::EventKind as Handled;
use byard_compiler::interp::theme::Theme;
use byard_compiler::resolve::{ResolvedProgram, SourceFile, resolve_program_in};
use byard_compiler::vector::MsdfGlyph;

use super::harness::{Session, WINDOW, rustc};
use super::picture::{Views, asks, described};
use crate::guide::NoPackages;
use byard_core::platform::{EventKind, GesturePhase, InputEvent, InputPayload};

/// The time of day every program starts at.
const CLOCK: &str = "2026-11-05T09:30:00";

/// How many controls an exploration uses in all, for a page that grows with
/// every press.
const MOST_USES: usize = 48;

/// How many places the pointer goes to in an exploration.
const MOST_SPOTS: usize = 6;

/// How many elements a page may have grown to and still be gone over with the
/// pointer: one that doubles with every press is never done.
const MOST_ELEMENTS: usize = 200;

// ── The programs ────────────────────────────────────────────────────────────

/// Where a program is read from.
pub(super) enum Source {
    /// A project, or a `.byd` file on its own.
    Path(PathBuf),
    /// One file's text.
    Text(String),
    Sample(String, Vec<ViewDeclaration>),
    /// A conformance case, including its packages and declarations.
    Conformance(Box<crate::conformance::Case>),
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
            Source::Conformance(case) => (case.resolved(), Theme::byard_base()),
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

/// What the pointer does at a point.
#[derive(Clone, Copy, Debug)]
pub(super) enum Pointer {
    Hover,
    Hold,
    Release,
    Twice,
    Thrice,
}

/// A step a fixture asks for, by what a reader of it would call the control.
#[derive(Debug)]
pub(super) enum Step {
    Tap(String),
    Toggle(usize),
    Append(usize, String),
    Clear(usize),
    Submit(usize),
    Slide(usize, f32),
    /// The pointer does this at that point.
    Point(Pointer, (f32, f32)),
    /// The wheel turns by so many lines at that point.
    Wheel([f32; 4]),
    Gesture(EventKind, [f32; 4]),
    /// Two fingers go back at that point, as far as each of these.
    Swipe((f32, f32), Vec<f64>),
    Key(String),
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
        let point = |does| {
            let at = at.parse().unwrap_or_else(|_| wrong());
            Step::Point(does, (at, more.parse().unwrap_or_else(|_| wrong())))
        };
        steps.push(match verb {
            "hover" => point(Pointer::Hover),
            "hold" => point(Pointer::Hold),
            "release" => point(Pointer::Release),
            "twice" => point(Pointer::Twice),
            "thrice" => point(Pointer::Thrice),
            "wheel" => {
                let all: Vec<f32> = rest.split(' ').map_while(|n| n.parse().ok()).collect();
                Step::Wheel(all.try_into().unwrap_or_else(|_| wrong()))
            }
            "pinch" | "rotate" | "smart_zoom" | "trackpad" => {
                let kind = match verb {
                    "pinch" => EventKind::Pinch,
                    "rotate" => EventKind::Rotate,
                    "smart_zoom" => EventKind::SmartZoom,
                    _ => EventKind::Wheel,
                };
                let mut inputs = rest
                    .split_whitespace()
                    .map(|v| v.parse().unwrap_or_else(|_| wrong()));
                let mut read = || inputs.next().unwrap_or_else(|| wrong());
                let (x, y) = (read(), read());
                let a = if kind == EventKind::SmartZoom {
                    0.0
                } else {
                    read()
                };
                let b = if kind == EventKind::Wheel {
                    read()
                } else {
                    0.0
                };
                if inputs.next().is_some() {
                    wrong()
                }
                Step::Gesture(kind, [x, y, a, b])
            }
            "swipe" => {
                let all: Vec<f64> = rest.split(' ').map_while(|n| n.parse().ok()).collect();
                let [x, y, _, .., _] = all[..] else { wrong() };
                #[allow(clippy::cast_possible_truncation)]
                let at = (x as f32, y as f32);
                Step::Swipe(at, all[2..].to_vec())
            }
            "key" => Step::Key(rest.to_owned()),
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
    /// Whether a `var` changed.
    changed: bool,
    /// The assignments that overflowed in this step.
    overflow: Vec<(u32, u32)>,
    wake: Option<u64>,
    /// The `Int` state of the scopes that are always mounted.
    state: Vec<i64>,
    lines: Vec<String>,
    /// What the frame shows.
    drawn: Arc<Vec<String>>,
    /// What the program was sent, and the app clock after it.
    events: Vec<InputEvent>,
    now_ms: u64,
    /// How many frames were drawn for it.
    frames: usize,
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
    fn mount(
        program: &'a ResolvedProgram,
        theme: Theme,
        icons: Vec<(String, MsdfGlyph)>,
        preview: Option<&byard_compiler::preview::Preview>,
    ) -> Self {
        let mut session = Session::open_at(program, theme, preview);
        // The AOT visitor already has resident fields. Seed the interpreter too,
        // so worker completion cannot race the frame scheduling comparison.
        for (name, field) in icons {
            session.interp.provide_vector(name, field);
        }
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
        reference.show("mount".to_owned());
        reference
    }

    /// Draws a frame and keeps what it shows as the outcome of `step`.
    fn show(&mut self, step: String) {
        let mut overflow = Vec::new();
        for fault in self.session.interp.take_faults() {
            if let CompileError::IntOverflow { span, .. } = &fault
                && self.assigns(*span)
            {
                overflow.push((span.start, span.end));
            }
        }
        let frames = Self::frames(self.program);
        let mut frame = self.session.frame();
        for _ in 1..frames {
            frame = self.session.frame();
        }
        for fault in self.session.interp.take_faults() {
            if let CompileError::IntOverflow { span, .. } = &fault
                && self.assigns(*span)
            {
                overflow.push((span.start, span.end));
            }
        }
        let mut now = described(&frame);
        now.push(asks(self.session.interp.needs_another_frame()));
        let last = self.shown.last().map(|shown| &shown.drawn);
        let drawn = match last.filter(|last| ***last == now) {
            Some(same) => Arc::clone(same),
            None => Arc::new(now),
        };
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
            changed,
            overflow,
            wake,
            state,
            lines,
            drawn,
            events: std::mem::take(&mut self.session.sent),
            now_ms: self.session.now_ms(),
            frames,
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

    /// How many frames a step is given: what an element does with its size is
    /// only drawn at the next one.
    fn frames(program: &ResolvedProgram) -> usize {
        let mut files = program.source_map.entries().iter();
        let measures = files.any(|file| file.source.contains("on measure"));
        if measures { 3 } else { 1 }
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
        let (elem, enabled) = (control.elem, control.enabled);
        let name = control.name;
        let kind = match name {
            "TextField" => Handled::TextInput,
            "Slider" => Handled::PointerDrag,
            _ => Handled::Tap,
        };
        let mut step = format!("{verb} {at}");
        match (self.session.place_of(elem, kind), verb) {
            // What is typed at a disabled field goes to the one with focus.
            (Some(place), _) if !enabled => self.session.press(place),
            (Some(place), "append") => self.session.append(place, text),
            (Some(place), "clear") => self.session.clear(place),
            (Some(place), "submit") => self.session.submit(place),
            (Some(place), "slide") => {
                self.session.slide(place, ratio);
            }
            (Some(place), _) => self.session.press(place),
            // Some controls have nothing there to press while disabled, and a
            // button may have nothing to do (and a TextField with neither bind
            // nor value registers no edit handlers).
            (None, _) if !enabled || name == "Button" || name == "TextField" => {}
            (None, _) => {
                return Err(format!("control {at}, a {name}, is nowhere to press"));
            }
        }
        match verb {
            "append" => {
                let _ = write!(step, " {text}");
            }
            "slide" => {
                let _ = write!(step, " {ratio}");
            }
            _ => {}
        }
        self.show(step);
        Ok(())
    }

    fn wait_until(&mut self, ms: u64) {
        self.session.advance(ms);
        self.show(format!("wait {ms}"));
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
                let at = self.button(label).ok_or_else(|| {
                    let screen: Vec<&str> = self.screen.iter().map(|r| r.line.as_str()).collect();
                    format!("no button is labelled {label:?} in\n{}", screen.join("\n"))
                })?;
                self.act(at, "tap", "", 0.0)
            }
            Step::Toggle(n) => {
                let at = nth(self, &["Toggle", "Checkbox", "RadioButton"], *n)?;
                self.act(at, "toggle", "", 0.0)
            }
            Step::Append(n, text) => self.act(field(self, *n)?, "append", text, 0.0),
            Step::Clear(n) => self.act(field(self, *n)?, "clear", "", 0.0),
            Step::Submit(n) => self.act(field(self, *n)?, "submit", "", 0.0),
            Step::Slide(n, ratio) => {
                let at = nth(self, &["Slider"], *n)?;
                self.act(at, "slide", "", *ratio)
            }
            Step::Point(does, at) => {
                self.point(*does, *at);
                Ok(())
            }
            Step::Wheel([x, y, dx, dy]) => {
                self.session.wheel((*x, *y), (*dx, *dy));
                self.show(format!("wheel {x} {y} {dx} {dy}"));
                Ok(())
            }
            Step::Gesture(kind, [x, y, a, b]) => {
                let phase = GesturePhase::Changed;
                let pos = (*x, *y);
                let payload = match kind {
                    EventKind::Pinch => InputPayload::Pinch {
                        scale: f64::from(*a),
                        phase,
                    },
                    EventKind::Rotate => InputPayload::Rotate {
                        angle: f64::from(*a),
                        phase,
                    },
                    EventKind::SmartZoom => InputPayload::SmartZoom { at: pos },
                    EventKind::Wheel => InputPayload::Wheel {
                        phase,
                        precise: true,
                    },
                    _ => unreachable!(),
                };
                let delta = if *kind == EventKind::Wheel {
                    (*a, *b)
                } else {
                    (0.0, 0.0)
                };
                self.session.gesture(pos, *kind, payload, delta);
                self.show(format!("{step:?}"));
                Ok(())
            }
            Step::Swipe(at, went) => {
                let last = went.len() - 1;
                for (i, &progress) in went.iter().enumerate() {
                    let phase = match i {
                        0 => GesturePhase::Began,
                        i if i == last => GesturePhase::Ended,
                        _ => GesturePhase::Changed,
                    };
                    self.session.swipe(*at, phase, progress);
                    self.show(format!("swipe {at:?} {progress}"));
                }
                Ok(())
            }
            Step::Key(key) => {
                self.key(key);
                Ok(())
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
        let said = |kind, is| InputEvent {
            kind,
            payload: Some(InputPayload::Bool(is)),
            ..InputEvent::default()
        };
        self.session.sent.extend([
            InputEvent {
                kind: EventKind::SurfaceResized,
                pos: (w, h),
                ..InputEvent::default()
            },
            said(EventKind::SystemScheme, dark),
            said(EventKind::ReducedMotion, calm),
        ]);
        let [focused, dark, calm] = self.is.map(u8::from);
        self.show(format!("window {w} {h} {focused} {dark} {calm}"));
    }

    fn point(&mut self, does: Pointer, at: (f32, f32)) {
        match does {
            Pointer::Hover => self.session.hover(at),
            Pointer::Hold => self.session.hold(at),
            Pointer::Release => self.session.release(at),
            Pointer::Twice => self.session.press_times(at, 2),
            Pointer::Thrice => self.session.press_times(at, 3),
        }
        self.show(format!("{does:?} {} {}", at.0, at.1));
    }

    /// Presses a key and lets it go, with a frame while it is held.
    fn key(&mut self, key: &str) {
        self.session.key(key);
        self.show(format!("key {key}"));
        self.session.key_up(key);
        self.show(format!("key {key} up"));
    }

    /// Goes over all that answers to the pointer or shows it is there, and
    /// then round what takes the keyboard. Each is pressed: for a moment, and
    /// the last one for long.
    fn touch(&mut self) {
        let mut at = 0;
        while self.screen.len() < MOST_ELEMENTS {
            let mut spots: Vec<(f32, f32)> = Vec::new();
            for r in self.session.interp.router.pointer_rects() {
                let spot = (r.x + r.w / 2.0, r.y + r.h / 2.0);
                if !spots.contains(&spot) {
                    spots.push(spot);
                }
            }
            let Some(&spot) = spots.get(at).filter(|_| at < MOST_SPOTS) else {
                break;
            };
            self.point(Pointer::Hover, spot);
            self.point(Pointer::Hold, spot);
            if at + 1 == spots.len().min(MOST_SPOTS) {
                self.wait_until(self.session.now_ms() + 600);
            }
            self.point(Pointer::Release, spot);
            at += 1;
        }
        if at == 0 {
            return;
        }
        let (w, h) = self.session.size;
        self.point(Pointer::Hover, (w - 1.0, h - 1.0));
        for key in ["Tab", "Tab", " ", "Tab", "Enter"] {
            if self.screen.len() >= MOST_ELEMENTS {
                break;
            }
            self.key(key);
        }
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
        self.touch();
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

/// What a compiled view says of itself after a step.
#[derive(Default)]
struct Actual<'a> {
    wake: Option<u64>,
    overflow: Option<(u32, u32)>,
    state: Vec<i64>,
    lines: Vec<&'a str>,
    fault: Option<&'a str>,
}

fn actual(said: &[String]) -> Actual<'_> {
    let mut now = Actual::default();
    for line in said {
        if let Some(rest) = line.strip_prefix("@wake ") {
            now.wake = rest.parse().ok();
        } else if let Some(rest) = line.strip_prefix("@overflow ") {
            let mut at = rest.split(' ').map_while(|w| w.parse::<u32>().ok());
            if let Some(span) = at.next().zip(at.next()) {
                now.overflow = now.overflow.or(Some(span));
            }
        } else if let Some(rest) = line.strip_prefix("@state") {
            now.state = rest.split(' ').filter_map(|n| n.parse().ok()).collect();
        } else if let Some(rest) = line.strip_prefix("@fault ") {
            now.fault.get_or_insert(rest);
        } else {
            now.lines.push(line);
        }
    }
    now
}

/// Whether `part` is in `whole` in the same order, perhaps with more between.
fn is_part_of(part: &[i64], whole: &[i64]) -> bool {
    let mut rest = whole.iter();
    part.iter().all(|n| rest.any(|m| m == n))
}

/// The first thing the compiled view called `named` says differently, taken
/// through the same steps.
fn difference(
    expected: &[Expected],
    views: &Views,
    named: &str,
    edition: Edition,
) -> Option<String> {
    fn line(l: Option<&str>) -> &str {
        l.map_or("nothing", str::trim)
    }
    let mut told: HashSet<(u32, u32)> = HashSet::new();
    let mut host = views.open(named, WINDOW);
    for (i, want) in expected.iter().enumerate() {
        let at = |what: String| Some(format!("step {i} (`{}`): {what}", want.step));
        let drawn = host.draw(&want.events, want.now_ms, want.frames);
        let (did, said) = host.report();
        let got = actual(&said);
        if let Some(fault) = did.fault.as_deref().or(got.fault) {
            return at(format!("the compiled view: {fault}"));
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
        // The mount has no change to tell of, and what a window says is news to a
        // view that reads it and to no other.
        if i > 0 && !want.step.starts_with("window") && did.changed != want.changed {
            let word = |changed| if changed { "a change" } else { "no change" };
            return at(format!(
                "the interpreter saw {}, the compiled view says {}",
                word(want.changed),
                word(did.changed)
            ));
        }
        // The interpreter tells each place once, and all of a step's; an
        // update has room for one, and has it every time.
        told.extend(&want.overflow);
        let overflow = did.overflow.or(got.overflow);
        let missed = overflow.is_none() && !want.overflow.is_empty();
        if missed || overflow.is_some_and(|place| !told.contains(&place)) {
            return at(format!(
                "in edition {} the interpreter overflowed at {:?}, the compiled view at {:?}",
                edition.as_str(),
                want.overflow,
                overflow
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
        for n in 0..want.drawn.len().max(drawn.len()) {
            let (w, g) = (want.drawn.get(n), drawn.get(n));
            if w != g {
                return at(format!(
                    "piece {n} of the picture\n      interpreter: {}\n      native:      {}",
                    line(w.map(String::as_str)),
                    line(g.map(String::as_str))
                ));
            }
        }
    }
    None
}

// ── Running it all ──────────────────────────────────────────────────────────

struct WindowFrame {
    request: (f32, f32),
    transparent: bool,
    stretch: Option<(bool, bool)>,
    spec: String,
    size: (f32, f32),
    drawn: Vec<String>,
}

enum Checks {
    Single(Vec<Expected>),
    Windows(Vec<WindowFrame>),
}

fn window_description(s: &byard_core::SurfaceSpec) -> String {
    format!(
        "{:?} {:?} {:?} {:?} {:?} {:?} {} {} {} {} {} {:?} {:?}",
        s.name,
        s.title,
        s.position,
        s.min_size,
        s.max_size,
        s.titlebar_buttons_offset,
        s.titlebar == byard_core::Titlebar::Hidden,
        s.resizable,
        s.decorations,
        s.transparent,
        s.handles_close,
        s.layer.as_ref().map(|l| {
            use byard_core::surface::placement::Anchors;
            let m = l.margin;
            (
                [Anchors::TOP, Anchors::RIGHT, Anchors::BOTTOM, Anchors::LEFT]
                    .map(|a| l.anchors.contains(a)),
                [
                    format!("{:?}", l.layer),
                    format!("{:?}", l.keyboard),
                    format!("{:?}", l.input),
                    format!("{:?}", l.exclusive),
                ],
                [m.top, m.right, m.bottom, m.left],
            )
        }),
        s.layer.as_ref().and_then(|l| l.screen.as_deref())
    )
}

fn window_frames(
    program: &ResolvedProgram,
    theme: Theme,
    icons: Vec<(String, MsdfGlyph)>,
) -> Result<Checks, String> {
    let mut session = Session::open_with(program, theme);
    for (name, field) in icons {
        session.interp.provide_vector(name, field);
    }
    session.interp.set_wall_clock(CLOCK).unwrap();
    let mut right = byard_core::ScreenInfo::new("HDMI-A-1", 1600.0, 900.0);
    right.x = 1280.0;
    right.scale = 1.5;
    session.interp.set_screens(vec![
        byard_core::ScreenInfo::new("DP-1", 1280.0, 720.0),
        right,
    ]);
    session.interp.enable_surfaces();
    session.interp.tick();
    let mut out = Vec::new();
    session.interp.render_surfaces(
        &session.tree,
        &mut || {
            let mut frame = byard_core::frame::RenderFrame::new();
            frame.set_access_wanted(true);
            frame
        },
        &mut out,
    );
    // Configure stretched axes as a headless compositor would.
    let mut configured = false;
    for id in session.interp.surface_ids() {
        if let Some(spec) = session.interp.surface_spec(id)
            && spec.layer.is_some()
        {
            let (w, h) = spec.size;
            let right = spec.layer.as_ref().and_then(|l| l.screen.as_deref()) == Some("HDMI-A-1");
            let (width, height) = if right {
                (1600.0, 900.0)
            } else {
                (1280.0, 720.0)
            };
            session.interp.set_surface_size(
                id,
                (
                    if w == 0.0 { width } else { w },
                    if h == 0.0 { height } else { h },
                ),
            );
            configured = true;
        }
    }
    if configured {
        session.interp.tick();
        let mut next = Vec::new();
        session.interp.render_surfaces(
            &session.tree,
            &mut || {
                let mut frame = byard_core::frame::RenderFrame::new();
                frame.set_access_wanted(true);
                frame
            },
            &mut next,
        );
        for (id, frame) in next {
            out.retain(|(old, _)| *old != id);
            out.push((id, frame));
        }
    }
    session.assert_only_unmatched_routes();
    let mut frames = Vec::new();
    for id in session.interp.surface_ids() {
        let s = session
            .interp
            .surface_spec(id)
            .ok_or("missing surface description")?;
        let (_, frame) = out
            .iter()
            .find(|(got, _)| *got == id)
            .ok_or("missing initial frame")?;
        frames.push(WindowFrame {
            request: s.size,
            transparent: s.transparent,
            stretch: s.layer.as_ref().map(|l| {
                use byard_core::surface::placement::Anchors;
                (
                    l.anchors.contains(Anchors::LEFT | Anchors::RIGHT),
                    l.anchors.contains(Anchors::TOP | Anchors::BOTTOM),
                )
            }),
            spec: window_description(s),
            size: session
                .interp
                .surface_size(id)
                .ok_or("missing configured size")?,
            drawn: described(frame),
        });
    }
    Ok(Checks::Windows(frames))
}

fn compare_windows(expected: &[WindowFrame], views: &Views, entry: &str) -> Option<String> {
    let actual = views.surfaces(entry);
    if actual.len() != expected.len() {
        return Some(format!(
            "expected {} windows, got {actual:?}",
            expected.len()
        ));
    }
    let mut keys = HashSet::new();
    for (line, expected) in actual.iter().zip(expected) {
        let Some((key, spec)) = line.split_once(' ') else {
            return Some(format!("invalid window {line:?}"));
        };
        let mut fields = spec.splitn(3, ' ');
        let mut number = || fields.next().and_then(|v| v.parse::<f32>().ok());
        let (Some(w), Some(h)) = (number(), number()) else {
            return Some(format!("missing size {line}"));
        };
        let spec = fields.next().unwrap_or_default();
        if !keys.insert(key) || spec != expected.spec {
            return Some(format!("expected {}, got {line}", expected.spec));
        }
        let mut host = views.attach(&format!("select {key}"), expected.size);
        let request = host.configure(expected.transparent, (w, h), expected.stretch);
        if request != expected.request {
            return Some(format!(
                "expected {:?}, got {request:?} for {line}",
                expected.request
            ));
        }
        let mut drawn = host.draw(&[], 0, 1);
        let (did, _) = host.report();
        if let Some(fault) = did.fault {
            return Some(fault);
        }
        drawn.pop();
        if drawn != expected.drawn {
            let at = (0..drawn.len().max(expected.drawn.len()))
                .find(|&i| drawn.get(i) != expected.drawn.get(i))
                .unwrap();
            return Some(format!(
                "window {spec}, frame item {at}: interpreter {:?}, native {:?}",
                expected.drawn.get(at),
                drawn.get(at)
            ));
        }
    }
    None
}

/// What became of a program in one edition.
enum Outcome {
    /// Refused, for this reason.
    Refused(String),
    /// Compiled, with what the interpreter shows for its script.
    Compiled {
        module: String,
        expected: Checks,
        commands: bool,
    },
    /// Neither, which fails the test.
    Failed(String),
}

/// Runs `job` on each index below `count`, with room for debug recursion.
/// Limit concurrent rustc processes on smaller hosts without changing how
/// many programs go in each crate or which programs get compared.
fn in_parallel<T: Send>(count: usize, job: impl Fn(usize) -> T + Sync) -> Vec<T> {
    let next = AtomicUsize::new(0);
    let done = Mutex::new(Vec::with_capacity(count));
    let cores = std::thread::available_parallelism().map_or(4, std::num::NonZero::get);
    let workers = std::env::var("BYARD_EQUIVALENCE_JOBS")
        .ok()
        .and_then(|s| s.parse::<std::num::NonZeroUsize>().ok())
        .map_or(cores, |n| n.get().min(cores));
    std::thread::scope(|scope| {
        for _ in 0..workers.min(count) {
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
    let preview = match &entry.source {
        Source::Conformance(case) => case.preview(),
        _ => None,
    };
    let preview = match preview {
        None => None,
        Some(address) => match byard_compiler::preview::find(&program.previews, address) {
            Err(error) => return Outcome::Failed(error.to_string()),
            Ok(selected) => Some(selected),
        },
    };
    let made = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let read = |name: &str| match &entry.source {
            Source::Path(root) => std::fs::read(root.join(name)).map_err(|error| error.to_string()),
            // Guide snippets are self-contained apart from their example assets.
            _ => Ok(include_bytes!("../../../examples/dev_loop/src/icon.svg").to_vec()),
        };
        match preview {
            Some(selected) => {
                byard_compiler::aot::compile_preview_with_vectors(&program, &theme, selected, read)
            }
            None => compile_with_vectors(&program, &theme, read),
        }
        .map(|view| {
            (
                view.has_windows(),
                view.has_view_commands(),
                view.module(),
                view.into_vector_fields(),
            )
        })
    }));
    let (windows, commands, module, icons) = match made {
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
        if windows {
            if !entry.steps.is_empty() {
                return Err("window script requires surface-qualified steps".to_owned());
            }
            return window_frames(&program, theme, icons);
        }
        let mut reference = Reference::mount(&program, theme, icons, preview);
        for step in &entry.steps {
            reference.run(step)?;
        }
        reference.explore()?;
        reference.quiet()?;
        Ok::<_, String>(Checks::Single(reference.shown))
    }));
    match ran {
        Ok(Ok(expected)) => Outcome::Compiled {
            module,
            expected,
            commands,
        },
        Ok(Err(why)) => Outcome::Failed(why),
        Err(panic) => Outcome::Failed(format!("the interpreter panicked: {}", said(&*panic))),
    }
}

/// A compiled program, by its place in the corpus.
struct Built<'a> {
    entry: &'a Entry,
    edition: Edition,
    module: String,
    commands: bool,
    expected: Checks,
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
        format!(
            "p{i}_{}_{}",
            name.split('_')
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join("_")
                .to_ascii_lowercase(),
            self.edition.as_str()
        )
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
    let mut names = Vec::with_capacity(programs.len());
    for (i, program) in programs.iter().enumerate() {
        let name = program.module_name(i);
        fs::write(dir.join(format!("{name}.rs")), &program.module).unwrap();
        let roots = if matches!(&program.expected, Checks::Windows(_)) {
            ", windows"
        } else {
            ""
        };
        let commands = if program.commands {
            ";take_platform_commands"
        } else {
            ""
        };
        let _ = writeln!(main, "pub mod {name};\nmounted!({name}{roots}{commands});");
        let _ = writeln!(
            table,
            "    host::Entry {{ name: {name:?}, edition: {name}::EDITION, schema: {name}::SCHEMA, mount: |clock| {name}::View::with_wall_clock(clock).map(|v| Box::new(v) as _) }},"
        );
        names.push(name);
    }
    let _ = writeln!(
        main,
        "const SCHEMA: u32 = 22;\nfn main() {{\n    host::run(&[\n{table}    ]);\n}}"
    );
    let main_path = dir.join("main.rs");
    fs::write(&main_path, main).unwrap();
    let exe = dir.join(format!("host{}", std::env::consts::EXE_SUFFIX));
    if let Err(errors) = rustc(&main_path, &exe) {
        return vec![format!("rustc rejects generated code:\n{errors}")];
    }
    let views = Views::start(&exe);
    let mut problems = Vec::new();
    for (name, program) in names.iter().zip(programs) {
        let entry = format!("{name} {} {CLOCK}", program.edition.as_str());
        let problem = match &program.expected {
            Checks::Single(expected) => difference(expected, &views, &entry, program.edition),
            Checks::Windows(expected) => compare_windows(expected, &views, &entry),
        };
        if let Some(what) = problem {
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
            Outcome::Compiled {
                module,
                expected,
                commands,
            } => {
                *tally.compiled.entry(edition.as_str()).or_default() += 1;
                built.push(Built {
                    entry,
                    edition,
                    module,
                    commands,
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
