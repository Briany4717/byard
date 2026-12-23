use std::fs;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use byard_core::bridge::HostValue;
use byard_dbus::testing::PrivateBus;
use byard_dbus::{
    Answer, Ask, Connection, Fault, Message, OwnedName, Ownership, Request, Served, Value,
};

use crate::dbus::{Bus, PROPERTIES};
use crate::media::Media;
use crate::media::parse::{IFACE_PLAYER, IFACE_ROOT, PATH, PLAYERCTLD};
use crate::testing::{call, field, kind, open, text};

const ALPHA: &str = "org.mpris.MediaPlayer2.alpha";
const BETA: &str = "org.mpris.MediaPlayer2.beta";

const ROOT_XML: &str =
    r#"<interface name="org.mpris.MediaPlayer2"><method name="Raise"/></interface>"#;
const PLAYER_XML: &str = r#"<interface name="org.mpris.MediaPlayer2.Player"><method name="PlayPause"/><method name="Next"/><method name="Previous"/><method name="Seek"><arg name="Offset" type="x" direction="in"/></method><method name="SetPosition"><arg name="TrackId" type="o" direction="in"/><arg name="Position" type="x" direction="in"/></method><signal name="Seeked"><arg name="Position" type="x"/></signal></interface>"#;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

struct FakePlayerState {
    identity: String,
    playback: &'static str,
    title: String,
    artist: String,
    art_url: String,
    length_us: i64,
    position_us: i64,
    rate: f64,
    track_id: Option<String>,
    position_gets: usize,
    calls: Vec<String>,
    deny_methods: bool,
}

impl FakePlayerState {
    fn new(identity: &str) -> Self {
        Self {
            identity: String::from(identity),
            playback: "Stopped",
            title: String::from("Track"),
            artist: String::from("Artist"),
            art_url: String::new(),
            length_us: 60_000_000,
            position_us: 0,
            rate: 1.0,
            track_id: Some(String::from("/org/example/track/1")),
            position_gets: 0,
            calls: Vec::new(),
            deny_methods: false,
        }
    }

    fn metadata(&self) -> Value {
        let mut fields = vec![
            ("xesam:title", Value::from(self.title.as_str())),
            ("xesam:artist", Value::texts([self.artist.as_str()])),
            ("mpris:length", Value::Int64(self.length_us)),
            ("mpris:artUrl", Value::from(self.art_url.as_str())),
        ];
        if let Some(tid) = &self.track_id {
            fields.push(("mpris:trackid", Value::Path(String::from(tid.as_str()))));
        }
        Value::record(fields)
    }

    fn root_props(&self) -> Value {
        Value::record([
            ("Identity", Value::from(self.identity.as_str())),
            ("DesktopEntry", Value::from("fake-player.desktop")),
            ("CanRaise", Value::Bool(true)),
        ])
    }

    fn player_props(&self) -> Value {
        Value::record([
            ("PlaybackStatus", Value::from(self.playback)),
            ("Metadata", self.metadata()),
            ("Volume", Value::Double(0.8)),
            ("Rate", Value::Double(self.rate)),
            ("CanSeek", Value::Bool(true)),
            ("CanGoNext", Value::Bool(true)),
            ("CanGoPrevious", Value::Bool(true)),
        ])
    }
}

struct FakePlayer {
    conn: Arc<Connection>,
    state: Arc<Mutex<FakePlayerState>>,
    _root: Served,
    _player: Served,
    _name: OwnedName,
}

impl FakePlayer {
    async fn start(address: &str, bus_name: &str, initial: FakePlayerState) -> Self {
        let conn = Connection::open(address).await.unwrap();
        let state = Arc::new(Mutex::new(initial));

        let root_state = Arc::clone(&state);
        let root = conn
            .serve(PATH, IFACE_ROOT, ROOT_XML, move |req| {
                handle_root(&root_state, &req)
            })
            .unwrap();

        let player_state = Arc::clone(&state);
        let player = conn
            .serve(PATH, IFACE_PLAYER, PLAYER_XML, move |req| {
                handle_player(&player_state, req)
            })
            .unwrap();

        let mut owned = conn.own_now(bus_name).unwrap();
        assert_eq!(owned.next().await.unwrap(), Ownership::Owned);

        Self {
            conn,
            state,
            _root: root,
            _player: player,
            _name: owned,
        }
    }

