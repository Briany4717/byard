//! An attached app's frames, reloads, faults and memory pressure, as the
//! Live window's Frames pane shows them (RFC-0077 §6, G15).
//!
//! The app sends a reading four times a second while Iris watches
//! telemetry: the figures its HUD draws and the work of every frame since
//! the reading before. [`Timeline`] keeps the last [`KEPT`] of them, every
//! frame and every event, so a stutter can be looked at after it happened;
//! [`Timeline::view`] makes what the pane draws of it, ending now or some
//! seconds back.
//!
//! The per-scope figures are written with the HUD's own formatting
//! ([`fixed_ms`]), so the pane and the app's HUD show the same numbers for
//! the same frames.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use byard_core::telemetry::dev::fixed_ms;
use byard_inspect_protocol::{
    FaultInfo, PressureInfo, ReloadInfo, ServerMessage, TelemetryInfo, Traced,
};

use super::LiveFile;
use super::sources::Sources;
use crate::words::{self, Arg, Language};

/// How much history is kept: ten minutes, as RFC-0077 §6 says.
pub const KEPT: Duration = Duration::from_secs(600);

/// How many frames the chart shows.
pub const SHOWN_FRAMES: usize = 240;

/// The most events kept, whatever their age.
pub const KEPT_EVENTS: usize = 500;

/// One bar of a chart: a frame, or the worst frame of a second.
#[derive(Debug, Clone, PartialEq, byard::IntoHostValue)]
pub struct LiveBar {
    /// Its work, in milliseconds.
    pub ms: f64,
    /// Its work against the budget: 1 is the whole budget. Cut at 2.
    pub share: f64,
    /// Whether it went over the budget.
    pub over: bool,
}

/// One row of the per-scope breakdown.
#[derive(Debug, Clone, PartialEq, byard::IntoHostValue)]
pub struct LiveScope {
    /// What it measures: `work`, `interpreter`, `layout`, `encode`, `gpu`,
    /// or what a dev tool cost.
    pub name: String,
    /// Its time, in milliseconds, as the HUD writes it.
    pub ms: String,
    /// Its time against the budget, 0 to 1.
    pub share: f64,
    /// Whether it is a tool's cost rather than the app's.
    pub tool: bool,
}

/// One entry of the timeline: a reload, a fault, memory pressure.
#[derive(Debug, Clone, PartialEq, Eq, byard::IntoHostValue)]
pub struct LiveEvent {
    /// Counts up from 1 across the session.
    pub id: i64,
    /// `reload`, `fault` or `pressure`.
    pub kind: String,
    /// What happened, in a few words.
    pub title: String,
    /// The rest: the files of a reload, the place of a fault.
    pub detail: String,
    /// When, from the first reading of the session: `1:04.2`.
    pub at: String,
    /// The file a fault is written in, as the `files` table names it, or
    /// empty.
    pub file: String,
    /// Whether that file is the project's own.
    pub editable: bool,
    /// The byte the fault starts at, which "Open in editor" takes.
    pub start: i64,
    /// The fault's line, from 1, or 0 where it is not known.
    pub line: i64,
}

/// What the Frames pane draws.
#[derive(Debug, Clone, PartialEq, Default, byard::IntoHostValue)]
pub struct LiveTelemetry {
    /// Whether any reading has arrived.
    pub started: bool,
    /// How many seconds back the chart ends; 0 is now.
    pub back: i64,
    /// How many seconds of history are kept.
    pub kept: i64,
    /// Redraws in the last second.
    pub fps: i64,
    /// The frame budget, in milliseconds, as the HUD writes it.
    pub budget: String,
    /// The last frame's period, in milliseconds.
    pub frame: String,
    /// The per-scope breakdown of the reading the chart ends at.
    pub scopes: Vec<LiveScope>,
    /// The chart: the last [`SHOWN_FRAMES`] frames, oldest first.
    pub bars: Vec<LiveBar>,
    /// How many of them went over the budget.
    pub over: i64,
    /// The whole history, a bar a second, oldest first: its worst frame.
    pub overview: Vec<LiveBar>,
    /// What the frame drew: `52 boxes, 65 texts, 0 vectors`.
    pub counts: String,
    /// Frames on the retained layout path: `59 of 64`.
    pub retained: String,
    /// The events, newest last.
    pub events: Vec<LiveEvent>,
    /// Whether the app is writing a trace Iris started.
    pub tracing: bool,
    /// The trace file, the one being written or the last closed.
    pub trace: String,
    /// Why a trace could not start, or empty.
    pub refusal: String,
}

