//! `Estela`, what the views are told and what they ask for.
//!
//! What there is to show goes to them as streams, each sent again only when what it
//! says is another. What a person does comes back as a word: a command to run, a key of
//! the panel with its new value.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use byard_core::clipboard::Clipboard;
use estela_core::doc::{Document, Id, Swatch};
use estela_core::motion::{Ease, REST};
use estela_core::paint::Rgba;
use estela_core::session;
use estela_core::write::number;
use kurbo::{Point, Vec2};

use crate::code::{self, Code};
use crate::commands::{self, CommandRow};
use crate::files::{self, How, Kind, Recent, Shelf};
use crate::layers::{self, Boards, Layers};
use crate::panel::{self, Panel};
use crate::samples;
use crate::studio::{Inner, Studio};

/// What a failed call tells the view.
#[derive(Debug, Clone, PartialEq, Eq, byard::HostError)]
pub enum Failure {
    /// A file could not be read or written.
    #[host(message = "{says}")]
    File {
        /// What went wrong, in a sentence.
        says: String,
    },
}

fn failed(says: String) -> Failure {
    Failure::File { says }
}

/// What Estela starts with.
#[derive(Debug, Clone, PartialEq, byard::IntoHostValue)]
pub struct Launch {
    /// Its version.
    pub version: String,
    /// The files that were opened before.
    pub recent: Vec<Recent>,
    /// What one can start from.
    pub starts: Vec<Start>,
    /// The name of what was not saved the last time, or nothing.
    pub left: String,
    /// Whether shortcuts are written as on a Mac.
    pub apple: bool,
    /// Whether the window keeps the platform's title bar.
    pub framed: bool,
}

/// Something to start from.
#[derive(Debug, Clone, PartialEq, Eq, byard::IntoHostValue)]
pub struct Start {
    /// Its word.
    pub key: String,
    /// Its name.
    pub name: String,
    /// What it is.
    pub says: String,
    /// Its icon.
    pub icon: String,
}

/// The state of the desk: what is open, the tool in hand and how it is seen.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, PartialEq, Default, byard::IntoHostValue)]
pub struct Desk {
    /// Whether something is open.
    pub open: bool,
    /// Its name.
    pub title: String,
    /// Whether it has a file.
    pub filed: bool,
    /// Whether it has changes that are not saved.
    pub changed: bool,
    /// Whether the open file changed on disk while there are unsaved edits.
    #[host(rename = "diskConflict")]
    pub disk_conflict: bool,
    /// The tool in hand.
    pub tool: String,
    /// How large it is seen, in percent.
    pub zoom: String,
    /// Whether the board is on a dark ground.
    pub dark: bool,
    /// Whether the grid is drawn.
    pub grid: bool,
    /// Whether things settle on each other.
    pub snap: bool,
    /// Whether only the lines are drawn.
    pub wires: bool,
    /// The weight an icon is shown at.
    pub weight: f64,
    /// Whether its drop is lit.
    pub lit: bool,
    /// The board in front.
    pub board: i64,
    /// Its name.
    #[host(rename = "boardName")]
    pub board_name: String,
    /// Whether it is an icon.
    pub icon: bool,
    /// How many times what is drawn goes round, 1 for one.
    pub around: i64,
    /// Whether it is mirrored.
    pub mirror: bool,
    /// How many are chosen.
    pub chosen: i64,
    /// Whether what is chosen is one group or several things, which can be put
    /// together.
    pub joins: bool,
    /// How many points of a path are chosen.
    pub knots: i64,
    /// Whether a menu is open on the sheet, and where.
    pub menu: bool,
    /// Where it is, from the left of the sheet.
    #[host(rename = "menuX")]
    pub menu_x: f64,
    /// Where it is, from the top.
    #[host(rename = "menuY")]
    pub menu_y: f64,
    /// The text that is being written on the sheet, by its node, or 0.
    pub writing: i64,
    /// What it says.
    pub written: String,
    /// Where it can be written, from the left of the sheet.
    #[host(rename = "writeX")]
    pub write_x: f64,
    /// Where that is, from the top.
    #[host(rename = "writeY")]
    pub write_y: f64,
    /// The groups that are open, from the outside in.
    pub inside: Vec<String>,
    /// What a step back takes back.
    pub undo: String,
    /// What was last said to the person.
    pub said: Said,
}

/// Something that is said.
#[derive(Debug, Clone, PartialEq, Eq, Default, byard::IntoHostValue)]
pub struct Said {
    /// Counts up.
    pub id: i64,
    /// What.
    pub text: String,
    /// Whether something went wrong.
    pub wrong: bool,
}

/// A colour of the document.
#[derive(Debug, Clone, PartialEq, Eq, Default, byard::IntoHostValue)]
pub struct SwatchRow {
    /// Its name.
    pub name: String,
    /// On a light ground.
    pub light: i64,
    /// On a dark one.
    pub dark: i64,
}

