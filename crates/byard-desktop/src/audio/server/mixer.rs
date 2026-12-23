//! What the server has, as far as it has said, and what is asked of it.
//!
//! It is told what comes and gives what goes, with the time from outside, so
//! nothing here waits.
//!
//! The server says that something changed and not what it is now, so that is
//! asked. It is asked in rounds: what changed while one was on its way is one
//! question in the next. However fast things change there is one round at a
//! time, and what is shown is what was known when it was whole.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use pulseaudio::protocol::{
    AuthParams, Command, GetSinkInfo, GetSourceInfo, MoveStreamParams, Prop, Props, ProtocolError,
    PulseError, SetDeviceMuteParams, SetDeviceVolumeParams, SetStreamMuteParams,
    SetStreamVolumeParams, SubscriptionEvent, SubscriptionEventFacility, SubscriptionEventType,
    SubscriptionMask,
};
use tokio::time::Instant;

use super::Lost;
use super::things::{Device, Kind, Level, Stream, Target, loudest, share};
use super::wire::{Fields, Message, Outgoing, message};
use super::wish::{PATIENCE, SETTLE, Slot, Wishes};
use crate::audio::{Ask, AudioDevice, AudioStream, Heard, Sound, What};
use crate::{ServiceError, ServiceState, ServiceStatus};

/// The most of each kind that are kept. What there is over it is asked for
/// again when one of them goes.
const MOST: usize = 256;
/// How long the answers to a round may take before the server is taken for
/// lost.
const ROUND: Duration = Duration::from_secs(5);
/// What stands for no device.
const NONE: u32 = u32::MAX;

/// Something the server is asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Question {
    /// To be let in, and to say when something changes. Told apart by nothing:
    /// a server that refuses either is no use.
    Hello(bool),
    /// Which devices programs use.
    Defaults,
    All(Kind),
    One(Target),
}

/// The device programs use of one kind.
#[derive(Default)]
struct Chosen {
    /// What the server calls it.
    name: Vec<u8>,
    /// What is shown.
    shown: Arc<Option<AudioDevice>>,
    /// Until when it stays shown, once it has gone and no other is named.
    until: Option<Instant>,
}

pub(super) struct Mixer {
    outgoing: Outgoing,
    version: u16,
    /// Whether everything has been said once.
    known: bool,
    devices: BTreeMap<Target, Device>,
    streams: BTreeMap<Target, Stream>,
    /// The output, and the input.
    defaults: [Chosen; 2],
    /// Of which kinds there are more than are kept.
    more: [bool; 4],
    /// What to ask in the next round, each once.
    stale: Vec<Question>,
    /// What is asked in this one, by the number of the message.
    round: BTreeMap<u32, Question>,
    since: Instant,
    wishes: Wishes,
    /// Whether something changed that is to be shown when a round is whole, and
    /// whether something did that is to be shown now.
    changed: bool,
    urgent: bool,
    sound: Sound,
}

impl Mixer {
    /// A server that was just reached. The first message has everything there is
    /// to ask, so one answer is all that is waited for.
    pub fn new(now: Instant) -> Result<Self, ProtocolError> {
        let mut mixer = Self {
            outgoing: Outgoing::default(),
            version: 0,
            known: false,
            devices: BTreeMap::new(),
            streams: BTreeMap::new(),
            defaults: <[Chosen; 2]>::default(),
            more: [false; 4],
            stale: vec![Question::Defaults],
            round: BTreeMap::new(),
            since: now,
            wishes: Wishes::default(),
            changed: false,
            urgent: false,
            sound: Sound::default(),
        };
        let hello = Command::Auth(AuthParams {
            version: pulseaudio::protocol::MAX_VERSION,
            supports_shm: false,
            supports_memfd: false,
            // Who this is, the server is told by the system. It wants as many
            // bytes all the same.
            cookie: vec![0; 256],
        });
        let hello = mixer.outgoing.add(&hello)?;
        mixer.round.insert(hello, Question::Hello(true));
        let mut names = Props::new();
        names.set(Prop::ApplicationName, c"Byard");
        mixer.outgoing.add(&Command::SetClientName(names))?;
        let news = SubscriptionMask::SINK
            | SubscriptionMask::SOURCE
            | SubscriptionMask::SINK_INPUT
            | SubscriptionMask::SOURCE_OUTPUT
            | SubscriptionMask::SERVER;
        let news = mixer.outgoing.add(&Command::Subscribe(news))?;
        mixer.round.insert(news, Question::Hello(false));
        mixer.stale.extend(Kind::ALL.map(Question::All));
        mixer.ask_what_is_stale()?;
        Ok(mixer)
    }

