//! Telemetry, reloads, faults, memory pressure and the trace, for an inspect
//! tool that watches them (RFC-0077 §6).
//!
//! Three places feed a tool, each where the thing happens:
//!
//! - The thread that presents frames keeps a [`TelemetryMeter`]: it takes the
//!   two threads' samples of each frame, keeps the frame times, and four
//!   times a second sends a [`Reading`]: the [`DevTelemetry`] record the HUD
//!   draws, and the work of every frame since the last reading, so a tool can
//!   chart each frame and not one in fifteen.
//! - The logic thread sends a [`ReloadEvent`] when a program is reloaded and
//!   a [`FaultEvent`] for each place the program faulted at.
//! - The engine sends a [`PressureEvent`] when the system asks it to give
//!   memory back (RFC-0072).
//!
//! All of it waits on one flag, [`TelemetryTap::is_watched`], which the
//! server sets while a client watches telemetry. While it is off, each place
//! pays one relaxed load and measures nothing for the tool; the HUD and the
//! statusline go on measuring for themselves as they always did.
//!
//! What the meter does for the tool is timed as `inspect.telemetry` and
//! attributed to [`Owner::Inspect`], so the tool's cost is its own figure in
//! the next reading and never part of the app's (RFC-0030's erratum on
//! self-accounting).
//!
//! A trace (RFC-0030 §V5) that a tool starts is written by the same thread,
//! into a writer the server made: [`TelemetryTap::start_trace`] opens the
//! file at once, so an app that is not drawing still answers, and each frame
//! presented while it is open is added to it.

use crate::time::{Duration, Instant};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};

use crate::MemoryPressure;
use crate::atlas::layout::path_counters::Counts;
use crate::engine::Census;
use crate::telemetry::dev::{self, DevTelemetry, SPARK_BARS};
use crate::telemetry::trace::TraceWriter;
use crate::telemetry::{Owner, SampleBlock, ScopeId, attributed_scope, now_ns, scope_id};

use super::{Answer, FileSpan, InspectChannel};

/// How often a reading is sent: the HUD's statusline rate. Per-frame detail
/// travels in [`Reading::frames`] and, for scopes, in the trace.
pub const TELEMETRY_INTERVAL: Duration = Duration::from_millis(250);

/// How many frame times one reading carries: a quarter of a second at up to
/// 256 frames a second. Frames past it in one interval are counted in
/// [`FrameTimes::skipped`].
pub const FRAME_TIMES: usize = 64;

/// How many frames the retained-path window counts (RFC-0032 §R7).
const RETAINED_WINDOW: u32 = 64;

/// Milliseconds on the engine's telemetry clock, which every thread shares,
/// so a reload, a fault and a reading can be placed on one timeline.
#[must_use]
pub fn clock_ms() -> u64 {
    now_ns() / 1_000_000
}

/// The work of each frame presented since the last reading, in
/// microseconds, oldest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameTimes {
    work_us: [u32; FRAME_TIMES],
    len: usize,
    /// Frames presented in the interval past the first [`FRAME_TIMES`].
    pub skipped: u32,
}

impl Default for FrameTimes {
    fn default() -> Self {
        Self {
            work_us: [0; FRAME_TIMES],
            len: 0,
            skipped: 0,
        }
    }
}

impl FrameTimes {
    /// The frame times, oldest first.
    #[must_use]
    pub fn as_slice(&self) -> &[u32] {
        &self.work_us[..self.len]
    }

    /// Adds a frame's work.
    pub fn push(&mut self, work_us: u32) {
        if let Some(slot) = self.work_us.get_mut(self.len) {
            *slot = work_us;
            self.len += 1;
        } else {
            self.skipped = self.skipped.saturating_add(1);
        }
    }

    /// Forgets every frame.
    pub const fn clear(&mut self) {
        self.len = 0;
        self.skipped = 0;
    }
}

/// What the meter sends four times a second.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reading {
    /// When it was taken, on [`clock_ms`].
    pub at_ms: u64,
    /// The HUD's record, for the last frame of the interval.
    pub telemetry: DevTelemetry,
    /// The work of every frame of the interval.
    pub frames: FrameTimes,
}

/// A program reloaded (RFC-0006 §3).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReloadEvent {
    /// When it was applied, on [`clock_ms`].
    pub at_ms: u64,
    /// Whether some view's structure changed, so its instances were mounted
    /// again and their state started over; otherwise every change was
    /// reactive-compatible and state was kept.
    pub remount: bool,
    /// Whether it waited for a press to end before it was applied.
    pub deferred: bool,
    /// The files the changed views are written in, as the program names them.
    pub files: Vec<String>,
    /// The views that changed, were added or were removed.
    pub views: Vec<String>,
    /// How long applying it took, in microseconds.
    pub apply_us: u64,
}

