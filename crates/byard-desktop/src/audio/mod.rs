//! `Audio`: what plays, what records, and how loud (RFC-0083 §7).
//!
//! The audio server is spoken to in the protocol of `PulseAudio`, which
//! `PipeWire` serves too. One task has the one connection, and it is the only one that
//! knows anything: the streams show parts of what it last said, and a call
//! hands it what to do.

use std::sync::Arc;

use byard_core::bridge::Stream;
use byard_macro::{IntoHostValue, byard_controller};
use tokio::sync::{Mutex, mpsc, oneshot};
use tokio::time::Instant;

use crate::shared::{Reader, Sources};
use crate::{ServiceError, ServiceState, ServiceStatus};

#[cfg(all(unix, not(target_os = "macos")))]
mod server;
#[cfg(all(unix, not(target_os = "macos")))]
use server as system;
#[cfg(not(all(unix, not(target_os = "macos"))))]
mod nowhere;
#[cfg(not(all(unix, not(target_os = "macos"))))]
use nowhere as system;

#[cfg(all(test, unix, not(target_os = "macos")))]
pub(crate) mod tests;

/// Something that sound comes out of, or goes into.
#[derive(Clone, Debug, PartialEq, IntoHostValue)]
pub struct AudioDevice {
    /// Its name in the audio server, after `output:` or `input:`. One that is
    /// unplugged has it again when it comes back, so this is what a person's
    /// settings can keep.
    pub id: String,
    /// What it is called.
    pub name: String,
    /// What it is: `speakers`, `headphones`, `headset`, `microphone`,
    /// `camera`, `screen`, `line`, `digital`, `phone`, `car`, `network` or
    /// `virtual`.
    pub kind: String,
    /// How loud it is, 1.0 being the loudest without distortion.
    pub volume: f64,
    /// Whether it is muted.
    pub muted: bool,
    /// Whether it is the one programs use.
    pub default: bool,
}

/// A program that plays or records.
#[derive(Clone, Debug, PartialEq, IntoHostValue)]
pub struct AudioStream {
    /// Names it for as long as it is there, also when it is moved to another
    /// device.
    pub id: String,
    /// The program, in its own words.
    pub app: String,
    /// What it plays or records, in its own words.
    pub title: String,
    /// The program's icon, as `Image` takes it. Empty when it names none.
    pub icon: String,
    /// How loud it is, 1.0 being the loudest without distortion.
    pub volume: f64,
    /// Whether it is muted.
    pub muted: bool,
    /// Whether it is held: a paused video, a microphone that is open and not
    /// listened to.
    pub paused: bool,
    /// The `id` of the device it plays to or records from. What records the
    /// sound of an output has that output's. Empty when it has none.
    pub device: String,
}

/// The sound of the computer: its devices, the programs that use them, and how
/// loud each is.
#[byard_controller]
#[derive(Clone)]
pub struct Audio {
    shared: Arc<Shared>,
}

struct Shared {
    place: system::Place,
    /// What calls ask for, in the order they were made.
    asks: mpsc::UnboundedSender<Ask>,
    /// Its other end, which the task that has the connection holds.
    asked: Mutex<mpsc::UnboundedReceiver<Ask>>,
    heard: Sources<(), Heard>,
}

/// What a call asks for.
#[cfg_attr(
    not(all(unix, not(target_os = "macos"))),
    allow(dead_code, reason = "nobody there does what is asked")
)]
struct Ask {
    id: String,
    what: What,
    at: Instant,
    answer: Answer,
}

type Answer = oneshot::Sender<Result<(), ServiceError>>;

#[derive(Debug)]
#[cfg_attr(
    not(all(unix, not(target_os = "macos"))),
    allow(dead_code, reason = "nobody there does what is asked")
)]
enum What {
    Volume(f64),
    Step(f64),
    Muted(bool),
    Default,
    /// The device a stream is moved to.
    Route(String),
}

/// What the streams show, each a part of it.
#[derive(Debug, PartialEq)]
struct Heard {
    status: Arc<ServiceStatus>,
    /// Nothing until it is known what there is, or that there is nothing.
    now: Option<Sound>,
}

/// Every device and stream there is.
#[derive(Debug, Default, PartialEq)]
struct Sound {
    output: Arc<Option<AudioDevice>>,
    input: Arc<Option<AudioDevice>>,
    outputs: Arc<[AudioDevice]>,
    inputs: Arc<[AudioDevice]>,
    playing: Arc<[AudioStream]>,
    recording: Arc<[AudioStream]>,
}

impl Heard {
    /// There is no server to hear, and why.
    fn silent(state: ServiceState, message: &str) -> Self {
        Self {
            status: Arc::new(ServiceStatus {
                state,
                message: message.into(),
                owner: None,
            }),
            now: Some(Sound::default()),
        }
    }
}