/// One frame of the history.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Frame {
    /// When it was presented, as near as the readings say, on the app's
    /// clock in milliseconds.
    at: u64,
    work_us: u32,
}

/// What the app sent while Iris watched telemetry, for the last [`KEPT`].
#[derive(Debug, Default)]
pub struct Timeline {
    frames: VecDeque<Frame>,
    /// The readings, without their frames (which are in `frames`).
    readings: VecDeque<TelemetryInfo>,
    events: VecDeque<LiveEvent>,
    next_event: i64,
    /// The app's clock at the first reading: what `at` counts from.
    origin: Option<u64>,
    tracing: bool,
    trace: String,
    trace_refused: String,
}

/// The timeline of an attached app, shared by the stream that fills it and
/// the calls that look back through it.
pub type SharedTimeline = Arc<Mutex<Timeline>>;

/// Locks `timeline`, whatever a thread that panicked left in it.
pub fn lock(timeline: &SharedTimeline) -> std::sync::MutexGuard<'_, Timeline> {
    timeline.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Timeline {
    /// Takes in `message`, one of telemetry's (`telemetry`, `reload`,
    /// `fault`, `pressure`, `traced`); any other is not the timeline's and
    /// is left out. `files` and `sources` give a fault its file and line.
    pub fn take(&mut self, message: ServerMessage, files: &[LiveFile], sources: &mut Sources) {
        self.take_in(Language::En, message, files, sources);
    }

    /// As [`take`](Self::take), with user-facing event text spoken in `lang`.
    pub fn take_in(
        &mut self,
        lang: Language,
        message: ServerMessage,
        files: &[LiveFile],
        sources: &mut Sources,
    ) {
        match message {
            ServerMessage::Telemetry(info) => self.reading(info),
            ServerMessage::Reload(info) => self.reload(lang, &info),
            ServerMessage::Fault(info) => self.fault(lang, &info, files, sources),
            ServerMessage::Pressure(info) => self.pressure(lang, &info),
            ServerMessage::Traced(traced) => self.traced(traced),
            _ => {}
        }
    }

    fn reading(&mut self, mut info: TelemetryInfo) {
        self.origin.get_or_insert(info.at);
        // The frames since the reading before are spread over the time
        // between the two: a reading says when its last frame was.
        let since = self.readings.back().map_or(info.at, |r| r.at);
        let span = info.at.saturating_sub(since);
        let count = u64::try_from(info.frames.len()).unwrap_or(u64::MAX).max(1);
        for (n, work_us) in info.frames.drain(..).enumerate() {
            let n = u64::try_from(n).unwrap_or(u64::MAX).saturating_add(1);
            self.frames.push_back(Frame {
                at: since + span.saturating_mul(n) / count,
                work_us,
            });
        }
        self.readings.push_back(info);
        self.forget_old();
    }

    fn reload(&mut self, lang: Language, info: &ReloadInfo) {
        let title = match (info.kind.as_str(), info.deferred) {
            ("remount", true) => "Reloaded after the press, state reset",
            ("remount", false) => "Reloaded, state reset",
            (_, true) => "Reloaded after the press",
            _ => "Reloaded",
        };
        let views = if info.views.is_empty() {
            words::tr(lang, "nothing changed").to_owned()
        } else {
            info.views.join(", ")
        };
        let files = if info.files.is_empty() {
            words::tr(lang, "the program").to_owned()
        } else {
            info.files.join(", ")
        };
        let ms = fixed_ms(info.apply_us.saturating_mul(1_000));
        let detail = words::say(
            lang,
            "{views} in {files} ({ms} ms)",
            &[
                ("views", Arg::from(views.as_str())),
                ("files", Arg::from(files.as_str())),
                ("ms", Arg::from(ms.trim())),
            ],
        );
        self.push(
            info.at,
            "reload",
            words::tr(lang, title).to_owned(),
            detail,
            None,
        );
    }

    fn fault(
        &mut self,
        lang: Language,
        info: &FaultInfo,
        files: &[LiveFile],
        sources: &mut Sources,
    ) {
        let place = info.span.and_then(|span| {
            let file = files.get(usize::try_from(span.file).ok()?)?;
            let line = sources
                .position(&file.path, file.editable, span.start)
                .map_or(0, |(line, _)| i64::from(line));
            Some((file, span.start, line))
        });
        let detail = match place {
            Some((file, _, line)) if line > 0 => format!("{}:{line}", file.path),
            Some((file, _, _)) => file.path.as_str().to_owned(),
            None => words::tr(lang, "where it is written is not known").to_owned(),
        };
        self.push(
            info.at,
            "fault",
            info.message.as_str().to_owned(),
            detail,
            place.map(|(file, start, line)| (file, i64::from(start), line)),
        );
    }

    fn pressure(&mut self, lang: Language, info: &PressureInfo) {
        let title = if info.level == "critical" {
            "Critical memory pressure"
        } else {
            "Memory pressure"
        };
        let detail = match (info.resident_before, info.resident_after) {
            (Some(before), Some(after)) => words::say(
                lang,
                "resident {before} MB, {after} MB after the trim",
                &[
                    ("before", Arg::from(megabytes(before))),
                    ("after", Arg::from(megabytes(after))),
                ],
            ),
            _ => words::tr(lang, "the engine trimmed its caches").to_owned(),
        };
        self.push(
            info.at,
            "pressure",
            words::tr(lang, title).to_owned(),
            detail,
            None,
        );
    }

    fn traced(&mut self, traced: Traced) {
        self.tracing = traced.on;
        if let Some(path) = traced.path {
            self.trace = path;
        }
        self.trace_refused = traced.refused.unwrap_or_default();
    }

    fn push(
        &mut self,
        at: u64,
        kind: &str,
        title: String,
        detail: String,
        place: Option<(&LiveFile, i64, i64)>,
    ) {
        self.next_event += 1;
        self.events.push_back(LiveEvent {
            id: self.next_event,
            kind: kind.to_owned(),
            title,
            detail,
            at: clock(at.saturating_sub(self.origin.unwrap_or(at))),
            file: place.map(|(f, _, _)| f.path.clone()).unwrap_or_default(),
            editable: place.is_some_and(|(f, _, _)| f.editable),
            start: place.map_or(0, |(_, start, _)| start),
            line: place.map_or(0, |(_, _, line)| line),
        });
        if self.events.len() > KEPT_EVENTS {
            self.events.pop_front();
        }
    }

    /// Drops what is older than [`KEPT`] before the newest reading.
    fn forget_old(&mut self) {
        let Some(newest) = self.readings.back().map(|r| r.at) else {
            return;
        };
        let kept = u64::try_from(KEPT.as_millis()).unwrap_or(u64::MAX);
        let oldest = newest.saturating_sub(kept);
        while self.frames.front().is_some_and(|f| f.at < oldest) {
            self.frames.pop_front();
        }
        while self.readings.front().is_some_and(|r| r.at < oldest) {
            self.readings.pop_front();
        }
    }

    /// Whether Iris is still the one tracing, for the Trace button.
    #[must_use]
    pub const fn tracing(&self) -> bool {
        self.tracing
    }

    /// What the pane draws, with the chart ending `back` seconds before the
    /// newest reading (0 for now; past the history, its start).
    #[must_use]
    pub fn view(&self, back: u64) -> LiveTelemetry {
        self.view_in(Language::En, back)
    }

    /// As [`view`](Self::view), with user-facing labels spoken in `lang`.
    #[must_use]
    pub fn view_in(&self, lang: Language, back: u64) -> LiveTelemetry {
        let mut view = LiveTelemetry {
            events: self.events.iter().cloned().collect(),
            tracing: self.tracing,
            trace: self.trace.clone(),
            refusal: self.trace_refused.clone(),
            ..LiveTelemetry::default()
        };
        let (Some(first), Some(newest)) = (self.readings.front(), self.readings.back()) else {
            return view;
        };
        let kept_s = newest.at.saturating_sub(first.at) / 1_000;
        let back = back.min(kept_s);
        let end = newest.at.saturating_sub(back * 1_000);
        // The reading the chart ends at: the last one at or before `end`.
        let at = self.readings.partition_point(|r| r.at <= end);
        let Some(reading) = self.readings.get(at.saturating_sub(1)) else {
            return view;
        };
        let budget = reading.budget_ns.max(1);
        view.started = true;
        view.back = i64::try_from(back).unwrap_or(i64::MAX);
        view.kept = i64::try_from(kept_s).unwrap_or(i64::MAX);
        view.fps = i64::from(reading.fps);
        fixed_ms(reading.budget_ns)
            .trim()
            .clone_into(&mut view.budget);
        fixed_ms(reading.frame_ns)
            .trim()
            .clone_into(&mut view.frame);
        view.scopes = scopes(lang, reading);
        view.counts = words::say(
            lang,
            "{boxes} boxes, {texts} texts, {vectors} vectors",
            &[
                ("boxes", Arg::from(reading.boxes)),
                ("texts", Arg::from(reading.texts)),
                ("vectors", Arg::from(reading.vectors)),
            ],
        );
        view.retained = words::say(
            lang,
            "{retained} of {window}",
            &[
                ("retained", Arg::from(reading.retained)),
                ("window", Arg::from(reading.window)),
            ],
        );
        let last = self.frames.partition_point(|f| f.at <= reading.at);
        let first_shown = last.saturating_sub(SHOWN_FRAMES);
        view.bars = self
            .frames
            .range(first_shown..last)
            .map(|f| bar(u64::from(f.work_us) * 1_000, budget))
            .collect();
        view.over = i64::try_from(view.bars.iter().filter(|b| b.over).count()).unwrap_or(0);
        view.overview = self.overview(first.at, newest.at, budget);
        view
    }

    /// A bar for each second from `start` to `end`: its worst frame.
    fn overview(&self, start: u64, end: u64, budget: u64) -> Vec<LiveBar> {
        let seconds = usize::try_from(end.saturating_sub(start) / 1_000 + 1).unwrap_or(1);
        let mut worst = vec![0u32; seconds];
        for frame in &self.frames {
            let second = frame.at.saturating_sub(start) / 1_000;
            if let Some(slot) = usize::try_from(second).ok().and_then(|s| worst.get_mut(s)) {
                *slot = (*slot).max(frame.work_us);
            }
        }
        worst
            .into_iter()
            .map(|us| bar(u64::from(us) * 1_000, budget))
            .collect()
    }
}