/// A pose in the strip.
#[derive(Debug, Clone, PartialEq, Eq, Default, byard::IntoHostValue)]
pub struct PoseRow {
    /// Which it is, 0 for the drawing itself.
    pub id: i64,
    /// Its name.
    pub name: String,
    /// Whether it is in front.
    pub front: bool,
}

/// A step of the motion.
#[derive(Debug, Clone, PartialEq, Default, byard::IntoHostValue)]
pub struct StepRow {
    /// Which it is, from 0.
    pub at: i64,
    /// The pose it goes to.
    pub pose: i64,
    /// Its name.
    pub name: String,
    /// How long it takes, in milliseconds.
    pub time: f64,
    /// How it goes.
    pub ease: String,
    /// How long it stays there.
    pub hold: f64,
    /// How stiff and how damped its spring is.
    pub stiffness: f64,
    /// The damping of its spring, as a share of what stops it at once.
    pub damping: f64,
}

/// The motion of the board in front.
#[derive(Debug, Clone, PartialEq, Default, byard::IntoHostValue)]
pub struct Moves {
    /// Its poses, the drawing itself first.
    pub poses: Vec<PoseRow>,
    /// The way through them.
    pub steps: Vec<StepRow>,
    /// Whether it starts again at its end.
    pub loops: bool,
    /// Whether it is played.
    pub playing: bool,
    /// How long it is, in milliseconds.
    pub length: f64,
    /// Where it is looked at, or below 0 when it is not.
    pub at: f64,
}

/// What an icon has to be looked at for.
#[derive(Debug, Clone, PartialEq, Eq, Default, byard::IntoHostValue)]
pub struct Checks {
    /// What may not read well in it, a line for each.
    pub warnings: Vec<String>,
}

/// The controller.
#[byard::byard_controller]
#[derive(Clone)]
pub struct Estela {
    parts: Arc<Parts>,
}

struct Parts {
    studio: Arc<Studio>,
    workshop: Arc<crate::icons::Workshop>,
    shelf: Arc<Shelf>,
    clipboard: Mutex<Box<dyn Clipboard>>,
    /// What this put on the clipboard, to know whether it is still there.
    put: Mutex<String>,
}

/// Follows the state: `of` it now, and again each time that is another.
fn follow<T>(
    studio: Arc<Studio>,
    of: impl Fn(&mut Inner) -> T + Send + Sync + 'static,
) -> impl byard::Stream<Item = T>
where
    T: std::fmt::Debug + Send + 'static,
{
    byard::feed(move |tx| async move {
        let mut changes = studio.watch();
        let mut last: Option<String> = None;
        while changes.changed().await.is_ok() {
            let now = of(&mut studio.lock());
            let mark = format!("{now:?}");
            if last.as_deref() != Some(mark.as_str()) {
                last = Some(mark);
                if tx.send(now).await.is_err() {
                    return;
                }
            }
        }
    })
}

fn id(v: i64) -> Id {
    Id::try_from(v).unwrap_or(0)
}

fn count(n: usize) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

/// How wide and high what a text is written in is, at most.
const WRITER: (f64, f64) = (280.0, 116.0);

/// Where on the sheet the text that is being written can be written: under it, or over
/// it where there is no room.
fn beside_text(i: &Inner) -> Option<Point> {
    let text = i.written()?;
    let lines = text.text.split('\n').count().max(1);
    #[allow(clippy::cast_precision_loss, reason = "a few lines")]
    let foot = text.size * (0.3 + 1.2 * (lines - 1) as f64);
    let under = i.camera.sheet(text.at + Vec2::new(0.0, foot)).y + 14.0;
    let over = i.camera.sheet(text.at - Vec2::new(0.0, text.size)).y - 14.0 - WRITER.1;
    let y = if under + WRITER.1 > i.view.height {
        over
    } else {
        under
    };
    let x = i.camera.sheet(text.at).x;
    Some(Point::new(
        x.min(i.view.width - WRITER.0 - 12.0).max(12.0).round(),
        y.min(i.view.height - WRITER.1).max(12.0).round(),
    ))
}

