//! A screen that gives way to another in a navigation container (RFC-0026). The
//! view says which screens there are, and the window how far each has gone: by its
//! clock, or by the finger of a person who goes back.

use byard_core::GesturePhase;
use byard_core::controls::screens::{SWIPE_COMMIT, SWIPE_EDGE, ScreenMotion};
use byard_core::frame::{Motion, Rect};

use super::{Runtime, View};

pub use byard_core::controls::screens::NavTransition;

/// What a navigation container is, given right before it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Turning {
    /// The container, from one visit to the next.
    pub id: usize,
    /// How one of its screens gives way to another.
    pub how: NavTransition,
    /// While one does, which time it is and whether it goes back.
    pub turn: Option<(u32, bool)>,
    /// Whether a person may go back now, from the edge and with two fingers.
    pub back: [bool; 2],
}

/// What the window tells a view of one of its navigation containers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Turn {
    /// The screen that was on its way is there, and the other is out of sight.
    Arrived,
    /// A person begins to go back.
    Back,
    /// They did, and it stays so.
    Keep,
    /// They did not go far enough, and what was there comes again.
    Undo,
}

/// How far the screens of a container have gone.
#[derive(Clone, Copy)]
struct Going {
    id: usize,
    /// Which time it is, or none until the view says so of one that goes on from
    /// where a finger left it.
    turn: Option<u32>,
    motion: Motion,
    /// How far a finger has it, while one does.
    held: Option<f32>,
    visit: u64,
}

/// A container on the way from one screen to another, once it is known how far.
#[derive(Clone, Copy)]
pub(super) struct Turned {
    pub turning: Turning,
    progress: f32,
}

impl Turned {
    /// Where the screen that arrives is in a container of that size, or the one it
    /// takes the place of.
    pub fn screen(&self, arrives: bool, width: f32, height: f32) -> ScreenMotion {
        let Self { turning, progress } = self;
        let back = turning.turn.is_some_and(|(_, back)| back);
        turning
            .how
            .screen_motion(*progress, back, arrives, width, height)
    }
}

/// The containers that are on their way.
#[derive(Default)]
pub(super) struct Turns {
    visit: u64,
    now_ms: u32,
    going: Vec<Going>,
}

impl Turns {
    pub fn begin(&mut self, now_ms: u64) {
        self.visit += 1;
        self.now_ms = u32::try_from(now_ms).unwrap_or(u32::MAX);
    }

    /// Forgets the containers the last visit did not have.
    pub fn end(&mut self) {
        let visit = self.visit;
        self.going.retain(|going| going.visit == visit);
    }

    /// How far the screens of a container are now. A turn it was not on begins.
    pub fn place(&mut self, turning: &Turning) -> Turned {
        let mut turned = Turned {
            turning: *turning,
            progress: 1.0,
        };
        let Some((turn, _)) = turning.turn else {
            return turned;
        };
        let (now_ms, visit) = (self.now_ms, self.visit);
        let known = self.going.iter().position(|going| going.id == turning.id);
        let at = known.unwrap_or_else(|| {
            self.going.push(Going {
                id: turning.id,
                turn: Some(turn.wrapping_sub(1)),
                motion: Motion::resting(0.0),
                held: None,
                visit,
            });
            self.going.len() - 1
        });
        let going = &mut self.going[at];
        going.visit = visit;
        match going.turn {
            None => going.turn = Some(turn),
            Some(last) if last != turn => {
                going.turn = Some(turn);
                going.held = None;
                going.motion = Motion {
                    from: 0.0,
                    to: 1.0,
                    start_ms: now_ms,
                    curve: turning.how.curve(),
                };
            }
            Some(_) => {}
        }
        turned.progress = going.held.unwrap_or_else(|| going.motion.sample(now_ms));
        turned
    }

    /// Whether one moves by the clock.
    pub fn active(&self) -> bool {
        self.going.iter().any(|going| going.held.is_none())
    }

    /// One whose time is over by `now_ms`.
    fn arrived(&self, now_ms: u64) -> Option<usize> {
        let over = |going: &&Going| {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let lasts = going.motion.curve.params[0].max(0.0) as u64;
            going.held.is_none() && now_ms >= u64::from(going.motion.start_ms) + lasts
        };
        self.going.iter().find(over).map(|going| going.id)
    }

    fn of(&mut self, id: usize) -> Option<&mut Going> {
        self.going.iter_mut().find(|going| going.id == id)
    }
}