/// A frame's bar against `budget_ns`.
fn bar(work_ns: u64, budget_ns: u64) -> LiveBar {
    #[allow(clippy::cast_precision_loss, reason = "a frame time and a budget")]
    let share = work_ns as f64 / budget_ns as f64;
    #[allow(clippy::cast_precision_loss, reason = "a frame time")]
    let ms = work_ns as f64 / 1_000_000.0;
    LiveBar {
        ms,
        share: share.min(2.0),
        over: work_ns > budget_ns,
    }
}

/// The per-scope breakdown of `reading`, the app's first and then what the
/// tools cost.
fn scopes(lang: Language, reading: &TelemetryInfo) -> Vec<LiveScope> {
    let budget = reading.budget_ns.max(1);
    let row = |name: &'static str, ns: u64, tool: bool| {
        #[allow(clippy::cast_precision_loss, reason = "a frame time and a budget")]
        let share = (ns as f64 / budget as f64).min(1.0);
        LiveScope {
            name: words::tr(lang, name).to_owned(),
            ms: fixed_ms(ns).trim().to_owned(),
            share,
            tool,
        }
    };
    vec![
        row("work", reading.work_ns, false),
        row("interpreter", reading.interp_ns, false),
        row("layout", reading.layout_ns, false),
        row("encode", reading.encode_ns, false),
        row("gpu", reading.gpu_ns, false),
        row("HUD", reading.hud_ns, true),
        row("inspect", reading.inspect_ns, true),
    ]
}