    pub const fn is_known(&self) -> bool {
        self.known
    }

    pub fn unsent(&self) -> &[u8] {
        self.outgoing.unsent()
    }

    pub fn sent(&mut self, count: usize) {
        self.outgoing.sent(count);
    }

    /// Takes one message of the server.
    pub fn hear(&mut self, bytes: &[u8], now: Instant) -> Result<(), Lost> {
        match message(bytes, self.version)? {
            Message::Answer(number, fields) => {
                if let Some(question) = self.round.remove(&number) {
                    self.answered(question, fields)?;
                } else {
                    self.wishes.answered(number, |_, _| Ok(()), now);
                }
            }
            Message::Refused(number, why) => {
                if let Some(question) = self.round.remove(&number) {
                    self.refused(question, why)?;
                } else {
                    let (devices, streams) = (&self.devices, &self.streams);
                    let wishes = &mut self.wishes;
                    let was_one = wishes.answered(
                        number,
                        |slot, value| Err(why_not(devices, streams, slot, value, why)),
                        now,
                    );
                    self.urgent |= was_one;
                }
            }
            Message::Changed(event) => self.happened(event),
            Message::Other => {}
        }
        self.known |= self.round.is_empty();
        Ok(())
    }

    fn answered(&mut self, question: Question, mut fields: Fields<'_>) -> Result<(), Lost> {
        self.changed = true;
        match question {
            Question::Hello(true) => self.version = fields.agreed()?,
            Question::Hello(false) => {}
            Question::Defaults => {
                let names = fields.defaults()?;
                for (default, name) in self.defaults.iter_mut().zip(names) {
                    default.name.clear();
                    default.name.extend(name.unwrap_or_default());
                }
                for kind in [Kind::Output, Kind::Input] {
                    if let Some(index) = self.named(kind) {
                        self.wishes.heard(Slot::Default(kind), index);
                    }
                }
            }
            Question::All(kind) => {
                let mut there = Vec::new();
                while !fields.is_empty() {
                    there.push(self.read(kind, &mut fields)?);
                }
                let known = self.of_kind(kind);
                for index in known.into_iter().filter(|index| !there.contains(index)) {
                    self.remove((kind, index));
                }
            }
            Question::One((kind, _)) => {
                self.read(kind, &mut fields)?;
            }
        }
        Ok(())
    }

    fn refused(&mut self, question: Question, why: PulseError) -> Result<(), Lost> {
        match (question, why) {
            // It went between the news of it and the question.
            (Question::One(target), PulseError::NoEntity) => {
                self.remove(target);
                Ok(())
            }
            (_, PulseError::AccessDenied | PulseError::AuthKey) => Err(Lost::Denied(
                "the audio server does not let this program in".into(),
            )),
            _ => Err(Lost::Ended(format!("the audio server refuses: {why}"))),
        }
    }

    /// Something changed. What it is now is asked in the next round.
    fn happened(&mut self, event: SubscriptionEvent) {
        let kind = match event.event_facility {
            SubscriptionEventFacility::Sink => Kind::Output,
            SubscriptionEventFacility::Source => Kind::Input,
            SubscriptionEventFacility::SinkInput => Kind::Playing,
            SubscriptionEventFacility::SourceOutput => Kind::Recording,
            SubscriptionEventFacility::Server => {
                self.ask_again(Question::Defaults);
                return;
            }
            _ => return,
        };
        let Some(index) = event.index else {
            return;
        };
        if event.event_type == SubscriptionEventType::Removed {
            self.stale
                .retain(|stale| *stale != Question::One((kind, index)));
            self.remove((kind, index));
            if std::mem::take(&mut self.more[kind as usize]) {
                self.ask_again(Question::All(kind));
            }
        } else {
            self.ask_again(Question::One((kind, index)));
        }
    }

    fn ask_again(&mut self, question: Question) {
        if !self.stale.contains(&question) {
            self.stale.push(question);
        }
    }