/// Where a navigation container is in the window, for who goes back by hand.
#[derive(Clone, Copy)]
pub(super) struct Edge {
    pub id: usize,
    pub how: NavTransition,
    pub rect: Rect,
    pub back: [bool; 2],
}

/// A finger that goes back.
#[derive(Clone, Copy)]
pub(super) struct Swipe {
    edge: Edge,
    from: f32,
}

fn holds(rect: &Rect, (x, y): (f32, f32)) -> bool {
    x >= rect.x && x < rect.x + rect.width && y >= rect.y && y < rect.y + rect.height
}

impl<V: View> Runtime<V> {
    /// Tells the view of the screens that are where they were going.
    pub(super) fn arrive(&mut self) {
        while let Some(id) = self.scene.turns.arrived(self.now_ms) {
            self.scene.turns.going.retain(|going| going.id != id);
            self.turn(id, Turn::Arrived);
        }
    }

    fn turn(&mut self, id: usize, turn: Turn) {
        if let Some(update) = self.view.turn(id, turn) {
            Self::report_overflow(update.overflow);
            self.dispatch();
        }
        self.dirty = true;
        self.refresh_rows();
    }

    /// Begins to go back with a press at the edge of a container that lets one.
    /// The outer one answers for the edge it shares with one in it.
    pub(super) fn swipe_from(&mut self, at: (f32, f32)) -> bool {
        let edge = self.edges.iter().rev().find(|edge| {
            let width = edge.rect.width.min(SWIPE_EDGE);
            holds(&Rect { width, ..edge.rect }, at)
        });
        match edge {
            Some(&edge) if edge.back[0] => self.swipe(edge, at.0),
            _ => false,
        }
    }

    fn swipe(&mut self, edge: Edge, from: f32) -> bool {
        if self.scene.turns.of(edge.id).is_some() {
            return false;
        }
        self.turn(edge.id, Turn::Back);
        let Some(going) = self.scene.turns.of(edge.id) else {
            return false;
        };
        going.held = Some(0.0);
        self.swiping = Some(Swipe { edge, from });
        true
    }

    /// Has the screens follow a finger that is at `x`, and says whether one goes
    /// back.
    pub(super) fn swipe_to(&mut self, x: f32) -> bool {
        let Some(Swipe { edge, from }) = self.swiping else {
            return false;
        };
        if edge.rect.width > 0.0 {
            self.hold_at((x - from) / edge.rect.width);
        }
        true
    }

    fn hold_at(&mut self, progress: f32) {
        if let Some(swipe) = self.swiping
            && let Some(going) = self.scene.turns.of(swipe.edge.id)
            && going.held.is_some()
        {
            going.held = Some(progress.clamp(0.0, 1.0));
            self.dirty = true;
        }
    }

    /// Lets go: past half of the way it goes on, and before that it comes back,
    /// from where the finger left it.
    pub(super) fn swipe_end(&mut self) {
        let Some(Swipe { edge, .. }) = self.swiping.take() else {
            return;
        };
        let now_ms = u32::try_from(self.now_ms).unwrap_or(u32::MAX);
        let Some(going) = self.scene.turns.of(edge.id) else {
            return;
        };
        let Some(progress) = going.held.take() else {
            return;
        };
        let keeps = progress >= SWIPE_COMMIT;
        let (from, left) = if keeps {
            (progress, 1.0 - progress)
        } else {
            going.turn = None;
            (1.0 - progress, progress)
        };
        going.motion = Motion {
            from,
            to: 1.0,
            start_ms: now_ms,
            curve: edge.how.tail(left),
        };
        self.turn(edge.id, if keeps { Turn::Keep } else { Turn::Undo });
    }

    /// Goes back with two fingers, as far as they have gone. One has no place of its
    /// own: what is under the pointer answers, or else the outer one.
    pub(super) fn swipe_with(&mut self, at: (f32, f32), phase: GesturePhase, progress: f64) {
        #[allow(clippy::cast_possible_truncation)]
        let progress = progress as f32;
        match phase {
            GesturePhase::Began => {
                let mut edges = self.edges.iter().rev();
                let edge = edges.find(|edge| holds(&edge.rect, at));
                if let Some(&edge) = edge.or(self.edges.last())
                    && edge.back[1]
                {
                    self.swipe(edge, at.0);
                }
            }
            GesturePhase::Changed => self.hold_at(progress),
            GesturePhase::Ended => {
                self.hold_at(progress);
                self.swipe_end();
            }
            GesturePhase::Cancelled => {
                self.hold_at(0.0);
                self.swipe_end();
            }
            GesturePhase::Momentum => {}
        }
    }
}