fn desk(i: &mut Inner) -> Desk {
    let view = &i.session.view;
    let board = i.session.board();
    let group = |id: &Id| {
        let node = board.and_then(|b| b.node(*id));
        node.is_some_and(|n| n.shape().is_none())
    };
    let mut inside = Vec::new();
    if let (Some(b), true) = (board, view.inside != 0) {
        let mut ids = b.above(view.inside);
        ids.push(view.inside);
        inside = ids
            .iter()
            .filter_map(|id| b.node(*id))
            .map(|n| crate::studio::text(&n.name))
            .collect();
    }
    let written = i.written().map(|t| crate::studio::text(&t.text));
    let beside = beside_text(i).unwrap_or_default();
    Desk {
        open: i.open,
        title: i.title(),
        filed: i.file.is_some(),
        changed: i.session.is_changed(),
        disk_conflict: i.pending_disk.is_some(),
        tool: i.tool.name().into(),
        zoom: format!("{}%", number(i.camera.zoom * 100.0, 0)),
        dark: i.looks.dark,
        grid: i.looks.grid,
        snap: i.looks.snap,
        wires: i.looks.wires,
        weight: i.looks.weight,
        lit: i.looks.lit,
        board: i64::from(view.board),
        board_name: board.map_or_else(String::new, |b| crate::studio::text(&b.name)),
        icon: board.is_some_and(|b| b.icon),
        around: board.map_or(1, |b| i64::from(b.symmetry.around.max(1))),
        mirror: board.is_some_and(|b| b.symmetry.mirror),
        chosen: count(view.chosen.len()),
        joins: view.chosen.len() > 1 || view.chosen.iter().any(group),
        knots: count(view.knots.len()),
        menu: i.menu.is_some(),
        menu_x: i.menu.map_or(0.0, |p| p.x.round()),
        menu_y: i.menu.map_or(0.0, |p| p.y.round()),
        writing: written.as_ref().map_or(0, |_| i64::from(i.writing)),
        written: written.unwrap_or_default(),
        write_x: beside.x,
        write_y: beside.y,
        inside,
        undo: i.session.can_undo().unwrap_or_default().into(),
        said: Said {
            id: i.notice.id,
            text: crate::studio::text(&i.notice.says),
            wrong: i.notice.wrong,
        },
    }
}

fn moves(i: &mut Inner) -> Moves {
    let front = i.session.view.pose;
    let Some(board) = i.session.board() else {
        return Moves::default();
    };
    let motion = &board.motion;
    let name = |id: Id| {
        motion
            .pose(id)
            .map_or_else(|| String::from("Drawing"), |p| crate::studio::text(&p.name))
    };
    let mut poses = vec![PoseRow {
        id: 0,
        name: name(REST),
        front: front == REST,
    }];
    poses.extend(motion.poses.iter().map(|p| PoseRow {
        id: i64::from(p.id),
        name: crate::studio::text(&p.name),
        front: p.id == front,
    }));
    let steps = motion
        .steps
        .iter()
        .enumerate()
        .map(|(n, s)| {
            let (stiffness, damping) = match s.ease {
                Ease::Spring { stiffness, damping } => (stiffness, damping),
                _ => (0.0, 0.0),
            };
            StepRow {
                at: count(n),
                pose: i64::from(s.pose),
                name: name(s.pose),
                time: s.moves().round(),
                ease: s.ease.name().into(),
                hold: s.hold,
                stiffness,
                damping,
            }
        })
        .collect();
    Moves {
        poses,
        steps,
        loops: motion.loops,
        playing: i.playing.is_some(),
        length: motion.length(board),
        at: i.shown_at.unwrap_or(-1.0),
    }
}

fn how(i: &Inner, kind: Kind, scale: f64, (ground, names): (bool, bool)) -> How {
    How {
        kind,
        scale: scale.clamp(0.05, 64.0),
        dark: i.looks.dark,
        ground,
        weight: i.looks.weight,
        lit: i.looks.lit,
        names,
        drop: false,
    }
}

impl Estela {
    /// One over `studio`, that keeps its things on `shelf` and copies to `clipboard`.
    #[must_use]
    pub fn new(
        studio: Arc<Studio>,
        workshop: Arc<crate::icons::Workshop>,
        shelf: Arc<Shelf>,
        clipboard: Box<dyn Clipboard>,
    ) -> Self {
        Self {
            parts: Arc::new(Parts {
                studio,
                workshop,
                shelf,
                clipboard: Mutex::new(clipboard),
                put: Mutex::default(),
            }),
        }
    }

    fn copy(&self, text: &str) {
        let p = &self.parts;
        p.clipboard
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .write_text(text);
        *p.put.lock().unwrap_or_else(PoisonError::into_inner) = text.to_string();
    }

    /// Opens the file at `path`.
    ///
    /// # Errors
    /// When it can't be read, or is no drawing.
    pub fn open_path(&self, path: &std::path::Path) -> Result<(), String> {
        let letters = {
            let mut inner = self.parts.studio.lock();
            Arc::clone(inner.session.evaluator().letters())
        };
        // Read with nothing held, since a large one takes a while.
        let mut evaluator = estela_core::eval::Evaluator::new(letters);
        let (opened, bytes) = files::open_bytes(path, &mut evaluator)?;
        self.parts.studio.change(|i| {
            i.show(opened.document, opened.own.then(|| path.to_path_buf()));
            i.watched = Some(crate::studio::path_copy(path));
            i.disk_bytes = Some(bytes);
            if !opened.notes.is_empty() {
                let more = opened.notes.len() - 1;
                let first = &opened.notes[0];
                let says = if more > 0 {
                    format!("{first}, and {more} more")
                } else {
                    crate::studio::text(first)
                };
                i.say(says, false);
            } else if let Some(trace) = i.session.board().and_then(|b| b.trace.as_ref()) {
                let resolved = crate::trace::resolve_path(&trace.path, i.file.as_deref());
                if !resolved.exists() {
                    let msg = format!("Trace picture not found: {}", resolved.display());
                    i.trace_error =
                        Some((resolved.display().to_string(), crate::studio::text(&msg)));
                    i.say(msg, true);
                }
            }
        });
        self.parts.shelf.opened(path);
        self.parts.shelf.saved();
        Ok(())
    }

