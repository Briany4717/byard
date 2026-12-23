//! Local playback-position tracking for MPRIS players (RFC-0083 §7).
//!
//! `Position` is read once per anchor (initial open, playback change, track
//! change, rate change, explicit seek refresh, or system resume), then
//! extrapolated locally using monotonic elapsed time and woken only on whole
//! second boundaries while playing.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::watch;

use crate::media::Playback;
use crate::shared::Say;

/// Difference between `CLOCK_BOOTTIME` and `CLOCK_MONOTONIC` elapsed deltas
/// above which the machine is assumed to have suspended (500 ms).
pub(super) const SUSPEND_GAP_US: u64 = 500_000;

/// Simultaneous sample of monotonic and boottime clocks in microseconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ClockSample {
    /// `CLOCK_MONOTONIC` (pauses while suspended).
    pub monotonic_us: u64,
    /// `CLOCK_BOOTTIME` (advances while suspended).
    pub boottime_us: u64,
}

/// Clock source for [`run_position`].
pub(super) trait PosClock: Send + 'static {
    /// Reads the current monotonic and boottime timestamps.
    fn now(&self) -> ClockSample;

    /// Waits until `CLOCK_BOOTTIME` reaches `target_boottime_us` (in
    /// microseconds).
    fn wait_boottime(&mut self, target_boottime_us: u64) -> impl Future<Output = ()> + Send;
}

/// System clock backed by `CLOCK_MONOTONIC`, `CLOCK_BOOTTIME`, and a Linux
/// `CLOCK_BOOTTIME` timerfd when available.
pub(super) struct SystemPosClock {
    #[cfg(target_os = "linux")]
    timer: Option<timer::Timer>,
}

impl SystemPosClock {
    /// Creates a new system clock on the current tokio runtime.
    #[must_use]
    pub(super) fn new() -> Self {
        Self {
            #[cfg(target_os = "linux")]
            timer: timer::Timer::new().ok(),
        }
    }
}

impl PosClock for SystemPosClock {
    fn now(&self) -> ClockSample {
        use rustix::time::{ClockId, clock_gettime};

        let mono = clock_gettime(ClockId::Monotonic);
        #[cfg(target_os = "linux")]
        let boot = clock_gettime(ClockId::Boottime);
        #[cfg(not(target_os = "linux"))]
        let boot = mono;
        ClockSample {
            monotonic_us: timespec_to_us(mono.tv_sec, mono.tv_nsec),
            boottime_us: timespec_to_us(boot.tv_sec, boot.tv_nsec),
        }
    }

    async fn wait_boottime(&mut self, target_boottime_us: u64) {
        #[cfg(target_os = "linux")]
        if let Some(timer) = &self.timer
            && timer.until_us(target_boottime_us).await.is_ok()
        {
            return;
        }
        let now = self.now().boottime_us;
        let wait_us = target_boottime_us.saturating_sub(now).max(1);
        tokio::time::sleep(Duration::from_micros(wait_us)).await;
    }
}

#[allow(clippy::cast_sign_loss)]
fn timespec_to_us(sec: i64, nsec: i64) -> u64 {
    let s = u64::try_from(sec).unwrap_or(0);
    let ns = u64::try_from(nsec).unwrap_or(0);
    s.saturating_mul(1_000_000).saturating_add(ns / 1_000)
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

    pub(super) struct Timer(AsyncFd<OwnedFd>);

    impl Timer {
        pub(super) fn new() -> io::Result<Self> {
            let flags = TimerfdFlags::NONBLOCK | TimerfdFlags::CLOEXEC;
            let timer = timerfd_create(TimerfdClockId::Boottime, flags)?;
            Ok(Self(AsyncFd::new(timer)?))
        }

        pub(super) async fn until_us(&self, target_us: u64) -> io::Result<()> {
            struct Disarm<'a>(&'a AsyncFd<OwnedFd>);

            impl Drop for Disarm<'_> {
                fn drop(&mut self) {
                    let never = Timespec {
                        tv_sec: 0,
                        tv_nsec: 0,
                    };
                    let _ = timerfd_settime(
                        self.0,
                        TimerfdTimerFlags::ABSTIME,
                        &Itimerspec {
                            it_interval: never,
                            it_value: never,
                        },
                    );
                }
            }

            let sec = i64::try_from(target_us / 1_000_000).unwrap_or(i64::MAX);
            let nsec = i64::try_from((target_us % 1_000_000) * 1_000).unwrap_or(0);
            let never = Timespec {
                tv_sec: 0,
                tv_nsec: 0,
            };
            timerfd_settime(
                &self.0,
                TimerfdTimerFlags::ABSTIME,
                &Itimerspec {
                    it_interval: never,
                    it_value: Timespec {
                        tv_sec: sec,
                        tv_nsec: nsec,
                    },
                },
            )?;
            let disarm = Disarm(&self.0);
            loop {
                let mut ready = self.0.readable().await?;
                let turns = &mut [0; 8];
                let read = ready.try_io(|timer| Ok(rustix::io::read(timer, turns)?));
                match read {
                    Ok(Ok(_)) => {
                        std::mem::forget(disarm);
                        return Ok(());
                    }
                    Ok(Err(err)) if err.raw_os_error() == Some(Errno::CANCELED.raw_os_error()) => {
                        std::mem::forget(disarm);
                        return Ok(());
                    }
                    Ok(Err(err)) => return Err(err),
                    Err(_) => {}
                }
            }
        }
    }
}

