//! MPRIS D-Bus backend for [`crate::media::Media`] on Linux and Unix
//! (RFC-0083 §7, §10, §12, §13).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use byard_core::bridge::Stream;
use byard_dbus::{Message, Value};
use tokio::sync::watch;

use crate::dbus::{Bus, call_action, get_prop, get_prop_action, map_error};
use crate::media::art::ArtStore;
use crate::media::parse::{
    IFACE_PLAYER, IFACE_ROOT, PATH, PlayerMeta, TrackedPlayer, copy_player, is_mpris_name,
    parse_track_id, select_current,
};
use crate::media::position::{PositionState, SystemPosClock, copy_state, run_position};
use crate::media::{Playback, Player};
use crate::shared::Sources;
use crate::{ServiceError, ServiceStatus};

#[derive(Debug, PartialEq)]
pub(super) struct Snapshot {
    status: ServiceStatus,
    players: Vec<Player>,
    current: Option<usize>,
}

impl Snapshot {
    pub(super) fn from_state(status: ServiceStatus, players: &[TrackedPlayer]) -> Self {
        let current = select_current(players);
        let wire = players.iter().map(TrackedPlayer::to_wire).collect();
        Self {
            status,
            players: wire,
            current,
        }
    }
}

struct PosChannelGuard {
    shared: Arc<Shared>,
    id: Arc<str>,
}

impl Drop for PosChannelGuard {
    fn drop(&mut self) {
        let mut channels = lock(&self.shared.pos_channels);
        if let Some(tx) = channels.get(&*self.id)
            && tx.receiver_count() == 0
        {
            channels.remove(&*self.id);
        }
    }
}

/// Shared MPRIS runtime state behind [`crate::media::Media`].
pub(super) struct Shared {
    pub(super) bus: Bus,
    pub(super) art: Arc<ArtStore>,
    snapshot_sources: Sources<(), Snapshot>,
    position_sources: Sources<Arc<str>, Duration>,
    pos_channels: Mutex<HashMap<Arc<str>, watch::Sender<PositionState>>>,
    players_meta: Mutex<HashMap<Arc<str>, PlayerMeta>>,
    players_pos: Mutex<HashMap<Arc<str>, PositionState>>,
}

impl Shared {
    pub(super) fn new(bus: Bus, remote_art: bool) -> Self {
        Self {
            bus,
            art: Arc::new(ArtStore::new(remote_art)),
            snapshot_sources: Sources::default(),
            position_sources: Sources::default(),
            pos_channels: Mutex::new(HashMap::new()),
            players_meta: Mutex::new(HashMap::new()),
            players_pos: Mutex::new(HashMap::new()),
        }
    }

    fn follow_snapshots(self: &Arc<Self>) -> crate::shared::Reader<Snapshot> {
        let shared = Arc::clone(self);
        self.snapshot_sources
            .follow((), |say| async move { shared.run_watcher(say).await })
    }

    pub(super) fn status(self: &Arc<Self>) -> impl Stream<Item = ServiceStatus> + Send {
        self.follow_snapshots().each(|snap| ServiceStatus {
            state: snap.status.state,
            message: String::from(snap.status.message.as_str()),
            owner: snap.status.owner.as_deref().map(String::from),
        })
    }

    pub(super) fn player(self: &Arc<Self>) -> impl Stream<Item = Option<Player>> + Send {
        self.follow_snapshots().each(|snap| {
            snap.current
                .and_then(|idx| snap.players.get(idx))
                .map(copy_player)
        })
    }

    pub(super) fn players(self: &Arc<Self>) -> impl Stream<Item = Vec<Player>> + Send {
        self.follow_snapshots()
            .each(|snap| snap.players.iter().map(copy_player).collect())
    }

    pub(super) fn position(
        self: &Arc<Self>,
        id: &str,
    ) -> impl Stream<Item = Duration> + Send + use<> {
        let id: Arc<str> = Arc::from(id);
        let key = Arc::clone(&id);
        let shared = Arc::clone(self);
        self.position_sources
            .follow(key, move |say| async move {
                // Keep the shared watcher alive even if no view reads status/player/players.
                let _watcher = shared.follow_snapshots();
                let rx = shared.subscribe_pos(&id);
                let _guard = PosChannelGuard {
                    shared: Arc::clone(&shared),
                    id: Arc::clone(&id),
                };
                let query_shared = Arc::clone(&shared);
                let query_id = Arc::clone(&id);
                let clock = SystemPosClock::new();
                run_position(
                    rx,
                    clock,
                    move || {
                        let query_shared = Arc::clone(&query_shared);
                        let query_id = Arc::clone(&query_id);
                        async move { query_position_us(&query_shared.bus, &query_id).await }
                    },
                    say,
                )
                .await;
            })
            .each(|d| *d)
    }

    #[cfg(test)]
    pub(super) fn snapshot_sources_running(&self) -> usize {
        self.snapshot_sources.running()
    }

    #[cfg(test)]
    pub(super) fn position_sources_running(&self) -> usize {
        self.position_sources.running()
    }

    fn subscribe_pos(&self, id: &Arc<str>) -> watch::Receiver<PositionState> {
        let mut channels = lock(&self.pos_channels);
        if let Some(tx) = channels.get(id) {
            return tx.subscribe();
        }
        let initial = lock(&self.players_pos)
            .get(id)
            .map(copy_state)
            .unwrap_or_default();
        let (tx, rx) = watch::channel(initial);
        channels.insert(Arc::clone(id), tx);
        rx
    }

