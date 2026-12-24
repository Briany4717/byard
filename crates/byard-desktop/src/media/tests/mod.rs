mod dbus;

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Command;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use byard_core::bridge::next_item;
use byard_dbus::Value;
use tokio::sync::{Notify, watch};

use crate::media::Playback;
use crate::media::art::{
    ArtOutcome, ArtStore, MAX_CACHE_BYTES, MAX_LOCAL_BYTES, MAX_REMOTE_BYTES, check_remote_url,
    resolve_local,
};
use crate::media::parse::{
    Capabilities, TrackedPlayer, apply_player_prop, apply_root_prop, is_mpris_name, parse_track_id,
    select_current,
};
use crate::media::position::{ClockSample, PosClock, PositionState, SUSPEND_GAP_US, run_position};
use crate::shared::Sources;
use crate::testing::soon;
use crate::text::MAX_TITLE;

/// Valid 1x1 RGBA PNG image (70 bytes).
const PNG_1X1: [u8; 70] = [
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0xf0,
    0x1f, 0x00, 0x05, 0x00, 0x01, 0xff, 0x89, 0x99, 0x3d, 0x1d, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45,
    0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let nth = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "byard-media-test-{tag}-{}-{nth}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn file_url(path: &Path) -> String {
    url::Url::from_file_path(path)
        .unwrap()
        .as_str()
        .chars()
        .collect()
}

// ---------------------------------------------------------------------------
// parse.rs
// ---------------------------------------------------------------------------

#[test]
fn mpris_name_filtering() {
    assert!(is_mpris_name("org.mpris.MediaPlayer2.spotify"));
    assert!(is_mpris_name("org.mpris.MediaPlayer2.mpv.instance123"));

    assert!(!is_mpris_name("org.mpris.MediaPlayer2.playerctld"));
    assert!(!is_mpris_name("org.mpris.MediaPlayer2.playerctld.foo"));
    assert!(!is_mpris_name("org.mpris.MediaPlayer2"));
    assert!(!is_mpris_name("org.example.Player"));
}

#[test]
fn select_current_follows_priority_rules() {
    assert_eq!(select_current(&[]), None);

    let a = TrackedPlayer::new("org.mpris.MediaPlayer2.a", ":1.1", 1);
    let b = TrackedPlayer::new("org.mpris.MediaPlayer2.b", ":1.2", 2);
    let c = TrackedPlayer::new("org.mpris.MediaPlayer2.c", ":1.3", 3);

    // None ever played: earliest added wins.
    assert_eq!(select_current(&[c, a, b]), Some(1));

    // Re-create for subsequent checks.
    let mut a = TrackedPlayer::new("org.mpris.MediaPlayer2.a", ":1.1", 1);
    let mut b = TrackedPlayer::new("org.mpris.MediaPlayer2.b", ":1.2", 2);
    let mut c = TrackedPlayer::new("org.mpris.MediaPlayer2.c", ":1.3", 3);

    // None playing, some played: highest last_played_seq wins.
    a.playback = Playback::Paused;
    a.last_played_seq = 5;
    b.playback = Playback::Stopped;
    b.last_played_seq = 9;
    c.playback = Playback::Paused;
    c.last_played_seq = 3;
    assert_eq!(select_current(&[a, b, c]), Some(1));

    // Playing wins over higher last_played_seq that is paused; among playing,
    // most recently started playing wins.
    let mut a = TrackedPlayer::new("org.mpris.MediaPlayer2.a", ":1.1", 1);
    let mut b = TrackedPlayer::new("org.mpris.MediaPlayer2.b", ":1.2", 2);
    let mut c = TrackedPlayer::new("org.mpris.MediaPlayer2.c", ":1.3", 3);
    a.playback = Playback::Playing;
    a.last_played_seq = 2;
    b.playback = Playback::Paused;
    b.last_played_seq = 100;
    c.playback = Playback::Playing;
    c.last_played_seq = 7;
    assert_eq!(select_current(&[a, b, c]), Some(2));
}

