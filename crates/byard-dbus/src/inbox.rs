//! What happened, waiting to be read by whoever asked to know.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};

use tokio::sync::Notify;

use crate::error::Error;
use crate::message::Message;

/// How many events wait for a reader that does not come. One that is this far
/// behind is better off reading how things are now.
const MOST: usize = 1024;

/// How much room for events is kept once they have been read.
const KEPT: usize = 16;

/// Something a [`Subscription`](crate::Subscription) is told.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// A signal it asked for.
    Signal(Arc<Message>),
    /// Who has the name it asked about: a connection's unique name, or nobody.
    /// The first thing it is told, and then again at every change, in its
    /// place among the signals. A name with a new owner is a program that has
    /// just started, or started again: what the last one said is over.
    Owner(Option<Arc<str>>),
    /// Signals were lost, because more came than were read or one was too
    /// large. What was known has to be read again.
    Missed,
}

/// Where the name this program asked for stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ownership {
    /// This program has it.
    Owned,
    /// Another program has it, and this one is next, or after others that
    /// asked before.
    Waiting,
    /// Another program has it, and this one asked not to wait.
    Refused,
}

/// What is put in an [`Inbox`].
#[derive(Debug)]
pub(crate) enum Note {
    Event(Event),
    Ownership(Ownership),
}

#[derive(Debug, Default)]
struct Queue {
    notes: VecDeque<Note>,
    /// Why nothing more will come.
    over: Option<Arc<str>>,
}

/// A queue one reader waits at, without waking until there is something.
#[derive(Debug, Default)]
pub(crate) struct Inbox {
    queue: Mutex<Queue>,
    arrived: Notify,
}

impl Inbox {
    fn with<T>(&self, then: impl FnOnce(&mut Queue) -> T) -> T {
        then(&mut self.queue.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Adds a note.
    pub(crate) fn put(&self, note: Note) {
        self.with(|queue| queue.notes.push_back(note));
        self.arrived.notify_one();
    }

    /// Whether nobody has read the notes for too long. They are then forgotten,
    /// and the reader will be told so.
    pub(crate) fn overflowed(&self) -> bool {
        self.with(|queue| {
            let full = queue.notes.len() >= MOST;
            if full {
                queue.notes.clear();
                queue.notes.push_back(Note::Event(Event::Missed));
            }
            full
        })
    }

    /// Says that nothing more will come, and why. What is there can still be
    /// read.
    pub(crate) fn end(&self, why: &Arc<str>) {
        self.with(|queue| {
            queue.over.get_or_insert_with(|| Arc::clone(why));
        });
        self.arrived.notify_one();
    }

    /// The next note, once there is one.
    pub(crate) async fn next(&self) -> Result<Note, Error> {
        loop {
            let next = self.with(|queue| {
                let note = queue.notes.pop_front();
                if queue.notes.is_empty() {
                    queue.notes.shrink_to(KEPT);
                }
                match (note, &queue.over) {
                    (Some(note), _) => Some(Ok(note)),
                    (None, Some(why)) => Some(Err(Error::Closed(Arc::clone(why)))),
                    (None, None) => None,
                }
            });
            if let Some(next) = next {
                return next;
            }
            self.arrived.notified().await;
        }
    }
}
