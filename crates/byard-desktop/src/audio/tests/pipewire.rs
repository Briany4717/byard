//! A `PipeWire` of the test's own, in a directory that goes with it: no device
//! of this computer, no bus, and nothing of the session.
//!
//! `WirePlumber` chooses the devices programs use, as it does for a person, and
//! only that: its profile here has none of the parts that look for hardware.

use std::fs::File;
use std::io::{Read as _, Write as _};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command as Program, Stdio};
use std::time::{Duration, Instant};

use pulseaudio::protocol::{
    self, AuthParams, ChannelMap, Command, CommandTag, LoadModuleParams, MAX_VERSION,
    PlaybackStreamParams, Prop, Props, RecordStreamParams, SampleFormat, SampleSpec, SinkInfoList,
    TagStructReader,
};

use super::fake::{name, volume};
use crate::paths::tests::Scratch;
use crate::testing::LIMIT;

/// Set where the programs have to be there, so that a test that skips itself is
/// not taken for one that passed.
const REQUIRED: &str = "BYARD_AUDIO_REQUIRE_SERVER";

const PIPEWIRE: &str = r"
context.properties = { support.dbus = false core.daemon = true core.name = pipewire-0 }
context.spa-libs = {
    audio.convert.* = audioconvert/libspa-audioconvert
    support.* = support/libspa-support
}
context.modules = [
    { name = libpipewire-module-protocol-native }
    { name = libpipewire-module-metadata }
    { name = libpipewire-module-spa-node-factory }
    { name = libpipewire-module-client-node }
    { name = libpipewire-module-client-device }
    { name = libpipewire-module-access }
    { name = libpipewire-module-adapter }
    { name = libpipewire-module-link-factory }
    { name = libpipewire-module-session-manager }
]
context.objects = [
    { factory = metadata args = { metadata.name = default } }
    { factory = spa-node-factory args = {
        factory.name = support.node.driver node.name = Dummy-Driver
        node.group = pipewire.dummy priority.driver = 200000
    } }
]
";

const PULSE: &str = r#"
context.properties = { support.dbus = false }
context.spa-libs = {
    audio.convert.* = audioconvert/libspa-audioconvert
    support.* = support/libspa-support
}
context.modules = [
    { name = libpipewire-module-protocol-native }
    { name = libpipewire-module-client-node }
    { name = libpipewire-module-adapter }
    { name = libpipewire-module-metadata }
    { name = libpipewire-module-protocol-pulse args = { } }
]
pulse.cmd = [ { cmd = "load-module" args = "module-always-sink" flags = [ ] } ]
pulse.properties = { server.address = [ "unix:native" ] }
"#;

const MANAGER: &str = "
wireplumber.profiles = {
    byard-test = { inherits = [ policy, mixin.systemwide-session, mixin.stateless ] }
}
";

pub(crate) struct Server {
    /// The last first, which is how they are ended.
    daemons: Vec<Child>,
    pub scratch: Scratch,
}

impl Server {
    /// Starts one, and returns once it listens. Nothing, having said why, where
    /// the programs are missing or too old.
    pub fn start(name: &str) -> Option<Self> {
        let scratch = Scratch::new(name);
        scratch.file("config/pipewire.conf", PIPEWIRE);
        scratch.file("config/pipewire-pulse.conf", PULSE);
        scratch.file("config/wireplumber/wireplumber.conf.d/test.conf", MANAGER);
        for dir in ["run", "state", "data", "cache", "home"] {
            std::fs::create_dir(scratch.0.join(dir)).unwrap();
        }
        let missing = ["pipewire", "wireplumber"]
            .into_iter()
            .find(|program| !has_version(&scratch.0, program));
        if let Some(missing) = missing {
            let why = format!("`{missing}` is not here, or is older than 0.5");
            assert!(std::env::var_os(REQUIRED).is_none(), "{why}");
            eprintln!("skipped: {why}");
            return None;
        }
        let mut server = Self {
            daemons: Vec::new(),
            scratch,
        };
        server.run();
        Some(server)
    }