/// A place the running program faulted at (RFC-0043), told once.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FaultEvent {
    /// When it was told, on [`clock_ms`].
    pub at_ms: u64,
    /// What happened, as the terminal says it.
    pub message: String,
    /// Its kind, a stable name (`division_by_zero`, `index_out_of_range`).
    pub kind: String,
    /// Where it is written, when the program has a file table.
    pub span: Option<FileSpan>,
}

/// The system asked the app to give memory back (RFC-0072 §4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PressureEvent {
    /// When, on [`clock_ms`].
    pub at_ms: u64,
    /// How hard it asked.
    pub level: MemoryPressure,
    /// The process's resident memory before the engine trimmed, in bytes,
    /// where the platform says.
    pub resident_before: Option<u64>,
    /// And after the engine's own trim (a heap trim it asks for may return
    /// more later).
    pub resident_after: Option<u64>,
}

/// What the server and the threads that feed a tool share: whether a tool
/// watches telemetry, and the trace a tool started.
#[derive(Debug, Default)]
pub struct TelemetryTap {
    watched: AtomicBool,
    tracing: AtomicBool,
    trace: Mutex<Option<OpenTrace>>,
}

struct OpenTrace {
    path: PathBuf,
    writer: TraceWriter,
}

impl std::fmt::Debug for OpenTrace {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenTrace")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl TelemetryTap {
    /// Whether a tool watches telemetry. One relaxed load: what every place
    /// that could feed a tool pays while none does.
    #[must_use]
    pub fn is_watched(&self) -> bool {
        self.watched.load(Ordering::Relaxed)
    }

    /// Turns feeding the tool on or off. Called by the server.
    pub fn set_watched(&self, on: bool) {
        self.watched.store(on, Ordering::Relaxed);
    }

    /// Opens a trace at `path`, in place of any open one. Called by the
    /// server; the file holds a complete, empty trace as soon as this
    /// returns, and each frame presented from now on is added to it.
    ///
    /// # Errors
    ///
    /// The file could not be made.
    pub fn start_trace(&self, path: &Path) -> std::io::Result<()> {
        let writer = TraceWriter::create(path)?;
        let mut open = self.trace.lock().unwrap_or_else(PoisonError::into_inner);
        *open = Some(OpenTrace {
            path: path.to_path_buf(),
            writer,
        });
        self.tracing.store(true, Ordering::Relaxed);
        Ok(())
    }

    /// Closes the open trace, writing what it holds, and says where it is.
    pub fn stop_trace(&self) -> Option<PathBuf> {
        let open = self
            .trace
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        self.tracing.store(false, Ordering::Relaxed);
        // Dropping the writer flushes it.
        open.map(|o| o.path)
    }

    /// Whether a tool's trace is open. One relaxed load.
    #[must_use]
    pub fn is_tracing(&self) -> bool {
        self.tracing.load(Ordering::Relaxed)
    }

    /// Where the open trace is.
    #[must_use]
    pub fn trace_path(&self) -> Option<PathBuf> {
        self.trace
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(|o| o.path.clone())
    }

    /// Adds a frame to the open trace. One relaxed load when there is none.
    pub fn write_trace(&self, logic: Option<&SampleBlock>, render: &SampleBlock) {
        if !self.tracing.load(Ordering::Relaxed) {
            return;
        }
        let _owned = attributed_scope(trace_scope(), Owner::Inspect);
        if let Some(open) = self
            .trace
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_mut()
        {
            open.writer.write_frame(logic, render);
        }
    }
}

fn meter_scope() -> ScopeId {
    static SCOPE: OnceLock<ScopeId> = OnceLock::new();
    *SCOPE.get_or_init(|| scope_id("inspect.telemetry"))
}

fn trace_scope() -> ScopeId {
    static SCOPE: OnceLock<ScopeId> = OnceLock::new();
    *SCOPE.get_or_init(|| scope_id("inspect.trace"))
}

/// One presented frame, as the thread that presented it knows it.
#[derive(Clone, Copy, Debug)]
pub struct FrameInput<'a> {
    /// The time since the frame before.
    pub frame_ns: u64,
    /// The logic thread's samples of the frame.
    pub logic: &'a SampleBlock,
    /// The render thread's samples of the frame.
    pub render: &'a SampleBlock,
    /// What the frame drew.
    pub census: Census,
    /// Which layout paths the frame took.
    pub atlas: Counts,
    /// Places the program has faulted at since its last reload.
    pub faults: u32,
}