    pub(super) fn update_pos(
        &self,
        player: &TrackedPlayer,
        bump_gen: bool,
        seek_hint: Option<u64>,
    ) {
        let mut channels = lock(&self.pos_channels);
        let mut latest = lock(&self.players_pos);
        let base_gen = channels
            .get(&player.id)
            .map(|tx| tx.borrow().generation)
            .or_else(|| latest.get(&player.id).map(|st| st.generation))
            .unwrap_or(0);
        let next_gen = if bump_gen {
            base_gen.saturating_add(1)
        } else {
            base_gen
        };
        let next = player.position_state(next_gen, seek_hint);
        latest.insert(Arc::clone(&player.id), copy_state(&next));
        let Some(tx) = channels.get_mut(&player.id) else {
            return;
        };
        tx.send_if_modified(|cur| {
            let changed = *cur != next;
            if changed {
                *cur = next;
            }
            changed
        });
    }

    pub(super) fn mark_pos_gone(&self, id: &str) {
        let channels = lock(&self.pos_channels);
        lock(&self.players_pos).remove(id);
        let Some(tx) = channels.get(id) else {
            return;
        };
        mark_state_gone(tx);
    }

    pub(super) fn mark_all_pos_gone(&self) {
        let channels = lock(&self.pos_channels);
        lock(&self.players_pos).clear();
        for tx in channels.values() {
            mark_state_gone(tx);
        }
    }

    fn bump_pos_refresh(&self, id: &str) {
        let channels = lock(&self.pos_channels);
        let Some(tx) = channels.get(id) else {
            return;
        };
        tx.send_modify(|cur| {
            cur.generation = cur.generation.saturating_add(1);
            cur.seek_hint = None;
        });
    }

    pub(super) fn sync_meta(&self, players: &[TrackedPlayer]) {
        let mut meta = lock(&self.players_meta);
        meta.clear();
        for player in players {
            meta.insert(Arc::clone(&player.id), player.meta());
        }
    }

    fn cached_track_id(&self, id: &str) -> Option<Arc<str>> {
        lock(&self.players_meta)
            .get(id)
            .and_then(|meta| meta.track_id.as_ref().map(Arc::clone))
    }

    pub(super) async fn simple_control(&self, id: &str, method: &str) -> Result<(), ServiceError> {
        if !is_mpris_name(id) {
            return Err(ServiceError::Gone {
                id: String::from(id),
            });
        }
        let bus = self
            .bus
            .open()
            .await
            .map_err(|err| map_error(err, "Media", None))?;
        let iface = if method == "Raise" {
            IFACE_ROOT
        } else {
            IFACE_PLAYER
        };
        call_action(&bus, Message::call(id, PATH, iface, method))
            .await
            .map_err(|err| map_error(err, "Media", Some(id)))?;
        Ok(())
    }

    pub(super) async fn seek(&self, id: &str, to: Duration) -> Result<(), ServiceError> {
        if !is_mpris_name(id) {
            return Err(ServiceError::Gone {
                id: String::from(id),
            });
        }
        let bus = self
            .bus
            .open()
            .await
            .map_err(|err| map_error(err, "Media", None))?;
        let to_us = i64::try_from(to.as_micros()).unwrap_or(i64::MAX);

        let track_id = match self.cached_track_id(id) {
            Some(tid) => Some(tid),
            None => get_prop_action(&bus, id, PATH, IFACE_PLAYER, "Metadata")
                .await
                .ok()
                .and_then(|val| parse_track_id(&val)),
        };

        if let Some(track_id) = track_id {
            call_action(
                &bus,
                Message::call(id, PATH, IFACE_PLAYER, "SetPosition")
                    .arg(Value::Path(String::from(track_id.as_ref())))
                    .arg(Value::Int64(to_us)),
            )
            .await
            .map_err(|err| map_error(err, "Media", Some(id)))?;
        } else {
            let current = get_prop_action(&bus, id, PATH, IFACE_PLAYER, "Position")
                .await
                .map_err(|err| map_error(err, "Media", Some(id)))?
                .as_int()
                .unwrap_or(0);
            let offset = to_us.saturating_sub(current);
            call_action(
                &bus,
                Message::call(id, PATH, IFACE_PLAYER, "Seek").arg(Value::Int64(offset)),
            )
            .await
            .map_err(|err| map_error(err, "Media", Some(id)))?;
        }
        self.bump_pos_refresh(id);
        Ok(())
    }
}

fn mark_state_gone(tx: &watch::Sender<PositionState>) {
    tx.send_if_modified(|cur| {
        let changed = cur.exists || cur.playback != Playback::Stopped;
        if changed {
            cur.exists = false;
            cur.playback = Playback::Stopped;
            cur.track_id = None;
            cur.length_us = None;
            cur.seek_hint = None;
        }
        changed
    });
}

async fn query_position_us(bus: &Bus, id: &str) -> Option<u64> {
    let conn = bus.open().await.ok()?;
    let val = get_prop(&conn, id, PATH, IFACE_PLAYER, "Position")
        .await
        .ok()?;
    u64::try_from(val.as_int()?).ok()
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