#[test]
fn metadata_parsing_and_sanitization() {
    let mut player = TrackedPlayer::new("org.mpris.MediaPlayer2.alpha", ":1.1", 1);

    // Artist as array of strings joined with ", ".
    let meta = Value::record([
        ("xesam:artist", Value::texts(["Alice", " ", "Bob"])),
        (
            "xesam:title",
            Value::from("\u{202E}Song\x07\n Title\u{2066}"),
        ),
        ("mpris:length", Value::Int64(185_000_000)),
        (
            "mpris:trackid",
            Value::Path(String::from("/org/example/track/1")),
        ),
    ]);
    assert!(apply_player_prop(&mut player, "Metadata", &meta));
    assert_eq!(player.artist, "Alice, Bob");
    assert_eq!(player.title, "Song Title");
    assert_eq!(player.length, Some(Duration::from_secs(185)));
    assert_eq!(player.track_id.as_deref(), Some("/org/example/track/1"));

    // Artist as single string, overlong title truncated to MAX_TITLE ending with '…'.
    let long_title = "x".repeat(MAX_TITLE + 40);
    let meta2 = Value::record([
        ("xesam:artist", Value::from("Solo Artist")),
        ("xesam:title", Value::from(long_title.as_str())),
        ("mpris:length", Value::Int64(0)),
        (
            "mpris:trackid",
            Value::from("/org/mpris/MediaPlayer2/TrackList/NoTrack"),
        ),
    ]);
    assert!(apply_player_prop(&mut player, "Metadata", &meta2));
    assert_eq!(player.artist, "Solo Artist");
    assert_eq!(player.title.chars().count(), MAX_TITLE);
    assert!(player.title.ends_with('…'));
    assert_eq!(player.length, None);
    assert_eq!(player.track_id, None);

    // Negative length and non-'/' trackid rejected.
    let meta3 = Value::record([
        ("mpris:length", Value::Int64(-500)),
        ("mpris:trackid", Value::from("not-a-path")),
    ]);
    let _ = apply_player_prop(&mut player, "Metadata", &meta3);
    assert_eq!(player.length, None);
    assert_eq!(player.track_id, None);

    assert_eq!(
        parse_track_id(&Value::record([(
            "mpris:trackid",
            Value::Path(String::from("/org/example/track/1")),
        )]))
        .as_deref(),
        Some("/org/example/track/1")
    );
    assert_eq!(
        parse_track_id(&Value::record([(
            "mpris:trackid",
            Value::from("/org/mpris/MediaPlayer2/TrackList/NoTrack"),
        )])),
        None
    );
    assert_eq!(
        parse_track_id(&Value::record([("mpris:trackid", Value::from("relative"))])),
        None
    );
}

#[test]
fn property_parsing_and_bounds() {
    let mut player = TrackedPlayer::new("org.mpris.MediaPlayer2.alpha", ":1.1", 1);

    // DesktopEntry strips .desktop and prefixes icon:, rejects invalid path chars.
    assert!(apply_root_prop(
        &mut player,
        "DesktopEntry",
        &Value::from("org.example.Player.desktop")
    ));
    assert_eq!(player.icon, "icon:org.example.Player");
    assert!(apply_root_prop(
        &mut player,
        "DesktopEntry",
        &Value::from("../bad/icon")
    ));
    assert_eq!(player.icon, "");

    // Volume clamped to 0.0..=1.5; NaN/inf -> None.
    assert!(apply_player_prop(
        &mut player,
        "Volume",
        &Value::Double(2.4)
    ));
    assert_eq!(player.volume, Some(1.5));
    assert!(apply_player_prop(
        &mut player,
        "Volume",
        &Value::Double(-0.5)
    ));
    assert_eq!(player.volume, Some(0.0));
    assert!(apply_player_prop(
        &mut player,
        "Volume",
        &Value::Double(f64::NAN)
    ));
    assert_eq!(player.volume, None);
    assert!(!apply_player_prop(
        &mut player,
        "Volume",
        &Value::Double(f64::INFINITY)
    ));
    assert_eq!(player.volume, None);

    // Rate ignores zero, negative, NaN, inf.
    assert!(apply_player_prop(&mut player, "Rate", &Value::Double(1.75)));
    assert!((player.rate - 1.75).abs() < f64::EPSILON);
    for invalid in [0.0, -1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert!(!apply_player_prop(
            &mut player,
            "Rate",
            &Value::Double(invalid)
        ));
        assert!((player.rate - 1.75).abs() < f64::EPSILON);
    }
}

