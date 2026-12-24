//! An audio server of the test's own, that does what the test says when the
//! test says it. Its messages are read and written by `pulseaudio`, so what the
//! service reads is not judged by its own reader.

use std::collections::HashSet;
use std::ffi::CString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use pulseaudio::protocol::{
    self, AuthReply, ChannelMap, ChannelVolume, Command, MAX_VERSION, Prop, Props, PulseError,
    SampleSpec, ServerInfo, SetClientNameReply, SinkInfo, SinkInputInfo, SourceInfo,
    SourceOutputInfo, SubscriptionEvent, SubscriptionEventFacility as Facility,
    SubscriptionEventType as Event, Volume,
};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::unix::OwnedReadHalf;
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use tokio::task::JoinSet;

/// What the server has, for a test to look at and to change.
#[derive(Default)]
pub(crate) struct State {
    pub sinks: Vec<SinkInfo>,
    pub sources: Vec<SourceInfo>,
    pub playing: Vec<SinkInputInfo>,
    pub recording: Vec<SourceOutputInfo>,
    pub default_sink: CString,
    pub default_source: CString,
    /// How long it takes to answer a write.
    pub slow: Duration,
    /// How long after its answer a write is done.
    pub late: Duration,
    /// What it answers every write.
    pub refuse: Option<PulseError>,
    /// It reads, and answers nothing.
    pub silent: bool,
    /// Every volume written, in order.
    pub volumes: Vec<f64>,
    /// How many connections there were, and there are.
    pub connections: usize,
    pub connected: usize,
    /// How many times it was asked what something is.
    pub questions: usize,
    /// The most writes that were not answered at once.
    pub unanswered: usize,
    pub listeners: Vec<Speaker>,
}

pub(crate) struct Fake {
    pub state: Arc<Mutex<State>>,
    pub socket: PathBuf,
    /// Its listener and all its connections, which end with it.
    running: JoinSet<()>,
}

type Shared = Arc<Mutex<State>>;
/// What is written to one connection.
type Speaker = Arc<UnboundedSender<Arc<[u8]>>>;

/// A volume as the server has it: each channel, 1.0 being all of it.
pub(crate) fn volume(channels: &[f64]) -> ChannelVolume {
    let mut volume = ChannelVolume::empty();
    for channel in channels {
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a test writes no other volumes"
        )]
        volume.push(Volume::from_u32_clamped((channel * 65_536.0).round() as u32));
    }
    volume
}

fn share(volume: &ChannelVolume) -> f64 {
    let loudest = volume.channels().iter().map(Volume::as_u32).max();
    f64::from(loudest.unwrap_or(0)) / 65_536.0
}

pub(crate) fn name(text: &str) -> CString {
    CString::new(text).unwrap()
}

pub(crate) fn sink(index: u32, called: &str, level: f64) -> SinkInfo {
    let mut props = Props::new();
    props.set(Prop::DeviceApi, c"alsa");
    SinkInfo {
        index,
        name: name(called),
        description: Some(name(&called.to_uppercase())),
        channel_map: ChannelMap::stereo(),
        cvolume: volume(&[level, level]),
        monitor_source_index: Some(index),
        monitor_source_name: Some(name(&format!("{called}.monitor"))),
        props,
        ..SinkInfo::default()
    }
}

/// What gives the sound of the sink `index`.
pub(crate) fn monitor(index: u32, called: &str) -> SourceInfo {
    SourceInfo {
        monitor_of_sink_index: Some(index),
        monitor_of_sink_name: Some(name(called)),
        ..source(index, &format!("{called}.monitor"))
    }
}

pub(crate) fn source(index: u32, called: &str) -> SourceInfo {
    let mut props = Props::new();
    props.set(Prop::DeviceApi, c"alsa");
    SourceInfo {
        index,
        name: name(called),
        description: Some(name(&called.to_uppercase())),
        channel_map: ChannelMap::stereo(),
        cvolume: volume(&[1.0, 1.0]),
        props,
        ..SourceInfo::default()
    }
}

