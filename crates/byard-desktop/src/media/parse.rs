//! MPRIS2 constants, player state representation, selection rules, and D-Bus
//! property parsing helpers (RFC-0083 §7, §13).

use std::cmp::Reverse;
use std::sync::Arc;
use std::time::Duration;

use byard_dbus::Value;

use crate::media::position::PositionState;
use crate::media::{Playback, Player};
use crate::text::{MAX_TITLE, clean_icon_name, clean_line};

/// Well-known name prefix for MPRIS2 players.
pub(super) const PREFIX: &str = "org.mpris.MediaPlayer2.";

/// Name of the `playerctld` proxy, which mirrors another player and must be
/// ignored.
pub(super) const PLAYERCTLD: &str = "org.mpris.MediaPlayer2.playerctld";

/// Standard MPRIS2 object path.
pub(super) const PATH: &str = "/org/mpris/MediaPlayer2";

/// Root MPRIS2 interface.
pub(super) const IFACE_ROOT: &str = "org.mpris.MediaPlayer2";

/// Player MPRIS2 interface.
pub(super) const IFACE_PLAYER: &str = "org.mpris.MediaPlayer2.Player";

/// Sentinel object path MPRIS2 uses to mean "no track".
const NO_TRACK: &str = "/org/mpris/MediaPlayer2/TrackList/NoTrack";

/// Maximum accepted length of `mpris:artUrl` in bytes.
const MAX_ART_URL_BYTES: usize = 8192;

/// Returns whether `name` is a real MPRIS2 player bus name (excluding
/// `playerctld` and its sub-names).
#[must_use]
pub(super) fn is_mpris_name(name: &str) -> bool {
    name.starts_with(PREFIX)
        && name != PLAYERCTLD
        && !name.starts_with("org.mpris.MediaPlayer2.playerctld.")
}

/// Compact bitset of MPRIS2 boolean player capabilities.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Capabilities(u8);

impl Capabilities {
    const CAN_SEEK: u8 = 1 << 0;
    const CAN_NEXT: u8 = 1 << 1;
    const CAN_PREVIOUS: u8 = 1 << 2;

    #[must_use]
    pub(super) const fn can_seek(self) -> bool {
        self.0 & Self::CAN_SEEK != 0
    }

    #[must_use]
    pub(super) const fn can_next(self) -> bool {
        self.0 & Self::CAN_NEXT != 0
    }

    #[must_use]
    pub(super) const fn can_previous(self) -> bool {
        self.0 & Self::CAN_PREVIOUS != 0
    }

    pub(super) fn set_can_seek(&mut self, value: bool) -> bool {
        self.set(Self::CAN_SEEK, value)
    }

    pub(super) fn set_can_next(&mut self, value: bool) -> bool {
        self.set(Self::CAN_NEXT, value)
    }

    pub(super) fn set_can_previous(&mut self, value: bool) -> bool {
        self.set(Self::CAN_PREVIOUS, value)
    }

    fn set(&mut self, bit: u8, value: bool) -> bool {
        let next = if value { self.0 | bit } else { self.0 & !bit };
        let changed = next != self.0;
        self.0 = next;
        changed
    }
}

/// Cached per-player metadata read by action calls without waiting on the
/// watcher loop.
#[derive(Debug, Default)]
pub(super) struct PlayerMeta {
    pub track_id: Option<Arc<str>>,
}

/// Tracked state of one MPRIS2 player.
#[derive(Debug)]
pub(super) struct TrackedPlayer {
    pub id: Arc<str>,
    pub owner: String,
    pub name: String,
    pub icon: String,
    pub playback: Playback,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub art_url: String,
    pub art: Option<Arc<str>>,
    pub length: Option<Duration>,
    pub volume: Option<f64>,
    pub rate: f64,
    pub track_id: Option<Arc<str>>,
    pub caps: Capabilities,
    pub last_played_seq: u64,
    pub added_seq: u64,
}

impl TrackedPlayer {
    #[must_use]
    pub(super) fn new(id: &str, owner: &str, added_seq: u64) -> Self {
        Self {
            id: Arc::from(id),
            owner: String::from(owner),
            name: default_name(id),
            icon: String::new(),
            playback: Playback::Stopped,
            title: String::new(),
            artist: String::new(),
            album: String::new(),
            art_url: String::new(),
            art: None,
            length: None,
            volume: None,
            rate: 1.0,
            track_id: None,
            caps: Capabilities::default(),
            last_played_seq: 0,
            added_seq,
        }
    }

