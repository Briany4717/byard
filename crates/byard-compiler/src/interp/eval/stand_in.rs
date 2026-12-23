//! What answers for controllers in their place, for a whole program: a scene,
//! which plays the desktop from a file (RFC-0083 §15).
//!
//! A preview's `answer` clauses do that for one drawing and are part of the
//! program; what is here comes from outside of it. With both, the preview's
//! word is taken first.

use byard_core::bridge::contract::MethodRef;
use byard_core::bridge::{ControllerId, ControllerReply, HostValue, StreamItem};

use super::Interpreter;
use super::preview::Arrival;

/// Something that answers for controllers in their place.
///
/// Behind a pointer because what does it is a tool's: a program that is given
/// none does not carry one.
pub trait StandIn: Send {
    /// The controllers it answers for, by name.
    fn controllers(&self) -> Vec<&str>;

    /// What a call of `method` on `controller` is answered.
    fn call(&mut self, controller: &str, method: &str, args: &[HostValue]) -> Said;

    /// How `method` of `controller` describes itself, when it was compiled in:
    /// a value it answers reads as one the controller gave.
    fn described(&self, controller: &str, method: &str) -> Option<&'static MethodRef>;

    /// What the open streams are told now, by their places in `readers`, since
    /// the last time this was asked.
    fn news(&mut self, readers: &[Reader]) -> Vec<(usize, HostValue)>;
}

/// What a call is answered.
pub enum Said {
    /// Once, with a value or an error.
    Once(Result<HostValue, HostValue>),
    /// With the items a stream has to begin with. It stays open.
    Items(Vec<HostValue>),
}

/// A stream a [`StandIn`] opened, for as long as the view that reads it is
/// there.
pub struct Reader {
    continuation: u64,
    /// The controller it was asked of.
    pub controller: String,
    /// The method.
    pub method: String,
    /// What it was called with.
    pub args: Vec<HostValue>,
}

/// A [`StandIn`] and the streams it has open.
pub(super) struct Standing {
    who: Box<dyn StandIn>,
    readers: Vec<Reader>,
}

impl Interpreter {
    /// Has `who` answer for its controllers from now on. A call on any other
    /// goes where it went before.
    ///
    /// Call after [`set_dispatcher`](Self::set_dispatcher) and before
    /// [`lower_view`](Self::lower_view): an `inject` resolves when its view is
    /// lowered.
    pub fn use_stand_in(&mut self, who: Box<dyn StandIn>) {
        self.declare_controllers(&who.controllers());
        self.bridge.standing = Some(Box::new(Standing {
            who,
            readers: Vec::new(),
        }));
    }

    /// Tells the open streams of the [`StandIn`] what it has to say since the
    /// last time.
    pub fn hear_stand_in(&mut self) {
        let Some(mut standing) = self.bridge.standing.take() else {
            return;
        };
        standing.forget_closed(|id| self.bridge.is_open(id));
        for (at, item) in standing.who.news(&standing.readers) {
            if let Some(reader) = standing.readers.get(at) {
                self.arrive(reader.continuation, Arrival::Item(item));
            }
        }
        self.bridge.standing = Some(standing);
    }

    /// Whether a call on `controller` is answered in its place.
    pub(super) fn is_stood_in(&self, controller: ControllerId) -> bool {
        let Some(standing) = &self.bridge.standing else {
            return false;
        };
        self.bridge
            .declared_names
            .get(&controller.0)
            .is_some_and(|name| standing.who.controllers().contains(&name.as_str()))
    }

    /// Has the [`StandIn`] answer a call that continues at `continuation`, 0
    /// for one that waits for no answer.
    pub(super) fn ask_stand_in(
        &mut self,
        controller: ControllerId,
        method: String,
        args: Vec<HostValue>,
        continuation: u64,
    ) {
        let Some(mut standing) = self.bridge.standing.take() else {
            return;
        };
        if let Some(name) = self.bridge.declared_names.get(&controller.0) {
            let controller = String::from(name.as_str());
            let said = standing.who.call(&controller, &method, &args);
            if continuation != 0 {
                let described = standing.who.described(&controller, &method);
                self.bridge.answered_as(continuation, described);
                match said {
                    Said::Once(result) => self.arrive(continuation, Arrival::Reply(result)),
                    Said::Items(items) => {
                        standing.forget_closed(|id| self.bridge.is_open(id));
                        for item in items {
                            self.arrive(continuation, Arrival::Item(item));
                        }
                        standing.readers.push(Reader {
                            continuation,
                            controller,
                            method,
                            args,
                        });
                    }
                }
            }
        }
        self.bridge.standing = Some(standing);
    }

    /// Has `what` arrive as an answer of a controller would: through the
    /// channel the pool answers on, which wakes the program, or in a run on the
    /// app clock at the next frame.
    fn arrive(&mut self, continuation: u64, what: Arrival) {
        let real_time = self.bridge.virtual_timers.is_none();
        let Some(dispatcher) = self.bridge.dispatcher.as_ref().filter(|_| real_time) else {
            let now = u64::from(self.now_ms);
            self.bridge.due.push(now, continuation, what);
            return;
        };
        dispatcher.deliver(match what {
            Arrival::Reply(result) => Box::new(ControllerReply {
                continuation_id: continuation,
                result,
            }),
            Arrival::Item(item) => Box::new(StreamItem::new(continuation, item)),
        });
    }
}

impl Standing {
    fn forget_closed(&mut self, is_open: impl Fn(u64) -> bool) {
        self.readers.retain(|reader| is_open(reader.continuation));
    }
}