/// Computes the extrapolated playback position in microseconds.
#[must_use]
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
pub(super) fn current_position_us(
    anchor_pos_us: u64,
    elapsed_us: u64,
    rate: f64,
    length_us: Option<u64>,
) -> u64 {
    let advanced = if rate.is_finite() && rate > 0.0 {
        let delta = (elapsed_us as f64) * rate;
        if delta.is_finite() && delta >= 0.0 {
            if delta >= u64::MAX as f64 {
                u64::MAX
            } else {
                delta as u64
            }
        } else {
            0
        }
    } else {
        0
    };
    let pos = anchor_pos_us.saturating_add(advanced);
    match length_us {
        Some(len) => pos.min(len),
        None => pos,
    }
}

/// Returns how many microseconds to wait until the next whole-second boundary,
/// or `None` when playback cannot advance past another whole second.
#[must_use]
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
pub(super) fn next_whole_second_wait_us(
    cur_pos_us: u64,
    rate: f64,
    length_us: Option<u64>,
) -> Option<u64> {
    if !rate.is_finite() || rate <= 0.0 {
        return None;
    }
    if let Some(len) = length_us
        && cur_pos_us >= len
    {
        return None;
    }
    let next_sec_pos_us = (cur_pos_us / 1_000_000)
        .saturating_add(1)
        .saturating_mul(1_000_000);
    if let Some(len) = length_us
        && next_sec_pos_us > len
    {
        return None;
    }
    let pos_delta_us = next_sec_pos_us.saturating_sub(cur_pos_us);
    let wait = (pos_delta_us as f64 / rate).ceil();
    if !wait.is_finite() || wait <= 0.0 {
        return Some(1);
    }
    if wait >= u64::MAX as f64 {
        return Some(u64::MAX);
    }
    Some((wait as u64).max(1))
}

/// Returns whether the gap between `CLOCK_BOOTTIME` and `CLOCK_MONOTONIC`
/// indicates that the system suspended since `anchor`.
#[must_use]
pub(super) fn suspend_detected(anchor: ClockSample, now: ClockSample) -> bool {
    let boot_elapsed = now.boottime_us.saturating_sub(anchor.boottime_us);
    let mono_elapsed = now.monotonic_us.saturating_sub(anchor.monotonic_us);
    boot_elapsed.saturating_sub(mono_elapsed) > SUSPEND_GAP_US
}

/// A known playback position captured at a clock sample.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Anchor {
    pub pos_us: u64,
    pub sample: ClockSample,
}

/// Snapshot of player properties that govern local position tracking.
#[derive(Debug, PartialEq)]
pub(super) struct PositionState {
    pub exists: bool,
    pub playback: Playback,
    pub rate: f64,
    pub length_us: Option<u64>,
    pub track_id: Option<Arc<str>>,
    pub generation: u64,
    pub seek_hint: Option<u64>,
}

impl Default for PositionState {
    fn default() -> Self {
        Self {
            exists: false,
            playback: Playback::Stopped,
            rate: 1.0,
            length_us: None,
            track_id: None,
            generation: 0,
            seek_hint: None,
        }
    }
}

pub(super) fn copy_state(state: &PositionState) -> PositionState {
    PositionState {
        exists: state.exists,
        playback: state.playback,
        rate: state.rate,
        length_us: state.length_us,
        track_id: state.track_id.as_ref().map(Arc::clone),
        generation: state.generation,
        seek_hint: state.seek_hint,
    }
}

