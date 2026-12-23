//! The notifications there are: which replaces which, when one stops being
//! fresh, and how many are kept (RFC-0083 §6).
//!
//! Nothing here waits, asks the time or knows of a bus. Whoever holds it says
//! what time it is.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use byard_project::desktop::NotificationsConfig;

use super::looks::{Looked, Looks};
use super::{Notification, NotificationAction, Urgency};

/// The most there are of one program: one in a loop does not push out what the
/// others said.
const OF_ONE: usize = 20;

/// How long one waits for its picture. Longer than any disk that is well takes,
/// and too short for a person to miss it.
pub(super) const PATIENCE: Duration = Duration::from_millis(250);

/// The most bytes of pictures that wait to be made into one, and the most of
/// those that are held. All a program has are 16 MiB (RFC-0083 §13), and the
/// tray takes from them too.
const WAITING: usize = 6 * 1024 * 1024;
const HELD: usize = 8 * 1024 * 1024;

/// Why a notification is over, as the specification numbers it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub(super) enum Reason {
    /// Its time passed, or newer ones took its place.
    Expired = 1,
    /// A person put it away.
    Dismissed = 2,
    /// A program asked for it.
    Withdrawn = 3,
    /// Nobody shows notifications any more.
    Undefined = 4,
}

/// How long its sender wants one to be seen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Lasting {
    /// As long as the shell thinks best.
    Unsaid,
    /// Until it is put away.
    Always,
    For(Duration),
}

/// What a notification says, with nothing left of how it was sent.
pub(super) struct Card {
    /// The connection of the program that sent it.
    pub sender: Box<str>,
    pub app: String,
    pub app_id: Option<String>,
    pub summary: String,
    pub body: String,
    pub urgency: Urgency,
    pub category: String,
    pub actions: Vec<NotificationAction>,
    pub at: String,
    pub progress: Option<f64>,
    /// What a field for an answer says while it is empty.
    pub reply: Option<String>,
    /// Whether it has an action for a click on the card.
    pub default: bool,
    /// Whether it stays after one of its actions ran.
    pub resident: bool,
}

/// One that has just come.
pub(super) struct Arrived {
    /// The number of the one it takes the place of, or 0.
    pub replaces: u32,
    /// The name it is replaced by, among those of its program.
    pub tag: Option<String>,
    pub card: Card,
    pub looks: Looks,
    pub lasting: Lasting,
    /// Whether it is not worth keeping once it has been seen.
    pub transient: bool,
}

/// One that is over, to be told to whoever sent it.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Closed {
    pub id: u32,
    pub why: Reason,
}

/// One as the view has it.
pub(super) struct Row {
    id: u32,
    card: Arc<Card>,
    looked: Arc<Looked>,
    fresh: bool,
}

/// Rows are made of what is shared, so one that did not change is the same one.
impl PartialEq for Row {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
            && self.fresh == other.fresh
            && Arc::ptr_eq(&self.card, &other.card)
            && Arc::ptr_eq(&self.looked, &other.looked)
    }
}

impl Row {
    /// A copy of it for one reader, whose own it is.
    pub fn shown(&self) -> Notification {
        let own = |text: &String| String::from(text.as_str());
        let card = &*self.card;
        Notification {
            id: self.id.to_string(),
            app: own(&card.app),
            app_id: card.app_id.as_ref().map(own),
            icon: self.looked.icon().into(),
            image: self.looked.image().map(String::from),
            summary: own(&card.summary),
            body: own(&card.body),
            urgency: card.urgency,
            category: own(&card.category),
            actions: card.actions.iter().map(copied).collect(),
            at: own(&card.at),
            fresh: self.fresh,
            progress: card.progress,
            reply: card.reply.as_ref().map(own),
        }
    }
}

fn copied(action: &NotificationAction) -> NotificationAction {
    NotificationAction {
        id: action.id.as_str().into(),
        label: action.label.as_str().into(),
        icon: action.icon.as_deref().map(String::from),
    }
}