/// Measures presented frames for a tool that watches telemetry and sends it a
/// [`Reading`] four times a second. Owned by the thread that presents frames.
#[derive(Debug)]
pub struct TelemetryMeter {
    budget_ns: u64,
    /// Whether it was measuring at the last frame.
    on: bool,
    frames: FrameTimes,
    spark: [u16; SPARK_BARS],
    retained_bits: u64,
    retained_seen: u32,
    fps: u32,
    fps_frames: u32,
    fps_since: Instant,
    last_sent: Instant,
}

impl TelemetryMeter {
    /// A meter that measures frames against `budget_ns`.
    #[must_use]
    pub fn new(budget_ns: u64) -> Self {
        let now = Instant::now();
        Self {
            budget_ns,
            on: false,
            frames: FrameTimes::default(),
            spark: [0; SPARK_BARS],
            retained_bits: 0,
            retained_seen: 0,
            fps: 0,
            fps_frames: 0,
            fps_since: now,
            last_sent: now,
        }
    }

    /// Measures against `budget_ns` from now on.
    pub const fn set_budget(&mut self, budget_ns: u64) {
        self.budget_ns = budget_ns;
    }

    /// Takes in one presented frame, and sends a reading when one is due.
    /// Returns whether it sent one.
    ///
    /// While no tool watches telemetry this is one relaxed load, and what was
    /// measured before is forgotten, so a tool that attaches later starts
    /// from its own first frame.
    pub fn on_frame(&mut self, channel: &InspectChannel, frame: &FrameInput<'_>) -> bool {
        if !channel.telemetry().is_watched() {
            self.on = false;
            return false;
        }
        let _owned = attributed_scope(meter_scope(), Owner::Inspect);
        let now = Instant::now();
        if !self.on {
            self.restart(now);
        }
        self.count(frame, now);
        let due = now.duration_since(self.last_sent) >= TELEMETRY_INTERVAL;
        if !due {
            return false;
        }
        self.last_sent = now;
        channel.answer(Answer::Telemetry(Box::new(Reading {
            at_ms: clock_ms(),
            telemetry: self.reading(frame),
            frames: self.frames,
        })));
        self.frames.clear();
        true
    }

    /// Starts over, with a first reading due at once.
    fn restart(&mut self, now: Instant) {
        self.on = true;
        self.frames.clear();
        self.spark = [0; SPARK_BARS];
        self.retained_bits = 0;
        self.retained_seen = 0;
        self.fps = 0;
        self.fps_frames = 0;
        self.fps_since = now;
        self.last_sent = now.checked_sub(TELEMETRY_INTERVAL).unwrap_or(now);
    }

    /// Counts the frame in. Every frame pays for this, so it works out only
    /// what every frame adds to the next reading.
    fn count(&mut self, frame: &FrameInput<'_>, now: Instant) {
        let work_us =
            u32::try_from(dev::work(frame.logic, frame.render) / 1_000).unwrap_or(u32::MAX);
        self.frames.push(work_us);
        self.spark.rotate_left(1);
        self.spark[SPARK_BARS - 1] = u16::try_from(work_us).unwrap_or(u16::MAX);
        if frame.atlas.populate_calls > 0 {
            self.retained_bits = (self.retained_bits << 1) | u64::from(frame.atlas.clears == 0);
            self.retained_seen = (self.retained_seen + 1).min(RETAINED_WINDOW);
        }
        self.fps_frames = self.fps_frames.saturating_add(1);
        let elapsed = now.duration_since(self.fps_since);
        if elapsed >= Duration::from_secs(1) {
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "a frame rate is a small positive number"
            )]
            let fps = (f64::from(self.fps_frames) / elapsed.as_secs_f64()).round() as u32;
            self.fps = fps;
            self.fps_frames = 0;
            self.fps_since = now;
        }
    }

    /// The record of `frame`, the last one counted.
    fn reading(&self, frame: &FrameInput<'_>) -> DevTelemetry {
        let mut reading = dev::scopes(frame.logic, frame.render);
        let mask = if self.retained_seen >= 64 {
            u64::MAX
        } else {
            (1u64 << self.retained_seen) - 1
        };
        reading.fps = self.fps;
        reading.frame_ns = frame.frame_ns;
        reading.budget_ns = self.budget_ns;
        reading.boxes = frame.census.instances;
        reading.texts = frame.census.texts;
        reading.vectors = frame.census.vectors;
        reading.retained = (self.retained_bits & mask).count_ones();
        reading.window = self.retained_seen;
        reading.spark = self.spark;
        reading.faults = frame.faults;
        reading
    }
}