    fn set_playback(&self, status: &'static str) {
        lock(&self.state).playback = status;
        self.emit_player_props(Value::record([("PlaybackStatus", Value::from(status))]));
    }

    fn set_art_url(&self, art_url: &str) {
        let meta = {
            let mut st = lock(&self.state);
            st.art_url = String::from(art_url);
            st.metadata()
        };
        self.emit_player_props(Value::record([("Metadata", meta)]));
    }

    fn emit_seeked(&self, pos_us: i64) {
        lock(&self.state).position_us = pos_us;
        self.conn
            .send(Message::signal(PATH, IFACE_PLAYER, "Seeked").arg(Value::Int64(pos_us)))
            .unwrap();
    }

    fn emit_player_props(&self, changed: Value) {
        self.conn
            .send(
                Message::signal(PATH, PROPERTIES, "PropertiesChanged")
                    .arg(IFACE_PLAYER)
                    .arg(changed)
                    .arg(Value::texts(std::iter::empty::<&str>())),
            )
            .unwrap();
    }

    fn position_gets(&self) -> usize {
        lock(&self.state).position_gets
    }

    fn take_calls(&self) -> Vec<String> {
        std::mem::take(&mut lock(&self.state).calls)
    }
}

fn handle_root(state: &Mutex<FakePlayerState>, req: &Request<'_>) -> Answer {
    match req.ask {
        Ask::Get("Identity") => Ok(vec![Value::from(lock(state).identity.as_str())]),
        Ask::Get("DesktopEntry") => Ok(vec![Value::from("fake-player.desktop")]),
        Ask::Get("CanRaise") => Ok(vec![Value::Bool(true)]),
        Ask::GetAll => Ok(vec![lock(state).root_props()]),
        Ask::Method("Raise", _) => {
            let mut st = lock(state);
            if st.deny_methods {
                return Err(Fault::new(
                    "org.freedesktop.DBus.Error.AccessDenied",
                    "not allowed",
                ));
            }
            st.calls.push(String::from("Raise"));
            Ok(Vec::new())
        }
        _ => Err(Fault::unknown()),
    }
}

fn handle_player(state: &Mutex<FakePlayerState>, req: Request<'_>) -> Answer {
    match req.ask {
        Ask::Get("Position") => {
            let mut st = lock(state);
            st.position_gets = st.position_gets.saturating_add(1);
            Ok(vec![Value::Int64(st.position_us)])
        }
        Ask::Get("PlaybackStatus") => Ok(vec![Value::from(lock(state).playback)]),
        Ask::Get("Metadata") => Ok(vec![lock(state).metadata()]),
        Ask::Get("Volume") => Ok(vec![Value::Double(0.8)]),
        Ask::Get("Rate") => Ok(vec![Value::Double(lock(state).rate)]),
        Ask::Get("CanSeek" | "CanGoNext" | "CanGoPrevious") => Ok(vec![Value::Bool(true)]),
        Ask::GetAll => Ok(vec![lock(state).player_props()]),
        Ask::Method(name @ ("PlayPause" | "Next" | "Previous"), _) => {
            let mut st = lock(state);
            if st.deny_methods {
                return Err(Fault::new(
                    "org.freedesktop.DBus.Error.AccessDenied",
                    "not allowed",
                ));
            }
            st.calls.push(String::from(name));
            Ok(Vec::new())
        }
        Ask::Method("SetPosition", args) => {
            let mut st = lock(state);
            if st.deny_methods {
                return Err(Fault::new(
                    "org.freedesktop.DBus.Error.AccessDenied",
                    "not allowed",
                ));
            }
            let path = args.first().and_then(Value::as_str).unwrap_or("");
            let pos = args.get(1).and_then(Value::as_int).unwrap_or(0);
            st.position_us = pos;
            st.calls.push(format!("SetPosition:{path}:{pos}"));
            Ok(Vec::new())
        }
        Ask::Method("Seek", args) => {
            let mut st = lock(state);
            if st.deny_methods {
                return Err(Fault::new(
                    "org.freedesktop.DBus.Error.AccessDenied",
                    "not allowed",
                ));
            }
            let offset = args.first().and_then(Value::as_int).unwrap_or(0);
            st.position_us = st.position_us.saturating_add(offset);
            st.calls.push(format!("Seek:{offset}"));
            Ok(Vec::new())
        }
        _ => Err(Fault::unknown()),
    }
}

