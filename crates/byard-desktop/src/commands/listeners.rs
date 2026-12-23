//! Who listens to which command, and the calls that wait for an answer.

use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use byard_core::bridge::ItemGuard;
use tokio::sync::{mpsc, oneshot};

use super::wire::{Answer, WAIT};

/// How many calls wait for a view that is busy, before the next caller does.
const QUEUE: usize = 64;

#[derive(Default)]
pub(super) struct Listeners {
    all: Mutex<Vec<Arc<Listener>>>,
    waiting: Mutex<HashMap<Arc<str>, Waiting>>,
    calls: AtomicU64,
}

struct Listener {
    name: String,
    calls: mpsc::Sender<Call>,
}

/// A call that has not been answered.
struct Waiting {
    reply: Option<oneshot::Sender<String>>,
    /// One for each view that is about to be given the call.
    arms: Vec<Arc<Arm>>,
}

/// One call, on its way to one listener.
pub(super) struct Call {
    id: Arc<str>,
    args: Arc<[String]>,
    arm: Arc<Arm>,
}

/// Held for as long as a view has something to do for a call.
struct Arm {
    _over: oneshot::Sender<()>,
}

impl Call {
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Its arguments, for one listener of the many it may have.
    pub fn args(&self) -> Vec<String> {
        Vec::from(&*self.args)
    }
}

impl Listeners {
    /// Listens to `name` for as long as what it returns is there.
    pub fn listen(self: &Arc<Self>, name: String) -> Listening {
        let (calls, given) = mpsc::channel(QUEUE);
        let listener = Arc::new(Listener { name, calls });
        lock(&self.all).push(Arc::clone(&listener));
        Listening {
            listeners: Arc::clone(self),
            listener,
            given,
        }
    }

    /// The names somebody listens to, in order.
    pub fn names(&self) -> Vec<String> {
        let all = lock(&self.all);
        let names: BTreeSet<&str> = all.iter().map(|l| l.name.as_str()).collect();
        names.into_iter().map(String::from).collect()
    }

    /// Calls everybody who listens to `name`, and waits for the first answer,
    /// or until all of them are done without one.
    pub async fn call(&self, name: &str, args: Vec<String>) -> Answer {
        let called: Vec<Arc<Listener>> = {
            let all = lock(&self.all);
            let called = all.iter().filter(|l| l.name == name);
            called.map(Arc::clone).collect()
        };
        if called.is_empty() {
            return Answer::Unknown(self.names());
        }
        let id: Arc<str> = self
            .calls
            .fetch_add(1, Ordering::Relaxed)
            .to_string()
            .into();
        let (reply, replied) = oneshot::channel();
        let (over, done) = oneshot::channel();
        let arm = Arc::new(Arm { _over: over });
        let waiting = Waiting {
            reply: Some(reply),
            arms: Vec::new(),
        };
        lock(&self.waiting).insert(Arc::clone(&id), waiting);
        let _forget = Forget {
            listeners: self,
            id: &id,
        };
        let args: Arc<[String]> = args.into();
        let answer = async {
            for listener in called {
                let call = Call {
                    id: Arc::clone(&id),
                    args: Arc::clone(&args),
                    arm: Arc::clone(&arm),
                };
                // One that is gone has nothing to do.
                let _ = listener.calls.send(call).await;
            }
            drop(arm);
            tokio::select! {
                // What was answered as the arm ended is an answer.
                biased;
                Ok(text) = replied => Answer::Done(Some(text)),
                _ = done => Answer::Done(None),
            }
        };
        tokio::time::timeout(WAIT, answer)
            .await
            .unwrap_or(Answer::Late)
    }

    /// Notes that `call` is about to be given to a view.
    pub fn hand(&self, call: Call) {
        if let Some(waiting) = lock(&self.waiting).get_mut(&call.id) {
            waiting.arms.push(call.arm);
        }
    }

    /// What to hold until a view that was given the call `id` is done with it.
    pub fn take(&self, id: &str) -> Option<ItemGuard> {
        let arm = lock(&self.waiting).get_mut(id)?.arms.pop()?;
        Some(arm)
    }

    /// Whether somebody was waiting for this answer.
    pub fn reply(&self, id: &str, text: String) -> bool {
        let reply = lock(&self.waiting).get_mut(id).and_then(|w| w.reply.take());
        reply.is_some_and(|reply| reply.send(text).is_ok())
    }

    /// How many calls have no answer yet.
    #[cfg(test)]
    pub fn waiting(&self) -> usize {
        lock(&self.waiting).len()
    }
}

/// Forgets a call when it is over, or when whoever asked is gone.
struct Forget<'a> {
    listeners: &'a Listeners,
    id: &'a str,
}

impl Drop for Forget<'_> {
    fn drop(&mut self) {
        lock(&self.listeners.waiting).remove(self.id);
    }
}

/// One view that listens.
pub(super) struct Listening {
    listeners: Arc<Listeners>,
    listener: Arc<Listener>,
    given: mpsc::Receiver<Call>,
}

impl Listening {
    pub async fn next(&mut self) -> Option<Call> {
        self.given.recv().await
    }
}

impl Drop for Listening {
    fn drop(&mut self) {
        lock(&self.listeners.all).retain(|l| !Arc::ptr_eq(l, &self.listener));
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