/// `ms` as minutes, seconds and tenths: `1:04.2`.
fn clock(ms: u64) -> String {
    let tenths = ms / 100;
    format!("{}:{:02}.{}", tenths / 600, (tenths / 10) % 60, tenths % 10)
}

/// Bytes as whole megabytes.
fn megabytes(bytes: u64) -> u64 {
    (bytes + 500_000) / 1_000_000
}

/// Starts or stops watching the telemetry of the app `key` names.
///
/// # Errors
///
/// Iris is not attached to that app, or the connection failed.
pub fn watch(sessions: &super::Sessions, key: &str, on: bool) -> Result<(), String> {
    use byard_inspect_protocol::{ClientMessage, Watch};
    let what = Watch::Telemetry;
    sessions
        .send(key, |id| {
            if on {
                ClientMessage::Watch {
                    id,
                    what,
                    key: None,
                }
            } else {
                ClientMessage::Unwatch {
                    id,
                    what,
                    key: None,
                }
            }
        })
        .map(|_| ())
}

/// Asks the app `key` names to start or stop its trace; the answer, with the
/// file, comes in the session's stream.
///
/// # Errors
///
/// As [`watch`].
pub fn trace(sessions: &super::Sessions, key: &str, on: bool) -> Result<(), String> {
    sessions
        .send(key, |id| byard_inspect_protocol::ClientMessage::Trace {
            id,
            on,
        })
        .map(|_| ())
}