    fn save_at(&self, path: &std::path::Path) -> Result<String, String> {
        let p = &self.parts;
        let mut inner = p.studio.lock();
        inner.still();
        if crate::trace::has_absolute_path(inner.session.document()) {
            inner.session.edit("Relativize trace paths", "", |d, _, _| {
                crate::trace::relativize_document(d, path);
            });
        }
        let document = Arc::clone(inner.session.document());
        let (notes, bytes) = files::save_bytes(path, &document, inner.session.evaluator())?;
        inner.session.saved();
        inner.file = Some(path.to_path_buf());
        inner.watched = Some(crate::studio::path_copy(path));
        inner.disk_bytes = Some(bytes);
        inner.pending_disk = None;
        if let Some(note) = notes.first() {
            inner.say(
                format!("{note}, so it is saved as the path it makes"),
                false,
            );
        }
        let follows = inner
            .follows
            .as_ref()
            .map(|(folder, how)| (crate::studio::path_copy(folder), *how));
        let done = follows.map(|(folder, how)| {
            let done = files::every(&document, how, &folder, inner.session.evaluator());
            (folder, done)
        });
        match done {
            Some((folder, Ok(n))) => {
                inner.say(
                    format!("Saved, and {n} files in {}", files::shown(&folder)),
                    false,
                );
            }
            Some((_, Err(e))) => inner.say(e, true),
            None => {}
        }
        drop(inner);
        p.studio.touch();
        p.shelf.opened(path);
        p.shelf.saved();
        Ok(files::stem(path))
    }
}

#[byard::byard_controller]
impl Estela {
    /// What Estela starts with.
    #[byard(read)]
    fn launch(&self) -> Launch {
        let kept = &self.parts.shelf;
        let left = if self.parts.studio.lock().open {
            String::new()
        } else {
            kept.left().map_or_else(String::new, |(d, file)| {
                file.map_or(d.name, |f| files::stem(&f))
            })
        };
        Launch {
            version: env!("CARGO_PKG_VERSION").into(),
            recent: kept.recent(),
            starts: samples::starts(),
            left,
            apple: cfg!(target_os = "macos"),
            framed: cfg!(target_os = "linux") && std::env::var_os("ESTELA_FRAMED").is_some(),
        }
    }

    /// What is open and how it is seen, now and each time that changes.
    fn desk(&self) -> impl byard::Stream<Item = Desk> {
        follow(Arc::clone(&self.parts.studio), desk)
    }

    /// Watches the open file for changes made outside Estela.
    fn watch(&self) -> impl byard::Stream<Item = bool> {
        crate::watch::changes(Arc::clone(&self.parts.studio))
    }

    /// Everything that can be done, and what of it can be done now.
    fn commands(&self) -> impl byard::Stream<Item = Vec<CommandRow>> {
        follow(Arc::clone(&self.parts.studio), |i| {
            commands::rows(i, cfg!(target_os = "macos"))
        })
    }

    /// The layers of the board in front.
    fn layers(&self) -> impl byard::Stream<Item = Layers> {
        follow(Arc::clone(&self.parts.studio), |i| layers::layers(i))
    }

    /// The boards of the document.
    fn boards(&self) -> impl byard::Stream<Item = Boards> {
        follow(Arc::clone(&self.parts.studio), |i| layers::boards(i))
    }

    /// The attributes of what is chosen.
    fn panel(&self) -> impl byard::Stream<Item = Panel> {
        follow(Arc::clone(&self.parts.studio), panel::read)
    }

    /// The colours of the document.
    fn palette(&self) -> impl byard::Stream<Item = Vec<SwatchRow>> {
        follow(Arc::clone(&self.parts.studio), |i| {
            let palette = &i.session.document().palette;
            let row = |s: &Swatch| SwatchRow {
                name: crate::studio::text(&s.name),
                light: panel::whole(s.light),
                dark: panel::whole(s.dark),
            };
            palette.iter().map(row).collect::<Vec<_>>()
        })
    }

    /// The poses of the board in front and the way through them.
    fn moves(&self) -> impl byard::Stream<Item = Moves> {
        follow(Arc::clone(&self.parts.studio), moves)
    }

    /// Where the motion is, in milliseconds, as it is played.
    fn clock(&self) -> impl byard::Stream<Item = f64> {
        let studio = Arc::clone(&self.parts.studio);
        byard::feed(move |tx| async move {
            let mut changes = studio.watch();
            let mut last = f64::NAN;
            loop {
                let (now, playing) = {
                    let i = studio.lock();
                    let long = i.session.board().map_or(0.0, |b| b.motion.length(b));
                    let now = i.now().unwrap_or(0.0);
                    (
                        if long > 0.0 { now % long } else { 0.0 },
                        i.playing.is_some(),
                    )
                };
                if now.to_bits() != last.to_bits() {
                    last = now;
                    if tx.send(now).await.is_err() {
                        return;
                    }
                }
                if playing {
                    tokio::time::sleep(std::time::Duration::from_millis(33)).await;
                } else if changes.changed().await.is_err() {
                    return;
                }
            }
        })
    }