/// Whether one is fresh, and for how long.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fresh {
    Over,
    Always,
    Until(Instant),
    /// This long, once nobody holds it.
    Held(Duration),
}

struct Kept {
    id: u32,
    /// Which arrival it is: a replacement has the same `id`.
    arrival: u64,
    tag: Option<String>,
    transient: bool,
    fresh: Fresh,
    held: bool,
    /// What is shown, once there is something.
    shown: Option<(Arc<Card>, Arc<Looked>)>,
    /// What will be, once its pictures are ready.
    coming: Option<Coming>,
}

struct Coming {
    card: Arc<Card>,
    /// What nobody has started to look at.
    looks: Option<Looks>,
    /// What is known without looking.
    known: Looked,
    /// When it is shown without its pictures.
    by: Instant,
}

impl Kept {
    /// What was sent last, whether it is shown or not.
    fn card(&self) -> Option<&Card> {
        let coming = self.coming.as_ref().map(|coming| &coming.card);
        let card = coming.or(self.shown.as_ref().map(|(card, _)| card))?;
        Some(card)
    }

    fn is_of(&self, app: &str) -> bool {
        self.card().is_some_and(|card| card.app == app)
    }

    /// Shows what was coming, with what was found of its pictures.
    fn show(&mut self, looked: Looked) {
        if let Some(coming) = self.coming.take() {
            self.shown = Some((coming.card, Arc::new(looked)));
        } else if let Some((_, late)) = &mut self.shown {
            *late = Arc::new(looked);
        }
    }

    fn set_fresh(&mut self, lasting: Option<Duration>, now: Instant) {
        self.fresh = match lasting {
            None => Fresh::Always,
            Some(left) if self.held => Fresh::Held(left),
            // A time past what the clock can count is one that never comes.
            Some(left) => now.checked_add(left).map_or(Fresh::Always, Fresh::Until),
        };
    }

    fn hold(&mut self, on: bool, now: Instant) {
        self.held = on;
        match self.fresh {
            Fresh::Until(end) if on => {
                self.fresh = Fresh::Held(end.saturating_duration_since(now));
            }
            Fresh::Held(left) if !on => self.set_fresh(Some(left), now),
            _ => {}
        }
    }
}

/// All of them, the newest first.
pub(super) struct Shelf {
    timeout: Duration,
    keep: usize,
    kept: Vec<Kept>,
    /// The number given last.
    last: u32,
    arrivals: u64,
    /// The bytes of pictures nobody has started to look at.
    waiting: usize,
}

impl Shelf {
    /// An empty one. The first number is after `last`, which is better not the
    /// same each time: a program that has a number of an earlier shell would
    /// replace what another said.
    pub fn new(config: NotificationsConfig, last: u32) -> Self {
        Self {
            timeout: config.timeout,
            keep: config.keep,
            kept: Vec::new(),
            last,
            arrivals: 0,
            waiting: 0,
        }
    }