pub(crate) fn song(index: u32, sink: u32) -> SinkInputInfo {
    let mut props = Props::new();
    props.set(Prop::ApplicationName, c"Player");
    props.set(Prop::ApplicationProcessBinary, c"player");
    SinkInputInfo {
        index,
        name: name("A song"),
        sink_index: sink,
        channel_map: ChannelMap::stereo(),
        cvolume: volume(&[0.5, 0.5]),
        has_volume: true,
        volume_writable: true,
        props,
        ..SinkInputInfo::default()
    }
}

pub(crate) fn recorder(index: u32, source: u32) -> SourceOutputInfo {
    SourceOutputInfo {
        index,
        name: name("Take 1"),
        source_index: source,
        channel_map: ChannelMap::stereo(),
        cvolume: volume(&[1.0, 1.0]),
        has_volume: true,
        volume_writable: true,
        ..SourceOutputInfo::default()
    }
}

impl Fake {
    /// Two outputs, `one` and `two`, the first the one programs use.
    pub fn two_outputs(socket: &Path) -> Self {
        Self::start(
            socket,
            State {
                sinks: vec![sink(1, "one", 0.4), sink(2, "two", 0.8)],
                sources: vec![monitor(1, "one"), monitor(2, "two"), source(3, "mic")],
                default_sink: name("one"),
                default_source: name("mic"),
                ..State::default()
            },
        )
    }

    pub fn start(socket: &Path, state: State) -> Self {
        let state = Arc::new(Mutex::new(state));
        let mut running = JoinSet::new();
        running.spawn(listen(
            UnixListener::bind(socket).unwrap(),
            Arc::clone(&state),
        ));
        Self {
            state,
            socket: socket.into(),
            running,
        }
    }

    pub fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    /// Goes at once, as a crash would have it, and leaves what it had.
    pub async fn stop(mut self) -> State {
        self.running.shutdown().await;
        std::fs::remove_file(&self.socket).unwrap();
        let mut state = std::mem::take(&mut *self.state());
        state.listeners.clear();
        state.connected = 0;
        state
    }

    /// Changes something, and says so.
    pub fn change(
        &self,
        facility: Facility,
        event: Event,
        index: u32,
        how: impl FnOnce(&mut State),
    ) {
        let mut state = self.state();
        how(&mut state);
        state.say(facility, event, index);
    }

    /// Pulls out a sink, with what repeats it.
    pub fn unplug(&self, index: u32) {
        self.change(Facility::Sink, Event::Removed, index, |state| {
            state.sinks.retain(|sink| sink.index != index);
        });
        self.change(Facility::Source, Event::Removed, index, |state| {
            state.sources.retain(|source| source.index != index);
        });
    }

    pub fn choose(&self, sink: &str) {
        self.change(Facility::Server, Event::Changed, u32::MAX, |state| {
            state.default_sink = name(sink);
        });
    }
}

impl State {
    fn say(&mut self, facility: Facility, event: Event, index: u32) {
        let event = Command::SubscribeEvent(SubscriptionEvent {
            event_facility: facility,
            event_type: event,
            index: Some(index),
        });
        let mut bytes = Vec::new();
        protocol::write_command_message(&mut bytes, u32::MAX, &event, MAX_VERSION).unwrap();
        let bytes: Arc<[u8]> = bytes.into();
        self.listeners
            .retain(|listener| listener.send(Arc::clone(&bytes)).is_ok());
    }

