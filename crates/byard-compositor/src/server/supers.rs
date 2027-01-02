//! The Super key by itself, which is for the desktop: pressed and let go, or held.
//!
//! With another key, a click or the wheel it is a part of that, and is not told.

use std::time::Duration;

use smithay::reexports::calloop::timer::{TimeoutAction, Timer};

use super::State;
use crate::host::SUPER;

/// How long it is held before that is something else than a press.
const LONG: Duration = Duration::from_millis(350);

#[derive(Default)]
pub(super) struct Supers {
    /// It is held, and nothing was done with it. The number is of this press.
    alone: Option<u64>,
    presses: u64,
    /// How many times it was let go like that.
    pub(super) times: i64,
    /// It is held like that for long.
    pub(super) long: bool,
}

impl Supers {
    /// It was a part of something.
    pub(super) fn used(&mut self) {
        // Once the desktop shows something for it, what comes next is for that, and it
        // hears when the key is let go.
        if !self.long {
            self.alone = None;
        }
    }
}

impl State {
    /// The keyboard went to another program, and the rest of it is not heard here.
    pub(super) fn lose_super(&mut self) {
        self.supers.alone = None;
        self.changed |= std::mem::take(&mut self.supers.long);
    }

    /// A key went down or up.
    pub(super) fn board(&mut self, code: u32, pressed: bool) {
        if !SUPER.contains(&code) {
            if pressed {
                self.supers.used();
            }
            return;
        }
        if pressed {
            self.supers.presses += 1;
            let press = self.supers.presses;
            self.supers.alone = (!self.is_locked()).then_some(press);
            let clock = Timer::from_duration(LONG);
            let set = self.handle.insert_source(clock, move |_, &mut (), state| {
                if state.supers.alone == Some(press) {
                    state.supers.long = true;
                    state.changed = true;
                }
                TimeoutAction::Drop
            });
            if let Err(why) = set {
                eprintln!("byard: holding Super does nothing: {why}");
            }
        } else if self.supers.alone.take().is_some() {
            self.supers.long = false;
            self.supers.times += 1;
            self.changed = true;
        }
    }
}