    /// Runs what is not running.
    pub fn run(&mut self) {
        let dir = &self.scratch.0;
        if self.daemons.is_empty() {
            let mut start = |words: &[&str], socket: &str| {
                let daemon = program(dir, words[0])
                    .args(&words[1..])
                    .stdout(File::create(dir.join(format!("{}.log", words[2]))).unwrap())
                    .spawn();
                self.daemons.insert(0, daemon.unwrap());
                listens(&dir.join(socket));
            };
            start(&["pipewire", "-c", "pipewire.conf"], "run/pipewire-0");
            start(&["wireplumber", "-p", "byard-test"], "run/pipewire-0");
            start(
                &["pipewire", "-c", "pipewire-pulse.conf"],
                "run/pulse/native",
            );
        }
    }

    /// Ends all of it at once, as a crash would.
    pub fn stop(&mut self) {
        for mut daemon in self.daemons.drain(..) {
            let _ = daemon.kill();
            let _ = daemon.wait();
        }
    }

    pub fn socket(&self) -> PathBuf {
        self.scratch.0.join("run/pulse/native")
    }

    /// Another program of the session.
    pub fn program(&self) -> Client {
        Client::connect(&self.socket())
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop();
    }
}

/// `name` with nothing of the session to find.
fn program(dir: &Path, name: &str) -> Program {
    let mut program = Program::new(name);
    let nowhere = "disabled:";
    program
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .env_remove("PIPEWIRE_REMOTE")
        .env_remove("PULSE_SERVER")
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .env("DBUS_SESSION_BUS_ADDRESS", nowhere)
        .env("DBUS_SYSTEM_BUS_ADDRESS", nowhere)
        .env("PIPEWIRE_CONFIG_DIR", dir.join("config"))
        .env("PIPEWIRE_RUNTIME_DIR", dir.join("run"))
        .env("PULSE_RUNTIME_PATH", dir.join("run/pulse"))
        .env("XDG_RUNTIME_DIR", dir.join("run"))
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env("XDG_STATE_HOME", dir.join("state"))
        .env("XDG_DATA_HOME", dir.join("data"))
        .env("XDG_CACHE_HOME", dir.join("cache"))
        .env("HOME", dir.join("home"));
    program
}

/// Whether `name` is here, and new enough to have profiles.
fn has_version(dir: &Path, name: &str) -> bool {
    let Ok(said) = program(dir, name).arg("--version").output() else {
        return false;
    };
    let said = String::from_utf8_lossy(&said.stdout);
    let version = said
        .split_whitespace()
        .find_map(|word| word.split_once('.'))
        .and_then(|(major, rest)| {
            let minor = rest.split('.').next()?;
            Some((major.parse::<u32>().ok()?, minor.parse::<u32>().ok()?))
        });
    version.is_some_and(|version| version >= (0, 5))
}