fn effective_pos(anchor: Anchor, now: ClockSample, state: &PositionState) -> u64 {
    if state.playback == Playback::Playing {
        let elapsed = now.monotonic_us.saturating_sub(anchor.sample.monotonic_us);
        current_position_us(anchor.pos_us, elapsed, state.rate, state.length_us)
    } else {
        match state.length_us {
            Some(len) => anchor.pos_us.min(len),
            None => anchor.pos_us,
        }
    }
}

/// Tracks one player's position and emits whole-second [`Duration`] updates on
/// `say`.
pub(super) async fn run_position<C, Q, F>(
    mut state_rx: watch::Receiver<PositionState>,
    mut clock: C,
    mut query: Q,
    say: Say<Duration>,
) where
    C: PosClock,
    Q: FnMut() -> F + Send,
    F: Future<Output = Option<u64>> + Send,
{
    let mut anchor: Option<Anchor> = None;
    let mut last_exists = false;
    let mut last_playback = Playback::Stopped;
    let mut last_track_id: Option<Arc<str>> = None;
    let mut last_rate = 1.0_f64;
    let mut last_gen = 0_u64;

    loop {
        let state = copy_state(&state_rx.borrow_and_update());
        if !state.exists {
            anchor = None;
            last_exists = false;
            last_playback = state.playback;
            last_track_id = state.track_id;
            last_rate = state.rate;
            last_gen = state.generation;
            if state_rx.changed().await.is_err() {
                return;
            }
            continue;
        }

        let gen_changed = state.generation != last_gen;
        let appeared = !last_exists;
        let playback_changed = state.playback != last_playback;
        let track_changed = state.track_id != last_track_id;
        let rate_changed = (state.rate - last_rate).abs() > f64::EPSILON;
        let now = clock.now();
        let resumed = anchor.is_some_and(|a| suspend_detected(a.sample, now));

        if gen_changed && let Some(seeked_us) = state.seek_hint {
            let clamped = match state.length_us {
                Some(len) => seeked_us.min(len),
                None => seeked_us,
            };
            anchor = Some(Anchor {
                pos_us: clamped,
                sample: now,
            });
        } else if anchor.is_none()
            || appeared
            || playback_changed
            || track_changed
            || rate_changed
            || gen_changed
            || resumed
        {
            if let Some(pos_us) = query().await {
                let sample = clock.now();
                let clamped = match state.length_us {
                    Some(len) => pos_us.min(len),
                    None => pos_us,
                };
                anchor = Some(Anchor {
                    pos_us: clamped,
                    sample,
                });
            } else if (resumed
                || (playback_changed
                    && last_playback == Playback::Playing
                    && state.playback != Playback::Playing))
                && let Some(prev_anchor) = anchor
            {
                let pos_us = if last_playback == Playback::Playing {
                    let elapsed = now
                        .monotonic_us
                        .saturating_sub(prev_anchor.sample.monotonic_us);
                    current_position_us(prev_anchor.pos_us, elapsed, last_rate, state.length_us)
                } else {
                    prev_anchor.pos_us
                };
                anchor = Some(Anchor {
                    pos_us,
                    sample: now,
                });
            }
        }

        last_exists = state.exists;
        last_playback = state.playback;
        last_track_id = state.track_id.as_ref().map(Arc::clone);
        last_rate = state.rate;
        last_gen = state.generation;

        if !emit_and_wait(anchor, &state, &mut clock, &mut state_rx, &say).await {
            return;
        }
    }
}

async fn emit_and_wait<C: PosClock>(
    anchor: Option<Anchor>,
    state: &PositionState,
    clock: &mut C,
    state_rx: &mut watch::Receiver<PositionState>,
    say: &Say<Duration>,
) -> bool {
    if state.playback == Playback::Playing {
        let Some(current_anchor) = anchor else {
            return state_rx.changed().await.is_ok();
        };
        let now = clock.now();
        if suspend_detected(current_anchor.sample, now) {
            return true;
        }
        let cur_pos_us = effective_pos(current_anchor, now, state);
        say.tell(Duration::from_secs(cur_pos_us / 1_000_000));
        if let Some(wait_us) = next_whole_second_wait_us(cur_pos_us, state.rate, state.length_us) {
            let target = now.boottime_us.saturating_add(wait_us);
            tokio::select! {
                () = clock.wait_boottime(target) => true,
                changed = state_rx.changed() => changed.is_ok(),
            }
        } else {
            state_rx.changed().await.is_ok()
        }
    } else {
        if let Some(current_anchor) = anchor {
            let now = clock.now();
            let cur_pos_us = effective_pos(current_anchor, now, state);
            say.tell(Duration::from_secs(cur_pos_us / 1_000_000));
        }
        state_rx.changed().await.is_ok()
    }
}