    /// What to look at in the icon in front.
    fn checks(&self) -> impl byard::Stream<Item = Checks> {
        let workshop = Arc::clone(&self.parts.workshop);
        let studio = Arc::clone(&self.parts.studio);
        byard::feed(move |tx| async move {
            let mut last: Option<String> = None;
            let mut changes = studio.watch();
            loop {
                if changes.changed().await.is_err() {
                    return;
                }
                // The body is made after the hand has moved on.
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                let board = {
                    let i = studio.lock();
                    i.session.board().filter(|b| b.icon).map(|b| b.id)
                };
                let shown = board.and_then(|b| workshop.shown(b));
                let mut warnings: Vec<String> = Vec::new();
                for (_, says) in shown.iter().flat_map(|s| &s.warnings) {
                    if !warnings.iter().any(|w| w == says) {
                        warnings.push((*says).into());
                    }
                }
                let now = Checks { warnings };
                let mark = format!("{now:?}");
                if last.as_deref() != Some(mark.as_str()) {
                    last = Some(mark);
                    if tx.send(now).await.is_err() {
                        return;
                    }
                }
            }
        })
    }

    /// The board in front as code: `byld`, `svg` or `theme`, now and each time it
    /// is another.
    #[allow(clippy::needless_pass_by_value)]
    fn code(&self, kind: String, names: bool) -> impl byard::Stream<Item = Code> {
        let studio = Arc::clone(&self.parts.studio);
        byard::feed(move |tx| async move {
            let mut changes = studio.watch();
            let mut last: Option<String> = None;
            while changes.changed().await.is_ok() {
                // While a hand drags it changes too often to be read.
                tokio::time::sleep(std::time::Duration::from_millis(60)).await;
                let text = {
                    let mut i = studio.lock();
                    if i.session.is_held() {
                        continue;
                    }
                    written(&mut i, &kind, names)
                };
                let now = code::shown(&kind, &text);
                let mark = format!("{now:?}");
                if last.as_deref() != Some(mark.as_str()) {
                    last = Some(mark);
                    if tx.send(now).await.is_err() {
                        return;
                    }
                }
            }
        })
    }