fn state_is(expected: &str) -> impl Fn(&HostValue) -> bool + '_ {
    move |v| field(v, "state") == &HostValue::Str(String::from(expected))
}

fn list_ids(value: &HostValue) -> Vec<&str> {
    let HostValue::List(items) = value else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| match field(item, "id") {
            HostValue::Str(s) => Some(s.as_str()),
            _ => None,
        })
        .collect()
}

fn player_id(value: &HostValue) -> Option<&str> {
    match field(value, "id") {
        HostValue::Str(s) => Some(s.as_str()),
        _ => None,
    }
}

#[tokio::test]
async fn players_appear_switch_current_disappear_and_ignore_playerctld() {
    let Some(bus) = PrivateBus::start() else {
        return;
    };
    let addr = bus.address();

    let alpha = FakePlayer::start(&addr, ALPHA, FakePlayerState::new("Alpha")).await;
    let beta = FakePlayer::start(&addr, BETA, FakePlayerState::new("Beta")).await;
    let _proxy = FakePlayer::start(&addr, PLAYERCTLD, FakePlayerState::new("playerctld")).await;

    let media = Media::with_bus(Bus::at(addr.as_str()), false);
    let mut status = open(&media, "status", vec![]);
    let mut players = open(&media, "players", vec![]);
    let mut current = open(&media, "player", vec![]);

    status.until(state_is("ready")).await;
    let initial = players.until(|v| list_ids(v).len() == 2).await;
    let ids = list_ids(&initial);
    assert!(ids.contains(&ALPHA));
    assert!(ids.contains(&BETA));
    assert!(!ids.contains(&PLAYERCTLD));

    // Start alpha playing -> alpha becomes current.
    alpha.set_playback("Playing");
    current
        .until(|v| {
            player_id(v) == Some(ALPHA)
                && field(v, "playback") == &HostValue::Str(String::from("playing"))
        })
        .await;

    // Start beta playing -> beta becomes current (started playing last).
    beta.set_playback("Playing");
    current
        .until(|v| {
            player_id(v) == Some(BETA)
                && field(v, "playback") == &HostValue::Str(String::from("playing"))
        })
        .await;

    // Pause beta while alpha is still playing -> playing alpha becomes current.
    beta.set_playback("Paused");
    current
        .until(|v| {
            player_id(v) == Some(ALPHA)
                && field(v, "playback") == &HostValue::Str(String::from("playing"))
        })
        .await;

    // Pause alpha too -> none playing; beta started playing most recently so it becomes current.
    alpha.set_playback("Paused");
    current
        .until(|v| {
            player_id(v) == Some(BETA)
                && field(v, "playback") == &HostValue::Str(String::from("paused"))
        })
        .await;

    // Drop beta -> alpha (which played before) becomes current.
    drop(beta);
    current.until(|v| player_id(v) == Some(ALPHA)).await;
    players.until(|v| list_ids(v) == vec![ALPHA]).await;

    // Re-register beta -> appears again.
    let _beta = FakePlayer::start(&addr, BETA, FakePlayerState::new("Beta")).await;
    players.until(|v| list_ids(v).len() == 2).await;
}

#[tokio::test]
async fn position_tracks_locally_handles_seeked_and_stops_on_pause() {
    let Some(bus) = PrivateBus::start() else {
        return;
    };
    let addr = bus.address();

    let mut st = FakePlayerState::new("Alpha");
    st.playback = "Playing";
    st.position_us = 10_000_000;
    st.length_us = 60_000_000;
    st.rate = 1.0;
    let alpha = FakePlayer::start(&addr, ALPHA, st).await;

    let media = Media::with_bus(Bus::at(addr.as_str()), false);
    let mut pos = open(&media, "position", vec![text(ALPHA)]);

    pos.until(|v| *v == HostValue::Int(10_000)).await;
    let gets_initial = alpha.position_gets();
    assert_eq!(gets_initial, 1);

    // Advances to 11s locally with zero extra D-Bus Position reads.
    pos.until(|v| *v == HostValue::Int(11_000)).await;
    assert_eq!(alpha.position_gets(), 1);

    // Seeked signal updates position without querying Position.
    alpha.emit_seeked(35_000_000);
    pos.until(|v| *v == HostValue::Int(35_000)).await;
    assert_eq!(alpha.position_gets(), 1);

    // Pausing triggers one Position re-query (advance player position first so
    // the new reading produces a distinct stream item).
    lock(&alpha.state).position_us = 36_000_000;
    alpha.set_playback("Paused");
    pos.until(|v| *v == HostValue::Int(36_000)).await;
    assert_eq!(alpha.position_gets(), 2);
}

