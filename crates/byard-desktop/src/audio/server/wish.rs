//! What was asked of the server and has not settled (RFC-0083 §4).
//!
//! For each thing that can be set, one write is on its way and at most one
//! waits, the newest. What is shown meanwhile is what was asked last, and it
//! goes on being shown a moment after the last answer: a server may answer
//! before what it did is seen, and until then it repeats what was before.

use std::collections::{BTreeMap, VecDeque};
use std::time::Duration;

use tokio::time::Instant;

use super::things::{Kind, Target, near};
use crate::ServiceError;
use crate::audio::Answer;

/// How long after its last answer a server may still say an older value.
pub(in crate::audio) const SETTLE: Duration = Duration::from_millis(500);
/// How long a write waits for its answer. The call it was made by waits as
/// long, and says that nobody answered.
pub(super) const PATIENCE: Duration = Duration::from_secs(2);
/// How many older values are known as such: as many as the fastest mouse has a
/// slider write in [`SETTLE`].
const OLDER: usize = 512;

/// Something that can be set. Each has a number for a value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Slot {
    Volume(Target),
    Muted(Target),
    /// The device a stream uses.
    Route(Target),
    /// The device programs use, of a kind.
    Default(Kind),
}

impl Slot {
    /// Whether `a` and `b` are the same value of it.
    const fn same(self, a: u32, b: u32) -> bool {
        match self {
            Self::Volume(_) => near(a, b),
            _ => a == b,
        }
    }

    /// Whether setting it to `value` was about `target`.
    fn is_about(self, value: u32, target: Target) -> bool {
        match self {
            Self::Volume(one) | Self::Muted(one) => one == target,
            Self::Route(one) => one == target || (one.0.device(), value) == target,
            Self::Default(kind) => (kind, value) == target,
        }
    }
}

struct Wish {
    /// What was asked last.
    wanted: u32,
    /// The message that carries a write, until it is answered.
    on_its_way: Option<(u32, Answer)>,
    /// Who asked for `wanted`, while it is still to be written.
    waiting: Option<Answer>,
    /// What was written or said since this began and is not wanted any more.
    older: VecDeque<u32>,
    /// When it is over whatever happens.
    until: Instant,
}

impl Wish {
    fn is_older(&mut self, value: u32) {
        if self.older.len() == OLDER {
            self.older.pop_front();
        }
        self.older.push_back(value);
    }
}

#[derive(Default)]
pub(super) struct Wishes(BTreeMap<Slot, Wish>);

impl Wishes {
    /// `slot` should be `value`. It was `known` as far as the server said.
    pub fn ask(&mut self, slot: Slot, value: u32, known: u32, answer: Answer, now: Instant) {
        let wish = self.0.entry(slot).or_insert_with(|| Wish {
            wanted: known,
            on_its_way: None,
            waiting: None,
            older: VecDeque::new(),
            until: now + PATIENCE,
        });
        match wish.waiting.replace(answer) {
            // It was never written, so no server says it.
            Some(overtaken) => drop(overtaken.send(Ok(()))),
            None => wish.is_older(wish.wanted),
        }
        wish.wanted = value;
    }

    /// Writes what waits and has nothing before it. `write` gives the number of
    /// the message.
    pub fn send<E>(
        &mut self,
        now: Instant,
        mut write: impl FnMut(Slot, u32) -> Result<u32, E>,
    ) -> Result<(), E> {
        for (slot, wish) in &mut self.0 {
            if wish.on_its_way.is_none()
                && let Some(answer) = wish.waiting.take()
            {
                wish.on_its_way = Some((write(*slot, wish.wanted)?, answer));
                wish.until = now + PATIENCE;
            }
        }
        Ok(())
    }

    /// The server answered `message`. Whether it was a write of these.
    pub fn answered(
        &mut self,
        message: u32,
        result: impl FnOnce(Slot, u32) -> Result<(), ServiceError>,
        now: Instant,
    ) -> bool {
        let found = self.0.iter_mut().find_map(|(slot, wish)| {
            let (_, answer) = wish.on_its_way.take_if(|(sent, _)| *sent == message)?;
            Some((*slot, wish, answer))
        });
        let Some((slot, wish, answer)) = found else {
            return false;
        };
        let result = result(slot, wish.wanted);
        // Nothing was changed, so what the server says is so.
        let over = result.is_err() && wish.waiting.is_none();
        let _ = answer.send(result);
        wish.until = now + SETTLE;
        if over {
            self.0.remove(&slot);
        }
        true
    }