    /// The numbers there are of `kind`.
    fn of_kind(&self, kind: Kind) -> Vec<u32> {
        let all = (kind, 0)..=(kind, u32::MAX);
        if kind.is_device() {
            self.devices.range(all).map(|((_, n), _)| *n).collect()
        } else {
            self.streams.range(all).map(|((_, n), _)| *n).collect()
        }
    }

    /// Reads one thing in place of what was known of it, and gives its number.
    fn read(&mut self, kind: Kind, fields: &mut Fields<'_>) -> Result<u32, Lost> {
        let full = |there: usize, known: bool| !known && there >= MOST;
        if kind.is_device() {
            let (index, mut device) = fields.device(kind)?;
            let target = (kind, index);
            let known = self.devices.remove(&target);
            if full(self.of_kind(kind).len(), known.is_some()) {
                self.more[kind as usize] = true;
                return Ok(index);
            }
            if let Some(known) = known {
                device.level.after(known.level);
            }
            self.heard_level(target, &device.level);
            self.devices.insert(target, device);
            return Ok(index);
        }
        let (index, mut stream) = fields.stream(kind)?;
        let target = (kind, index);
        let known = self.streams.remove(&target);
        if full(self.of_kind(kind).len(), known.is_some()) {
            self.more[kind as usize] = true;
            return Ok(index);
        }
        if let Some(known) = known {
            stream.level.after(known.level);
        }
        self.heard_level(target, &stream.level);
        // Between two devices it has none for a moment.
        if let Some(device) = stream.device {
            self.wishes.heard(Slot::Route(target), device);
        }
        self.streams.insert(target, stream);
        Ok(index)
    }

    fn heard_level(&mut self, target: Target, level: &Level) {
        self.wishes.heard(Slot::Volume(target), level.loudest);
        self.wishes.heard(Slot::Muted(target), level.muted.into());
    }

    fn remove(&mut self, target: Target) {
        let device = self.devices.remove(&target).map(|device| device.id);
        let stream = self.streams.remove(&target).map(|stream| stream.id);
        if let Some(id) = device.or(stream) {
            self.wishes.gone(target, &id);
            self.changed = true;
        }
    }

    /// Does what a call asks, or says why not.
    pub fn take(&mut self, ask: Ask, now: Instant) {
        // The call it came from has ended already.
        if now.duration_since(ask.at) >= PATIENCE {
            return;
        }
        match self.wanted(&ask.id, &ask.what) {
            Ok((slot, value, known)) => {
                self.wishes.ask(slot, value, known, ask.answer, now);
                self.urgent = true;
            }
            Err(e) => {
                let _ = ask.answer.send(Err(e));
            }
        }
    }

    /// What is to be set, to what, and what it is as far as the server said.
    fn wanted(&self, id: &str, what: &What) -> Result<(Slot, u32, u32), ServiceError> {
        let target = self.find(id)?;
        let (kind, index) = target;
        let known = self.level(target).map_or(0, |level| level.loudest);
        let is_device = || {
            if kind.is_device() {
                Ok(())
            } else {
                Err(ServiceError::refused(format!("`{id}` is not a device")))
            }
        };
        Ok(match what {
            What::Volume(volume) | What::Step(volume) if volume.is_nan() => {
                return Err(ServiceError::refused("a volume is a number"));
            }
            What::Volume(volume) => (Slot::Volume(target), loudest(*volume), known),
            What::Step(by) => {
                let slot = Slot::Volume(target);
                let from = share(self.wishes.shown(slot).unwrap_or(known));
                (slot, loudest(from + by), known)
            }
            What::Muted(muted) => {
                let known = self.level(target).is_some_and(|level| level.muted);
                (Slot::Muted(target), (*muted).into(), known.into())
            }
            What::Default => {
                is_device()?;
                let known = self.named(kind).unwrap_or(NONE);
                (Slot::Default(kind), index, known)
            }
            What::Route(device) => {
                let to = self.find(device)?;
                let known = self.streams.get(&target).and_then(|one| one.device);
                (
                    Slot::Route(target),
                    self.end_of(id, target, device, to)?,
                    known.unwrap_or(NONE),
                )
            }
        })
    }