    /// Does the command called `id`. Says whether it could be done.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn run(&self, id: String) -> bool {
        self.parts.studio.change(|i| i.run(&id))
    }

    /// Changes `key` of what is chosen to `value`, as it was typed. Those with one
    /// `gesture` that is not 0 are one step.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn set(&self, key: String, value: String, gesture: i64) -> bool {
        self.parts
            .studio
            .change(|i| panel::write(i, &key, &value, gesture))
    }

    /// Changes the number `key` by what a hand dragged it, `by` pixels since it
    /// started.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn scrub(&self, key: String, by: f64, step: f64, gesture: i64) -> bool {
        self.parts.studio.change(|i| {
            let from = match &i.scrub {
                Some((g, k, from)) if *g == gesture && *k == key => *from,
                _ => {
                    let Some(from) = panel::value(i, &key) else {
                        return false;
                    };
                    i.scrub = Some((gesture, crate::studio::text(&key), from));
                    from
                }
            };
            // To whole steps, so that a round number stays round.
            let to = from + (by * step / step.max(1e-9)).round() * step;
            let to = number((to / step.max(1e-9)).round() * step, 3);
            panel::write(i, &key, &to, gesture)
        })
    }

    /// Opens or closes a group in the list.
    #[byard(complete)]
    fn fold(&self, node: i64) {
        self.parts.studio.change(|i| {
            let node = id(node);
            if i.opened.contains(&node) {
                i.opened.retain(|o| *o != node);
            } else {
                i.opened.push(node);
            }
        });
    }

    /// Changes one thing of layer `node`: `name`, `hidden` or `locked`.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn set_layer(&self, node: i64, what: String, value: String) {
        let node = id(node);
        self.parts.studio.change(|i| {
            let says = match what.as_str() {
                "name" => "Rename",
                "hidden" if value == "true" => "Hide",
                "hidden" => "Show",
                "locked" if value == "true" => "Lock",
                _ => "Unlock",
            };
            i.edit(says, "", |b, _, _| {
                b.change(node, |n| match what.as_str() {
                    "name" if !value.trim().is_empty() => n.name = value.trim().into(),
                    "hidden" => n.hidden = value == "true",
                    "locked" => n.locked = value == "true",
                    _ => {}
                });
            });
        });
    }

    /// Puts board `board` in front.
    #[byard(complete)]
    fn bring(&self, board: i64) {
        self.parts.studio.change(|i| i.bring(id(board)));
    }

    /// Changes the name of board `board`.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn name_board(&self, board: i64, name: String) {
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        self.parts.studio.change(|i| {
            i.session.edit("Rename the board", "", |d, _, _| {
                if let Some(b) = d.board_mut(id(board)) {
                    b.name = name.into();
                }
            });
        });
    }

    /// Shows an icon at `weight`.
    #[byard(complete)]
    fn weigh(&self, weight: f64) {
        self.parts
            .studio
            .change(|i| i.looks.weight = weight.clamp(200.0, 700.0));
    }

    /// Changes the colour `name` of the document to `value` on the ground that is
    /// shown. A new name makes a new one.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn set_swatch(&self, name: String, value: String, gesture: i64) -> bool {
        let name = name.trim().to_string();
        let Some(color) = panel::color(&value) else {
            return false;
        };
        if name.is_empty() {
            return false;
        }
        let key = if gesture == 0 {
            String::new()
        } else {
            format!("swatch#{gesture}")
        };
        self.parts.studio.change(|i| {
            let dark = i.looks.dark;
            i.session.edit("Change a colour", &key, |d, _, _| {
                match d.palette.iter_mut().find(|s| s.name == name) {
                    Some(s) if dark => s.dark = color,
                    Some(s) => s.light = color,
                    None => d.palette.push(Swatch {
                        name: crate::studio::text(&name),
                        light: color,
                        dark: color,
                    }),
                }
            })
        })
    }

    /// The colour `name` of the document on the ground that is shown, for the field of
    /// colours.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(read)]
    fn swatch(&self, name: String) -> panel::StopRow {
        let i = self.parts.studio.lock();
        let ink = estela_core::paint::Ink::Named(name.as_str().into(), 255);
        panel::color_row(i.session.document().color(&ink, i.looks.dark), None)
    }

    /// Changes the name of a colour of the document, everywhere it is used, or with no
    /// new name takes it away.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn name_swatch(&self, was: String, now: String) {
        let now = estela_core::byld::token(now.trim());
        self.parts.studio.change(|i| {
            i.session.edit("Change a colour", "", |d, _, _| {
                if now.is_empty() {
                    drop_swatch(d, &was);
                } else if !d.palette.iter().any(|s| s.name == now) {
                    d.rename_swatch(&was, &now);
                }
            });
        });
    }

    /// Puts pose `pose` in front, 0 for the drawing.
    #[byard(complete)]
    fn show_pose(&self, pose: i64) {
        self.parts.studio.change(|i| i.pose(id(pose)));
    }

    /// Changes the name of pose `pose`.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn name_pose(&self, pose: i64, name: String) {
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        self.parts.studio.change(|i| {
            motion_edit(i, "Rename the pose", "", |m| {
                if let Some(p) = m.poses.iter_mut().find(|p| p.id == id(pose)) {
                    p.name = name.into();
                }
            });
        });
    }

    /// Changes step `at` of the motion: `pose`, `time`, `ease`, `hold`, `stiffness`,
    /// `damping`, `remove`, or `add` for one after it. At -1 it is of all: `loops`.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn set_step(&self, at: i64, what: String, value: String, gesture: i64) {
        let key = if gesture == 0 {
            String::new()
        } else {
            format!("step#{gesture}")
        };
        self.parts.studio.change(|i| {
            motion_edit(i, "Change the motion", &key, |m| {
                if what == "loops" {
                    m.loops = value == "true";
                    return;
                }
                let Ok(at) = usize::try_from(at) else { return };
                step_into(m, at, &what, &value);
            });
        });
    }

    /// Shows the motion at `ms`, or below 0 the board as it is drawn.
    #[byard(complete)]
    fn seek(&self, ms: f64) {
        self.parts.studio.change(|i| {
            i.playing = None;
            i.shown_at = (ms >= 0.0).then_some(ms);
        });
    }

    /// Says what the text that is written on the sheet says now.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn write(&self, says: String) {
        self.parts.studio.change(|i| i.write(&says));
    }

    /// Ends the text that is being written on the sheet.
    #[byard(complete)]
    fn end_writing(&self) {
        self.parts.studio.change(Inner::end_writing);
    }

    /// Closes the menu of the sheet.
    #[byard(complete)]
    fn close_menu(&self) {
        self.parts.studio.change(|i| i.menu = None);
    }

    /// Starts from `key`: one of what [`Launch`] lists, or `left` for what was not
    /// saved.
    ///
    /// # Errors
    /// When there is nothing left to go on with.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn start(&self, key: String) -> Result<(), Failure> {
        if key == "left" {
            let kept = &self.parts.shelf;
            let (document, file) = kept
                .left()
                .ok_or_else(|| failed("There is nothing left to go on with".into()))?;
            self.parts.studio.change(|i| {
                i.show(document, file);
                i.session.unsaved();
            });
            return Ok(());
        }
        let document = samples::make(&key);
        self.parts.studio.change(|i| i.show(document, None));
        Ok(())
    }

    /// Opens the file at `path`.
    ///
    /// # Errors
    /// When it can't be read, or is no drawing.
    #[allow(clippy::needless_pass_by_value)]
    fn open(&self, path: String) -> Result<(), Failure> {
        self.open_path(std::path::Path::new(&path)).map_err(failed)
    }

    /// Saves what is open: to `path`, or with none to its own file. Gives its name, or
    /// nothing when it has no file yet.
    ///
    /// # Errors
    /// When it can't be written.
    #[byard(complete)]
    fn save(&self, path: String) -> Result<String, Failure> {
        let path = if path.is_empty() {
            self.parts
                .studio
                .lock()
                .file
                .as_deref()
                .map(crate::studio::path_copy)
        } else {
            Some(PathBuf::from(path))
        };
        path.map_or_else(|| Ok(String::new()), |p| self.save_at(&p).map_err(failed))
    }

    /// Goes back to the start screen. What was not saved is not kept.
    #[byard(complete)]
    fn close(&self) {
        self.parts.studio.change(|i| {
            i.show(Document::default(), None);
            i.open = false;
        });
        self.parts.shelf.saved();
    }

    /// Resolves an external change to the open file: with `use_file`, replaces the
    /// unsaved document as an undoable step; otherwise keeps it and ignores that version
    /// of the file.
    #[byard(complete)]
    fn resolve_disk(&self, use_file: bool) {
        self.parts.studio.change(|i| {
            let Some(pending) = i.pending_disk.take() else {
                return;
            };
            i.disk_bytes = Some(pending.bytes);
            if use_file {
                i.still();
                i.session.reload(pending.document, "Reload");
                let name = i.title();
                i.say(format!("Reloaded {name}"), false);
            }
        });
    }

    /// Takes `path` off the files that were opened before, and gives the rest.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn forget_recent(&self, path: String) -> Vec<Recent> {
        self.parts.shelf.forget(&path);
        self.parts.shelf.recent()
    }

    /// Places the drawings at `paths` on the board in front. In a family each is an
    /// icon of its own.
    ///
    /// # Errors
    /// When one can't be read.
    #[byard(complete)]
    fn place(&self, paths: Vec<String>) -> Result<i64, Failure> {
        let mut done = 0;
        for path in paths {
            let path = PathBuf::from(path);
            let mut inner = self.parts.studio.lock();
            let opened = files::open(&path, inner.session.evaluator()).map_err(failed)?;
            inner.place(&opened.document);
            done += 1;
        }
        self.parts.studio.touch();
        Ok(done)
    }

    /// Sets a picture under the board in front to trace.
    ///
    /// # Errors
    /// When the file cannot be read as a PNG, JPEG, or WebP picture.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn set_trace(&self, path: String) -> Result<(), Failure> {
        self.parts
            .studio
            .change(|i| i.set_trace(std::path::Path::new(&path)))
            .map_err(failed)
    }

    /// Writes the board in front to the file `to`, or with `every` all of them into the
    /// folder `to`, and with `keep` again each time it is saved.
    ///
    /// # Errors
    /// When it can't be written.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn export(&self, ask: Export, to: String) -> Result<String, Failure> {
        let kind = Kind::named(&ask.kind)
            .ok_or_else(|| failed(format!("There is no way to write {}", ask.kind)))?;
        let to = PathBuf::from(to);
        let mut i = self.parts.studio.lock();
        let how = how(&i, kind, ask.scale, (ask.ground, ask.names));
        let document = Arc::clone(i.session.document());
        if ask.every {
            let n = files::every(&document, how, &to, i.session.evaluator()).map_err(failed)?;
            let shown = files::shown(&to);
            i.follows = ask.keep.then_some((to, how));
            return Ok(format!("{n} files in {shown}"));
        }
        let board = i
            .session
            .board()
            .map(Arc::clone)
            .ok_or_else(|| failed("There is no board to write".into()))?;
        let bytes = files::board(&document, &board, how, i.session.evaluator()).map_err(failed)?;
        drop(i);
        files::put(&to, &bytes).map_err(failed)?;
        Ok(files::shown(&to))
    }

    /// Copies what is chosen, or with `cut` takes it.
    #[byard(complete)]
    fn copy_chosen(&self, cut: bool) {
        let text = self.parts.studio.change(|i| {
            let document = Arc::clone(i.session.document());
            let view = view_copy(&i.session.view);
            let copied = session::copy(&document, &view, i.session.evaluator())?;
            // For another program it is an SVG of only that.
            let text = svg_of(&copied, i);
            i.clipboard = Some(copied);
            if cut {
                i.run("delete");
            }
            Some(text)
        });
        if let Some(text) = text {
            self.copy(&text);
        }
    }

    /// Pastes what was copied here, or an SVG that was copied anywhere else.
    ///
    /// # Errors
    /// When what is on the clipboard is an SVG that can't be read.
    #[byard(complete)]
    fn paste(&self) -> Result<bool, Failure> {
        let p = &self.parts;
        let text = p
            .clipboard
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .read_text()
            .unwrap_or_default();
        let own = *p.put.lock().unwrap_or_else(PoisonError::into_inner) == text;
        let mut i = p.studio.lock();
        let (from, kept) = if !own && estela_core::svg::is_svg(&text) {
            let opened = files::read(&text, "Pasted", i.session.evaluator()).map_err(failed)?;
            (Some(opened.document), None)
        } else {
            (i.clipboard.take(), Some(()))
        };
        let done = from.is_some();
        if let Some(from) = &from {
            let at = i.menu.take().map(|m| i.camera.board(m));
            i.paste_at(from, at);
        }
        if kept.is_some() {
            i.clipboard = from;
        }
        drop(i);
        p.studio.touch();
        Ok(done)
    }

    /// Copies the board in front as `byld`, `svg` or `theme`.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn copy_code(&self, kind: String, names: bool) {
        let text = written(&mut self.parts.studio.lock(), &kind, names);
        self.copy(&text);
    }
}