    /// The server says that `slot` is `value`. Another program's value ends
    /// what was asked here, once that was written.
    pub fn heard(&mut self, slot: Slot, value: u32) {
        let Some(wish) = self.0.get_mut(&slot) else {
            return;
        };
        let known = |known: &u32| slot.same(*known, value);
        if known(&wish.wanted) || wish.older.iter().any(known) {
            return;
        }
        if wish.on_its_way.is_none() && wish.waiting.is_none() {
            self.0.remove(&slot);
        } else {
            wish.is_older(value);
        }
    }

    /// What to show for `slot`, whatever the server says.
    pub fn shown(&self, slot: Slot) -> Option<u32> {
        self.0.get(&slot).map(|wish| wish.wanted)
    }

    /// `target` went, and `id` was its name.
    pub fn gone(&mut self, target: Target, id: &str) {
        self.0.retain(|slot, wish| {
            if !slot.is_about(wish.wanted, target) {
                return true;
            }
            let sent = wish.on_its_way.take().map(|(_, answer)| answer);
            for answer in [sent, wish.waiting.take()].into_iter().flatten() {
                let _ = answer.send(Err(ServiceError::Gone { id: id.into() }));
            }
            false
        });
    }

    /// Ends what has had its time, and says whether there was any.
    pub fn expire(&mut self, now: Instant) -> bool {
        let before = self.0.len();
        self.0.retain(|_, wish| wish.until > now);
        self.0.len() != before
    }

    /// When the next one has had its time.
    pub fn next(&self) -> Option<Instant> {
        self.0.values().map(|wish| wish.until).min()
    }
}

#[cfg(test)]
mod tests {
    use tokio::sync::oneshot::{self, Receiver, error::TryRecvError};

    use super::*;
    use crate::testing::ceiling;

    const VOLUME: Slot = Slot::Volume((Kind::Output, 7));

    struct Trial {
        wishes: Wishes,
        written: Vec<u32>,
        now: Instant,
    }

    impl Trial {
        fn new() -> Self {
            Self {
                wishes: Wishes::default(),
                written: Vec::new(),
                now: Instant::now(),
            }
        }

        fn ask(&mut self, slot: Slot, value: u32) -> Receiver<Result<(), ServiceError>> {
            let (answer, answered) = oneshot::channel();
            self.wishes.ask(slot, value, 1_000, answer, self.now);
            self.send();
            answered
        }

        fn send(&mut self) {
            let written = &mut self.written;
            let sent = self.wishes.send(self.now, |_, value| {
                written.push(value);
                u32::try_from(written.len()).map_err(drop)
            });
            sent.unwrap();
        }

        /// The server answers the write that is on its way.
        fn answer(&mut self, result: Result<(), ServiceError>) {
            let message = u32::try_from(self.written.len()).unwrap();
            assert!(self.wishes.answered(message, |_, _| result, self.now));
            self.send();
        }

        fn after(&mut self, wait: Duration) {
            self.now += wait;
            self.wishes.expire(self.now);
        }
    }

    #[test]
    fn one_is_on_its_way_and_the_newest_of_the_others_waits() {
        let mut trial = Trial::new();
        let mut first = trial.ask(VOLUME, 10);
        let mut second = trial.ask(VOLUME, 20);
        let mut third = trial.ask(VOLUME, 30);
        assert_eq!(trial.written, [10]);
        assert_eq!(trial.wishes.shown(VOLUME), Some(30));
        assert_eq!(first.try_recv(), Err(TryRecvError::Empty));
        assert_eq!(second.try_recv(), Ok(Ok(())), "a newer one counts");
        trial.answer(Ok(()));
        assert_eq!(first.try_recv(), Ok(Ok(())));
        assert_eq!(third.try_recv(), Err(TryRecvError::Empty));
        assert_eq!(trial.written, [10, 30]);
        trial.answer(Ok(()));
        assert_eq!(third.try_recv(), Ok(Ok(())));
        assert_eq!(trial.written, [10, 30]);
    }