    /// The device a stream has to use for `to`: that one, or for a program that
    /// records an output, the input that repeats it.
    fn end_of(
        &self,
        id: &str,
        stream: Target,
        device: &str,
        to: Target,
    ) -> Result<u32, ServiceError> {
        let wrong = |what: &str| Err(ServiceError::refused(what));
        match (stream.0, to.0) {
            (Kind::Output | Kind::Input, _) => {
                wrong(&format!("`{id}` is not something that plays or records"))
            }
            (Kind::Playing, Kind::Output) | (Kind::Recording, Kind::Input) => Ok(to.1),
            (Kind::Recording, Kind::Output) => self
                .devices
                .iter()
                .find(|((kind, _), input)| *kind == Kind::Input && input.repeats == Some(to.1))
                .map(|((_, index), _)| *index)
                .ok_or_else(|| {
                    ServiceError::refused(format!("what `{device}` plays cannot be recorded"))
                }),
            _ => wrong(&format!("`{id}` cannot be moved to `{device}`")),
        }
    }

    fn find(&self, id: &str) -> Result<Target, ServiceError> {
        let device = |(target, device): (&Target, &Device)| {
            (device.id == id && device.is_real()).then_some(*target)
        };
        let stream = |(target, stream): (&Target, &Stream)| (stream.id == id).then_some(*target);
        self.devices
            .iter()
            .find_map(device)
            .or_else(|| self.streams.iter().find_map(stream))
            .ok_or_else(|| ServiceError::Gone { id: id.into() })
    }

    fn level(&self, target: Target) -> Option<&Level> {
        level(&self.devices, &self.streams, target)
    }

    /// The device of `kind` the server says programs use.
    fn named(&self, kind: Kind) -> Option<u32> {
        let name = &self.defaults[kind as usize].name;
        self.devices
            .range((kind, 0)..=(kind, u32::MAX))
            .find(|(_, device)| device.name.as_bytes() == name && device.is_real())
            .map(|((_, index), _)| *index)
    }

    /// Writes what is to be asked and what is to be done.
    pub fn speak(&mut self, now: Instant) -> Result<(), ProtocolError> {
        if self.round.is_empty() && !self.stale.is_empty() {
            self.since = now;
            self.ask_what_is_stale()?;
        }
        let (devices, streams) = (&self.devices, &self.streams);
        let outgoing = &mut self.outgoing;
        self.wishes.send(now, |slot, value| {
            outgoing.add(&order(devices, streams, slot, value))
        })
    }

    fn ask_what_is_stale(&mut self) -> Result<(), ProtocolError> {
        for question in self.stale.drain(..) {
            let command = match question {
                Question::Hello(_) => continue,
                Question::Defaults => Command::GetServerInfo,
                Question::All(Kind::Output) => Command::GetSinkInfoList,
                Question::All(Kind::Input) => Command::GetSourceInfoList,
                Question::All(Kind::Playing) => Command::GetSinkInputInfoList,
                Question::All(Kind::Recording) => Command::GetSourceOutputInfoList,
                Question::One((Kind::Output, index)) => Command::GetSinkInfo(GetSinkInfo {
                    index: Some(index),
                    name: None,
                }),
                Question::One((Kind::Input, index)) => Command::GetSourceInfo(GetSourceInfo {
                    index: Some(index),
                    name: None,
                }),
                Question::One((Kind::Playing, index)) => Command::GetSinkInputInfo(index),
                Question::One((Kind::Recording, index)) => Command::GetSourceOutputInfo(index),
            };
            self.round.insert(self.outgoing.add(&command)?, question);
        }
        Ok(())
    }

    /// When something is over if nothing comes before it.
    pub fn next(&self) -> Option<Instant> {
        let round = (self.known && !self.round.is_empty()).then(|| self.since + ROUND);
        let defaults = self.defaults.iter().map(|default| default.until);
        defaults.chain([round, self.wishes.next()]).flatten().min()
    }

    /// Ends what has had its time.
    pub fn expire(&mut self, now: Instant) -> Result<(), Lost> {
        if self.known && !self.round.is_empty() && self.since + ROUND <= now {
            return Err(Lost::Ended(super::SILENT.into()));
        }
        self.urgent |= self.wishes.expire(now);
        self.urgent |= self
            .defaults
            .iter()
            .any(|default| default.until.is_some_and(|until| until <= now));
        Ok(())
    }