    #[must_use]
    pub(super) fn to_wire(&self) -> Player {
        Player {
            id: String::from(self.id.as_ref()),
            name: String::from(self.name.as_str()),
            icon: String::from(self.icon.as_str()),
            playback: self.playback,
            title: String::from(self.title.as_str()),
            artist: String::from(self.artist.as_str()),
            album: String::from(self.album.as_str()),
            art: self.art.as_deref().map(String::from),
            length: self.length,
            volume: self.volume,
            can_seek: self.caps.can_seek(),
            can_next: self.caps.can_next(),
            can_previous: self.caps.can_previous(),
        }
    }

    #[must_use]
    pub(super) fn position_state(&self, generation: u64, seek_hint: Option<u64>) -> PositionState {
        let length_us = self.length.and_then(|d| u64::try_from(d.as_micros()).ok());
        PositionState {
            exists: true,
            playback: self.playback,
            rate: self.rate,
            length_us,
            track_id: self.track_id.as_ref().map(Arc::clone),
            generation,
            seek_hint,
        }
    }

    #[must_use]
    pub(super) fn meta(&self) -> PlayerMeta {
        PlayerMeta {
            track_id: self.track_id.as_ref().map(Arc::clone),
        }
    }
}

/// Chooses the active ("current") player index according to RFC-0083 §7:
/// 1. Among `Playing` players, the one that started playing most recently.
/// 2. Otherwise, among players that have ever played (`last_played_seq > 0`),
///    the one that played most recently.
/// 3. Otherwise, the player that was added first (lowest `added_seq`).
#[must_use]
pub(super) fn select_current(players: &[TrackedPlayer]) -> Option<usize> {
    if players.is_empty() {
        return None;
    }
    if let Some((idx, _)) = players
        .iter()
        .enumerate()
        .filter(|(_, p)| p.playback == Playback::Playing)
        .max_by_key(|(_, p)| (p.last_played_seq, Reverse(p.added_seq)))
    {
        return Some(idx);
    }
    if let Some((idx, _)) = players
        .iter()
        .enumerate()
        .filter(|(_, p)| p.last_played_seq > 0)
        .max_by_key(|(_, p)| (p.last_played_seq, Reverse(p.added_seq)))
    {
        return Some(idx);
    }
    players
        .iter()
        .enumerate()
        .min_by_key(|(_, p)| p.added_seq)
        .map(|(idx, _)| idx)
}

pub(super) fn apply_root_dict(player: &mut TrackedPlayer, dict: &Value) -> bool {
    let Some(entries) = dict.entries() else {
        return false;
    };
    let mut changed = false;
    for (key, value) in entries {
        if let Some(prop) = key.as_str() {
            changed |= apply_root_prop(player, prop, value);
        }
    }
    changed
}

pub(super) fn apply_root_prop(player: &mut TrackedPlayer, prop: &str, value: &Value) -> bool {
    match prop {
        "Identity" => {
            if let Some(raw) = value.as_str() {
                let cleaned = clean_line(raw, MAX_TITLE);
                let next = if cleaned.is_empty() {
                    default_name(&player.id)
                } else {
                    cleaned
                };
                if player.name != next {
                    player.name = next;
                    return true;
                }
            }
        }
        "DesktopEntry" => {
            if let Some(raw) = value.as_str() {
                let next = clean_icon_name(raw);
                if player.icon != next {
                    player.icon = next;
                    return true;
                }
            }
        }
        _ => {}
    }
    false
}

#[must_use]
pub(super) fn is_watched_player_prop(prop: &str) -> bool {
    matches!(
        prop,
        "PlaybackStatus"
            | "Metadata"
            | "Volume"
            | "Rate"
            | "CanSeek"
            | "CanGoNext"
            | "CanGoPrevious"
    )
}

pub(super) fn apply_player_dict(player: &mut TrackedPlayer, dict: &Value) -> bool {
    let Some(entries) = dict.entries() else {
        return false;
    };
    let mut changed = false;
    for (key, value) in entries {
        if let Some(prop) = key.as_str() {
            changed |= apply_player_prop(player, prop, value);
        }
    }
    changed
}