#[byard_controller(needs("devices"))]
impl Audio {
    /// Whether the sound can be reached, and if not, why.
    #[byard(state)]
    fn status(&self) -> impl Stream<Item = ServiceStatus> {
        self.heard()
            .part(|heard| Some(&heard.status), ServiceStatus::clone)
    }

    /// The output programs play to, or nothing.
    #[byard(state)]
    fn output(&self) -> impl Stream<Item = Option<AudioDevice>> {
        self.sound(|sound| &sound.output, Option::clone)
    }

    /// The input programs record from, or nothing.
    #[byard(state)]
    fn input(&self) -> impl Stream<Item = Option<AudioDevice>> {
        self.sound(|sound| &sound.input, Option::clone)
    }

    /// Every output.
    #[byard(state)]
    fn outputs(&self) -> impl Stream<Item = Vec<AudioDevice>> {
        self.sound(|sound| &sound.outputs, |all| Vec::from(all))
    }

    /// Every input.
    #[byard(state)]
    fn inputs(&self) -> impl Stream<Item = Vec<AudioDevice>> {
        self.sound(|sound| &sound.inputs, |all| Vec::from(all))
    }

    /// What is playing.
    #[byard(state)]
    fn playing(&self) -> impl Stream<Item = Vec<AudioStream>> {
        self.sound(|sound| &sound.playing, |all| Vec::from(all))
    }

    /// What is recording.
    #[byard(state)]
    fn recording(&self) -> impl Stream<Item = Vec<AudioStream>> {
        self.sound(|sound| &sound.recording, |all| Vec::from(all))
    }

    /// Sets the volume of a device or a stream, 1.0 being the loudest without
    /// distortion and 1.5 the most there is. Shown at once: call it as often as
    /// a slider moves. Of the calls that come while the server is busy the last
    /// one counts, and the others end well with nothing done.
    #[byard(deadline = "2s")]
    async fn set_volume(&self, id: String, volume: f64) -> Result<(), ServiceError> {
        self.ask(id, What::Volume(volume)).await
    }

    /// Turns the volume of a device or a stream up or down by a step, from
    /// wherever it is now. Steps add up, and stop at 0 and at 1.5.
    #[byard(deadline = "2s")]
    async fn change_volume(&self, id: String, by: f64) -> Result<(), ServiceError> {
        self.ask(id, What::Step(by)).await
    }

    /// Mutes or unmutes a device or a stream.
    #[byard(deadline = "2s")]
    async fn set_muted(&self, id: String, muted: bool) -> Result<(), ServiceError> {
        self.ask(id, What::Muted(muted)).await
    }

    /// Makes a device the one programs use.
    #[byard(deadline = "2s")]
    async fn set_default(&self, id: String) -> Result<(), ServiceError> {
        self.ask(id, What::Default).await
    }

    /// Moves what a program plays or records to another device. What records
    /// can be given an output, to record what that one plays.
    #[byard(deadline = "2s")]
    async fn route(&self, stream: String, device: String) -> Result<(), ServiceError> {
        self.ask(stream, What::Route(device)).await
    }
}

impl Default for Audio {
    /// The sound of this session.
    fn default() -> Self {
        Self::of(system::Place::of_session())
    }
}

impl Audio {
    fn of(place: system::Place) -> Self {
        let (asks, asked) = mpsc::unbounded_channel();
        Self {
            shared: Arc::new(Shared {
                place,
                asks,
                asked: Mutex::new(asked),
                heard: Sources::default(),
            }),
        }
    }

    /// The one source of everything, which has the connection for as long as
    /// somebody reads it.
    fn heard(&self) -> Reader<Heard> {
        let shared = Arc::clone(&self.shared);
        self.shared
            .heard
            .follow((), |say| async move { system::serve(&shared, &say).await })
    }

    /// One part of what there is, as `show` gives it.
    fn sound<F, S, P, U>(&self, part: F, show: S) -> impl Stream<Item = U> + use<F, S, P, U>
    where
        F: Fn(&Sound) -> &Arc<P> + Send + 'static,
        S: Fn(&P) -> U + Send + 'static,
        P: PartialEq + Send + Sync + ?Sized + 'static,
        U: Send + 'static,
    {
        self.heard()
            .part(move |heard| heard.now.as_ref().map(&part), show)
    }

    async fn ask(&self, id: String, what: What) -> Result<(), ServiceError> {
        // As one more reader: there is a connection until it is answered.
        let _heard = self.heard();
        let (answer, answered) = oneshot::channel();
        // Before anything is waited for, so calls are asked in the order the
        // view made them, and one whose view goes was asked all the same.
        let _ = self.shared.asks.send(Ask {
            id,
            what,
            at: Instant::now(),
            answer,
        });
        match answered.await {
            Ok(result) => result,
            // Nobody answered in time, which the deadline says in its words.
            Err(_) => std::future::pending().await,
        }
    }
}