/// What to write, as the export panel has it.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, PartialEq, byard::FromHostValue)]
pub struct Export {
    /// As what: `svg`, `png`, `apng`, `byld`, `theme` or `family`.
    pub kind: String,
    /// How much larger than drawn.
    pub scale: f64,
    /// Every board, and not only the one in front.
    pub every: bool,
    /// With what is behind the board.
    pub ground: bool,
    /// With the colours by their names in the theme.
    pub names: bool,
    /// Again each time the document is saved.
    pub keep: bool,
}

fn view_copy(v: &session::View) -> session::View {
    session::View {
        board: v.board,
        pose: v.pose,
        chosen: crate::studio::ids_copy(&v.chosen),
        inside: v.inside,
        bent: v.bent,
        knots: Vec::from(v.knots.as_slice()),
    }
}

fn svg_of(document: &Document, i: &mut Inner) -> String {
    let Some(board) = document.boards.first() else {
        return String::new();
    };
    let options = estela_core::svg::Options {
        dark: i.looks.dark,
        ground: false,
        ..estela_core::svg::Options::default()
    };
    estela_core::svg::write(document, board, i.session.evaluator(), options)
}

/// The board in front as code.
fn written(i: &mut Inner, kind: &str, names: bool) -> String {
    let Some(kind) = Kind::named(kind) else {
        return String::new();
    };
    let document = Arc::clone(i.session.document());
    let Some(board) = i.session.board().map(Arc::clone) else {
        return String::new();
    };
    let how = how(i, kind, 1.0, (true, names));
    let bytes = files::board(&document, &board, how, i.session.evaluator());
    bytes
        .ok()
        .and_then(|b| String::from_utf8(b).ok())
        .unwrap_or_default()
}