pub(super) fn apply_player_prop(player: &mut TrackedPlayer, prop: &str, value: &Value) -> bool {
    match prop {
        "PlaybackStatus" => {
            if let Some(raw) = value.as_str() {
                let next = match raw {
                    "Playing" => Playback::Playing,
                    "Paused" => Playback::Paused,
                    _ => Playback::Stopped,
                };
                if player.playback != next {
                    player.playback = next;
                    return true;
                }
            }
        }
        "Metadata" => {
            let next_title = value
                .get("xesam:title")
                .and_then(Value::as_str)
                .map(|raw| clean_line(raw, MAX_TITLE))
                .unwrap_or_default();
            let next_artist = value
                .get("xesam:artist")
                .map(parse_artist)
                .unwrap_or_default();
            let next_album = value
                .get("xesam:album")
                .and_then(Value::as_str)
                .map(|raw| clean_line(raw, MAX_TITLE))
                .unwrap_or_default();
            let next_length = value
                .get("mpris:length")
                .and_then(Value::as_int)
                .and_then(|us| u64::try_from(us).ok())
                .filter(|&us| us > 0)
                .map(Duration::from_micros);
            let next_art_url = value
                .get("mpris:artUrl")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|raw| raw.len() <= MAX_ART_URL_BYTES)
                .map(String::from)
                .unwrap_or_default();
            let next_track_id = parse_track_id(value);
            let changed = player.title != next_title
                || player.artist != next_artist
                || player.album != next_album
                || player.length != next_length
                || player.art_url != next_art_url
                || player.track_id != next_track_id;
            if changed {
                player.title = next_title;
                player.artist = next_artist;
                player.album = next_album;
                player.length = next_length;
                player.art_url = next_art_url;
                player.track_id = next_track_id;
                return true;
            }
        }
        "Volume" => {
            let next = value
                .as_double()
                .filter(|v| v.is_finite())
                .map(|v| v.clamp(0.0, 1.5));
            if player.volume != next {
                player.volume = next;
                return true;
            }
        }
        "Rate" => {
            if let Some(rate) = value.as_double().filter(|v| v.is_finite() && *v > 0.0)
                && (player.rate - rate).abs() > f64::EPSILON
            {
                player.rate = rate;
                return true;
            }
        }
        "CanSeek" => {
            if let Some(next) = value.as_bool() {
                return player.caps.set_can_seek(next);
            }
        }
        "CanGoNext" => {
            if let Some(next) = value.as_bool() {
                return player.caps.set_can_next(next);
            }
        }
        "CanGoPrevious" => {
            if let Some(next) = value.as_bool() {
                return player.caps.set_can_previous(next);
            }
        }
        _ => {}
    }
    false
}

pub(super) fn parse_artist(value: &Value) -> String {
    if let Some(raw) = value.as_str() {
        return clean_line(raw, MAX_TITLE);
    }
    let Some(items) = value.items() else {
        return String::new();
    };
    let limit = MAX_TITLE + 1;
    let mut joined = String::new();
    let mut chars = 0;
    for item in items {
        let Some(part) = item.as_str() else {
            continue;
        };
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !joined.is_empty() {
            if chars >= limit {
                break;
            }
            joined.push_str(", ");
            chars += 2;
        }
        for ch in trimmed.chars() {
            if chars >= limit {
                break;
            }
            joined.push(ch);
            chars += 1;
        }
        if chars >= limit {
            break;
        }
    }
    clean_line(&joined, MAX_TITLE)
}

#[must_use]
pub(super) fn parse_track_id(metadata: &Value) -> Option<Arc<str>> {
    metadata
        .get("mpris:trackid")
        .and_then(Value::as_str)
        .filter(|path| path.starts_with('/') && *path != NO_TRACK)
        .map(Arc::from)
}

#[must_use]
pub(super) fn default_name(id: &str) -> String {
    let suffix = id.strip_prefix(PREFIX).unwrap_or(id);
    clean_line(suffix, MAX_TITLE)
}

#[must_use]
pub(super) fn copy_player(player: &Player) -> Player {
    Player {
        id: String::from(player.id.as_str()),
        name: String::from(player.name.as_str()),
        icon: String::from(player.icon.as_str()),
        playback: player.playback,
        title: String::from(player.title.as_str()),
        artist: String::from(player.artist.as_str()),
        album: String::from(player.album.as_str()),
        art: player.art.as_deref().map(String::from),
        length: player.length,
        volume: player.volume,
        can_seek: player.can_seek,
        can_next: player.can_next,
        can_previous: player.can_previous,
    }
}