/// Sends a [`ReloadEvent`] to a tool that watches telemetry; does nothing
/// while none does.
pub fn note_reload(channel: &InspectChannel, event: impl FnOnce() -> ReloadEvent) {
    if channel.telemetry().is_watched() {
        channel.answer(Answer::Reload(Box::new(event())));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::telemetry::{Sample, ScopeKind, scope_id_tagged};

    fn frame<'a>(logic: &'a SampleBlock, render: &'a SampleBlock) -> FrameInput<'a> {
        FrameInput {
            frame_ns: 16_000_000,
            logic,
            render,
            census: Census {
                instances: 3,
                texts: 2,
                vectors: 1,
            },
            atlas: Counts::default(),
            faults: 0,
        }
    }

    fn app_block(ns: u64) -> SampleBlock {
        SampleBlock {
            samples: vec![Sample::owned(
                scope_id_tagged("interp.render", ScopeKind::Interpreter),
                Owner::App,
                0,
                0,
                ns,
            )],
            ..SampleBlock::default()
        }
    }

    #[test]
    fn nothing_is_measured_or_sent_while_no_tool_watches() {
        let channel = InspectChannel::detached();
        let mut meter = TelemetryMeter::new(16_667_000);
        let (logic, render) = (app_block(1_000_000), SampleBlock::default());
        let _ = crate::telemetry::drain_samples();
        for _ in 0..10 {
            assert!(!meter.on_frame(&channel, &frame(&logic, &render)));
        }
        assert_eq!(channel.take_answer(), None);
        let block = crate::telemetry::drain_samples();
        assert_eq!(block.owner_total_ns(Owner::Inspect), 0);
        assert_eq!(meter.frames.as_slice(), [0u32; 0]);
    }

    #[test]
    fn a_tool_that_watches_gets_a_reading_at_once_then_every_interval() {
        let channel = InspectChannel::detached();
        channel.telemetry().set_watched(true);
        let mut meter = TelemetryMeter::new(16_667_000);
        let (logic, render) = (app_block(2_000_000), SampleBlock::default());
        assert!(meter.on_frame(&channel, &frame(&logic, &render)));
        let Some(Answer::Telemetry(first)) = channel.take_answer() else {
            panic!("a reading");
        };
        assert_eq!(first.telemetry.interp_ns, 2_000_000);
        assert_eq!(first.telemetry.budget_ns, 16_667_000);
        assert_eq!(first.telemetry.boxes, 3);
        assert_eq!(first.frames.as_slice(), [2_000]);
        // The next frames wait for the interval.
        for _ in 0..5 {
            assert!(!meter.on_frame(&channel, &frame(&logic, &render)));
        }
        assert_eq!(channel.take_answer(), None);
        std::thread::sleep(TELEMETRY_INTERVAL);
        assert!(meter.on_frame(&channel, &frame(&logic, &render)));
        let Some(Answer::Telemetry(second)) = channel.take_answer() else {
            panic!("a reading");
        };
        assert_eq!(second.frames.as_slice().len(), 6, "every frame since");
    }

    #[test]
    fn the_meters_work_is_the_tools_not_the_apps() {
        let channel = InspectChannel::detached();
        channel.telemetry().set_watched(true);
        let mut meter = TelemetryMeter::new(16_667_000);
        let (logic, render) = (app_block(1_000), SampleBlock::default());
        let _ = crate::telemetry::drain_samples();
        meter.on_frame(&channel, &frame(&logic, &render));
        let block = crate::telemetry::drain_samples();
        if cfg!(feature = "telemetry") {
            assert!(block.owner_total_ns(Owner::Inspect) > 0);
        }
        assert_eq!(block.owner_total_ns(Owner::App), 0);
    }

    #[test]
    fn frames_past_the_capacity_are_counted() {
        let mut times = FrameTimes::default();
        for n in 0..70 {
            times.push(n);
        }
        assert_eq!(times.as_slice().len(), FRAME_TIMES);
        assert_eq!(times.skipped, 6);
        times.clear();
        assert_eq!(times.as_slice(), [0u32; 0]);
    }

    #[test]
    fn a_trace_is_written_while_open_and_closed_on_stop() {
        let dir = std::env::temp_dir().join(format!("byard-tap-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("trace.json");
        let tap = TelemetryTap::default();
        tap.write_trace(None, &app_block(10));
        tap.start_trace(&path).unwrap();
        assert_eq!(tap.trace_path(), Some(path.clone()));
        tap.write_trace(Some(&app_block(10)), &SampleBlock::default());
        assert_eq!(tap.stop_trace(), Some(path.clone()));
        assert_eq!(tap.stop_trace(), None);
        let text = std::fs::read_to_string(&path).unwrap();
        let events: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert!(events.as_array().is_some_and(|a| !a.is_empty()));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_reload_is_noted_only_for_a_tool() {
        let channel = InspectChannel::detached();
        note_reload(&channel, || panic!("not built while no tool watches"));
        channel.telemetry().set_watched(true);
        note_reload(&channel, ReloadEvent::default);
        assert!(matches!(channel.take_answer(), Some(Answer::Reload(_))));
    }
}