#[test]
fn capabilities_setters_report_only_changes() {
    let mut caps = Capabilities::default();
    assert!(!caps.can_seek());
    assert!(!caps.can_next());
    assert!(!caps.can_previous());

    assert!(caps.set_can_seek(true));
    assert!(!caps.set_can_seek(true));
    assert!(caps.can_seek());
    assert!(caps.set_can_seek(false));
    assert!(!caps.set_can_seek(false));

    assert!(caps.set_can_next(true));
    assert!(!caps.set_can_next(true));
    assert!(caps.can_next());

    assert!(caps.set_can_previous(true));
    assert!(!caps.set_can_previous(true));
    assert!(caps.can_previous());
}

#[test]
fn oversized_artist_array_and_art_url_stay_bounded() {
    let mut player = TrackedPlayer::new("org.mpris.MediaPlayer2.alpha", ":1.1", 1);
    let many_artists: Vec<String> = (0..10_000).map(|i| format!("Artist{i}")).collect();
    let long_art_url = format!("https://example.com/{}.png", "a".repeat(9000));
    let meta = Value::record([
        (
            "xesam:artist",
            Value::texts(many_artists.iter().map(String::as_str)),
        ),
        ("mpris:artUrl", Value::from(long_art_url.as_str())),
    ]);
    assert!(apply_player_prop(&mut player, "Metadata", &meta));
    assert_eq!(player.artist.chars().count(), MAX_TITLE);
    assert!(player.artist.ends_with('…'));
    assert_eq!(player.art_url, "");
}

// ---------------------------------------------------------------------------
// art.rs
// ---------------------------------------------------------------------------

#[test]
fn resolve_local_validates_target_and_scheme() {
    let dir = TempDir::new("art");
    let valid = dir.path().join("cover.png");
    fs::write(&valid, PNG_1X1).unwrap();
    let expected = fs::canonicalize(&valid).unwrap();
    assert_eq!(
        resolve_local(&file_url(&valid)).as_deref(),
        expected.to_str()
    );

    // Directory rejected.
    assert_eq!(resolve_local(&file_url(dir.path())), None);

    // Empty file rejected.
    let empty = dir.path().join("empty.png");
    fs::write(&empty, b"").unwrap();
    assert_eq!(resolve_local(&file_url(&empty)), None);

    // Sparse file larger than MAX_LOCAL_BYTES rejected.
    let huge = dir.path().join("huge.png");
    let file = File::create(&huge).unwrap();
    file.set_len(MAX_LOCAL_BYTES + 1).unwrap();
    drop(file);
    assert_eq!(resolve_local(&file_url(&huge)), None);

    // FIFO rejected (skip if mkfifo unavailable).
    let fifo = dir.path().join("pipe.png");
    if Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .is_ok_and(|s| s.success())
    {
        assert_eq!(resolve_local(&file_url(&fifo)), None);
    }

    // Non-localhost file URL and non-file scheme rejected.
    assert_eq!(
        resolve_local(&format!("file://example.com{}", valid.display())),
        None
    );
    assert_eq!(resolve_local("https://example.com/cover.png"), None);
}

