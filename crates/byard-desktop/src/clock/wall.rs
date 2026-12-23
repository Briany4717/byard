//! The clock on the wall, and how to wait for a time on it.

use std::future::Future;
use std::time::Duration;

use chrono::{DateTime, Local, TimeZone};

/// A clock that shows the local time.
pub(super) trait Wall: Send + 'static {
    /// The place whose time it shows.
    type Zone: TimeZone<Offset: Send> + Send;

    /// The time.
    fn now(&self) -> DateTime<Self::Zone>;

    /// Waits until the clock shows `at`, in seconds of the epoch. May return
    /// before, and does when the clock is set.
    fn until(&mut self, at: i64) -> impl Future<Output = ()> + Send;
}

/// The system's clock.
pub(super) struct System {
    #[cfg(target_os = "linux")]
    timer: Option<timer::Timer>,
}

impl System {
    /// Called on the pool, which the timer is registered with.
    pub fn new() -> Self {
        Self {
            #[cfg(target_os = "linux")]
            timer: timer::Timer::new().ok(),
        }
    }
}

impl Wall for System {
    type Zone = Local;

    fn now(&self) -> DateTime<Local> {
        Local::now()
    }

    async fn until(&mut self, at: i64) {
        #[cfg(target_os = "linux")]
        if let Some(timer) = &self.timer
            && timer.until(at).await.is_ok()
        {
            return;
        }
        count_down(at).await;
    }
}

/// Counts down to `at`. The count stops while the computer sleeps and does not
/// see the clock being set, so what is shown may be late by what is left of it.
async fn count_down(at: i64) {
    let left = at * 1_000 - Local::now().timestamp_millis();
    // Never nothing: a clock that shows the turn a moment late is asked again.
    let left = u64::try_from(left).unwrap_or(0).max(1);
    tokio::time::sleep(Duration::from_millis(left)).await;
}

#[cfg(target_os = "linux")]
mod timer {
    use std::io;

    use rustix::fd::OwnedFd;
    use rustix::io::Errno;
    use rustix::time::{
        Itimerspec, TimerfdClockId, TimerfdFlags, TimerfdTimerFlags, Timespec, timerfd_create,
        timerfd_settime,
    };
    use tokio::io::unix::AsyncFd;

    /// A timer on the real-time clock, which goes on while the computer sleeps
    /// and is cancelled when the clock is set.
    pub(in crate::clock) struct Timer(AsyncFd<OwnedFd>);

    impl Timer {
        pub fn new() -> io::Result<Self> {
            let flags = TimerfdFlags::NONBLOCK | TimerfdFlags::CLOEXEC;
            let timer = timerfd_create(TimerfdClockId::Realtime, flags)?;
            Ok(Self(AsyncFd::new(timer)?))
        }

        /// Returns at `at`, or as soon as the clock is set.
        pub async fn until(&self, at: i64) -> io::Result<()> {
            let never = Timespec {
                tv_sec: 0,
                tv_nsec: 0,
            };
            timerfd_settime(
                &self.0,
                TimerfdTimerFlags::ABSTIME | TimerfdTimerFlags::CANCEL_ON_SET,
                &Itimerspec {
                    it_interval: never,
                    it_value: Timespec {
                        tv_sec: at,
                        tv_nsec: 0,
                    },
                },
            )?;
            loop {
                let mut ready = self.0.readable().await?;
                let turns = &mut [0; 8];
                let read = ready.try_io(|timer| Ok(rustix::io::read(timer, turns)?));
                match read {
                    Ok(Ok(_)) => return Ok(()),
                    Ok(Err(e)) if e.raw_os_error() == Some(Errno::CANCELED.raw_os_error()) => {
                        return Ok(());
                    }
                    Ok(Err(e)) => return Err(e),
                    // It was not ready after all.
                    Err(_) => {}
                }
            }
        }
    }
}