    /// What the streams show, when it is another thing than before.
    pub fn heard(&mut self, now: Instant) -> Option<Heard> {
        let whole = self.changed && self.round.is_empty();
        if !self.known || !(whole || self.urgent) {
            return None;
        }
        // What came of a round that is not whole is shown when it is.
        self.changed &= !whole;
        self.urgent = false;
        self.show(now);
        Some(Heard {
            status: Arc::new(ServiceStatus::plain(ServiceState::Ready)),
            now: Some(Sound {
                output: Arc::clone(&self.sound.output),
                input: Arc::clone(&self.sound.input),
                outputs: Arc::clone(&self.sound.outputs),
                inputs: Arc::clone(&self.sound.inputs),
                playing: Arc::clone(&self.sound.playing),
                recording: Arc::clone(&self.sound.recording),
            }),
        })
    }

    fn show(&mut self, now: Instant) {
        let kinds = [Kind::Output, Kind::Input];
        let chosen = kinds.map(|kind| {
            let default = self.default_of(kind);
            self.shown_device((kind, default?), default)
        });
        for (default, device) in self.defaults.iter_mut().zip(chosen) {
            default.show(device, now);
        }
        let [outputs, inputs] = kinds.map(|kind| self.shown_devices(kind));
        keep(&mut self.sound.outputs, outputs);
        keep(&mut self.sound.inputs, inputs);
        let playing = self.shown_streams(Kind::Playing);
        keep(&mut self.sound.playing, playing);
        let recording = self.shown_streams(Kind::Recording);
        keep(&mut self.sound.recording, recording);
        self.sound.output = Arc::clone(&self.defaults[0].shown);
        self.sound.input = Arc::clone(&self.defaults[1].shown);
    }

    /// The device of `kind` that is shown as the one programs use.
    fn default_of(&self, kind: Kind) -> Option<u32> {
        let wanted = self.wishes.shown(Slot::Default(kind));
        wanted.or_else(|| self.named(kind))
    }

    fn shown_devices(&self, kind: Kind) -> Vec<AudioDevice> {
        let default = self.default_of(kind);
        let all = self.devices.range((kind, 0)..=(kind, u32::MAX));
        all.filter_map(|(target, _)| self.shown_device(*target, default))
            .collect()
    }

    fn shown_device(&self, target: Target, default: Option<u32>) -> Option<AudioDevice> {
        let device = self.devices.get(&target)?;
        if !device.is_real() {
            return None;
        }
        let (volume, muted) = self.shown_level(target, &device.level);
        Some(AudioDevice {
            id: String::from(&*device.id),
            name: String::from(&*device.label),
            kind: device.kind.into(),
            volume,
            muted,
            default: default == Some(target.1),
        })
    }

    fn shown_streams(&self, kind: Kind) -> Vec<AudioStream> {
        self.streams
            .range((kind, 0)..=(kind, u32::MAX))
            .filter(|(_, stream)| !stream.meter)
            .map(|(target, stream)| {
                let (volume, muted) = self.shown_level(*target, &stream.level);
                let device = self.wishes.shown(Slot::Route(*target)).or(stream.device);
                AudioStream {
                    id: String::from(&*stream.id),
                    app: String::from(&*stream.app),
                    title: String::from(&*stream.title),
                    icon: String::from(&*stream.icon),
                    volume,
                    muted,
                    paused: stream.paused,
                    device: device
                        .and_then(|index| self.device_of(kind, index))
                        .map_or_else(String::new, |device| String::from(&*device.id)),
                }
            })
            .collect()
    }

    fn shown_level(&self, target: Target, level: &Level) -> (f64, bool) {
        let volume = self.wishes.shown(Slot::Volume(target));
        let muted = self.wishes.shown(Slot::Muted(target));
        (
            share(volume.unwrap_or(level.loudest)),
            muted.map_or(level.muted, |muted| muted != 0),
        )
    }

    /// The device a stream of `kind` uses, as a person has it: what records the
    /// input that repeats an output, records that output.
    fn device_of(&self, kind: Kind, index: u32) -> Option<&Device> {
        let device = self.devices.get(&(kind.device(), index))?;
        let real = match device.repeats {
            Some(output) => self.devices.get(&(Kind::Output, output))?,
            None => device,
        };
        real.is_real().then_some(real)
    }
}

