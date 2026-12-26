//! `byard shot`: render a project to a PNG, headlessly.
//!
//! The same program `byard dev` and a shipped `App` run (the manifest, the
//! theme and its fonts, every `.byd`, the packages), through the same
//! interpreter and the same GPU encoder, drawn into an offscreen texture
//! instead of a window. Nothing appears on screen, so nothing else on the
//! screen can cover it, and no stray click can change it.
//!
//! This exists because looking at the result is the only check that catches
//! a wrong picture: every text-rendering defect fixed alongside it passed its
//! tests and was obvious in a screenshot. A screenshot of a live window is
//! the right tool when a person is watching; this is the one that works when
//! the machine is busy, and the one a script can repeat exactly.
//!
//! It can also press keys and type (`--key`, `--type`), in order with `--tap`,
//! so a text field's caret and selection can be drawn without a window
//! (RFC-0041 §7).

use std::path::Path;
use std::sync::Arc;

use byard_compiler::interp::eval::Interpreter;
use byard_compiler::parser::ast::ViewDecl;
use byard_compiler::preview::{NotRun, Preview, Scheme};
use byard_core::ScreenInfo;
use byard_core::encoder::EncoderSubsystem;
use byard_core::frame::{RenderFrame, Viewport};
use byard_core::platform::{EventKind, InputEvent};
use byard_core::surface::KeyboardMode;
use byard_core::{SurfaceId, SurfaceKind};

use super::screens::{Canvas, Compositor};

use crate::deps::resolve_project;
use crate::manifest::Manifest;
use crate::style;

/// Where the platform's window buttons sit over a headless window (RFC-0073
/// §1): the traffic lights' width on macOS, the caption buttons' on the
/// platforms that draw them, and nothing in full screen (a shot is never
/// full screen).
#[must_use]
pub fn headless_safe_insets() -> byard_core::SafeInsets {
    #[cfg(target_os = "macos")]
    {
        byard_core::SafeInsets {
            left: 74.0,
            ..byard_core::SafeInsets::ZERO
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        byard_core::SafeInsets {
            right: 138.0,
            ..byard_core::SafeInsets::ZERO
        }
    }
}

/// The height of the placeholder title bar, logical pixels.
const TITLEBAR_PLACEHOLDER_HEIGHT: f32 = 38.0;
/// The width of one caption button, as Windows draws them.
const CAPTION_BUTTON_WIDTH: f32 = 46.0;

/// Draws the platform buttons' area over a headless window with a hidden
/// title bar (RFC-0073 §1): the macOS traffic lights on the left and the
/// Windows caption buttons on the right, so a layout can be checked against
/// either. `offset` is the window's `titlebar_buttons_offset`, which moves the
/// traffic lights only.
fn draw_titlebar_placeholder(
    frame: &mut byard_core::frame::RenderFrame,
    size: (f32, f32),
    offset: (f32, f32),
) {
    use byard_core::frame::{BoxInstance, Transform};

    let height = TITLEBAR_PLACEHOLDER_HEIGHT.min(size.1);
    let middle = height / 2.0;
    // The traffic lights, in their order: close, minimise, zoom.
    for (index, color) in [
        [0.90, 0.30, 0.30, 1.0],
        [0.95, 0.75, 0.20, 1.0],
        [0.30, 0.80, 0.35, 1.0],
    ]
    .into_iter()
    .enumerate()
    {
        #[allow(clippy::cast_precision_loss)]
        let x = 14.0 + 20.0 * index as f32;
        frame.push_instance(BoxInstance {
            rect: [x + offset.0, middle - 6.0 + offset.1, 12.0, 12.0],
            color,
            radii: [6.0; 4],
            transform: Transform::IDENTITY,
            smooth: 0.0,
        });
    }
    // The caption buttons, right-aligned as Windows places them.
    for index in 0..3 {
        #[allow(clippy::cast_precision_loss)]
        let centre = size.0 - CAPTION_BUTTON_WIDTH * (2.5 - index as f32);
        match index {
            0 => push_stroke(frame, (centre - 5.0, middle), (centre + 5.0, middle), 1.0),
            1 => {
                let (l, t, r, b) = (centre - 5.0, middle - 5.0, centre + 5.0, middle + 5.0);
                push_stroke(frame, (l, t), (r, t), 1.0);
                push_stroke(frame, (r, t), (r, b), 1.0);
                push_stroke(frame, (r, b), (l, b), 1.0);
                push_stroke(frame, (l, b), (l, t), 1.0);
            }
            _ => {
                push_stroke(
                    frame,
                    (centre - 4.0, middle - 4.0),
                    (centre + 4.0, middle + 4.0),
                    1.0,
                );
                push_stroke(
                    frame,
                    (centre - 4.0, middle + 4.0),
                    (centre + 4.0, middle - 4.0),
                    1.0,
                );
            }
        }
    }
}

/// One thin line, as a rotated box, for the caption glyphs.
fn push_stroke(
    frame: &mut byard_core::frame::RenderFrame,
    a: (f32, f32),
    b: (f32, f32),
    thickness: f32,
) {
    use byard_core::frame::{BoxInstance, Transform};

    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let length = (dx * dx + dy * dy).sqrt();
    let (cx, cy) = (f32::midpoint(a.0, b.0), f32::midpoint(a.1, b.1));
    let transform = Transform {
        rotate: dy.atan2(dx),
        origin: [cx, cy],
        ..Transform::IDENTITY
    };
    frame.push_instance(BoxInstance {
        rect: [cx - length / 2.0, cy - thickness / 2.0, length, thickness],
        color: [0.75, 0.75, 0.75, 1.0],
        radii: [thickness / 2.0; 4],
        transform,
        smooth: 0.0,
    });
}

/// A key to press: its name as the platform reports it, and the modifiers held.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Key {
    /// `ArrowLeft`, `Backspace`, `a`.
    pub name: String,
    /// What is held while it is pressed.
    pub mods: byard_core::KeyModifiers,
}

/// One thing `byard shot` does before the picture (RFC-0041 §7).
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    /// Tap a logical point.
    Tap(f32, f32),
    /// Press at a logical point and keep the button down (RFC-0056).
    Hold(f32, f32),
    /// Let go of the pointer at a logical point (RFC-0063).
    Release(f32, f32),
    /// Move the pointer to a logical point, pressing nothing (RFC-0056).
    Hover(f32, f32),
    /// Press at the first point, move to the second in [`DRAG_MOVES`] steps,
    /// a frame each, and let go there: a swipe, a scroll, a sheet pulled down.
    Drag((f32, f32), (f32, f32)),
    /// Press a key.
    Key(Key),
    /// Type text.
    Type(String),
    /// Let this many milliseconds of app time pass with no input (RFC-0058).
    Wait(u32),
    /// A trackpad pinch of this scale factor (RFC-0073 §3): `began`,
    /// `changed` with it, `ended`.
    Pinch(f32),
    /// A trackpad rotation of this many degrees (RFC-0073 §3), as a whole
    /// gesture.
    Rotate(f32),
    /// A two-finger swipe this way (RFC-0073 §3), as a whole gesture that
    /// travels 60% of the way.
    Swipe(byard_core::SwipeDirection),
    /// A smart zoom at a logical point (RFC-0073 §3).
    SmartZoom(f32, f32),
    /// Drop what `data` carries at its point (RFC-0073 §2): the drop hovers
    /// first, then is released, as a platform sends it.
    Drop(byard_core::DropData),
}