/// The Frames pane of the app `key` names, with its chart ending `back`
/// seconds before now.
///
/// # Errors
///
/// Iris is not attached to that app.
pub fn view_at(sessions: &super::Sessions, key: &str, back: i64) -> Result<LiveTelemetry, String> {
    let timeline = sessions.timeline(key)?;
    let back = u64::try_from(back).unwrap_or(0);
    Ok(lock(&timeline).view_in(sessions.lang(), back))
}

/// Opens the trace at `path` with the system's handler for it, as `byard
/// dev --trace` leaves one, and says what it ran. Only a trace the app named
/// for this session is opened.
///
/// # Errors
///
/// The file is not this session's trace, or the handler could not start.
pub fn open(sessions: &super::Sessions, key: &str, path: &str) -> Result<String, String> {
    let timeline = sessions.timeline(key)?;
    if path.is_empty() || lock(&timeline).trace != path {
        return Err(words::say(
            sessions.lang(),
            "{path} is not a trace of this session",
            &[("path", Arg::from(path))],
        ));
    }
    let argv = crate::controller::editor_argv("", std::path::Path::new(path), 1, 1);
    crate::controller::spawn(&argv)?;
    Ok(argv.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use byard_inspect_protocol::Span;

    fn reading(at: u64, frames: Vec<u32>) -> ServerMessage {
        ServerMessage::Telemetry(TelemetryInfo {
            at,
            fps: 60,
            frame_ns: 16_600_000,
            budget_ns: 16_667_000,
            work_ns: 3_450_000,
            interp_ns: 1_240_000,
            layout_ns: 310_000,
            encode_ns: 990_000,
            gpu_ns: 400_000,
            hud_ns: 0,
            inspect_ns: 12_000,
            boxes: 52,
            texts: 65,
            vectors: 0,
            retained: 59,
            window: 64,
            faults: 0,
            frames,
            skipped: 0,
        })
    }

    fn take(timeline: &mut Timeline, message: ServerMessage) {
        timeline.take(message, &[], &mut Sources::default());
    }

    #[test]
    fn the_breakdown_is_written_as_the_hud_writes_it() {
        let mut timeline = Timeline::default();
        take(&mut timeline, reading(1_000, vec![3_450]));
        let view = timeline.view(0);
        let shown: Vec<(&str, &str)> = view
            .scopes
            .iter()
            .map(|s| (s.name.as_str(), s.ms.as_str()))
            .collect();
        assert_eq!(
            shown,
            [
                ("work", "3.5"),
                ("interpreter", "1.2"),
                ("layout", "0.3"),
                ("encode", "1.0"),
                ("gpu", "0.4"),
                ("HUD", "0.0"),
                ("inspect", "0.0"),
            ]
        );
        assert_eq!(view.budget, "16.7");
        assert_eq!(view.counts, "52 boxes, 65 texts, 0 vectors");
        assert_eq!(view.retained, "59 of 64");
    }

    #[test]
    fn every_frame_is_charted_against_the_budget() {
        let mut timeline = Timeline::default();
        take(&mut timeline, reading(1_000, vec![1_000, 20_000]));
        take(&mut timeline, reading(1_250, vec![8_000, 40_000, 2_000]));
        let view = timeline.view(0);
        let ms: Vec<f64> = view.bars.iter().map(|b| b.ms).collect();
        assert_eq!(ms, [1.0, 20.0, 8.0, 40.0, 2.0]);
        assert_eq!(view.over, 2);
        assert!((view.bars[3].share - 2.0).abs() < f64::EPSILON, "cut at 2");
    }

    #[test]
    fn the_history_scrolls_back_and_forgets_past_ten_minutes() {
        let mut timeline = Timeline::default();
        for second in 0..700u64 {
            // A stutter at the second 650.
            let work = if second == 650 { 50_000 } else { 2_000 };
            take(&mut timeline, reading(second * 1_000, vec![work]));
        }
        let now = timeline.view(0);
        assert_eq!(now.kept, 600, "ten minutes kept");
        assert_eq!(now.overview.len(), 601);
        assert_eq!(now.overview.iter().filter(|b| b.over).count(), 1);
        let back = timeline.view(49);
        assert_eq!(back.back, 49);
        assert_eq!(
            back.bars.last().map(|b| b.ms),
            Some(50.0),
            "the chart ends at the stutter"
        );
        assert_eq!(timeline.view(10_000).back, 600, "no further than kept");
    }

    #[test]
    fn a_fault_names_its_file_and_line() {
        let dir = std::env::temp_dir().join(format!("iris-tl-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("src/main.byd"),
            "View Main() {\n    Text(\"{1 / 0}\")\n}\n",
        )
        .unwrap();
        let mut sources = Sources::new(&dir);
        let files = [LiveFile {
            path: "src/main.byd".into(),
            editable: true,
        }];
        let mut timeline = Timeline::default();
        timeline.take(reading(5_000, vec![]), &files, &mut sources);
        let fault = ServerMessage::Fault(FaultInfo {
            at: 6_200,
            message: "division by zero".into(),
            kind: "DivisionByZero".into(),
            span: Some(Span {
                file: 0,
                start: 25,
                end: 30,
            }),
        });
        timeline.take(fault, &files, &mut sources);
        let view = timeline.view(0);
        let fault = &view.events[0];
        assert_eq!(fault.title, "division by zero");
        assert_eq!(fault.detail, "src/main.byd:2");
        assert_eq!((fault.line, fault.start), (2, 25));
        assert!(fault.editable);
        assert_eq!(fault.at, "0:01.2");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_reload_and_pressure_read_as_a_person_says_them() {
        let mut timeline = Timeline::default();
        take(
            &mut timeline,
            ServerMessage::Reload(ReloadInfo {
                at: 0,
                kind: "remount".into(),
                deferred: false,
                files: vec!["src/parts.byd".into()],
                views: vec!["Tile".into()],
                apply_us: 1_840,
            }),
        );
        take(
            &mut timeline,
            ServerMessage::Pressure(PressureInfo {
                at: 0,
                level: "critical".into(),
                resident_before: Some(120_000_000),
                resident_after: Some(98_400_000),
            }),
        );
        let events = timeline.view(0).events;
        assert_eq!(events[0].title, "Reloaded, state reset");
        assert_eq!(events[0].detail, "Tile in src/parts.byd (1.8 ms)");
        assert_eq!(events[1].title, "Critical memory pressure");
        assert_eq!(events[1].detail, "resident 120 MB, 98 MB after the trim");
    }

    #[test]
    fn a_message_of_another_kind_changes_nothing() {
        let mut timeline = Timeline::default();
        take(&mut timeline, ServerMessage::Bye);
        assert_eq!(timeline.view(0), LiveTelemetry::default());
    }

    #[test]
    fn a_trace_is_followed() {
        let mut timeline = Timeline::default();
        take(
            &mut timeline,
            ServerMessage::Traced(Traced {
                id: 1,
                on: true,
                path: Some("/run/t.json".into()),
                refused: None,
            }),
        );
        assert!(timeline.tracing());
        let view = timeline.view(0);
        assert_eq!(view.trace, "/run/t.json");
    }
}