#[test]
fn art_store_remote_flag_and_url_checks() {
    let disabled = ArtStore::new(false);
    assert_eq!(
        disabled.resolve_art_url("https://example.com/cover.png"),
        ArtOutcome::Immediate(None)
    );

    let enabled = ArtStore::new(true);
    assert_eq!(
        enabled.resolve_art_url("https://example.com/cover.png"),
        ArtOutcome::Fetch(String::from("https://example.com/cover.png"))
    );

    let rejected = [
        "http://example.com/cover.png",
        "https://user:pass@example.com/cover.png",
        "https://localhost/cover.png",
        "https://localhost./a.png",
        "https://foo.localhost/cover.png",
        "https://foo.local/cover.png",
        "https://printer.local./a.png",
        "https://foo.internal/cover.png",
        "https://foo.internal./a.png",
        "https://10.0.0.1/cover.png",
        "https://172.16.0.1/cover.png",
        "https://192.168.1.1/cover.png",
        "https://127.0.0.1/cover.png",
        "https://169.254.1.1/cover.png",
        "https://100.64.0.1/cover.png",
        "https://192.0.2.1/cover.png",
        "https://198.18.0.1/cover.png",
        "https://198.51.100.1/cover.png",
        "https://203.0.113.1/cover.png",
        "https://240.0.0.1/cover.png",
        "https://[::1]/cover.png",
        "https://[::]/cover.png",
        "https://[ff02::1]/cover.png",
        "https://[fc00::1]/cover.png",
        "https://[fe80::1]/cover.png",
        "https://[2001:db8::1]/cover.png",
        // Others that lead to an IPv4 address, or to no public one.
        "https://[::192.168.1.1]/cover.png",
        "https://[64:ff9b::192.168.1.1]/cover.png",
        "https://[2002:c0a8:0101::1]/cover.png",
        "https://[2001:0:4136:e378:8000:63bf:3fff:fdd2]/cover.png",
        "https://[fec0::1]/cover.png",
        "https://[::ffff:192.168.1.1]/cover.png",
        "https://[::ffff:127.0.0.1]/cover.png",
    ];
    for url in rejected {
        assert!(check_remote_url(url).is_err(), "should reject {url}");
        assert_eq!(
            enabled.resolve_art_url(url),
            ArtOutcome::Immediate(None),
            "resolve_art_url should reject {url}"
        );
    }

    assert!(check_remote_url("https://93.184.216.34/cover.png").is_ok());
    assert!(check_remote_url("https://example.com/cover.png").is_ok());
    assert!(check_remote_url("https://[2606:2800:220:1::1]/cover.png").is_ok());
    assert!(check_remote_url("https://[64:ff9b::93.184.216.34]/cover.png").is_ok());
}

#[test]
fn art_store_validates_dedups_and_cleans_up() {
    let cache_dir = {
        let store = ArtStore::new(true);

        let first = store
            .store_validated_bytes("https://example.com/1.png", &PNG_1X1)
            .unwrap();
        assert!(Path::new(&first).exists());
        assert_eq!(store.entry_count(), 1);
        assert_eq!(store.total_bytes(), PNG_1X1.len());

        // Deduplicates identical SHA-256 bytes across URLs.
        let second = store
            .store_validated_bytes("https://example.com/2.png", &PNG_1X1)
            .unwrap();
        assert_eq!(first, second);
        assert_eq!(store.entry_count(), 2);
        assert_eq!(store.total_bytes(), PNG_1X1.len());

        // Rejects garbage bytes and oversized payloads.
        assert_eq!(
            store.store_validated_bytes("https://example.com/bad.png", b"not a png"),
            None
        );
        let too_big = vec![0u8; MAX_REMOTE_BYTES + 1];
        assert_eq!(
            store.store_validated_bytes("https://example.com/big.png", &too_big),
            None
        );
        assert_eq!(store.entry_count(), 2);

        store.cache_dir().unwrap()
    };

    assert!(!cache_dir.exists(), "cache dir should be removed on drop");
}

fn png_with_text(payload_len: usize, tag: u8) -> Vec<u8> {
    // Insert a valid PNG `tEXt` chunk right before the 12-byte IEND chunk.
    let iend_start = PNG_1X1.len() - 12;
    let mut data = Vec::with_capacity(payload_len + 2);
    data.extend_from_slice(b"k\0");
    data.resize(payload_len + 2, tag);
    let len = u32::try_from(data.len()).unwrap();

    let mut out = Vec::with_capacity(PNG_1X1.len() + data.len() + 12);
    out.extend_from_slice(&PNG_1X1[..iend_start]);
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(b"tEXt");
    out.extend_from_slice(&data);
    let crc = crc32_ieee(*b"tEXt", &data);
    out.extend_from_slice(&crc.to_be_bytes());
    out.extend_from_slice(&PNG_1X1[iend_start..]);
    out
}