impl Step {
    /// The input this step is, as one frame's events at time `now`. `pointer`
    /// is where the pointer is, which is where a pinch, a rotation or a swipe
    /// happens: the platform delivers them at the cursor.
    fn events(&self, now: u32, pointer: (f32, f32)) -> Vec<InputEvent> {
        let time_ms = u64::from(now);
        match self {
            Self::Wait(_) => Vec::new(),
            Self::Tap(x, y) => [EventKind::PointerDown, EventKind::PointerUp]
                .into_iter()
                .map(|kind| InputEvent {
                    surface: byard_core::SurfaceId::MAIN,
                    kind,
                    pos: (*x, *y),
                    delta: (0.0, 0.0),
                    payload: None,
                    time_ms,
                    mods: byard_core::KeyModifiers::default(),
                    ..byard_core::InputEvent::default()
                })
                .collect(),
            // A pointer moves before it presses, and hover is driven by the
            // move; the button is never released, so the picture is a press
            // in progress: the morph, the ripple and `on pressed` are live.
            Self::Hold(x, y) => [EventKind::PointerMove, EventKind::PointerDown]
                .into_iter()
                .map(|kind| pointer_event(kind, *x, *y, time_ms))
                .collect(),
            Self::Release(x, y) => vec![pointer_event(EventKind::PointerUp, *x, *y, time_ms)],
            Self::Hover(x, y) => vec![pointer_event(EventKind::PointerMove, *x, *y, time_ms)],
            // Only the press: the moves and the release are frames of their
            // own (`Scene::apply`), because the router joins the moves of one
            // frame into one and a drag would arrive as a jump.
            Self::Drag((x0, y0), _) => [EventKind::PointerMove, EventKind::PointerDown]
                .into_iter()
                .map(|kind| pointer_event(kind, *x0, *y0, time_ms))
                .collect(),
            Self::Key(Key { name, mods }) => [EventKind::KeyDown, EventKind::KeyUp]
                .into_iter()
                .map(|kind| InputEvent {
                    surface: byard_core::SurfaceId::MAIN,
                    kind,
                    pos: (0.0, 0.0),
                    delta: (0.0, 0.0),
                    payload: Some(byard_core::platform::InputPayload::Key(name.clone())),
                    time_ms,
                    mods: *mods,
                    ..byard_core::InputEvent::default()
                })
                .collect(),
            // One event per character, all in the same frame, as a keyboard
            // delivers a burst of typing: it is one run to undo.
            Self::Type(text) => text
                .chars()
                .map(|c| InputEvent {
                    surface: byard_core::SurfaceId::MAIN,
                    kind: EventKind::TextInput,
                    pos: (0.0, 0.0),
                    delta: (0.0, 0.0),
                    payload: Some(byard_core::platform::InputPayload::Key(c.to_string())),
                    time_ms,
                    mods: byard_core::KeyModifiers::default(),
                    ..byard_core::InputEvent::default()
                })
                .collect(),
            Self::Pinch(_) | Self::Rotate(_) | Self::Swipe(_) | Self::SmartZoom(..) => {
                self.gesture_events(time_ms, pointer)
            }
            // RFC-0073 §2: the drop hovers first, then is released, which is
            // the order a platform delivers them in.
            Self::Drop(data) => [EventKind::DragOver, EventKind::Drop]
                .into_iter()
                .map(|kind| InputEvent {
                    surface: byard_core::SurfaceId::MAIN,
                    kind,
                    pos: data.at,
                    delta: (0.0, 0.0),
                    payload: Some(byard_core::platform::InputPayload::Drop(data.clone())),
                    time_ms,
                    mods: byard_core::KeyModifiers::default(),
                    ..Default::default()
                })
                .collect(),
        }
    }

    /// Each gesture is scripted as the whole of itself, so a handler sees the
    /// phases it would from hardware (RFC-0073 §3).
    fn gesture_events(&self, time_ms: u64, pointer: (f32, f32)) -> Vec<InputEvent> {
        match self {
            Self::Pinch(scale) => [
                (byard_core::GesturePhase::Began, 1.0),
                (byard_core::GesturePhase::Changed, *scale),
                (byard_core::GesturePhase::Ended, 1.0),
            ]
            .into_iter()
            .map(|(phase, scale)| {
                gesture_event(
                    EventKind::Pinch,
                    byard_core::platform::InputPayload::Pinch {
                        scale: f64::from(scale),
                        phase,
                    },
                    pointer,
                    time_ms,
                )
            })
            .collect(),
            Self::Rotate(angle) => [
                (byard_core::GesturePhase::Began, 0.0),
                (byard_core::GesturePhase::Changed, *angle),
                (byard_core::GesturePhase::Ended, 0.0),
            ]
            .into_iter()
            .map(|(phase, angle)| {
                gesture_event(
                    EventKind::Rotate,
                    byard_core::platform::InputPayload::Rotate {
                        angle: f64::from(angle),
                        phase,
                    },
                    pointer,
                    time_ms,
                )
            })
            .collect(),
            Self::Swipe(direction) => [
                (byard_core::GesturePhase::Began, 0.0),
                (byard_core::GesturePhase::Changed, 0.6),
                (byard_core::GesturePhase::Ended, 0.6),
            ]
            .into_iter()
            .map(|(phase, progress)| {
                gesture_event(
                    EventKind::Swipe,
                    byard_core::platform::InputPayload::Swipe {
                        direction: *direction,
                        phase,
                        progress,
                    },
                    pointer,
                    time_ms,
                )
            })
            .collect(),
            Self::SmartZoom(x, y) => vec![gesture_event(
                EventKind::SmartZoom,
                byard_core::platform::InputPayload::SmartZoom { at: (*x, *y) },
                (*x, *y),
                time_ms,
            )],
            _ => Vec::new(),
        }
    }
}

/// One gesture event at `pos`: gestures have no point of their own, so the
/// host puts them where the cursor is, and so does a scripted one.
fn gesture_event(
    kind: EventKind,
    payload: byard_core::platform::InputPayload,
    pos: (f32, f32),
    time_ms: u64,
) -> InputEvent {
    InputEvent {
        surface: byard_core::SurfaceId::MAIN,
        kind,
        pos,
        delta: (0.0, 0.0),
        payload: Some(payload),
        time_ms,
        mods: byard_core::KeyModifiers::default(),
        ..InputEvent::default()
    }
}

impl Step {
    /// Where the pointer is when this step starts, for a step that is a pointer's.
    pub fn first_point(&self) -> Option<(f32, f32)> {
        match self {
            Self::Tap(x, y) | Self::Hold(x, y) | Self::Release(x, y) | Self::Hover(x, y) => {
                Some((*x, *y))
            }
            Self::Drag(from, _) => Some(*from),
            Self::SmartZoom(x, y) => Some((*x, *y)),
            Self::Drop(data) => Some(data.at),
            Self::Key(_)
            | Self::Type(_)
            | Self::Wait(_)
            | Self::Pinch(_)
            | Self::Rotate(_)
            | Self::Swipe(_) => None,
        }
    }

    /// Where the pointer is when this step ends, for a step that moves it.
    fn last_point(&self) -> Option<(f32, f32)> {
        match self {
            Self::Drag(_, to) => Some(*to),
            Self::Pinch(_) | Self::Rotate(_) | Self::Swipe(_) => None,
            other => other.first_point(),
        }
    }

    /// Whether this step is a gesture that happens wherever the pointer is.
    fn is_pointer_gesture(&self) -> bool {
        matches!(self, Self::Pinch(_) | Self::Rotate(_) | Self::Swipe(_))
    }

    /// This step with every point moved by `-origin`: the points of the screens
    /// as the points of the surface whose top-left corner is `origin`.
    #[must_use]
    pub fn offset(&self, origin: (f32, f32)) -> Self {
        let at = |(x, y): (f32, f32)| (x - origin.0, y - origin.1);
        match self {
            Self::Tap(x, y) => {
                let (x, y) = at((*x, *y));
                Self::Tap(x, y)
            }
            Self::Hold(x, y) => {
                let (x, y) = at((*x, *y));
                Self::Hold(x, y)
            }
            Self::Release(x, y) => {
                let (x, y) = at((*x, *y));
                Self::Release(x, y)
            }
            Self::Hover(x, y) => {
                let (x, y) = at((*x, *y));
                Self::Hover(x, y)
            }
            Self::Drag(a, b) => Self::Drag(at(*a), at(*b)),
            Self::SmartZoom(x, y) => {
                let (x, y) = at((*x, *y));
                Self::SmartZoom(x, y)
            }
            Self::Drop(data) => {
                let mut data = data.clone();
                let (x, y) = at(data.at);
                data.at = (x, y);
                Self::Drop(data)
            }
            other => other.clone(),
        }
    }

    /// This step's input, for surface `surface` (RFC-0068 §6): in a program
    /// with windows every event names the surface it is for.
    fn events_on(
        &self,
        now: u32,
        surface: byard_core::SurfaceId,
        pointer: (f32, f32),
    ) -> Vec<InputEvent> {
        let mut events = self.events(now, pointer);
        for ev in &mut events {
            ev.surface = surface;
        }
        events
    }
}

/// How many moves a [`Step::Drag`] makes between the press and the release,
/// evenly spaced and a frame apart, so a handler that reads travel sees a
/// gesture and not a jump.
const DRAG_MOVES: u16 = 8;

/// A drag's two ends, press then release.
pub type Drag = ((f32, f32), (f32, f32));

/// Tells `surface` that it has the keyboard, or that it has lost it.
fn focus_event(surface: SurfaceId, on: bool, now: u32) -> InputEvent {
    InputEvent {
        surface,
        kind: EventKind::WindowFocus,
        payload: Some(byard_core::platform::InputPayload::Bool(on)),
        time_ms: u64::from(now),
        ..InputEvent::default()
    }
}

/// A pointer event at a logical point, with no payload or modifiers.
fn pointer_event(kind: EventKind, x: f32, y: f32, time_ms: u64) -> InputEvent {
    InputEvent {
        surface: byard_core::SurfaceId::MAIN,
        kind,
        pos: (x, y),
        delta: (0.0, 0.0),
        payload: None,
        time_ms,
        mods: byard_core::KeyModifiers::default(),
        ..byard_core::InputEvent::default()
    }
}

/// When set, `byard shot` draws every 16 ms frame up to `--at`, even once the
/// app is at rest. The output is the same; a test compares the two.
const SHOT_EVERY_FRAME: &str = "BYARD_SHOT_EVERY_FRAME";