#[tokio::test]
async fn controls_seek_variants_and_error_mapping() {
    let Some(bus) = PrivateBus::start() else {
        return;
    };
    let addr = bus.address();

    let alpha = FakePlayer::start(&addr, ALPHA, FakePlayerState::new("Alpha")).await;
    let media = Media::with_bus(Bus::at(addr.as_str()), false);

    // Ensure watcher sees alpha and caches track_id.
    let mut players = open(&media, "players", vec![]);
    players.until(|v| list_ids(v) == vec![ALPHA]).await;

    assert!(call(&media, "toggle", vec![text(ALPHA)]).await.is_ok());
    assert!(call(&media, "next", vec![text(ALPHA)]).await.is_ok());
    assert!(call(&media, "previous", vec![text(ALPHA)]).await.is_ok());
    assert!(call(&media, "raise", vec![text(ALPHA)]).await.is_ok());
    assert!(
        call(&media, "seek", vec![text(ALPHA), HostValue::Int(12_000)])
            .await
            .is_ok()
    );
    assert_eq!(
        alpha.take_calls(),
        vec![
            "PlayPause",
            "Next",
            "Previous",
            "Raise",
            "SetPosition:/org/example/track/1:12000000",
        ]
    );

    // Player without mpris:trackid falls back to relative Seek.
    let mut no_track = FakePlayerState::new("Beta");
    no_track.track_id = None;
    no_track.position_us = 5_000_000;
    let beta = FakePlayer::start(&addr, BETA, no_track).await;
    players.until(|v| list_ids(v).len() == 2).await;

    assert!(
        call(&media, "seek", vec![text(BETA), HostValue::Int(15_000)])
            .await
            .is_ok()
    );
    assert_eq!(beta.take_calls(), vec!["Seek:10000000"]);

    // Non-existent valid MPRIS name and invalid name return `gone`.
    let err = call(
        &media,
        "toggle",
        vec![text("org.mpris.MediaPlayer2.nobody")],
    )
    .await
    .unwrap_err();
    assert_eq!(kind(&err), "gone");
    let err = call(&media, "toggle", vec![text("org.example.NotMpris")])
        .await
        .unwrap_err();
    assert_eq!(kind(&err), "gone");

    // AccessDenied maps to `denied`.
    lock(&alpha.state).deny_methods = true;
    let err = call(&media, "toggle", vec![text(ALPHA)]).await.unwrap_err();
    assert_eq!(kind(&err), "denied");
}

#[tokio::test]
async fn cover_art_local_file_and_remote_disabled() {
    let Some(bus) = PrivateBus::start() else {
        return;
    };
    let addr = bus.address();

    let dir = super::TempDir::new("dbus-art");
    let img = dir.path().join("cover.png");
    fs::write(&img, super::PNG_1X1).unwrap();
    let canonical = fs::canonicalize(&img).unwrap();
    let expected = canonical.to_str().unwrap();

    let mut st = FakePlayerState::new("Alpha");
    st.art_url = super::file_url(&img);
    let alpha = FakePlayer::start(&addr, ALPHA, st).await;

    let media = Media::with_bus(Bus::at(addr.as_str()), false);
    let mut current = open(&media, "player", vec![]);

    current
        .until(|v| field(v, "art") == &HostValue::Str(String::from(expected)))
        .await;

    // Remote URL with remote_art = false resolves to None (HostValue::Unit).
    alpha.set_art_url("https://example.com/art.png");
    current
        .until(|v| player_id(v) == Some(ALPHA) && field(v, "art") == &HostValue::Unit)
        .await;
}