fn drop_swatch(d: &mut Document, name: &str) {
    let Some(at) = d.palette.iter().position(|s| s.name == name) else {
        return;
    };
    let swatch = d.palette.remove(at);
    // What was painted with it keeps the colour it had on a dark ground.
    d.each_ink(&mut |ink| {
        if let estela_core::paint::Ink::Named(n, a) = ink {
            if **n == *swatch.name {
                *ink = estela_core::paint::Ink::Own(Rgba {
                    a: *a,
                    ..swatch.dark
                });
            }
        }
    });
}

/// Changes the motion of the board in front, whichever pose is.
fn motion_edit(
    i: &mut Inner,
    says: &str,
    key: &str,
    change: impl FnOnce(&mut estela_core::motion::Motion),
) {
    let pose = i.session.view.pose;
    i.still();
    // The motion is the drawing's and no pose's.
    i.session.look(|v, _| v.pose = REST);
    i.session.edit(says, key, |d, v, _| {
        if let Some(b) = d.board_mut(v.board) {
            change(&mut b.motion);
        }
    });
    i.session.look(|v, _| v.pose = pose);
}

fn step_into(m: &mut estela_core::motion::Motion, at: usize, what: &str, value: &str) {
    let number = panel::sum(value);
    if what == "add" {
        let pose = m.steps.get(at).map_or(REST, |s| s.pose);
        let next = estela_core::motion::Step::to(pose);
        m.steps.insert((at + 1).min(m.steps.len()), next);
        return;
    }
    if what == "remove" {
        if at < m.steps.len() {
            m.steps.remove(at);
        }
        return;
    }
    let Some(step) = m.steps.get_mut(at) else {
        return;
    };
    match (what, number) {
        ("pose", Some(v)) => {
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "an id the views were given"
            )]
            let pose = v.max(0.0) as Id;
            step.pose = pose;
        }
        ("time", Some(v)) => step.time = v.clamp(0.0, 60_000.0),
        ("hold", Some(v)) => step.hold = v.clamp(0.0, 60_000.0),
        ("ease", _) => {
            if let Some(ease) = Ease::named(value) {
                step.ease = ease;
            }
        }
        ("stiffness" | "damping", Some(v)) => {
            if let Ease::Spring { stiffness, damping } = &mut step.ease {
                if what == "stiffness" {
                    *stiffness = v.clamp(1.0, 10_000.0);
                } else {
                    *damping = v.clamp(0.05, 2.0);
                }
            }
        }
        _ => {}
    }
}