    /// Takes one in at `now`. Gives its number, and those it pushed out.
    pub fn add(&mut self, arrived: Arrived, now: Instant) -> (u32, Vec<Closed>) {
        let Arrived {
            replaces,
            tag,
            card,
            looks,
            lasting,
            transient,
        } = arrived;
        let at = self.kept.iter().position(|kept| match (replaces, &tag) {
            (0, None) => false,
            (0, Some(tag)) => kept.tag.as_ref() == Some(tag) && kept.is_of(&card.app),
            (replaces, _) => kept.id == replaces,
        });
        self.arrivals += 1;
        let arrival = self.arrivals;
        let at = if let Some(at) = at {
            at
        } else {
            let id = if replaces == 0 {
                self.number()
            } else {
                // The specification answers a number with the same one, also
                // when nothing has it any more.
                replaces
            };
            self.kept.insert(
                0,
                Kept {
                    id,
                    arrival,
                    tag: None,
                    transient,
                    fresh: Fresh::Over,
                    held: false,
                    shown: None,
                    coming: None,
                },
            );
            0
        };
        // One whose sender would have it go by itself does not, when it matters
        // this much: only a person puts it away.
        let lasting = match (card.urgency, lasting) {
            (Urgency::Critical, _) | (_, Lasting::Always) => None,
            (_, Lasting::Unsaid) => Some(self.timeout),
            (_, Lasting::For(time)) => Some(time),
        };
        let kept = &mut self.kept[at];
        kept.arrival = arrival;
        kept.tag = tag;
        kept.transient = transient;
        kept.set_fresh(lasting, now);
        // What was coming is never shown, since a view sees the newest. Its
        // time counts for this one: a program that replaces its own without a
        // pause is still seen.
        let before = kept.coming.take();
        let by = before.as_ref().map_or(now + PATIENCE, |coming| coming.by);
        self.waiting -= before
            .and_then(|coming| coming.looks)
            .map_or(0, |looks| looks.bytes());
        let looks = if self.waiting + looks.bytes() > WAITING {
            looks.without_pixels()
        } else {
            looks
        };
        self.waiting += looks.bytes();
        let known = looks.known();
        let card = Arc::new(card);
        if looks.is_known() {
            kept.shown = Some((card, Arc::new(known)));
        } else {
            kept.coming = Some(Coming {
                card,
                looks: Some(looks),
                known,
                by,
            });
        }
        let id = kept.id;
        (id, self.push_out(arrival))
    }

    /// Takes out the oldest until there are no more than there may be. The
    /// `newest` arrival stays, wherever it is.
    fn push_out(&mut self, newest: u64) -> Vec<Closed> {
        let mut over = Vec::new();
        let app = self.kept.iter().find(|kept| kept.arrival == newest);
        if let Some(app) = app.and_then(Kept::card).map(|card| card.app.as_str()) {
            let of_one = self.kept.iter().filter(|kept| kept.is_of(app)).count();
            let mut extra = of_one.saturating_sub(OF_ONE);
            let oldest = self.kept.iter().rev().filter(|kept| kept.is_of(app));
            for kept in oldest.filter(|kept| kept.arrival != newest) {
                if extra == 0 {
                    break;
                }
                extra -= 1;
                over.push(kept.id);
            }
        }
        let extra = self.kept.len().saturating_sub(self.keep + over.len());
        let oldest = self.kept.iter().rev();
        let oldest = oldest.filter(|kept| kept.arrival != newest && !over.contains(&kept.id));
        let more: Vec<u32> = oldest.take(extra).map(|kept| kept.id).collect();
        over.extend(more);
        over.into_iter()
            .filter_map(|id| self.close(id, Reason::Expired))
            .collect()
    }

    /// A number nothing has.
    fn number(&mut self) -> u32 {
        loop {
            self.last = self.last.wrapping_add(1).max(1);
            if self.kept.iter().all(|kept| kept.id != self.last) {
                return self.last;
            }
        }
    }

    /// Takes one out, if it is there.
    pub fn close(&mut self, id: u32, why: Reason) -> Option<Closed> {
        let at = self.kept.iter().position(|kept| kept.id == id)?;
        let kept = self.kept.remove(at);
        let looks = kept.coming.and_then(|coming| coming.looks);
        self.waiting -= looks.map_or(0, |looks| looks.bytes());
        Some(Closed { id, why })
    }

    /// Takes them all out.
    pub fn clear(&mut self, why: Reason) -> Vec<Closed> {
        self.waiting = 0;
        let kept = std::mem::take(&mut self.kept);
        kept.iter()
            .map(|kept| Closed { id: kept.id, why })
            .collect()
    }