    /// What `command` changes, as the change itself, or nothing for a question.
    fn write(&mut self, command: &Command) -> Result<Change, PulseError> {
        let missing = PulseError::NoEntity;
        let there = |found: bool| found.then_some(()).ok_or(missing);
        Ok(match command {
            Command::SetSinkVolume(to) => {
                let index = to.device_index.ok_or(missing)?;
                there(self.sinks.iter().any(|sink| sink.index == index))?;
                self.volumes.push(share(&to.volume));
                let volume = to.volume;
                Box::new(move |state| {
                    let sink = state.sinks.iter_mut().find(|sink| sink.index == index)?;
                    sink.cvolume = volume;
                    Some((Facility::Sink, index))
                })
            }
            Command::SetSinkMute(to) => {
                let index = to.device_index.ok_or(missing)?;
                there(self.sinks.iter().any(|sink| sink.index == index))?;
                let muted = to.mute;
                Box::new(move |state| {
                    let sink = state.sinks.iter_mut().find(|sink| sink.index == index)?;
                    sink.muted = muted;
                    Some((Facility::Sink, index))
                })
            }
            Command::SetSinkInputVolume(to) => {
                let (index, volume) = (to.index, to.volume);
                there(self.playing.iter().any(|one| one.index == index))?;
                Box::new(move |state| {
                    let one = state.playing.iter_mut().find(|one| one.index == index)?;
                    one.cvolume = volume;
                    Some((Facility::SinkInput, index))
                })
            }
            Command::MoveSinkInput(to) => {
                let index = to.index.ok_or(missing)?;
                let sink = to.device_index.ok_or(missing)?;
                there(self.sinks.iter().any(|one| one.index == sink))?;
                Box::new(move |state| {
                    let one = state.playing.iter_mut().find(|one| one.index == index)?;
                    one.sink_index = sink;
                    Some((Facility::SinkInput, index))
                })
            }
            Command::MoveSourceOutput(to) => {
                let index = to.index.ok_or(missing)?;
                let source = to.device_index.ok_or(missing)?;
                Box::new(move |state| {
                    let one = state.recording.iter_mut().find(|one| one.index == index)?;
                    one.source_index = source;
                    Some((Facility::SourceOutput, index))
                })
            }
            Command::SetDefaultSink(sink) => {
                there(self.sinks.iter().any(|one| one.name == *sink))?;
                let sink = CString::from(sink.as_c_str());
                Box::new(move |state| {
                    state.default_sink = sink;
                    Some((Facility::Server, u32::MAX))
                })
            }
            other => panic!("the fake does not know {other:?}"),
        })
    }

    /// The answer to a question, or nothing for a write.
    fn answer(&mut self, number: u32, command: &Command) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        macro_rules! reply {
            ($reply:expr) => {
                protocol::write_reply_message(&mut out, number, $reply, MAX_VERSION).unwrap()
            };
        }
        macro_rules! one {
            ($list:expr, $field:ident == $index:expr) => {{
                self.questions += 1;
                match $list.iter().find(|one| Some(one.$field) == $index) {
                    Some(one) => reply!(one),
                    None => protocol::write_error(&mut out, number, &PulseError::NoEntity).unwrap(),
                }
            }};
        }
        match command {
            Command::Auth(_) => reply!(&AuthReply {
                version: MAX_VERSION,
                ..AuthReply::default()
            }),
            Command::SetClientName(_) => reply!(&SetClientNameReply { client_id: 1 }),
            Command::Subscribe(_) => protocol::write_ack_message(&mut out, number).unwrap(),
            Command::GetServerInfo => reply!(&ServerInfo {
                sample_spec: SampleSpec::default(),
                default_sink_name: Some(CString::from(self.default_sink.as_c_str())),
                default_source_name: Some(CString::from(self.default_source.as_c_str())),
                ..ServerInfo::default()
            }),
            Command::GetSinkInfoList => reply!(&self.sinks),
            Command::GetSourceInfoList => reply!(&self.sources),
            Command::GetSinkInputInfoList => reply!(&self.playing),
            Command::GetSourceOutputInfoList => reply!(&self.recording),
            Command::GetSinkInfo(one) => one!(self.sinks, index == one.index),
            Command::GetSourceInfo(one) => one!(self.sources, index == one.index),
            Command::GetSinkInputInfo(one) => one!(self.playing, index == Some(*one)),
            Command::GetSourceOutputInfo(one) => one!(self.recording, index == Some(*one)),
            _ => return None,
        }
        Some(out)
    }
}