    #[test]
    fn of_a_thousand_one_waits() {
        let mut trial = Trial::new();
        let mut calls: Vec<_> = (0..1_000).map(|value| trial.ask(VOLUME, value)).collect();
        let open = calls
            .iter_mut()
            .filter_map(|call| call.try_recv().err())
            .count();
        let waiting = u64::try_from(open - 1).unwrap();
        assert_eq!(waiting, ceiling("pending_volume_writes"));
        trial.answer(Ok(()));
        assert_eq!(trial.written, [0, 999], "the first, and the last");
    }

    #[test]
    fn an_older_value_is_not_shown_after_a_newer() {
        let mut trial = Trial::new();
        let _first = trial.ask(VOLUME, 10_000);
        let _second = trial.ask(VOLUME, 20_000);
        trial.answer(Ok(()));
        trial.answer(Ok(()));
        // What it was at first, and each of what it was made: all late.
        for late in [1_000, 10_000, 20_001, 9_999] {
            trial.wishes.heard(VOLUME, late);
            assert_eq!(trial.wishes.shown(VOLUME), Some(20_000), "{late}");
        }
        trial.after(SETTLE);
        assert_eq!(trial.wishes.shown(VOLUME), None, "the server's counts");
        assert_eq!(trial.wishes.next(), None, "and nothing is waited for");
    }

    #[test]
    fn another_program_wins_when_nothing_is_being_written() {
        let mut trial = Trial::new();
        let _asked = trial.ask(VOLUME, 10_000);
        trial.wishes.heard(VOLUME, 50_000);
        assert_eq!(trial.wishes.shown(VOLUME), Some(10_000), "the finger does");
        trial.answer(Ok(()));
        trial.wishes.heard(VOLUME, 50_000);
        assert_eq!(trial.wishes.shown(VOLUME), Some(10_000), "it was before");
        trial.wishes.heard(VOLUME, 60_000);
        assert_eq!(trial.wishes.shown(VOLUME), None);
    }

    #[test]
    fn a_refusal_shows_what_is_so_unless_something_else_was_asked() {
        let refused = || Err(ServiceError::refused("no"));
        let mut trial = Trial::new();
        let mut first = trial.ask(VOLUME, 10);
        let _second = trial.ask(VOLUME, 20);
        trial.answer(refused());
        assert_eq!(first.try_recv(), Ok(refused()));
        assert_eq!(trial.wishes.shown(VOLUME), Some(20));
        trial.answer(refused());
        assert_eq!(trial.wishes.shown(VOLUME), None);
    }

    #[test]
    fn what_a_device_was_asked_ends_with_it() {
        let gone = || {
            Ok(Err(ServiceError::Gone {
                id: "output:a".into(),
            }))
        };
        let mut trial = Trial::new();
        let stream = (Kind::Playing, 3);
        let mut volume = trial.ask(VOLUME, 10);
        let mut next = trial.ask(VOLUME, 20);
        let mut default = trial.ask(Slot::Default(Kind::Output), 7);
        let mut route = trial.ask(Slot::Route(stream), 7);
        let mut other = trial.ask(Slot::Muted(stream), 1);
        trial.wishes.gone((Kind::Output, 7), "output:a");
        for answered in [&mut volume, &mut next, &mut default, &mut route] {
            assert_eq!(answered.try_recv(), gone());
        }
        assert_eq!(other.try_recv(), Err(TryRecvError::Empty));
        assert_eq!(trial.wishes.shown(VOLUME), None);
    }

    #[test]
    fn a_server_that_says_nothing_is_not_waited_for_for_ever() {
        let mut trial = Trial::new();
        let mut asked = trial.ask(VOLUME, 10);
        trial.after(PATIENCE);
        assert_eq!(asked.try_recv(), Err(TryRecvError::Closed));
        assert_eq!(trial.wishes.shown(VOLUME), None);
        // Its answer comes late, and is nobody's.
        assert!(!trial.wishes.answered(1, |_, _| Ok(()), trial.now));
        let _again = trial.ask(VOLUME, 20);
        assert_eq!(trial.written, [10, 20]);
    }
}