/// What `byard shot` was asked to render.
pub struct ShotArgs<'a> {
    /// The project directory, `byard.toml` or `.byd`; the current project
    /// when absent.
    pub path: Option<&'a Path>,
    /// The view to draw instead of the root (RFC-0058).
    pub view: Option<&'a str>,
    /// Where the PNG goes, or `None` to draw none (a run that only wants the
    /// accessibility tree needs no GPU).
    pub out: Option<&'a Path>,
    /// Where to write the accessibility tree as indented text (RFC-0042 §6),
    /// built from the last frame as an assistive technology would be given it.
    pub a11y: Option<&'a Path>,
    /// Logical size of the viewport, or `None` for a preview's own size and
    /// else [`DEFAULT_SIZE`].
    pub size: Option<(u32, u32)>,
    /// Device pixels per logical pixel.
    pub scale: f32,
    /// The preview to draw instead of a view, by its address `View/name`
    /// (RFC-0077 §7).
    pub preview: Option<&'a str>,
    /// Draw every preview of the project into this directory instead, one
    /// PNG each, at the path [`picture_path`](byard_compiler::preview::picture_path)
    /// gives its address.
    pub previews: Option<&'a Path>,
    /// Milliseconds of app time to run before the picture is taken, so
    /// entrance animations and transitions have settled.
    pub at_ms: u32,
    /// The wall clock `now()` reads, fixed at this ISO time (RFC-0049), or
    /// `None` for the system's. `at_ms` advances it.
    pub wall_clock: Option<&'a str>,
    /// Start in the dark scheme (`Some(true)`), the light one, or whichever
    /// the manifest says (`None`).
    pub dark: Option<bool>,
    /// Whether the person asked the system for less motion.
    pub reduced_motion: bool,
    /// What to do before the picture is taken, in order: taps, key presses
    /// and typed text (RFC-0041 §7), one frame each.
    pub steps: &'a [Step],
    /// The window to draw, in a program with several (RFC-0068 §9): its `as`
    /// name, else its title. The steps are for it too.
    pub surface: Option<&'a str>,
    /// The simulated screens (RFC-0068 §9); one `screen-1` of `size` when
    /// absent.
    pub screens: Option<&'a [ScreenInfo]>,
    /// Which screen's instance of a surface made per screen `surface` names, or,
    /// without `surface`, the one screen to draw.
    pub screen: Option<&'a str>,
    /// The desktop it is drawn in (RFC-0083 §15).
    pub desktop: Option<&'a str>,
}

/// The size a shot is drawn at when neither `--size` nor a preview says one:
/// the scenario files' default (RFC-0058).
pub const DEFAULT_SIZE: (u32, u32) = byard_compiler::preview::DEFAULT_SIZE;

/// A project read and checked, ready to be run any number of times.
pub struct Project {
    manifest: Manifest,
    program: byard_compiler::resolve::ResolvedProgram,
    /// The diagnostics loading it printed: all warnings, since an error stops
    /// the load.
    warned: Vec<byard_compiler::CompileError>,
}

impl Project {
    /// Reads the project at `path` (the current one when absent) and runs the
    /// same check as `byard check` over every view and branch, not just the
    /// root's first frame: a picture of a program `check` rejects shows
    /// something the program does not mean (an attribute that failed to type
    /// is dropped and the box is drawn without it). Warnings print and do not
    /// stop the run, as in `check`. `what` is the verb for the refusal of a
    /// library: "render", "test".
    pub fn load(path: Option<&Path>, what: &str) -> Result<Self, String> {
        let manifest = Manifest::discover(path).map_err(|e| e.to_string())?;
        manifest.require_app(what).map_err(|e| e.to_string())?;
        let (program, _) = resolve_project(&manifest).map_err(|e| e.to_string())?;
        let diagnostics = crate::commands::check::check_program_with_theme(
            &program,
            manifest.theme.clone(),
            &manifest.project_root,
        );
        if !diagnostics.is_empty() {
            crate::commands::check::print_diagnostics(&diagnostics, &program.source_map, false);
        }
        let n = diagnostics.iter().filter(|d| !d.is_warning()).count();
        if n > 0 {
            style::err(&format!(
                "{n} error{}; {} (`byard check` rejects this program)",
                if n == 1 { "" } else { "s" },
                match what {
                    "render" => "no picture drawn",
                    "build" => "nothing built",
                    _ => "no test run",
                }
            ));
            return Err(String::new());
        }
        if byard_compiler::parser::ast::root_view(&program.views).is_none() {
            return Err("the program declares no `View`".into());
        }
        Ok(Self {
            manifest,
            program,
            warned: diagnostics,
        })
    }

    /// The manifest, the program, and what the check said of it.
    pub fn into_parts(
        self,
    ) -> (
        Manifest,
        byard_compiler::resolve::ResolvedProgram,
        Vec<byard_compiler::CompileError>,
    ) {
        (self.manifest, self.program, self.warned)
    }

    /// Whether loading the project already told what `fault` tells, at the
    /// same place: a divisor written as zero is a warning before it is ever
    /// divided by, and once is enough.
    fn already_warned(&self, fault: &byard_compiler::CompileError) -> bool {
        self.warned
            .iter()
            .any(|w| w.kind() == fault.kind() && w.span() == fault.span())
    }

    /// The directory of the project, where `tests/` is.
    pub fn root(&self) -> &Path {
        &self.manifest.project_root
    }

    /// The desktop `name` for this project, by its path from `from`.
    pub fn desktop(&self, name: &str, from: &Path) -> Result<byard_desktop::Scene, String> {
        byard_desktop::Scene::of_project(name, from, self.root())
    }

    /// The files the program's spans point into, to show where something
    /// happened.
    pub fn source_map(&self) -> &byard_compiler::resolve::SourceMap {
        &self.program.source_map
    }

    /// The view to draw: the one named, or the root. A name that is not a
    /// view, or a view that needs arguments, is an error that says what to do
    /// (RFC-0058).
    pub fn view(&self, name: Option<&str>) -> Result<&ViewDecl, String> {
        pick_view(&self.program.views, name)
    }

    /// The preview at `address` (`View/name`, RFC-0077 §7), or an error that
    /// names the closest ones.
    pub fn preview(&self, address: &str) -> Result<&Preview, String> {
        byard_compiler::preview::find(&self.program.previews, address).map_err(|e| e.to_string())
    }

    /// Every preview of the project, in file order.
    pub fn previews(&self) -> &[Preview] {
        &self.program.previews
    }
}

/// The view `name` names among `views`, or the root when there is no name.
pub fn pick_view<'a>(views: &'a [ViewDecl], name: Option<&str>) -> Result<&'a ViewDecl, String> {
    let Some(name) = name else {
        return byard_compiler::parser::ast::root_view(views)
            .ok_or_else(|| "this project has no views".to_string());
    };
    let Some(view) = views.iter().find(|v| v.name.as_str() == name) else {
        let mut near: Vec<(usize, &str)> = views
            .iter()
            .map(|v| v.name.as_str())
            .map(|n| (byard_compiler::util::levenshtein(name, n), n))
            .collect();
        near.sort_unstable();
        near.dedup();
        let near: Vec<&str> = near.into_iter().take(5).map(|(_, n)| n).collect();
        return Err(format!(
            "no view `{name}` in this project; closest: {}",
            near.join(", ")
        ));
    };
    let required: Vec<&str> = view
        .params
        .iter()
        .filter(|p| p.default.is_none())
        .map(|p| p.name.as_str())
        .collect();
    if !required.is_empty() {
        return Err(format!(
            "view `{name}` has required parameters ({}), so it cannot be drawn on its own; \
             give them defaults or draw a view that has none",
            required.join(", ")
        ));
    }
    Ok(view)
}

/// A program running headlessly, one frame at a time: what `byard shot` and
/// `byard test` both drive.
pub struct Scene {
    interp: Interpreter,
    tree: Vec<byard_compiler::interp::eval::RenderNode>,
    frame: RenderFrame,
    now: u32,
    size: (f32, f32),
    access: bool,
    /// Off under `BYARD_SHOT_EVERY_FRAME`: see [`Scene::run_to`].
    skip_idle: bool,
    /// The windows of a program that has them (RFC-0068 §9); `None` for the
    /// one implicit window, which is `frame` above.
    windows: Option<Windows>,
    /// Where the last pointer step left the pointer: the surface and the point
    /// in its coordinates. A pinch, a rotation or a swipe happens there, as it
    /// would under a real cursor; `None` until a step puts the pointer down.
    pointer: Option<(SurfaceId, (f32, f32))>,
    /// The answers a scripted panel gives, and the relay their replies arrive
    /// on (RFC-0073 §5). Both `None` unless a test answers a dialog.
    dialog_answers: Option<byard_core::cap::system::DialogAnswers>,
    relay: Option<byard_core::relay::Relay>,
    /// Whether an answer was pushed and its reply not applied yet.
    dialog_waiting: bool,
}

/// What a [`Scene`] keeps of a program with surfaces: the last frame each was
/// drawn into, the simulated compositor that says where each is, and where
/// keys go.
struct Windows {
    frames: Vec<(SurfaceId, RenderFrame)>,
    /// The surface last tapped among those that take the keyboard.
    focus: Option<SurfaceId>,
    /// The surface that was last told it has the keyboard.
    told: Option<SurfaceId>,
    /// The surface a press is held on, which the pointer stays with until it is
    /// let go.
    capture: Option<SurfaceId>,
    /// The screens, and where each surface is on them.
    comp: Compositor,
    /// Whether `--screens` said the screens, so a lone window is on one among
    /// them and not the picture itself.
    explicit_screens: bool,
}