#[tokio::test]
async fn one_source_shared_across_ten_readers() {
    let Some(bus) = PrivateBus::start() else {
        return;
    };
    let addr = bus.address();
    let _alpha = FakePlayer::start(&addr, ALPHA, FakePlayerState::new("Alpha")).await;

    let media = Media::with_bus(Bus::at(addr.as_str()), false);
    let mut readers: Vec<_> = (0..10).map(|_| open(&media, "players", vec![])).collect();
    for reader in &mut readers {
        reader.until(|v| list_ids(v) == vec![ALPHA]).await;
    }
    assert_eq!(media.snapshot_sources_running(), 1);

    let mut pos_readers: Vec<_> = (0..10)
        .map(|_| open(&media, "position", vec![text(ALPHA)]))
        .collect();
    for reader in &mut pos_readers {
        reader.until(|v| matches!(v, HostValue::Int(_))).await;
    }
    assert_eq!(media.position_sources_running(), 1);
}

#[tokio::test]
async fn bus_stop_and_restart_recovers() {
    let Some(mut bus) = PrivateBus::start() else {
        return;
    };
    let addr = bus.address();
    let alpha = FakePlayer::start(&addr, ALPHA, FakePlayerState::new("Alpha")).await;

    let media = Media::with_bus(Bus::at(addr.as_str()), false);
    let mut status = open(&media, "status", vec![]);
    let mut players = open(&media, "players", vec![]);
    let mut current = open(&media, "player", vec![]);

    status.until(state_is("ready")).await;
    players.until(|v| list_ids(v) == vec![ALPHA]).await;
    current.until(|v| player_id(v) == Some(ALPHA)).await;

    drop(alpha);
    bus.stop();
    status.until(state_is("missing")).await;
    players
        .until(|v| matches!(v, HostValue::List(items) if items.is_empty()))
        .await;
    current.until(|v| *v == HostValue::Unit).await;

    bus.restart();
    let _beta = FakePlayer::start(&addr, BETA, FakePlayerState::new("Beta")).await;
    status.until(state_is("ready")).await;
    players.until(|v| list_ids(v) == vec![BETA]).await;
    current.until(|v| player_id(v) == Some(BETA)).await;
}

#[tokio::test]
async fn position_opened_before_player_appears_emits_when_player_starts() {
    let Some(bus) = PrivateBus::start() else {
        return;
    };
    let addr = bus.address();

    let media = Media::with_bus(Bus::at(addr.as_str()), false);
    let mut status = open(&media, "status", vec![]);
    let mut pos = open(&media, "position", vec![text(ALPHA)]);

    status.until(state_is("ready")).await;
    let quiet =
        tokio::time::timeout(std::time::Duration::from_millis(50), pos.until(|_| true)).await;
    assert!(
        quiet.is_err(),
        "position should stay quiet before player exists"
    );

    let mut st = FakePlayerState::new("Alpha");
    st.playback = "Playing";
    st.position_us = 7_000_000;
    st.length_us = 60_000_000;
    let _alpha = FakePlayer::start(&addr, ALPHA, st).await;

    pos.until(|v| *v == HostValue::Int(7_000)).await;
}

#[tokio::test]
async fn seek_refreshes_position_without_seeked_signal() {
    let Some(bus) = PrivateBus::start() else {
        return;
    };
    let addr = bus.address();

    let mut st = FakePlayerState::new("Alpha");
    st.playback = "Paused";
    st.position_us = 5_000_000;
    st.length_us = 60_000_000;
    let alpha = FakePlayer::start(&addr, ALPHA, st).await;

    let media = Media::with_bus(Bus::at(addr.as_str()), false);
    let mut pos = open(&media, "position", vec![text(ALPHA)]);
    pos.until(|v| *v == HostValue::Int(5_000)).await;
    let gets_before = alpha.position_gets();

    // FakePlayer's SetPosition updates position_us without emitting Seeked.
    assert!(
        call(&media, "seek", vec![text(ALPHA), HostValue::Int(23_000)])
            .await
            .is_ok()
    );
    pos.until(|v| *v == HostValue::Int(23_000)).await;
    assert!(alpha.position_gets() > gets_before);
}