/// Returns once somebody listens at `socket`.
fn listens(socket: &Path) {
    let since = Instant::now();
    while let Err(why) = UnixStream::connect(socket) {
        assert!(since.elapsed() < LIMIT, "{}: {why}", socket.display());
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A connection of another program, which waits for each answer.
pub(crate) struct Client {
    socket: UnixStream,
    last: u32,
}

impl Client {
    fn connect(socket: &Path) -> Self {
        let socket = UnixStream::connect(socket).unwrap();
        socket.set_read_timeout(Some(LIMIT)).unwrap();
        let mut client = Self { socket, last: 0 };
        client.ask(&Command::Auth(AuthParams {
            version: MAX_VERSION,
            supports_shm: false,
            supports_memfd: false,
            cookie: vec![0; 256],
        }));
        let mut names = Props::new();
        names.set(Prop::ApplicationName, c"Player");
        client.ask(&Command::SetClientName(names));
        client
    }

    /// The whole answer to `command`, which has to be one.
    pub fn ask(&mut self, command: &Command) -> Vec<u8> {
        self.last += 1;
        let mut bytes = Vec::new();
        protocol::write_command_message(&mut bytes, self.last, command, MAX_VERSION).unwrap();
        self.socket.write_all(&bytes).unwrap();
        loop {
            let mut message = vec![0; protocol::DESCRIPTOR_SIZE];
            self.socket.read_exact(&mut message).unwrap();
            let header = protocol::read_descriptor(&mut &message[..]).unwrap();
            let start = message.len();
            message.resize(start + usize::try_from(header.length).unwrap(), 0);
            self.socket.read_exact(&mut message[start..]).unwrap();
            if header.channel != u32::MAX {
                continue;
            }
            let mut body = &message[start..];
            let mut fields = TagStructReader::new(&mut body, MAX_VERSION);
            let (what, number) = (fields.read_u32().unwrap(), fields.read_u32().unwrap());
            if number == self.last {
                assert_eq!(what, CommandTag::Reply as u32, "{command:?}");
                return message;
            }
        }
    }

    /// The first number of the answer to `command`.
    fn number(&mut self, command: &Command) -> u32 {
        let answer = self.ask(command);
        let mut body = &answer[protocol::DESCRIPTOR_SIZE..];
        let mut fields = TagStructReader::new(&mut body, MAX_VERSION);
        (0..3).map(|_| fields.read_u32().unwrap()).last().unwrap()
    }

    /// Plugs in an output, and gives what to pull it out with.
    pub fn plug(&mut self, called: &str, level: f64) -> u32 {
        let words = format!(
            "sink_name={called} sink_properties=device.description={}",
            called.to_uppercase()
        );
        let module = self.number(&Command::LoadModule(LoadModuleParams {
            name: name("module-null-sink"),
            arguments: Some(name(&words)),
        }));
        self.set(called, &[level, level]);
        module
    }

    pub fn pull(&mut self, module: u32) {
        self.ask(&Command::UnloadModule(module));
    }

    /// Sets the channels of an output, as a program of the person's would.
    pub fn set(&mut self, called: &str, channels: &[f64]) {
        self.ask(&Command::SetSinkVolume(protocol::SetDeviceVolumeParams {
            device_index: None,
            device_name: Some(name(called)),
            volume: volume(channels),
        }));
    }

    /// Makes an output the one programs use.
    pub fn choose(&mut self, called: &str) {
        self.ask(&Command::SetDefaultSink(name(called)));
    }

    /// The channels of an output, from 0 to 1.
    pub fn channels(&mut self, called: &str) -> Vec<f64> {
        let answer = self.ask(&Command::GetSinkInfoList);
        let answer = protocol::read_reply_message::<SinkInfoList>(&mut &answer[..], MAX_VERSION);
        let called = name(called);
        let sink = answer.unwrap().1.into_iter().find(|s| s.name == called);
        let share = |level: &protocol::Volume| f64::from(level.as_u32()) / 65_536.0;
        let sink = sink.unwrap();
        sink.cvolume.channels().iter().map(share).collect()
    }

    /// Plays something, for as long as the connection is there.
    pub fn play(&mut self, title: &str, sink: &str) {
        self.ask(&Command::CreatePlaybackStream(PlaybackStreamParams {
            sample_spec: stereo(),
            channel_map: ChannelMap::stereo(),
            sink_name: Some(name(sink)),
            cvolume: Some(volume(&[0.5, 0.5])),
            props: media(title),
            ..PlaybackStreamParams::default()
        }));
    }

    /// Records what `source` gives, for as long.
    pub fn record(&mut self, source: &str) {
        self.ask(&Command::CreateRecordStream(RecordStreamParams {
            sample_spec: stereo(),
            channel_map: ChannelMap::stereo(),
            source_name: Some(name(source)),
            cvolume: Some(volume(&[1.0, 1.0])),
            props: media("Take 1"),
            ..RecordStreamParams::default()
        }));
    }
}

fn stereo() -> SampleSpec {
    SampleSpec {
        format: SampleFormat::S16Le,
        channels: 2,
        sample_rate: 48_000,
    }
}

fn media(title: &str) -> Props {
    let mut props = Props::new();
    props.set(Prop::MediaName, name(title));
    props
}