/// One surface of a [`Scene`], as the CLI needs it.
pub struct SurfaceView<'a> {
    /// Which surface it is.
    pub id: SurfaceId,
    /// The name `--surface` finds it by: its `as` name, else its namespace (a
    /// panel) or its title (a window).
    pub name: &'a str,
    /// Its title.
    pub title: &'a str,
    /// The size it is drawn at, logical pixels.
    pub size: (f32, f32),
    /// Its last frame.
    pub frame: &'a RenderFrame,
    /// What kind of surface it is.
    pub kind: SurfaceKind,
    /// Whether it is drawn with no background of its own (a panel, a popup), so
    /// its picture has transparent pixels.
    pub transparent: bool,
    /// The name of the screen it is on.
    pub screen: &'a str,
    /// Where it is in the layout of the screens, logical pixels.
    pub at: (f32, f32),
}

/// One line of the accessibility dump, with where its node is.
pub struct AccessLine {
    /// The line, with its indent.
    pub text: String,
    /// The surface it is on.
    pub surface: byard_core::SurfaceId,
    /// Where its node is on that surface, when it is a node.
    pub bounds: Option<byard_core::frame::Rect>,
}

/// What a [`Scene`] starts as.
pub struct SceneOptions<'a> {
    /// Logical size of the viewport.
    pub size: (u32, u32),
    /// The dark scheme, the light one, or the manifest's.
    pub dark: Option<bool>,
    /// Whether the person asked the system for less motion.
    pub reduced_motion: bool,
    /// The fixed wall clock, if any.
    pub wall_clock: Option<&'a str>,
    /// Build the accessibility tree on every frame.
    pub access: bool,
    /// The simulated screens of a program of windows and panels; one
    /// `screen-1` of `size` when absent (RFC-0068 §9).
    pub screens: Option<Vec<ScreenInfo>>,
    /// The answers a scripted `System` panel gives, when a test answers one
    /// (RFC-0073 §5). `None` keeps the platform out of it: an unanswered call
    /// is dropped as every capability call is in a headless scene.
    pub dialog_answers: Option<byard_core::cap::system::DialogAnswers>,
    /// The preview whose root is drawn, so its `answer` clauses stand in for
    /// the controllers (RFC-0077 §7). `None` for a view.
    pub preview: Option<&'a Preview>,
    /// What answers for the desktop's services (RFC-0083 §15). Without it they
    /// say nothing.
    pub desktop: Option<byard_desktop::Scene>,
}

/// How long a frame waits for work on another thread before it draws
/// without it.
const BACKGROUND_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

impl Scene {
    /// Starts `view` of `project` and runs its first frame.
    pub fn new(
        project: &Project,
        view: &ViewDecl,
        options: &SceneOptions<'_>,
    ) -> Result<Self, String> {
        let mut interp = Interpreter::new();
        // `after` and `every` count the scene's own frames, not the real time
        // they take to draw, as `App::shot` does.
        interp.use_virtual_timers();
        if let Some(iso) = options.wall_clock {
            interp
                .set_wall_clock(iso)
                .map_err(|e| format!("now: {e}"))?;
        }
        // As `check` does: the framework's own capabilities resolve, so a view
        // that injects `Http` renders its not-yet-loaded state instead of failing.
        interp.declare_controllers(&byard_core::cap::provided_names());
        // A test that answers a panel gets a real dispatcher for the scripted
        // `System` and a relay its reply arrives on (RFC-0073 §5). Nothing
        // else is registered: the other capabilities stay unbound, as they
        // are in a headless scene.
        let mut relay = None;
        if let Some(answers) = &options.dialog_answers {
            let io = byard_core::relay::Relay::new().map_err(|e| e.to_string())?;
            let mut registry = byard_core::bridge::ControllerRegistry::new();
            registry.insert(Arc::new(byard_core::cap::System::scripted(answers.clone())));
            let dispatcher = byard_core::bridge::Dispatcher::new(
                registry,
                io.io_handle(),
                io.io_result_sender(),
            );
            interp.set_dispatcher(dispatcher);
            relay = Some(io);
        }
        interp.set_theme(project.manifest.theme.clone());
        interp.set_asset_root(project.root());
        if let Some(dark) = options.dark {
            interp.set_theme_dark(dark);
        }
        interp.set_reduced_motion(options.reduced_motion);
        interp.load_views(&project.program.views);
        if let Some(desktop) = &options.desktop {
            interp.use_stand_in(desktop.stand_in());
        }
        // A preview answers its own calls, before any `inject` is lowered.
        if let Some(preview) = options.preview {
            interp.use_preview(preview);
        }
        // A program that writes `Window` is drawn by surface (RFC-0068 §9). Read
        // from the view that is drawn: `--view` can pick one that has none.
        let multi =
            byard_compiler::surfaces::surface_shape_of(&project.program.views, view).is_multi();
        #[allow(clippy::cast_precision_loss)]
        let screens = options.screens.clone().unwrap_or_else(|| {
            // The headless screen: one, of the shot's size (RFC-0068 §9).
            vec![ScreenInfo::new(
                "screen-1",
                options.size.0 as f32,
                options.size.1 as f32,
            )]
        });
        if multi {
            interp.enable_surfaces();
            interp.set_default_window_title(&project.manifest.name);
            interp.set_default_namespace(&project.manifest.name);
            interp.set_screens(screens.clone());
        }
        let known: Vec<&str> = project
            .program
            .views
            .iter()
            .map(|v| v.name.as_str())
            .collect();
        let tree = interp.lower_view(view, &known);
        #[allow(clippy::cast_precision_loss)]
        let size = (options.size.0 as f32, options.size.1 as f32);
        let mut scene = Self {
            interp,
            tree,
            frame: RenderFrame::new(),
            now: 0,
            size,
            access: options.access,
            skip_idle: std::env::var_os(SHOT_EVERY_FRAME).is_none(),
            pointer: None,
            windows: multi.then(|| Windows {
                frames: Vec::new(),
                focus: None,
                told: None,
                capture: None,
                explicit_screens: options.screens.is_some(),
                comp: Compositor::new(screens),
            }),
            dialog_answers: options.dialog_answers.clone(),
            relay,
            dialog_waiting: false,
        };
        scene.frame_with(&[]);
        Ok(scene)
    }

    /// Has the program hear what its desktop says that is new, on the next
    /// frame.
    pub fn hear_desktop(&mut self) {
        self.interp.hear_stand_in();
    }

    /// The calls a preview did not answer, so did not run (RFC-0077 §7).
    /// Empty for a view.
    pub fn not_run_in_preview(&self) -> &[NotRun] {
        self.interp.not_run_in_preview()
    }

    /// The faults of the program since the last call: what it did while
    /// running that has no right answer, each place once.
    pub fn take_faults(&mut self) -> Vec<byard_compiler::CompileError> {
        self.interp.take_faults()
    }

    /// Raises a platform view's event, as its OS half would, and runs the
    /// frame the handler settles on (RFC-0069 §11).
    pub fn emit_platform(
        &mut self,
        view: &str,
        event: &str,
        value: byard_core::bridge::HostValue,
    ) -> Result<(), String> {
        self.interp.emit_platform_event(view, event, value)?;
        self.frame_with(&[]);
        Ok(())
    }

    /// The commands a platform view has been sent, in order (RFC-0070 §4).
    pub fn platform_commands(&self, view: &str) -> Result<Vec<String>, String> {
        self.interp.platform_commands(view)
    }

    /// Whether the program has surfaces (windows, panels), and is drawn by
    /// surface.
    pub fn has_windows(&self) -> bool {
        self.windows.is_some()
    }

    /// The screens a program of surfaces is on.
    pub fn screens(&self) -> &[ScreenInfo] {
        self.windows.as_ref().map_or(&[], |w| w.comp.screens())
    }

    /// Whether the program has only one surface and it is a window, on the one
    /// screen nobody asked for: a shot of it is the window itself, as it was
    /// before there were screens to put it on (RFC-0068 §9).
    pub fn is_lone_window(&self) -> bool {
        let Some(w) = &self.windows else {
            return false;
        };
        let ids = self.interp.surface_ids();
        !w.explicit_screens
            && ids.len() == 1
            && self
                .interp
                .surface_spec(ids[0])
                .is_some_and(|s| s.kind == SurfaceKind::Window)
    }

