//! Telemetry, reloads, faults, memory pressure and the trace, from what the
//! app's threads hand over to the protocol's messages (RFC-0077 §6).

use std::cell::Cell;
use std::path::{Path, PathBuf};

use byard_core::MemoryPressure;
use byard_core::inspect::{FaultEvent, PressureEvent, Reading, ReloadEvent, TelemetryTap};
use byard_inspect_protocol::{FaultInfo, PressureInfo, ReloadInfo, TelemetryInfo, discovery};

/// Where the traces a client starts are written: a directory of their own
/// inside the server's, which only the user can open, so a trace file is
/// never made where another user could have put a link in its place.
#[derive(Debug)]
pub(crate) struct Traces {
    dir: PathBuf,
    stem: String,
    next: Cell<u32>,
}

impl Traces {
    /// Traces of the app whose endpoint is named `stem`, in `server_dir`.
    pub(crate) fn new(server_dir: &Path, stem: &str) -> Self {
        Self {
            dir: server_dir.join("traces"),
            stem: stem.to_owned(),
            next: Cell::new(0),
        }
    }

    /// Starts a trace on `tap` in a new file, and says where it is.
    pub(crate) fn start(&self, tap: &TelemetryTap) -> Result<PathBuf, String> {
        discovery::prepare_dir(&self.dir).map_err(|e| match e {
            discovery::DirError::Io { what, source } => {
                format!("cannot {what} {}: {source}", self.dir.display())
            }
            discovery::DirError::Unsafe(why) => {
                format!("will not write a trace in {}: {why}", self.dir.display())
            }
        })?;
        let n = self.next.get() + 1;
        self.next.set(n);
        let path = self.dir.join(format!("{}-{n}.json", self.stem));
        tap.start_trace(&path)
            .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
        Ok(path)
    }
}

/// A reading as the wire carries it.
pub(crate) fn telemetry_info(reading: &Reading) -> TelemetryInfo {
    let t = &reading.telemetry;
    let count = |n: usize| u64::try_from(n).unwrap_or(u64::MAX);
    TelemetryInfo {
        at: reading.at_ms,
        fps: t.fps,
        frame_ns: t.frame_ns,
        budget_ns: t.budget_ns,
        work_ns: t.work_ns,
        interp_ns: t.interp_ns,
        layout_ns: t.layout_ns,
        encode_ns: t.encode_ns,
        gpu_ns: t.gpu_ns,
        hud_ns: t.hud_cost_ns,
        inspect_ns: t.inspect_cost_ns,
        boxes: count(t.boxes),
        texts: count(t.texts),
        vectors: count(t.vectors),
        retained: t.retained,
        window: t.window,
        faults: t.faults,
        frames: reading.frames.as_slice().to_vec(),
        skipped: reading.frames.skipped,
    }
}

/// A reload as the wire carries it.
pub(crate) fn reload_info(event: ReloadEvent) -> ReloadInfo {
    ReloadInfo {
        at: event.at_ms,
        kind: if event.remount { "remount" } else { "reactive" }.to_owned(),
        deferred: event.deferred,
        files: event.files,
        views: event.views,
        apply_us: event.apply_us,
    }
}

/// A fault as the wire carries it.
pub(crate) fn fault_info(event: FaultEvent) -> FaultInfo {
    FaultInfo {
        at: event.at_ms,
        message: event.message,
        kind: event.kind,
        span: event.span.and_then(crate::diff::span),
    }
}

/// A pressure event as the wire carries it.
pub(crate) fn pressure_info(event: &PressureEvent) -> PressureInfo {
    PressureInfo {
        at: event.at_ms,
        level: match event.level {
            MemoryPressure::Moderate => "moderate",
            MemoryPressure::Critical => "critical",
        }
        .to_owned(),
        resident_before: event.resident_before,
        resident_after: event.resident_after,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use byard_core::inspect::{FileSpan, FrameTimes, NO_FILE};
    use byard_core::telemetry::dev::DevTelemetry;

    #[test]
    fn a_reading_carries_the_huds_figures_and_every_frame() {
        let mut frames = FrameTimes::default();
        frames.push(3_400);
        frames.push(2_900);
        let reading = Reading {
            at_ms: 1_000,
            telemetry: DevTelemetry {
                interp_ns: 1_200_000,
                layout_ns: 300_000,
                encode_ns: 900_000,
                hud_cost_ns: 50_000,
                inspect_cost_ns: 20_000,
                boxes: 52,
                ..DevTelemetry::default()
            },
            frames,
        };
        let info = telemetry_info(&reading);
        assert_eq!(info.interp_ns, 1_200_000);
        assert_eq!(info.layout_ns, 300_000);
        assert_eq!(info.encode_ns, 900_000);
        assert_eq!(info.hud_ns, 50_000);
        assert_eq!(info.inspect_ns, 20_000);
        assert_eq!(info.boxes, 52);
        assert_eq!(info.frames, [3_400, 2_900]);
    }

    #[test]
    fn a_fault_without_a_file_has_no_span() {
        let event = FaultEvent {
            span: Some(FileSpan {
                file: NO_FILE,
                start: 1,
                end: 2,
            }),
            ..FaultEvent::default()
        };
        assert_eq!(fault_info(event).span, None);
        let event = FaultEvent {
            span: Some(FileSpan {
                file: 0,
                start: 1,
                end: 2,
            }),
            ..FaultEvent::default()
        };
        assert!(fault_info(event).span.is_some());
    }

    #[test]
    fn a_reload_says_whether_state_was_kept() {
        let event = ReloadEvent {
            remount: true,
            ..ReloadEvent::default()
        };
        assert_eq!(reload_info(event).kind, "remount");
        assert_eq!(reload_info(ReloadEvent::default()).kind, "reactive");
    }
}
