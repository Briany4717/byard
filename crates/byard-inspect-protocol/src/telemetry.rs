//! Telemetry, reloads, faults, memory pressure and the trace on the wire
//! (RFC-0077 §6). Since 1.3.
//!
//! While a client watches `telemetry`, the server sends it a `telemetry`
//! message four times a second, with the figures the app's HUD draws and the
//! work of every frame since the message before, and a `reload`, `fault` or
//! `pressure` message as each happens. Times on the wire are on one clock,
//! the app's, in milliseconds (`at`), so a client can lay them on one
//! timeline; durations are in nanoseconds, as the HUD keeps them, except a
//! frame's work and a reload's time to apply, in microseconds.
//!
//! `trace` with `on` starts writing RFC-0030's trace file and `off` stops it;
//! both are answered with `traced`, which names the file.

use serde::{Deserialize, Serialize};

use crate::tree::Span;

/// A reading of the app's frames.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelemetryInfo {
    /// When it was taken, in milliseconds on the app's clock.
    pub at: u64,
    /// Redraws in the last second.
    pub fps: u32,
    /// The last frame's period.
    pub frame_ns: u64,
    /// The budget frames are measured against.
    pub budget_ns: u64,
    /// The last frame's work: the longer of the two threads' app-owned time.
    pub work_ns: u64,
    /// `interp.render` in the last frame.
    pub interp_ns: u64,
    /// `layout.taffy` in the last frame.
    pub layout_ns: u64,
    /// `encode.frame` in the last frame.
    pub encode_ns: u64,
    /// GPU pass time, resolved two frames late.
    pub gpu_ns: u64,
    /// What the app's own dev surfaces (the HUD) cost in the last frame, not
    /// counted in the figures above.
    pub hud_ns: u64,
    /// What inspection cost in the last frame, not counted above either.
    pub inspect_ns: u64,
    /// Box-class draw instances.
    pub boxes: u64,
    /// Text lines.
    pub texts: u64,
    /// Vector glyphs.
    pub vectors: u64,
    /// Frames on the retained layout path, out of `window`.
    pub retained: u32,
    /// How many frames that holds.
    pub window: u32,
    /// Places the program has faulted at since its last reload.
    pub faults: u32,
    /// The work of every frame since the reading before, oldest first, in
    /// microseconds.
    pub frames: Vec<u32>,
    /// Frames presented since then past those in `frames`.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub skipped: u32,
}

/// The program was reloaded.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReloadInfo {
    /// When it was applied, in milliseconds on the app's clock.
    pub at: u64,
    /// `reactive` when every change kept the views' state, `remount` when a
    /// view's structure changed and its instances were mounted again.
    pub kind: String,
    /// Whether it waited for a press to end before it was applied.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub deferred: bool,
    /// The files of the views that changed, as the program names them.
    pub files: Vec<String>,
    /// The views that changed, were added or were removed.
    pub views: Vec<String>,
    /// How long applying it took, in microseconds.
    pub apply_us: u64,
}

/// A place the program faulted at, told once.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FaultInfo {
    /// When it was told, in milliseconds on the app's clock.
    pub at: u64,
    /// What happened.
    pub message: String,
    /// A stable name for what kind of fault it is.
    pub kind: String,
    /// Where it is written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub span: Option<Span>,
}

/// The system asked the app for memory back.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PressureInfo {
    /// When, in milliseconds on the app's clock.
    pub at: u64,
    /// `moderate` or `critical`.
    pub level: String,
    /// The app's resident memory before the engine trimmed, in bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resident_before: Option<u64>,
    /// And after.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resident_after: Option<u64>,
}

/// The answer to `trace`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Traced {
    /// The request it answers.
    pub id: u64,
    /// Whether a trace is being written now.
    pub on: bool,
    /// The trace file: the one being written, or the one just closed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Why the trace could not be started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused: Option<String>,
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde passes a reference"
)]
const fn is_zero(n: &u32) -> bool {
    *n == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::ServerMessage;

    #[test]
    fn each_message_reads_back_as_written() {
        let messages = [
            ServerMessage::Telemetry(TelemetryInfo {
                at: 1200,
                frame_ns: 16_600_000,
                budget_ns: 16_667_000,
                work_ns: 3_400_000,
                frames: vec![3400, 3100],
                ..TelemetryInfo::default()
            }),
            ServerMessage::Reload(ReloadInfo {
                at: 1300,
                kind: "reactive".into(),
                deferred: false,
                files: vec!["src/main.byd".into()],
                views: vec!["ProductList".into()],
                apply_us: 820,
            }),
            ServerMessage::Fault(FaultInfo {
                at: 1400,
                message: "division by zero".into(),
                kind: "DivisionByZero".into(),
                span: Some(Span {
                    file: 0,
                    start: 10,
                    end: 15,
                }),
            }),
            ServerMessage::Pressure(PressureInfo {
                at: 1500,
                level: "critical".into(),
                resident_before: Some(10),
                resident_after: Some(8),
            }),
            ServerMessage::Traced(Traced {
                id: 3,
                on: true,
                path: Some("/tmp/t.json".into()),
                refused: None,
            }),
        ];
        for message in messages {
            let json = serde_json::to_string(&message).unwrap();
            let back: ServerMessage = serde_json::from_str(&json).unwrap();
            assert_eq!(back, message, "{json}");
        }
    }

    #[test]
    fn a_reading_names_its_fields_as_the_rfc_does() {
        let json = serde_json::to_value(ServerMessage::Telemetry(TelemetryInfo {
            frames: vec![1, 2],
            ..TelemetryInfo::default()
        }))
        .unwrap();
        assert_eq!(json["t"], "telemetry");
        assert_eq!(json["frames"], serde_json::json!([1, 2]));
        assert!(json.get("skipped").is_none(), "left out when none");
    }
}