    /// Stops the count of one, or lets it go on. `false` when it is not there.
    pub fn hold(&mut self, id: u32, on: bool, now: Instant) -> bool {
        let kept = self.kept.iter_mut().find(|kept| kept.id == id);
        kept.map(|kept| kept.hold(on, now)).is_some()
    }

    /// What is shown of one.
    pub fn card(&self, id: u32) -> Option<&Arc<Card>> {
        let kept = self.kept.iter().find(|kept| kept.id == id)?;
        kept.shown.as_ref().map(|(card, _)| card)
    }

    /// Whether nothing has taken the place of `card`, which `id` had.
    pub fn is(&self, id: u32, card: &Arc<Card>) -> bool {
        let kept = self.kept.iter().find(|kept| kept.id == id);
        kept.is_some_and(|kept| {
            let shown = kept.shown.as_ref();
            kept.coming.is_none() && shown.is_some_and(|(now, _)| Arc::ptr_eq(now, card))
        })
    }

    /// Does what the time asks for at `now`, and gives those that are over.
    pub fn pass(&mut self, now: Instant) -> Vec<Closed> {
        let mut over = Vec::new();
        for kept in &mut self.kept {
            if let Some(coming) = kept.coming.take_if(|coming| coming.by <= now) {
                self.waiting -= coming.looks.map_or(0, |looks| looks.bytes());
                kept.shown = Some((coming.card, Arc::new(coming.known)));
            }
            if matches!(kept.fresh, Fresh::Until(end) if end <= now) {
                kept.fresh = Fresh::Over;
                if kept.transient {
                    over.push(kept.id);
                }
            }
        }
        over.into_iter()
            .filter_map(|id| self.close(id, Reason::Expired))
            .collect()
    }

    /// When [`pass`](Self::pass) has something to do, if nothing happens before.
    pub fn next(&self) -> Option<Instant> {
        let ends = self.kept.iter().flat_map(|kept| {
            let fresh = match kept.fresh {
                Fresh::Until(end) => Some(end),
                _ => None,
            };
            [fresh, kept.coming.as_ref().map(|coming| coming.by)]
        });
        ends.flatten().min()
    }

    /// What is to be looked at, by arrival. Each is given once.
    pub fn take_looks(&mut self) -> Vec<(u64, Looks)> {
        self.waiting = 0;
        let looks = self.kept.iter_mut().filter_map(|kept| {
            let looks = kept.coming.as_mut()?.looks.take()?;
            Some((kept.arrival, looks))
        });
        looks.collect()
    }

    /// Notes what was found for `arrival`, if that is still there.
    pub fn looked(&mut self, arrival: u64, looked: Looked) {
        if let Some(kept) = self.kept.iter_mut().find(|kept| kept.arrival == arrival) {
            kept.show(looked);
            self.let_go();
        }
    }

    /// Leaves the oldest without their pictures when all together are too
    /// large, so that a new one always has room for its own.
    fn let_go(&mut self) {
        let mut held = 0;
        let mut seen = HashSet::new();
        for kept in &mut self.kept {
            let Some((_, looked)) = &mut kept.shown else {
                continue;
            };
            let without = looked.held().is_some_and(|(name, bytes)| {
                // Those with the same picture hold one.
                let more = if seen.contains(name) { 0 } else { bytes };
                let fits = held + more <= HELD;
                if fits && more > 0 {
                    held += more;
                    seen.insert(String::from(name));
                }
                !fits
            });
            if without {
                *looked = Arc::new(looked.without_picture());
            }
        }
    }

    /// Those a view sees.
    pub fn rows(&self) -> Arc<[Row]> {
        let shown = self.kept.iter().filter_map(|kept| {
            let (card, looked) = kept.shown.as_ref()?;
            Some(Row {
                id: kept.id,
                card: Arc::clone(card),
                looked: Arc::clone(looked),
                fresh: kept.fresh != Fresh::Over,
            })
        });
        shown.collect()
    }
}

#[cfg(test)]
#[path = "shelf_tests.rs"]
mod tests;