fn crc32_ieee(chunk_type: [u8; 4], data: &[u8]) -> u32 {
    let mut crc = u32::MAX;
    for byte in chunk_type.iter().chain(data.iter()) {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

#[test]
fn art_store_re_storing_same_url_and_bytes_keeps_file_and_lru_evicts() {
    let store = ArtStore::new(true);

    let first = store
        .store_validated_bytes("https://example.com/same.png", &PNG_1X1)
        .unwrap();
    assert!(Path::new(&first).exists());
    let again = store
        .store_validated_bytes("https://example.com/same.png", &PNG_1X1)
        .unwrap();
    assert_eq!(first, again);
    assert!(
        Path::new(&first).exists(),
        "re-store must keep file on disk"
    );
    assert_eq!(store.entry_count(), 1);
    assert_eq!(store.total_bytes(), PNG_1X1.len());

    // Store distinct ~1 MiB valid PNGs past MAX_CACHE_BYTES and verify LRU eviction.
    let chunk_payload = MAX_REMOTE_BYTES - PNG_1X1.len() - 64;
    let total_to_store = (MAX_CACHE_BYTES / MAX_REMOTE_BYTES) + 3;
    let mut paths = Vec::new();
    for i in 0..total_to_store {
        let bytes = png_with_text(chunk_payload, u8::try_from(i).unwrap());
        let url = format!("https://example.com/lru-{i}.png");
        let path = store.store_validated_bytes(&url, &bytes).unwrap();
        paths.push((url, path));
        assert!(
            store.total_bytes() <= MAX_CACHE_BYTES,
            "cache exceeded MAX_CACHE_BYTES: {}",
            store.total_bytes()
        );
    }
    assert!(
        store.cached("https://example.com/same.png").is_none(),
        "oldest entry should have been evicted"
    );
    assert!(
        !Path::new(&first).exists(),
        "evicted file should be deleted"
    );
    let newest_url = &paths[paths.len() - 1].0;
    assert!(store.cached(newest_url).is_some());
}

// ---------------------------------------------------------------------------
// position.rs
// ---------------------------------------------------------------------------

struct FakeClockHandle {
    sample: Arc<Mutex<ClockSample>>,
    wait_target: Arc<Mutex<Option<u64>>>,
    wait_entered: Arc<Notify>,
    wake: Arc<Notify>,
}

impl FakeClockHandle {
    fn new(start: ClockSample) -> (Self, FakeClock) {
        let sample = Arc::new(Mutex::new(start));
        let wait_target = Arc::new(Mutex::new(None));
        let wait_entered = Arc::new(Notify::new());
        let wake = Arc::new(Notify::new());
        let handle = Self {
            sample: Arc::clone(&sample),
            wait_target: Arc::clone(&wait_target),
            wait_entered: Arc::clone(&wait_entered),
            wake: Arc::clone(&wake),
        };
        let clock = FakeClock {
            sample,
            wait_target,
            wait_entered,
            wake,
        };
        (handle, clock)
    }

    async fn next_target(&self) -> u64 {
        loop {
            let notified = self.wait_entered.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if let Some(target) = *lock(&self.wait_target) {
                return target;
            }
            soon("fake clock wait target", notified).await;
        }
    }

    async fn advance_to_target(&self) -> u64 {
        let target = self.next_target().await;
        {
            let mut s = lock(&self.sample);
            let delta = target.saturating_sub(s.boottime_us);
            s.boottime_us = target;
            s.monotonic_us = s.monotonic_us.saturating_add(delta);
        }
        *lock(&self.wait_target) = None;
        self.wake.notify_waiters();
        target
    }

    fn set_sample(&self, next: ClockSample) {
        *lock(&self.sample) = next;
    }

    fn wake(&self) {
        *lock(&self.wait_target) = None;
        self.wake.notify_waiters();
    }
}

struct FakeClock {
    sample: Arc<Mutex<ClockSample>>,
    wait_target: Arc<Mutex<Option<u64>>>,
    wait_entered: Arc<Notify>,
    wake: Arc<Notify>,
}

impl PosClock for FakeClock {
    fn now(&self) -> ClockSample {
        *lock(&self.sample)
    }

    async fn wait_boottime(&mut self, target_boottime_us: u64) {
        loop {
            let notified = self.wake.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let cur = lock(&self.sample).boottime_us;
                if cur >= target_boottime_us {
                    *lock(&self.wait_target) = None;
                    return;
                }
                *lock(&self.wait_target) = Some(target_boottime_us);
            }
            self.wait_entered.notify_waiters();
            notified.await;
        }
    }
}

struct PosHarness {
    tx: watch::Sender<PositionState>,
    stream: Pin<Box<dyn byard_core::bridge::Stream<Item = Duration> + Send>>,
    clock: FakeClockHandle,
    queries: Arc<AtomicUsize>,
    next_query: Arc<Mutex<Option<u64>>>,
    query_seen: Arc<Notify>,
    _sources: Sources<(), Duration>,
}

impl PosHarness {
    fn new(initial: PositionState, first_pos_us: Option<u64>) -> Self {
        let (tx, rx) = watch::channel(initial);
        let (clock_handle, clock) = FakeClockHandle::new(ClockSample {
            monotonic_us: 1_000_000,
            boottime_us: 1_000_000,
        });
        let queries = Arc::new(AtomicUsize::new(0));
        let next_query = Arc::new(Mutex::new(first_pos_us));
        let query_seen = Arc::new(Notify::new());
        let sources = Sources::<(), Duration>::default();

        let q_count = Arc::clone(&queries);
        let q_val = Arc::clone(&next_query);
        let q_seen = Arc::clone(&query_seen);
        let reader = sources.follow((), move |say| async move {
            run_position(
                rx,
                clock,
                move || {
                    q_count.fetch_add(1, Ordering::Relaxed);
                    let val = *lock(&q_val);
                    q_seen.notify_waiters();
                    async move { val }
                },
                say,
            )
            .await;
        });
        Self {
            tx,
            stream: Box::pin(reader.each(|d| *d)),
            clock: clock_handle,
            queries,
            next_query,
            query_seen,
            _sources: sources,
        }
    }

    async fn next_sec(&mut self) -> u64 {
        soon("next position", next_item(&mut self.stream))
            .await
            .unwrap()
            .as_secs()
    }

    fn set_query(&self, val: Option<u64>) {
        *lock(&self.next_query) = val;
    }

    fn query_count(&self) -> usize {
        self.queries.load(Ordering::Relaxed)
    }

    async fn wait_for_queries(&self, count: usize) {
        loop {
            let notified = self.query_seen.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.query_count() >= count {
                return;
            }
            soon("query count", notified).await;
        }
    }
}

fn playing_state(rate: f64, length_us: Option<u64>) -> PositionState {
    PositionState {
        exists: true,
        playback: Playback::Playing,
        rate,
        length_us,
        track_id: Some(Arc::from("/track/1")),
        generation: 0,
        seek_hint: None,
    }
}

#[tokio::test]
async fn position_ticks_locally_without_extra_queries() {
    let mut h = PosHarness::new(playing_state(1.0, Some(60_000_000)), Some(10_000_000));
    assert_eq!(h.next_sec().await, 10);
    assert_eq!(h.query_count(), 1);

    for expected in 11..=15 {
        h.clock.advance_to_target().await;
        assert_eq!(h.next_sec().await, expected);
    }
    assert_eq!(h.query_count(), 1);
}

#[tokio::test]
async fn position_respects_playback_rate() {
    let mut fast = PosHarness::new(playing_state(2.0, Some(60_000_000)), Some(10_000_000));
    assert_eq!(fast.next_sec().await, 10);
    let target_fast = fast.clock.next_target().await;
    assert_eq!(target_fast - 1_000_000, 500_000);
    fast.clock.advance_to_target().await;
    assert_eq!(fast.next_sec().await, 11);

    let mut slow = PosHarness::new(playing_state(0.5, Some(60_000_000)), Some(10_000_000));
    assert_eq!(slow.next_sec().await, 10);
    let target_slow = slow.clock.next_target().await;
    assert_eq!(target_slow - 1_000_000, 2_000_000);
    slow.clock.advance_to_target().await;
    assert_eq!(slow.next_sec().await, 11);
}

#[tokio::test]
async fn position_clamps_at_length_and_stops_ticking() {
    let mut h = PosHarness::new(playing_state(1.0, Some(11_000_000)), Some(10_000_000));
    assert_eq!(h.next_sec().await, 10);
    h.clock.advance_to_target().await;
    assert_eq!(h.next_sec().await, 11);

    let quiet = tokio::time::timeout(Duration::from_millis(20), next_item(&mut h.stream)).await;
    assert!(quiet.is_err(), "stream should stop ticking once at length");
}

#[tokio::test]
async fn position_seek_hint_updates_without_querying() {
    let mut h = PosHarness::new(playing_state(1.0, Some(60_000_000)), Some(10_000_000));
    assert_eq!(h.next_sec().await, 10);
    assert_eq!(h.query_count(), 1);

    h.tx.send_modify(|s| {
        s.generation = s.generation.saturating_add(1);
        s.seek_hint = Some(35_000_000);
    });
    assert_eq!(h.next_sec().await, 35);
    assert_eq!(h.query_count(), 1);
}

#[tokio::test]
async fn position_pause_queries_once_and_falls_back_when_query_none() {
    let mut h = PosHarness::new(playing_state(1.0, Some(60_000_000)), Some(10_000_000));
    assert_eq!(h.next_sec().await, 10);
    h.clock.advance_to_target().await;
    assert_eq!(h.next_sec().await, 11);

    // Pause with successful query.
    h.set_query(Some(14_000_000));
    h.tx.send_modify(|s| s.playback = Playback::Paused);
    assert_eq!(h.next_sec().await, 14);
    assert_eq!(h.query_count(), 2);

    // Resume at 20s, advance to 22s, then pause with query returning None.
    h.set_query(Some(20_000_000));
    h.tx.send_modify(|s| s.playback = Playback::Playing);
    assert_eq!(h.next_sec().await, 20);
    h.clock.advance_to_target().await;
    assert_eq!(h.next_sec().await, 21);
    h.clock.advance_to_target().await;
    assert_eq!(h.next_sec().await, 22);

    h.set_query(None);
    h.tx.send_modify(|s| s.playback = Playback::Paused);
    h.wait_for_queries(4).await;
    // Snapshot stays at 22s instead of reverting to the 20s anchor.
    let quiet = tokio::time::timeout(Duration::from_millis(20), next_item(&mut h.stream)).await;
    assert!(quiet.is_err());

    // Resuming later without a fresh query must not jump back to 20s.
    h.tx.send_modify(|s| s.playback = Playback::Playing);
    h.wait_for_queries(5).await;
}

#[tokio::test]
async fn position_track_change_and_suspend_trigger_requery() {
    let mut h = PosHarness::new(playing_state(1.0, Some(60_000_000)), Some(10_000_000));
    assert_eq!(h.next_sec().await, 10);
    assert_eq!(h.query_count(), 1);

    // Track change triggers re-query.
    h.set_query(Some(3_000_000));
    h.tx.send_modify(|s| s.track_id = Some(Arc::from("/track/2")));
    assert_eq!(h.next_sec().await, 3);
    assert_eq!(h.query_count(), 2);

    // Suspend gap triggers re-query.
    let _target = h.clock.next_target().await;
    h.set_query(Some(40_000_000));
    h.clock.set_sample(ClockSample {
        monotonic_us: 1_500_000,
        boottime_us: 1_500_000 + SUSPEND_GAP_US + 100_000,
    });
    h.clock.wake();
    assert_eq!(h.next_sec().await, 40);
    // Suspend gap with query returning None re-anchors cleanly without spinning.
    let _target = h.clock.next_target().await;
    h.set_query(None);
    h.clock.set_sample(ClockSample {
        monotonic_us: 2_000_000,
        boottime_us: 2_000_000 + 2 * SUSPEND_GAP_US + 200_000,
    });
    h.clock.wake();
    h.wait_for_queries(4).await;
    // Next wait target is armed normally instead of busy-spinning on query().
    let _after_suspend_target = h.clock.next_target().await;
    assert_eq!(h.query_count(), 4);

    // Mid-track Rate change triggers a re-query.
    h.set_query(Some(42_000_000));
    h.tx.send_modify(|s| s.rate = 2.0);
    assert_eq!(h.next_sec().await, 42);
    assert_eq!(h.query_count(), 5);
}

#[tokio::test]
async fn position_stops_when_player_disappears() {
    let mut h = PosHarness::new(playing_state(1.0, Some(60_000_000)), Some(10_000_000));
    assert_eq!(h.next_sec().await, 10);

    h.tx.send_modify(|s| {
        s.exists = false;
        s.playback = Playback::Stopped;
        s.track_id = None;
        s.length_us = None;
    });
    let quiet = tokio::time::timeout(Duration::from_millis(20), next_item(&mut h.stream)).await;
    assert!(
        quiet.is_err(),
        "stream should stop ticking when player disappears"
    );
}
