//! `Clock`: the time, told when it turns (RFC-0083 §5).
//!
//! `every 60s` counts from when it began: it changes a label up to a minute
//! late, and after a suspend, which stops the count, it shows an old time. This
//! waits for the turn itself, on the clock a person sees.

use std::sync::Arc;

use byard_core::bridge::Stream;
use byard_macro::byard_controller;
use chrono::{DateTime, Offset as _, TimeDelta, TimeZone, Timelike as _};

use crate::shared::{Say, Sources};

mod wall;
use wall::{System, Wall};

/// The local time, on every turn of what was asked.
///
/// Each method gives it as `now()` does, cut to its unit: `minute()` at
/// 9:41:26 gives `2026-12-22T09:41:00`.
#[byard_controller]
#[derive(Clone, Default)]
pub struct Clock {
    turns: Arc<Sources<Unit, String>>,
}

#[byard_controller]
impl Clock {
    /// The local time, on every new second.
    #[byard(state)]
    fn second(&self) -> impl Stream<Item = String> {
        self.turning(Unit::Second)
    }

    /// The local time, on every new minute.
    #[byard(state)]
    fn minute(&self) -> impl Stream<Item = String> {
        self.turning(Unit::Minute)
    }

    /// The local time, on every new hour.
    #[byard(state)]
    fn hour(&self) -> impl Stream<Item = String> {
        self.turning(Unit::Hour)
    }

    /// The local time, on every new day.
    #[byard(state)]
    fn day(&self) -> impl Stream<Item = String> {
        self.turning(Unit::Day)
    }
}

impl Clock {
    fn turning(&self, unit: Unit) -> impl Stream<Item = String> + use<> {
        self.turns
            .follow(unit, |say| tell(unit, System::new(), say))
            .each(|time| String::from(time.as_str()))
    }
}

/// What turns.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Unit {
    Second,
    Minute,
    Hour,
    Day,
}

impl Unit {
    /// How many seconds of it have gone by at `now`, and how many it has.
    fn gone<Z: TimeZone>(self, now: &DateTime<Z>) -> (i64, i64) {
        let of_day = i64::from(now.num_seconds_from_midnight());
        let whole = match self {
            Self::Second => 1,
            Self::Minute => 60,
            Self::Hour => 3_600,
            Self::Day => 86_400,
        };
        (of_day % whole, whole)
    }

    /// When the next one begins, in seconds of the epoch.
    fn next<Z: TimeZone>(self, now: &DateTime<Z>) -> i64 {
        let (gone, whole) = self.gone(now);
        let wait = TimeDelta::seconds(whole - gone);
        let next = now
            .to_utc()
            .checked_add_signed(wait)
            .unwrap_or_else(|| now.to_utc());
        if self != Self::Day {
            return next.timestamp();
        }
        // A day on which the clocks change has 23 or 25 hours.
        let offset = |at: &DateTime<Z>| i64::from(at.offset().fix().local_minus_utc());
        next.timestamp() + offset(now) - offset(&next.with_timezone(&now.timezone()))
    }

    /// The local time at the start of it.
    fn text<Z: TimeZone>(self, now: &DateTime<Z>) -> String {
        let local = now.naive_local();
        let start = local
            .checked_sub_signed(TimeDelta::seconds(self.gone(now).0))
            .unwrap_or(local);
        start.format("%Y-%m-%dT%H:%M:%S").to_string()
    }
}

/// Says the time on `wall` at each turn of `unit`, and when the clock is set.
async fn tell(unit: Unit, mut wall: impl Wall, say: Say<String>) {
    loop {
        let now = wall.now();
        say.tell(unit.text(&now));
        wall.until(unit.next(&now)).await;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use byard_core::bridge::next_item;
    use chrono::{FixedOffset, NaiveDateTime};
    use tokio::sync::Notify;

    use super::*;

    /// A clock on the wall that the test sets.
    #[derive(Clone)]
    struct Set(Arc<(Mutex<DateTime<FixedOffset>>, Notify)>);

    impl Set {
        fn at(time: &str) -> Self {
            Self(Arc::new((Mutex::new(moment(time)), Notify::new())))
        }

        fn to(&self, time: &str) {
            *self.0.0.lock().unwrap() = moment(time);
            self.0.1.notify_one();
        }
    }

    fn moment(time: &str) -> DateTime<FixedOffset> {
        let time = NaiveDateTime::parse_from_str(time, "%Y-%m-%dT%H:%M:%S").unwrap();
        FixedOffset::east_opt(5 * 3_600 + 1_800)
            .unwrap()
            .from_local_datetime(&time)
            .unwrap()
    }

    impl Wall for Set {
        type Zone = FixedOffset;

        fn now(&self) -> DateTime<FixedOffset> {
            *self.0.0.lock().unwrap()
        }

        /// Told of every setting, as a timer that is cancelled by it is.
        async fn until(&mut self, _at: i64) {
            self.0.1.notified().await;
        }
    }

    #[tokio::test]
    async fn a_label_changes_when_the_minute_does_and_when_the_clock_is_set() {
        let wall = Set::at("2026-12-22T09:41:26");
        let sources = Sources::<Unit, String>::default();
        let told = Clone::clone(&wall);
        let reader = sources.follow(Unit::Minute, |say| tell(Unit::Minute, told, say));
        let mut times = Box::pin(reader.each(|time| String::from(time.as_str())));
        let mut next = async || next_item(&mut times).await.unwrap_or_default();

        assert_eq!(next().await, "2026-12-22T09:41:00", "at once");
        wall.to("2026-12-22T09:41:59");
        wall.to("2026-12-22T09:42:00");
        assert_eq!(next().await, "2026-12-22T09:42:00", "the minute turned");
        wall.to("2026-12-22T09:12:30");
        assert_eq!(next().await, "2026-12-22T09:12:00", "set back");
        wall.to("2026-12-22T10:13:07");
        assert_eq!(next().await, "2026-12-22T10:13:00", "an hour asleep");
    }

    #[test]
    fn each_unit_turns_in_the_local_time() {
        // Half an hour off the whole hours of UTC.
        let now = moment("2026-12-22T09:41:26");
        let turn = |unit: Unit| {
            let at = DateTime::from_timestamp(unit.next(&now), 0).unwrap();
            Unit::Second.text(&at.with_timezone(&now.timezone()))
        };
        assert_eq!(turn(Unit::Second), "2026-12-22T09:41:27");
        assert_eq!(turn(Unit::Minute), "2026-12-22T09:42:00");
        assert_eq!(turn(Unit::Hour), "2026-12-22T10:00:00");
        assert_eq!(turn(Unit::Day), "2026-12-23T00:00:00");
        assert_eq!(Unit::Hour.text(&now), "2026-12-22T09:00:00");
        assert_eq!(Unit::Day.text(&now), "2026-12-22T00:00:00");
    }

    #[tokio::test]
    async fn the_real_clock_wakes_at_the_turn() {
        let mut wall = System::new();
        let next = Unit::Second.next(&wall.now());
        while wall.now().timestamp() < next {
            wall.until(next).await;
        }
        let late = wall.now().timestamp_millis() - next * 1_000;
        assert!((0..900).contains(&late), "{late} ms late");
    }
}
