//! [`App::inspect`](crate::App::inspect): a running app that a tool can
//! attach to (RFC-0077 §1). Only with the `inspect` feature; an app built
//! without it has none of this in its binary.

use std::path::PathBuf;
use std::sync::Arc;

use byard_core::engine::Engine;
use byard_core::inspect::{FrameInput, InspectChannel, TelemetryMeter};
use byard_core::telemetry::SampleBlock;
use byard_inspect::{InspectServer, ServerConfig};

/// Where the program is: what the server says about it, and the directory
/// its interpreter names project files from.
#[derive(Clone, Debug, Default)]
pub(crate) struct Place {
    /// The manifest's project name.
    name: String,
    /// The project's directory.
    root: PathBuf,
    /// The entry, from the project's directory.
    entry: String,
    /// The entry's directory, from the project's (`src`).
    source_dir: String,
}

impl Place {
    /// The place of a project called `name`, in `root`, whose entry and its
    /// directory are named from `root` (`src/main.byd`, `src`).
    pub(crate) const fn new(
        name: String,
        root: PathBuf,
        entry: String,
        source_dir: String,
    ) -> Self {
        Self {
            name,
            root,
            entry,
            source_dir,
        }
    }
}

/// The inspect server of a running app, from the moment its engine exists
/// to the moment it exits.
#[derive(Debug)]
pub(crate) struct Inspect {
    place: Place,
    server: Option<InspectServer>,
}

impl Inspect {
    pub(crate) const fn new(place: Place) -> Self {
        Self {
            place,
            server: None,
        }
    }

    /// Starts the server on `engine`'s channel. Returns that channel and the
    /// directory project files are named from, which the interpreter takes
    /// before it lowers the program; or `None` when the server could not
    /// start, which is said on standard error once, and the app runs on
    /// without it, its interpreter never switched on.
    ///
    /// An app starts its engine once, so this runs once; a second call finds
    /// the place already given to the first.
    pub(crate) fn start(&mut self, engine: &Engine) -> Option<(Arc<InspectChannel>, String)> {
        let Place {
            name,
            root,
            entry,
            source_dir,
        } = std::mem::take(&mut self.place);
        let channel = engine.inspect_channel();
        match InspectServer::start(ServerConfig::new(name, root, entry), Arc::clone(&channel)) {
            Ok(server) => {
                self.server = Some(server);
                Some((channel, source_dir))
            }
            Err(e) => {
                eprintln!("byard: the app cannot be inspected: {e}");
                None
            }
        }
    }
}

/// The frame budget an app's own binary measures against: 60 Hz, since the
/// app is not told its display's refresh rate the way `byard dev` is.
const FRAME_BUDGET_NS: u64 = 16_667_000;

/// What a tool that watches telemetry is fed by the thread that presents
/// frames (RFC-0077 §6): readings of the frames and the trace a tool started.
#[derive(Debug)]
pub(crate) struct Tap {
    channel: Option<Arc<InspectChannel>>,
    meter: TelemetryMeter,
    /// When the last measured frame was presented; `None` after frames
    /// that were not measured, so the first one measured again has no
    /// period rather than the time since the tool last looked.
    last_frame: Option<std::time::Instant>,
}

impl Default for Tap {
    fn default() -> Self {
        Self {
            channel: None,
            meter: TelemetryMeter::new(FRAME_BUDGET_NS),
            last_frame: None,
        }
    }
}

impl Tap {
    /// Feeds the tools of the server on `channel`.
    pub(crate) fn attach(&mut self, channel: &Arc<InspectChannel>) {
        self.channel = Some(Arc::clone(channel));
    }

    /// Whether a frame should be measured: a tool watches telemetry or has
    /// a trace open. Two relaxed loads.
    pub(crate) fn wants_frames(&mut self) -> bool {
        let wanted = self.channel.as_deref().is_some_and(|c| {
            let tap = c.telemetry();
            tap.is_watched() || tap.is_tracing()
        });
        if !wanted {
            self.last_frame = None;
        }
        wanted
    }

    /// Takes in a presented frame: adds it to a tool's trace, and to its
    /// readings.
    pub(crate) fn on_frame(
        &mut self,
        engine: &Engine,
        logic: Option<&SampleBlock>,
        render: &SampleBlock,
    ) {
        let Some(channel) = self.channel.as_deref() else {
            return;
        };
        let now = std::time::Instant::now();
        let frame_ns = self.last_frame.map_or(0, |last| {
            u64::try_from(now.duration_since(last).as_nanos()).unwrap_or(u64::MAX)
        });
        self.last_frame = Some(now);
        channel.telemetry().write_trace(logic, render);
        let empty = SampleBlock::default();
        self.meter.on_frame(
            channel,
            &FrameInput {
                frame_ns,
                logic: logic.unwrap_or(&empty),
                render,
                census: engine.latest_census(),
                atlas: engine.latest_atlas_paths(),
                // An app's own binary counts its faults on the logic thread;
                // a tool is sent each one as a `fault` message instead.
                faults: 0,
            },
        );
    }
}