type Change = Box<dyn FnOnce(&mut State) -> Option<(Facility, u32)> + Send>;

fn done(state: &Shared, change: Change) {
    let mut state = state.lock().unwrap();
    if let Some((facility, index)) = change(&mut state) {
        state.say(facility, Event::Changed, index);
    }
}

async fn listen(listener: UnixListener, state: Shared) {
    let mut connections = JoinSet::new();
    loop {
        let (client, _) = listener.accept().await.unwrap();
        connections.spawn(attend(client, Arc::clone(&state)));
    }
}

async fn attend(client: UnixStream, state: Shared) {
    let (say, mut to_say) = unbounded_channel::<Arc<[u8]>>();
    let say = Arc::new(say);
    let (heard, mut commands) = unbounded_channel();
    {
        let mut state = state.lock().unwrap();
        state.connections += 1;
        state.connected += 1;
    }
    let (from, mut to) = client.into_split();
    let unanswered = Arc::new(Mutex::new(HashSet::new()));
    let reading = read(from, Arc::clone(&state), Arc::clone(&unanswered), heard);
    let writing = async {
        while let Some(bytes) = to_say.recv().await {
            if to.write_all(&bytes).await.is_err() {
                break;
            }
        }
        std::future::pending::<()>().await;
    };
    let answering = async {
        let mut late = JoinSet::new();
        while let Some((number, command)) = commands.recv().await {
            let (answer, slow, after, refuse) = {
                let mut state = state.lock().unwrap();
                if matches!(command, Command::Subscribe(_)) {
                    state.listeners.push(Arc::clone(&say));
                }
                let answer = state.answer(number, &command);
                (answer, state.slow, state.late, state.refuse)
            };
            if let Some(answer) = answer {
                let _ = say.send(answer.into());
                continue;
            }
            tokio::time::sleep(slow).await;
            let change = match refuse {
                Some(why) => Err(why),
                None => state.lock().unwrap().write(&command),
            };
            let mut answer = Vec::new();
            match &change {
                Ok(_) => protocol::write_ack_message(&mut answer, number).unwrap(),
                Err(why) => protocol::write_error(&mut answer, number, why).unwrap(),
            }
            unanswered.lock().unwrap().remove(&number);
            let _ = say.send(answer.into());
            let Ok(change) = change else {
                continue;
            };
            if after.is_zero() {
                done(&state, change);
            } else {
                let state = Arc::clone(&state);
                late.spawn(async move {
                    tokio::time::sleep(after).await;
                    done(&state, change);
                });
            }
        }
        while late.join_next().await.is_some() {}
        std::future::pending::<()>().await;
    };
    tokio::select! {
        () = reading => {}
        () = writing => {}
        () = answering => {}
    }
    state.lock().unwrap().connected -= 1;
}

/// Reads every command as it comes, so what is sent before an answer shows.
async fn read(
    mut from: OwnedReadHalf,
    state: Shared,
    unanswered: Arc<Mutex<HashSet<u32>>>,
    heard: UnboundedSender<(u32, Command)>,
) {
    loop {
        let mut bytes = vec![0; protocol::DESCRIPTOR_SIZE];
        if from.read_exact(&mut bytes).await.is_err() {
            return;
        }
        let header = protocol::read_descriptor(&mut &bytes[..]).unwrap();
        let start = bytes.len();
        bytes.resize(start + usize::try_from(header.length).unwrap(), 0);
        if from.read_exact(&mut bytes[start..]).await.is_err() {
            return;
        }
        let (number, command) =
            protocol::read_command_message(&mut &bytes[..], MAX_VERSION).unwrap();
        let mut state = state.lock().unwrap();
        if state.silent {
            continue;
        }
        if matches!(
            command,
            Command::SetSinkVolume(_) | Command::SetSinkInputVolume(_)
        ) {
            let mut unanswered = unanswered.lock().unwrap();
            unanswered.insert(number);
            state.unanswered = state.unanswered.max(unanswered.len());
        }
        let _ = heard.send((number, command));
    }
}