    /// The surfaces that are open, in the order they opened, each with its last
    /// frame and where it is. Empty for a program with none.
    pub fn surfaces(&self) -> Vec<SurfaceView<'_>> {
        let Some(w) = &self.windows else {
            return Vec::new();
        };
        self.interp
            .surface_ids()
            .into_iter()
            .filter_map(|id| {
                let spec = self.interp.surface_spec(id)?;
                let frame = &w.frames.iter().find(|(i, _)| *i == id)?.1;
                let screens = w.comp.screens();
                Some(SurfaceView {
                    id,
                    name: &spec.name,
                    title: &spec.title,
                    size: self.interp.surface_size(id)?,
                    frame,
                    kind: spec.kind,
                    transparent: spec.transparent,
                    screen: w.comp.screen_name(id).unwrap_or(&screens[0].name),
                    at: w.comp.global(id).unwrap_or((screens[0].x, screens[0].y)),
                })
            })
            .collect()
    }

    /// The surface `name` names (an `as` name, else a namespace or a title), on
    /// `screen` when a surface of that name is made for each screen; or an error
    /// that lists them.
    pub fn surface_named_on(&self, name: &str, screen: Option<&str>) -> Result<SurfaceId, String> {
        let all = self.surfaces();
        let found: Vec<&SurfaceView<'_>> = all
            .iter()
            .filter(|s| s.name == name && screen.is_none_or(|on| s.screen == on))
            .collect();
        match found.as_slice() {
            [one] => Ok(one.id),
            [] if screen.is_some() && all.iter().any(|s| s.name == name) => Err(format!(
                "no surface named `{name}` on screen `{}`; it is on {}",
                screen.unwrap_or_default(),
                all.iter()
                    .filter(|s| s.name == name)
                    .map(|s| format!("`{}`", s.screen))
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
            [] => Err(format!(
                "no surface named `{name}`; the surfaces are {}",
                names_of(&all)
            )),
            many => Err(format!(
                "`{name}` is made once per screen, on {}; say which with `--screen NAME`",
                many.iter()
                    .map(|s| format!("`{}`", s.screen))
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
        }
    }

    /// The accessibility dump of every surface: each starts with a
    /// `Window "title"`, `Panel "namespace" @ DP-1` or `Popup "name" @ DP-1`
    /// line and has its tree indented below it (RFC-0068 §9). For a program with
    /// one implicit window, that window's tree as it is.
    pub fn access_lines(&self) -> Vec<AccessLine> {
        let main = SurfaceId::MAIN;
        let tree_lines = |surface, tree: &byard_core::access::AccessTree, indent: &str| {
            let text = tree.to_text();
            text.lines()
                .zip(&tree.nodes)
                .map(|(line, node)| AccessLine {
                    text: format!("{indent}{line}"),
                    surface,
                    bounds: Some(node.bounds),
                })
                .collect::<Vec<_>>()
        };
        if self.windows.is_none() {
            return self
                .frame
                .access()
                .map(|t| tree_lines(main, t, ""))
                .unwrap_or_default();
        }
        let mut out = Vec::new();
        for s in self.surfaces() {
            out.push(AccessLine {
                text: match s.kind {
                    SurfaceKind::Panel => format!("Panel {:?} @ {}", s.title, s.screen),
                    SurfaceKind::Popup => format!("Popup {:?} @ {}", s.title, s.screen),
                    _ => format!("Window {:?}", s.title),
                },
                surface: s.id,
                bounds: None,
            });
            if let Some(tree) = s.frame.access() {
                out.extend(tree_lines(s.id, tree, "  "));
            }
        }
        out
    }

    /// [`access_lines`](Self::access_lines) as text.
    pub fn access_text(&self) -> String {
        let mut out = String::new();
        for line in self.access_lines() {
            out.push_str(&line.text);
            out.push('\n');
        }
        out
    }

    /// Where keys go: the popup that has the grab, else the surface with the
    /// keyboard.
    fn key_surface(&self) -> SurfaceId {
        self.interp
            .grab_surface()
            .unwrap_or_else(|| self.keyboard_surface())
    }

    /// The surface with the keyboard: the panel that has it whole while it is
    /// shown (`keyboard: exclusive`), the one in front when there are several,
    /// else the surface last tapped, else the first.
    fn keyboard_surface(&self) -> SurfaceId {
        let ids = self.interp.surface_ids();
        ids.iter()
            .filter_map(|&id| {
                let layer = self.interp.surface_spec(id)?.layer.as_ref()?;
                (layer.keyboard == KeyboardMode::Exclusive).then_some((layer.layer, id))
            })
            .max_by_key(|(layer, _)| *layer)
            .map(|(_, id)| id)
            .or_else(|| {
                let focus = self.windows.as_ref()?.focus?;
                ids.contains(&focus).then_some(focus)
            })
            .or_else(|| ids.first().copied())
            .unwrap_or(SurfaceId::MAIN)
    }

    /// Queues the paths the next scripted panel answers with (RFC-0073 §5).
    ///
    /// A `byard test` step calls this; the next `System` panel call takes the
    /// answer instead of showing a dialog, and its reply lands a frame later.
    pub fn answer_dialog(&mut self, paths: Vec<String>) {
        if let Some(answers) = &self.dialog_answers {
            answers.push(paths);
            self.dialog_waiting = true;
        }
    }

    /// Applies a scripted panel's reply. When an answer was queued, waits for
    /// the reply (the call is dispatched to the runtime, so it lands a moment
    /// after the frame that placed it) rather than checking a view that has
    /// not seen it yet.
    fn drain_dialog_reply(&mut self) {
        if self.relay.is_none() {
            return;
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            let mut results = Vec::new();
            if let Some(relay) = self.relay.as_ref() {
                while let Some(result) = relay.try_recv_io_result() {
                    results.push(result);
                }
            }
            if !results.is_empty() {
                let _ = self.interp.apply_io_results(results);
                self.dialog_waiting = false;
                return;
            }
            if !self.dialog_waiting || std::time::Instant::now() >= deadline {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    /// One frame: the events, a tick, a full render. 16 ms pass.
    fn frame_with(&mut self, events: &[InputEvent]) {
        // A field the last frame asked for lands on this one, on any machine.
        self.interp.wait_for_background_work(BACKGROUND_WAIT);
        self.interp.set_now_ms(self.now);
        // RFC-0073 §1: a headless window with a hidden title bar still has
        // the platform's buttons over it, so the program reads the same
        // safe insets the placeholder is drawn at.
        let mut with_insets;
        let events = if self.windows.is_some() {
            let hidden: Vec<InputEvent> = self
                .interp
                .surface_ids()
                .into_iter()
                .filter(|id| {
                    self.interp
                        .surface_spec(*id)
                        .is_some_and(|s| s.titlebar == byard_core::Titlebar::Hidden)
                })
                .map(|id| InputEvent {
                    surface: id,
                    kind: EventKind::SafeInsets,
                    pos: (0.0, 0.0),
                    delta: (0.0, 0.0),
                    payload: Some(byard_core::platform::InputPayload::Insets(
                        headless_safe_insets(),
                    )),
                    time_ms: u64::from(self.now),
                    mods: byard_core::KeyModifiers::default(),
                    ..InputEvent::default()
                })
                .collect();
            if hidden.is_empty() {
                events
            } else {
                with_insets = events.to_vec();
                with_insets.extend(hidden);
                &with_insets
            }
        } else {
            events
        };
        self.interp.dispatch_events(events);
        self.interp.tick();
        self.drain_dialog_reply();
        if self.windows.is_some() {
            self.surface_frames();
            self.now += 16;
            return;
        }
        self.frame = RenderFrame::new();
        self.frame.request_full_redraw();
        // Asked for like the platform asks: by the frame's flag.
        self.frame.set_access_wanted(self.access);
        self.interp
            .render(&self.tree, &mut self.frame, self.size.0, self.size.1);
        self.now += 16;
    }

    /// Does one step: one frame; for a wait, as many as the time takes; for a
    /// drag, a press, the moves and the release, a frame each.
    pub fn apply(&mut self, what: &Step) {
        self.apply_on(None, what);
    }

    /// [`apply`](Self::apply) for a program with surfaces, with the surface the
    /// step is for. `Some` is that surface, and the point is in its own
    /// coordinates. `None` is how a person would do it: a point is a point of the
    /// screens, and goes to the topmost surface that takes the pointer there, or
    /// is the compositor's `popup_done` when it is outside the popup that has the
    /// grab; a key goes to the surface that has the keyboard.
    pub fn apply_on(&mut self, surface: Option<SurfaceId>, what: &Step) {
        if let Step::Wait(ms) = what {
            self.run_to(self.now + ms);
            return;
        }
        if self.windows.is_none() {
            self.send(SurfaceId::MAIN, what);
            return;
        }
        // A program that is one window, on the screen nobody described, is the
        // window itself: the points are its own.
        let surface = surface.or_else(|| {
            self.is_lone_window()
                .then(|| self.interp.surface_ids().first().copied())
                .flatten()
        });
        match surface {
            Some(surface) => self.send(surface, what),
            None => self.apply_routed(what),
        }
    }

    /// A step for the screens as a whole.
    fn apply_routed(&mut self, what: &Step) {
        let Some(first) = what.first_point() else {
            // A gesture goes to the surface under the pointer, as the
            // compositor sends it; a key or text, to the one with the keyboard.
            let surface = match self.pointer {
                Some((id, _)) if what.is_pointer_gesture() => id,
                _ => self.key_surface(),
            };
            self.send(surface, what);
            return;
        };
        let press = Self::moves_focus(what);
        // A held press stays with the surface it began on until it is let go.
        let held = self.windows.as_ref().and_then(|w| w.capture);
        let w = self.windows.as_ref();
        let target = match (what, held.and_then(|id| Some((id, w?.comp.global(id)?)))) {
            (Step::Release(..), Some((id, o))) => Some((id, (first.0 - o.0, first.1 - o.1))),
            _ => w.and_then(|w| w.comp.hit(first.0, first.1)),
        };
        // The popup that has the grab: a press outside it and the popups it hangs
        // from is the compositor taking the popup away (`popup_done`).
        if press {
            if let Some(grab) = self.interp.grab_surface() {
                let chain = self
                    .windows
                    .as_ref()
                    .map(|w| w.comp.popup_chain(grab))
                    .unwrap_or_default();
                if target.is_none_or(|(id, _)| !chain.contains(&id)) {
                    self.dismiss_popups(&chain);
                    return;
                }
            }
        }
        let Some((id, local)) = target else {
            // Nothing takes the pointer there: the frame passes.
            self.frame_with(&[]);
            return;
        };
        let origin = (first.0 - local.0, first.1 - local.1);
        let moved = what.offset(origin);
        if let Some(w) = self.windows.as_mut() {
            match what {
                Step::Hold(..) | Step::Drag(..) => w.capture = Some(id),
                Step::Release(..) | Step::Tap(..) => w.capture = None,
                _ => {}
            }
        }
        self.send(id, &moved);
    }

    /// The compositor dismisses the popups of a grab, the innermost first.
    fn dismiss_popups(&mut self, chain: &[SurfaceId]) {
        let events: Vec<InputEvent> = chain
            .iter()
            .map(|&id| InputEvent {
                surface: id,
                kind: EventKind::PopupDone,
                pos: (0.0, 0.0),
                delta: (0.0, 0.0),
                payload: None,
                time_ms: u64::from(self.now),
                mods: byard_core::KeyModifiers::default(),
                ..byard_core::InputEvent::default()
            })
            .collect();
        self.frame_with(&events);
    }

    /// One step for one surface, in its own coordinates: the input it is, the
    /// frames a drag takes.
    fn send(&mut self, surface: SurfaceId, what: &Step) {
        let surface = if self.windows.is_some() {
            surface
        } else {
            SurfaceId::MAIN
        };
        let mut events = Vec::new();
        if Self::moves_focus(what) {
            self.give_keyboard(surface);
        }
        self.tell_keyboard(&mut events);
        let pointer = self.pointer_on(surface);
        events.extend(what.events_on(self.now, surface, pointer));
        if let Some(at) = what.last_point() {
            self.pointer = Some((surface, at));
        }
        self.frame_with(&events);
        if let Step::Drag((x0, y0), (x1, y1)) = what {
            for i in 1..=DRAG_MOVES {
                let t = f32::from(i) / f32::from(DRAG_MOVES);
                let at = (x0 + (x1 - x0) * t, y0 + (y1 - y0) * t);
                let mut moved =
                    pointer_event(EventKind::PointerMove, at.0, at.1, u64::from(self.now));
                moved.surface = surface;
                self.frame_with(&[moved]);
            }
            let mut up = pointer_event(EventKind::PointerUp, *x1, *y1, u64::from(self.now));
            up.surface = surface;
            self.frame_with(&[up]);
        }
    }

    /// Where the pointer is on `surface`: where the last pointer step left it,
    /// or the middle of the surface when it has not been there.
    fn pointer_on(&self, surface: SurfaceId) -> (f32, f32) {
        match self.pointer {
            Some((id, at)) if id == surface => at,
            _ => {
                let (w, h) = self
                    .windows
                    .as_ref()
                    .and_then(|_| self.interp.surface_size(surface))
                    .unwrap_or(self.size);
                (w / 2.0, h / 2.0)
            }
        }
    }

    /// Whether a step is a pointer press, which gives its surface the keyboard.
    fn moves_focus(what: &Step) -> bool {
        matches!(what, Step::Tap(..) | Step::Hold(..) | Step::Drag(..))
    }

    /// A press on `surface` gives it the keyboard, unless it is a panel that
    /// never takes it (`keyboard: none`) or a popup: one that is not the grab
    /// does not take it, and one that is has it already.
    fn give_keyboard(&mut self, surface: SurfaceId) {
        let takes = self.interp.surface_spec(surface).is_some_and(|spec| {
            spec.kind != SurfaceKind::Popup
                && spec
                    .layer
                    .as_ref()
                    .is_none_or(|layer| layer.keyboard != KeyboardMode::None)
        });
        if let Some(w) = self.windows.as_mut().filter(|_| takes) {
            w.focus = Some(surface);
        }
    }

    /// Adds to `events` who has the keyboard, when it is not the surface that
    /// was last told: that one has lost it. A press gives it to a window, and a
    /// panel that has it whole takes it by appearing.
    fn tell_keyboard(&mut self, events: &mut Vec<InputEvent>) {
        if self.windows.is_none() {
            return;
        }
        let holder = self.keyboard_surface();
        let ids = self.interp.surface_ids();
        let Some(w) = self.windows.as_mut() else {
            return;
        };
        let previous = w.told.replace(holder).or(ids.first().copied());
        if previous == Some(holder) {
            return;
        }
        if let Some(previous) = previous.filter(|id| ids.contains(id)) {
            events.push(focus_event(previous, false, self.now));
        }
        events.push(focus_event(holder, true, self.now));
    }

    /// A tick of a program with surfaces: each with something new is drawn into
    /// a frame of its own, and the rest keep the one they have.
    fn surface_frames(&mut self) {
        let access = self.access;
        // A panel is drawn once the simulated compositor has given it a size,
        // and a popup once its parent has been, which is a round after the
        // program asked for one: a few rounds are run until nothing is asked of
        // the platform any more.
        for _ in 0..8 {
            let mut out = Vec::new();
            self.interp.render_surfaces(
                &self.tree,
                &mut || {
                    // As a shot of the one window does: a picture is drawn from
                    // nothing, so the frame redraws everything.
                    let mut frame = RenderFrame::new();
                    frame.request_full_redraw();
                    frame.set_access_wanted(access);
                    frame
                },
                &mut out,
            );
            let open = self.interp.surface_ids();
            if let Some(w) = self.windows.as_mut() {
                for (id, mut frame) in out {
                    // RFC-0073 §1: the platform buttons' area, as a
                    // placeholder, so a layout can be checked headless.
                    let buttons = self
                        .interp
                        .surface_spec(id)
                        .filter(|s| s.titlebar == byard_core::Titlebar::Hidden)
                        .map(|s| s.titlebar_buttons_offset);
                    if let Some(offset) = buttons {
                        let size = self
                            .interp
                            .surface_size(id)
                            .unwrap_or(byard_core::SurfaceSpec::DEFAULT_SIZE);
                        draw_titlebar_placeholder(&mut frame, size, offset);
                    }
                    match w.frames.iter_mut().find(|(i, _)| *i == id) {
                        Some(slot) => slot.1 = frame,
                        None => w.frames.push((id, frame)),
                    }
                }
                w.frames.retain(|(id, _)| open.contains(id));
                if w.capture.is_some_and(|id| !open.contains(&id)) {
                    w.capture = None;
                }
            }
            if !self.compose() {
                break;
            }
        }
    }

    /// What the compositor does with the surfaces the program asked for: places
    /// them on the screens by layer shell's rules and the positioner's, and tells
    /// the program the size each panel got. Returns whether anything changed, so
    /// the program is drawn again.
    fn compose(&mut self) -> bool {
        let Some(w) = self.windows.as_mut() else {
            return false;
        };
        let mut asked = false;
        for change in self.interp.take_surface_changes() {
            asked = true;
            w.comp.apply(change);
        }
        // A shot always draws menus itself (RFC-0071 §3), so the description a
        // menu bar queues has no host to go to; take it so it does not grow.
        let _ = self.interp.take_menu_changes();
        let moved = w.comp.arrange(&mut self.interp);
        asked || moved
    }

    /// Runs frames until `at_ms` of app time has passed, then once more at
    /// rest, so a mesh or an image that landed a frame late is in.
    pub fn settle(&mut self, at_ms: u32) {
        self.run_to(at_ms);
        self.frame_with(&[]);
    }

    /// Runs frames with no input until `until` ms of app time.
    ///
    /// A picture of an app at rest does not need 90 frames of it. Once two
    /// frames in a row ask for no more (no animation in flight, no timer or
    /// call waiting, nothing being measured), the ones that follow would draw
    /// what these drew, so the clock goes to where the loop would have ended,
    /// or to the next timer on the app clock, on the same 16 ms grid. No input arrives in between, so no skipped
    /// frame can be the one something happens in. `BYARD_SHOT_EVERY_FRAME`
    /// draws them all, which is how a test checks the two agree.
    fn run_to(&mut self, until: u32) {
        let mut still = 0_u32;
        while self.now < until {
            self.frame_with(&[]);
            // A loop that never ends is a function of the clock, so it does not
            // keep the frames in between from being skipped; anything that has
            // to be stepped through does.
            still = if self.interp.needs_another_frame_besides_loops()
                || self.interp.has_background_work()
            {
                0
            } else {
                still + 1
            };
            if self.skip_idle && still >= 2 && self.now < until {
                // Up to `until`, or to the frame a waiting timer is due on,
                // whichever comes first, so it fires when it would have.
                let target = self
                    .interp
                    .next_virtual_timer_ms()
                    .and_then(|due| u32::try_from(due).ok())
                    .map_or(until, |due| due.min(until));
                if target > self.now {
                    self.now += (target - self.now).div_ceil(16) * 16;
                }
            }
        }
    }

    /// The first surface that is open: what a lone window is.
    pub fn interp_first_surface(&self) -> Option<SurfaceId> {
        self.interp.surface_ids().first().copied()
    }

    /// The picture of the screens, or of the one named: the area they cover over
    /// a checkerboard, every surface composited over it in layer order. RGBA8
    /// rows, and the picture's size in device pixels (RFC-0068 §9).
    #[allow(clippy::cast_precision_loss)]
    pub fn composite(
        &self,
        gpu: &Gpu,
        scale: f32,
        only: Option<&str>,
    ) -> Result<(Vec<u8>, u32, u32), String> {
        let w = self
            .windows
            .as_ref()
            .ok_or("this program draws no surfaces to put on screens")?;
        let comp = &w.comp;
        let only_index = only.and_then(|n| comp.screens().iter().position(|s| s.name == n));
        let shown: Vec<&ScreenInfo> = comp
            .screens()
            .iter()
            .enumerate()
            .filter(|(i, _)| only_index.is_none_or(|o| o == *i))
            .map(|(_, s)| s)
            .collect();
        let mut canvas = Canvas::new(comp.bounds(only_index), &shown, scale);
        for id in comp.back_to_front() {
            let Some(view) = self.surfaces().into_iter().find(|s| s.id == id) else {
                continue;
            };
            let Some(placed) = comp.placed(id) else {
                continue;
            };
            if only_index.is_some_and(|o| o != placed.screen) {
                continue;
            }
            #[allow(clippy::cast_sign_loss)]
            let size = (
                placed.rect.width.max(1) as u32,
                placed.rect.height.max(1) as u32,
            );
            let pixels = gpu.paint(view.frame, size, scale, view.transparent)?;
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let dims = (
                (size.0 as f32 * scale).round() as u32,
                (size.1 as f32 * scale).round() as u32,
            );
            canvas.over(view.at.0, view.at.1, dims.0, dims.1, &pixels);
        }
        Ok((canvas.pixels, canvas.width, canvas.height))
    }

    /// The last frame. For a program with windows, the frame of the first
    /// (see [`surfaces`](Self::surfaces) for each).
    pub fn frame(&self) -> &RenderFrame {
        match &self.windows {
            Some(w) => w.frames.first().map_or(&self.frame, |(_, f)| f),
            None => &self.frame,
        }
    }

    /// The accessibility tree of the last frame.
    pub fn access(&self) -> Option<&byard_core::access::AccessTree> {
        self.frame().access()
    }
}

/// The windows' names, as an error lists them.
fn names_of(surfaces: &[SurfaceView<'_>]) -> String {
    if surfaces.is_empty() {
        return "none open".to_string();
    }
    surfaces
        .iter()
        .map(|s| format!("`{}`", s.name))
        .collect::<Vec<_>>()
        .join(", ")
}

#[allow(clippy::too_many_lines)]
pub fn run(args: &ShotArgs<'_>) -> Result<(), String> {
    if let Some(dir) = args.previews {
        return run_previews(args, dir);
    }
    let started = std::time::Instant::now();
    let project = Project::load(args.path, "render")?;
    let preview = args.preview.map(|a| project.preview(a)).transpose()?;
    let view = match preview {
        Some(preview) => &preview.root,
        None => project.view(args.view)?,
    };
    let scene = start(&project, view, preview, args)?;
    if let Some(path) = args.a11y {
        let (text, nodes) = if scene.has_windows() {
            let lines = scene.access_lines();
            (
                scene.access_text(),
                lines.iter().filter(|l| l.bounds.is_some()).count(),
            )
        } else {
            let tree = scene
                .frame()
                .access()
                .ok_or("the last frame carried no accessibility tree")?;
            (tree.to_text(), tree.nodes.len())
        };
        std::fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))?;
        style::ok(
            &format!("{} ({nodes} nodes)", path.display()),
            Some(started.elapsed()),
        );
    }
    let Some(out) = args.out else {
        return Ok(());
    };
    let (pixels, pw, ph) = picture(&scene, &Gpu::open()?, args, size_of(args, preview))?;
    image::save_buffer(out, &pixels, pw, ph, image::ColorType::Rgba8)
        .map_err(|e| format!("{}: {e}", out.display()))?;
    style::ok(
        &format!("{} ({pw}x{ph})", out.display()),
        Some(started.elapsed()),
    );
    Ok(())
}

/// `byard shot --previews DIR`: every preview of the project, one PNG each,
/// at the path its address names under `dir` (RFC-0077 §7).
fn run_previews(args: &ShotArgs<'_>, dir: &Path) -> Result<(), String> {
    let project = Project::load(args.path, "render")?;
    if project.previews().is_empty() {
        return Err("the project has no `preview`; write one next to a view".to_string());
    }
    let gpu = Gpu::open()?;
    for preview in project.previews() {
        let started = std::time::Instant::now();
        let scene = start(&project, &preview.root, Some(preview), args)?;
        let (pixels, pw, ph) = picture(&scene, &gpu, args, size_of(args, Some(preview)))?;
        let out = dir.join(byard_compiler::preview::picture_path(&preview.address));
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        image::save_buffer(&out, &pixels, pw, ph, image::ColorType::Rgba8)
            .map_err(|e| format!("{}: {e}", out.display()))?;
        style::ok(
            &format!("{} ({pw}x{ph})", out.display()),
            Some(started.elapsed()),
        );
    }
    Ok(())
}

/// The size a shot is drawn at: `--size`, else the preview's, else
/// [`DEFAULT_SIZE`].
fn size_of(args: &ShotArgs<'_>, preview: Option<&Preview>) -> (u32, u32) {
    args.size
        .or_else(|| preview.map(|p| p.size))
        .unwrap_or(DEFAULT_SIZE)
}

/// Starts `view` (a preview's root when `preview` is given), takes the steps
/// and lets `--at` pass, telling the faults and the calls a preview did not
/// answer on the way.
fn start(
    project: &Project,
    view: &ViewDecl,
    preview: Option<&Preview>,
    args: &ShotArgs<'_>,
) -> Result<Scene, String> {
    // `--dark` and `--light` win over what the preview asks for.
    let dark = args
        .dark
        .or_else(|| preview.and_then(|p| p.scheme).map(Scheme::is_dark));
    let mut scene = Scene::new(
        project,
        view,
        &SceneOptions {
            size: size_of(args, preview),
            dark,
            reduced_motion: args.reduced_motion,
            wall_clock: args.wall_clock,
            access: args.a11y.is_some(),
            screens: args.screens.map(<[ScreenInfo]>::to_vec),
            dialog_answers: None,
            preview,
            desktop: args
                .desktop
                .map(|name| project.desktop(name, Path::new("")))
                .transpose()?,
        },
    )
    .map_err(|e| format!("--{e}"))?;
    if !scene.has_windows() {
        for (given, flag) in [
            (args.surface.is_some(), "--surface"),
            (args.screens.is_some(), "--screens"),
            (args.screen.is_some(), "--screen"),
        ] {
            if given {
                return Err(format!(
                    "`{flag}` is for a program of windows and panels, and this program writes no \
                     `Window` or `Panel`: it is one window, drawn whole"
                ));
            }
        }
    }
    if let Some(name) = args.screen {
        if scene.has_windows() && !scene.screens().iter().any(|s| s.name == name) {
            return Err(format!(
                "no screen named `{name}`; the screens are {}",
                scene
                    .screens()
                    .iter()
                    .map(|s| format!("`{}`", s.name))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    }
    for what in args.steps {
        // The steps are for the surface `--surface` names, when it is open, in its
        // own coordinates; without it they are for the screens, as a person's
        // would be.
        let target = args
            .surface
            .and_then(|name| scene.surface_named_on(name, args.screen).ok());
        scene.apply_on(target, what);
    }
    scene.settle(args.at_ms);
    // What the program did on the way to this picture that has no right
    // answer. The picture is still what the app would show.
    let mut faults = scene.take_faults();
    faults.retain(|f| !project.already_warned(f));
    if !faults.is_empty() {
        crate::commands::check::print_diagnostics(&faults, &project.program.source_map, false);
    }
    if let Some(preview) = preview {
        for call in scene.not_run_in_preview() {
            style::info(&not_run_line(project.source_map(), &preview.address, call));
        }
    }
    Ok(scene)
}

/// `file:line:col: not run in preview `View/name`: Http.get`, for a call a
/// preview did not answer.
pub fn not_run_line(
    map: &byard_compiler::resolve::SourceMap,
    address: &str,
    call: &NotRun,
) -> String {
    let at = map
        .locate(call.span)
        .map_or_else(String::new, |(entry, local)| {
            let (line, col) =
                byard_compiler::resolve::line_col(&entry.source, local.start as usize);
            format!("{}:{line}:{col}: ", entry.file)
        });
    format!(
        "{at}not run in preview `{address}`: {}.{} (no `answer` for it)",
        call.controller, call.method
    )
}

/// The picture of `scene`: the one window as it always was, one surface
/// alone, or the screens with every surface on them (RFC-0068 §9). RGBA8
/// rows and the picture's size in device pixels.
fn picture(
    scene: &Scene,
    gpu: &Gpu,
    args: &ShotArgs<'_>,
    size: (u32, u32),
) -> Result<(Vec<u8>, u32, u32), String> {
    if scene.has_windows() {
        let one = match (args.surface, scene.is_lone_window()) {
            (Some(name), _) => Some(scene.surface_named_on(name, args.screen)?),
            (None, true) => scene.interp_first_surface(),
            (None, false) => None,
        };
        return match one {
            Some(id) => {
                let all = scene.surfaces();
                let picked = all.iter().find(|s| s.id == id).ok_or_else(|| {
                    format!("no surface drawn yet; the surfaces are {}", names_of(&all))
                })?;
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let size = (picked.size.0.round() as u32, picked.size.1.round() as u32);
                let pixels = gpu.paint(picked.frame, size, args.scale, picked.transparent)?;
                let (w, h) = device_size(size, args.scale);
                Ok((pixels, w, h))
            }
            None => scene.composite(gpu, args.scale, args.screen),
        };
    }
    let pixels = gpu.paint(scene.frame(), size, args.scale, false)?;
    let (w, h) = device_size(size, args.scale);
    Ok((pixels, w, h))
}

/// `size` logical pixels in device pixels at `scale`.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]
fn device_size(size: (u32, u32), scale: f32) -> (u32, u32) {
    (
        (size.0 as f32 * scale).round() as u32,
        (size.1 as f32 * scale).round() as u32,
    )
}

/// A GPU device to draw frames on, opened once and used for any number of
/// pictures.
pub struct Gpu {
    device: Arc<wgpu::Device>,
    queue: Arc<wgpu::Queue>,
}

impl Gpu {
    /// Opens the default adapter. `Err` says there is none.
    pub fn open() -> Result<Self, String> {
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let adapter =
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
                .map_err(|e| format!("no GPU adapter: {e}"))?;
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("byard shot"),
            required_features: wgpu::Features::empty(),
            required_limits: byard_core::engine::device_limits(&adapter),
            memory_hints: byard_core::engine::device_memory(),
            ..Default::default()
        }))
        .map_err(|e| format!("no GPU device: {e}"))?;
        Ok(Self {
            device: Arc::new(device),
            queue: Arc::new(queue),
        })
    }

    /// Draws `frame` offscreen and reads it back as RGBA8 (sRGB) rows. A window
    /// shows black where nothing was drawn; with `transparent` (a panel has no
    /// background) the alpha of what was drawn is kept, as a PNG holds it.
    pub fn paint(
        &self,
        frame: &RenderFrame,
        size: (u32, u32),
        scale: f32,
        transparent: bool,
    ) -> Result<Vec<u8>, String> {
        let (device, queue) = (&self.device, &self.queue);
        #[allow(
            clippy::cast_precision_loss,
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss
        )]
        let (pw, ph) = (
            (size.0 as f32 * scale).round() as u32,
            (size.1 as f32 * scale).round() as u32,
        );
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let mut enc = pollster::block_on(EncoderSubsystem::init(
            Arc::clone(device),
            Arc::clone(queue),
            format,
            scale,
            pw,
            ph,
        ))
        .map_err(|e| e.to_string())?;
        #[allow(clippy::cast_precision_loss)]
        enc.update_viewport(
            Viewport {
                width: size.0 as f32,
                height: size.1 as f32,
            },
            pw,
            ph,
            scale,
        );
        pollster::block_on(enc.prepare_pictures(frame.textures()));
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("byard shot target"),
            size: wgpu::Extent3d {
                width: pw,
                height: ph,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let cmd = enc
            .encode_frame_from_relay(&target, frame)
            .map_err(|e| e.to_string())?;
        queue.submit(std::iter::once(cmd));

        let mut pixels = read_back(device, queue, &target, pw, ph);
        // The window's surface is opaque, so wherever the app drew nothing it
        // shows black. The offscreen target keeps alpha, which a PNG viewer would
        // show as white or a checkerboard; flattening onto black makes the shot
        // the picture the window shows. The colour is premultiplied, so black is
        // already underneath and only the alpha changes.
        if transparent {
            for px in pixels.chunks_exact_mut(4) {
                let a = u32::from(px[3]);
                if a != 0 && a != 255 {
                    for c in &mut px[..3] {
                        *c = ((u32::from(*c) * 255 + a / 2) / a).min(255) as u8;
                    }
                }
            }
            return Ok(pixels);
        }
        for alpha in pixels.iter_mut().skip(3).step_by(4) {
            *alpha = 255;
        }
        Ok(pixels)
    }
}

/// Copies `target` out of the GPU as tightly packed RGBA8 rows.
fn read_back(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    target: &wgpu::Texture,
    pw: u32,
    ph: u32,
) -> Vec<u8> {
    let bpr = 256 * (pw * 4).div_ceil(256);
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("byard shot readback"),
        size: u64::from(bpr) * u64::from(ph),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut ce = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
    ce.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: target,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(bpr),
                rows_per_image: Some(ph),
            },
        },
        wgpu::Extent3d {
            width: pw,
            height: ph,
            depth_or_array_layers: 1,
        },
    );
    queue.submit(std::iter::once(ce.finish()));
    let slice = buffer.slice(..);
    slice.map_async(wgpu::MapMode::Read, |_| {});
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let data = slice.get_mapped_range();
    let row = (pw * 4) as usize;
    let mut out = vec![0u8; row * ph as usize];
    for y in 0..ph as usize {
        let src = y * bpr as usize;
        out[y * row..(y + 1) * row].copy_from_slice(&data[src..src + row]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC-0073 §1: a hidden title bar is drawn with the platform buttons'
    /// area, so a layout can be checked against it headless.
    #[test]
    fn a_hidden_titlebar_is_drawn_with_both_platforms_buttons() {
        let mut frame = RenderFrame::new();
        draw_titlebar_placeholder(&mut frame, (400.0, 300.0), (0.0, 0.0));
        // Three traffic lights, then minimise (1 stroke), maximise (4) and
        // close (2).
        assert_eq!(frame.instances().len(), 3 + 1 + 4 + 2);
        // The window's offset moves the traffic lights and not the caption.
        let mut moved = RenderFrame::new();
        draw_titlebar_placeholder(&mut moved, (400.0, 300.0), (2.0, 9.0));
        let at = |f: &RenderFrame, i: usize| (f.instances()[i].rect[0], f.instances()[i].rect[1]);
        assert_eq!(
            at(&moved, 0),
            (at(&frame, 0).0 + 2.0, at(&frame, 0).1 + 9.0)
        );
        assert_eq!(at(&moved, 3), at(&frame, 3));
    }

    /// The inset a headless window reports matches where the placeholder is
    /// drawn: the traffic lights on macOS, the caption buttons elsewhere.
    #[test]
    fn the_headless_inset_is_the_platform_buttons_area() {
        let insets = headless_safe_insets();
        if cfg!(target_os = "macos") {
            assert_eq!(insets.left, 74.0);
            assert_eq!(insets.right, 0.0);
        } else {
            assert_eq!(insets.right, 138.0);
            assert_eq!(insets.left, 0.0);
        }
    }

    use byard_core::{GesturePhase, SwipeDirection};

    /// RFC-0073 §3: each scripted gesture is a whole gesture, the phases a
    /// handler sees from hardware, with the value it was scripted with.
    #[test]
    fn a_scripted_gesture_is_the_whole_gesture() {
        let pinch = Step::Pinch(1.5).events(0, (0.0, 0.0));
        let pinch: Vec<_> = pinch
            .iter()
            .map(|e| e.payload.clone().expect("a pinch payload"))
            .collect();
        assert_eq!(
            pinch,
            [
                byard_core::platform::InputPayload::Pinch {
                    scale: 1.0,
                    phase: GesturePhase::Began
                },
                byard_core::platform::InputPayload::Pinch {
                    scale: 1.5,
                    phase: GesturePhase::Changed
                },
                byard_core::platform::InputPayload::Pinch {
                    scale: 1.0,
                    phase: GesturePhase::Ended
                },
            ]
        );

        let rotate = Step::Rotate(30.0).events(0, (0.0, 0.0));
        assert_eq!(rotate.len(), 3);
        assert!(matches!(
            rotate[1].payload,
            Some(byard_core::platform::InputPayload::Rotate {
                angle: 30.0,
                phase: GesturePhase::Changed
            })
        ));

        let swipe = Step::Swipe(SwipeDirection::Right).events(0, (0.0, 0.0));
        assert_eq!(swipe.len(), 3);
        assert!(matches!(
            swipe[0].payload,
            Some(byard_core::platform::InputPayload::Swipe {
                direction: SwipeDirection::Right,
                phase: GesturePhase::Began,
                ..
            })
        ));
        assert!(matches!(
            swipe[2].payload,
            Some(byard_core::platform::InputPayload::Swipe {
                direction: SwipeDirection::Right,
                phase: GesturePhase::Ended,
                ..
            })
        ));

        let zoom = Step::SmartZoom(10.0, 20.0).events(0, (0.0, 0.0));
        assert_eq!(zoom.len(), 1);
        assert_eq!(
            zoom[0].payload,
            Some(byard_core::platform::InputPayload::SmartZoom { at: (10.0, 20.0) })
        );
    }
}