impl Chosen {
    /// Shows `device`. When there is none any more the one that went stays for
    /// a moment: the server takes one to choose another, and a slider that goes
    /// and comes back is worse than one that is late.
    fn show(&mut self, device: Option<AudioDevice>, now: Instant) {
        if device.is_none() && self.shown.is_some() {
            let until = *self.until.get_or_insert(now + SETTLE);
            if now < until {
                return;
            }
        }
        self.until = None;
        if *self.shown != device {
            self.shown = Arc::new(device);
        }
    }
}

/// Puts `new` in place of `old` when it is another.
fn keep<T: PartialEq>(old: &mut Arc<[T]>, new: Vec<T>) {
    if **old != *new {
        *old = new.into();
    }
}

type Devices = BTreeMap<Target, Device>;
type Streams = BTreeMap<Target, Stream>;

fn level<'a>(devices: &'a Devices, streams: &'a Streams, target: Target) -> Option<&'a Level> {
    let device = devices.get(&target).map(|device| &device.level);
    device.or_else(|| streams.get(&target).map(|stream| &stream.level))
}

/// What the server is told for `slot` to be `value`.
fn order(devices: &Devices, streams: &Streams, slot: Slot, value: u32) -> Command {
    let volume = |target| {
        level(devices, streams, target)
            .map(|level| level.volume(value))
            .unwrap_or_default()
    };
    let mute = value != 0;
    match slot {
        Slot::Volume((kind @ (Kind::Output | Kind::Input), index)) => {
            let volume = SetDeviceVolumeParams {
                device_index: Some(index),
                device_name: None,
                volume: volume((kind, index)),
            };
            match kind {
                Kind::Output => Command::SetSinkVolume(volume),
                _ => Command::SetSourceVolume(volume),
            }
        }
        Slot::Volume((kind, index)) => {
            let volume = SetStreamVolumeParams {
                index,
                volume: volume((kind, index)),
            };
            match kind {
                Kind::Playing => Command::SetSinkInputVolume(volume),
                _ => Command::SetSourceOutputVolume(volume),
            }
        }
        Slot::Muted((kind @ (Kind::Output | Kind::Input), index)) => {
            let mute = SetDeviceMuteParams {
                device_index: Some(index),
                device_name: None,
                mute,
            };
            match kind {
                Kind::Output => Command::SetSinkMute(mute),
                _ => Command::SetSourceMute(mute),
            }
        }
        Slot::Muted((Kind::Playing, index)) => {
            Command::SetSinkInputMute(SetStreamMuteParams { index, mute })
        }
        Slot::Muted((_, index)) => {
            Command::SetSourceOutputMute(SetStreamMuteParams { index, mute })
        }
        Slot::Route((kind, index)) => {
            let to = MoveStreamParams {
                index: Some(index),
                device_index: Some(value),
                device_name: None,
            };
            match kind {
                Kind::Playing => Command::MoveSinkInput(to),
                _ => Command::MoveSourceOutput(to),
            }
        }
        Slot::Default(kind) => {
            let device = devices.get(&(kind, value));
            let name = device.map(|device| device.name.as_c_str().into());
            match kind {
                Kind::Output => Command::SetDefaultSink(name.unwrap_or_default()),
                _ => Command::SetDefaultSource(name.unwrap_or_default()),
            }
        }
    }
}

/// The error of a write the server refused.
fn why_not(
    devices: &Devices,
    streams: &Streams,
    slot: Slot,
    value: u32,
    why: PulseError,
) -> ServiceError {
    let id = |target: Target| {
        let device = devices.get(&target).map(|device| &device.id);
        device.or_else(|| streams.get(&target).map(|stream| &stream.id))
    };
    let target = match slot {
        Slot::Volume(target) | Slot::Muted(target) | Slot::Route(target) => target,
        Slot::Default(kind) => (kind, value),
    };
    match why {
        PulseError::NoEntity => ServiceError::Gone {
            id: id(target).map_or_else(String::new, |id| String::from(&**id)),
        },
        PulseError::AccessDenied => {
            ServiceError::denied("the audio server does not let this program change it")
        }
        why => ServiceError::refused(format!("the audio server refuses: {why}")),
    }
}
