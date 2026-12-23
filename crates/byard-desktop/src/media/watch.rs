//! D-Bus watcher loop for MPRIS players (RFC-0083 §7, §10, §12, §13).

use std::sync::Arc;

use byard_dbus::{Connection, Event, Message, Subscription, Value};
use tokio::sync::mpsc;

use crate::dbus::{
    DBUS, DBUS_PATH, PROPERTIES, Tries, get_all, get_name_owner, get_prop, list_names,
};
use crate::media::Playback;
use crate::media::art::{ArtOutcome, ArtStore, resolve_local_async};
use crate::media::mpris::{Shared, Snapshot};
use crate::media::parse::{
    IFACE_PLAYER, IFACE_ROOT, PATH, TrackedPlayer, apply_player_dict, apply_player_prop,
    apply_root_dict, apply_root_prop, is_mpris_name, is_watched_player_prop,
};
use crate::shared::{Say, spawn};
use crate::{ServiceState, ServiceStatus};

/// Maximum number of players tracked simultaneously.
const MAX_PLAYERS: usize = 64;

/// Bounded queue depth for finished remote cover-art fetches.
const ART_QUEUE: usize = 32;

struct ArtResult {
    art_url: Arc<str>,
    resolved: Option<Arc<str>>,
}

struct WatcherState {
    players: Vec<TrackedPlayer>,
    next_added_seq: u64,
    next_played_seq: u64,
    art_tx: Arc<mpsc::Sender<ArtResult>>,
}

impl WatcherState {
    fn new(art_tx: mpsc::Sender<ArtResult>) -> Self {
        Self {
            players: Vec::new(),
            next_added_seq: 1,
            next_played_seq: 1,
            art_tx: Arc::new(art_tx),
        }
    }

    fn bump_added(&mut self) -> u64 {
        let seq = self.next_added_seq;
        self.next_added_seq = self.next_added_seq.saturating_add(1);
        seq
    }

    fn bump_played(&mut self) -> u64 {
        let seq = self.next_played_seq;
        self.next_played_seq = self.next_played_seq.saturating_add(1);
        seq
    }
}

impl Shared {
    fn reset_missing(&self, state: &mut WatcherState, say: &Say<Snapshot>) {
        state.players.clear();
        self.sync_meta(&state.players);
        self.mark_all_pos_gone();
        say.tell(Snapshot::from_state(
            missing_status("session bus"),
            &state.players,
        ));
    }

    pub(super) async fn run_watcher(&self, say: Say<Snapshot>) {
        let mut tries = Tries::new();
        let (art_tx, mut art_rx) = mpsc::channel(ART_QUEUE);
        let mut state = WatcherState::new(art_tx);

        loop {
            let Ok(bus) = self.bus.open().await else {
                self.reset_missing(&mut state, &say);
                if !tries.again(&self.bus).await {
                    return;
                }
                continue;
            };

            let Ok((mut owners_sub, mut props_sub, mut seek_sub)) = subscribe_all(&bus) else {
                self.reset_missing(&mut state, &say);
                if !tries.again(&self.bus).await {
                    return;
                }
                continue;
            };

            if self.reload_all(&bus, &mut state).await.is_err() {
                self.reset_missing(&mut state, &say);
                if !tries.again(&self.bus).await {
                    return;
                }
                continue;
            }

            say.tell(Snapshot::from_state(
                ServiceStatus::plain(ServiceState::Ready),
                &state.players,
            ));

            tries.found();
            let ended = self
                .watch_loop(
                    &bus,
                    &mut state,
                    &mut owners_sub,
                    &mut props_sub,
                    &mut seek_sub,
                    &mut art_rx,
                    &say,
                )
                .await;
            if ended {
                self.reset_missing(&mut state, &say);
                if !tries.again(&self.bus).await {
                    return;
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn watch_loop(
        &self,
        bus: &Connection,
        state: &mut WatcherState,
        owners_sub: &mut Subscription,
        props_sub: &mut Subscription,
        seek_sub: &mut Subscription,
        art_rx: &mut mpsc::Receiver<ArtResult>,
        say: &Say<Snapshot>,
    ) -> bool {
        loop {
            tokio::select! {
                event = owners_sub.next() => {
                    match event {
                        Ok(Event::Signal(msg)) => {
                            if self.handle_owner_change(bus, state, &msg).await {
                                self.sync_meta(&state.players);
                                say.tell(Snapshot::from_state(
                                    ServiceStatus::plain(ServiceState::Ready),
                                    &state.players,
                                ));
                            }
                        }
                        Ok(Event::Missed) => {
                            if self.reload_all(bus, state).await.is_err() {
                                return true;
                            }
                            say.tell(Snapshot::from_state(
                                ServiceStatus::plain(ServiceState::Ready),
                                &state.players,
                            ));
                        }
                        Ok(Event::Owner(_)) => {}
                        Err(_) => return true,
                    }
                }
                event = props_sub.next() => {
                    match event {
                        Ok(Event::Signal(msg)) => {
                            if self.handle_props_changed(bus, state, &msg).await {
                                self.sync_meta(&state.players);
                                say.tell(Snapshot::from_state(
                                    ServiceStatus::plain(ServiceState::Ready),
                                    &state.players,
                                ));
                            }
                        }
                        Ok(Event::Missed) => {
                            if self.reload_all(bus, state).await.is_err() {
                                return true;
                            }
                            say.tell(Snapshot::from_state(
                                ServiceStatus::plain(ServiceState::Ready),
                                &state.players,
                            ));
                        }
                        Ok(Event::Owner(_)) => {}
                        Err(_) => return true,
                    }
                }
                event = seek_sub.next() => {
                    match event {
                        Ok(Event::Signal(msg)) => {
                            self.handle_seeked(state, &msg);
                        }
                        Ok(Event::Missed | Event::Owner(_)) => {}
                        Err(_) => return true,
                    }
                }
                Some(result) = art_rx.recv() => {
                    let mut changed = false;
                    for player in &mut state.players {
                        if player.art_url.as_str() == result.art_url.as_ref()
                            && player.art != result.resolved
                        {
                            player.art = result.resolved.as_ref().map(Arc::clone);
                            changed = true;
                        }
                    }
                    if changed {
                        say.tell(Snapshot::from_state(
                            ServiceStatus::plain(ServiceState::Ready),
                            &state.players,
                        ));
                    }
                }
            }
        }
    }

    async fn reload_all(&self, bus: &Connection, state: &mut WatcherState) -> Result<(), ()> {
        let names = list_names(bus).await.map_err(|_| ())?;
        let mut next_players: Vec<TrackedPlayer> = Vec::new();
        for name in names {
            if !is_mpris_name(&name) || next_players.len() >= MAX_PLAYERS {
                continue;
            }
            let Ok(Some(owner)) = get_name_owner(bus, &name).await else {
                continue;
            };
            if let Some(mut player) = load_player(bus, &name, &owner, state).await {
                if let Some(existing) = state.players.iter().find(|p| p.id == player.id) {
                    player.added_seq = existing.added_seq;
                    if (player.playback == Playback::Playing
                        && existing.playback == Playback::Playing)
                        || player.last_played_seq == 0
                    {
                        player.last_played_seq = existing.last_played_seq;
                    }
                }
                if !is_file_url(&player.art_url) {
                    resolve_non_file_art(&self.art, &state.art_tx, &mut player);
                }
                self.update_pos(&player, false, None);
                next_players.push(player);
            }
        }
        next_players.sort_by(|a, b| a.added_seq.cmp(&b.added_seq).then_with(|| a.id.cmp(&b.id)));
        for old in &state.players {
            if !next_players.iter().any(|p| p.id == old.id) {
                self.mark_pos_gone(&old.id);
            }
        }
        state.players = next_players;
        self.sync_meta(&state.players);
        Ok(())
    }

    async fn handle_owner_change(
        &self,
        bus: &Connection,
        state: &mut WatcherState,
        msg: &Message,
    ) -> bool {
        let Some(name) = msg.body.first().and_then(Value::as_str) else {
            return false;
        };
        let Some(new_owner) = msg.body.get(2).and_then(Value::as_str) else {
            return false;
        };
        if !is_mpris_name(name) {
            return false;
        }
        if new_owner.is_empty() {
            let before = state.players.len();
            state.players.retain(|p| p.id.as_ref() != name);
            if state.players.len() != before {
                self.mark_pos_gone(name);
                return true;
            }
            return false;
        }
        if let Some(idx) = state.players.iter().position(|p| p.id.as_ref() == name) {
            if let Some(mut updated) = load_player(bus, name, new_owner, state).await {
                updated.added_seq = state.players[idx].added_seq;
                if !is_file_url(&updated.art_url) {
                    resolve_non_file_art(&self.art, &state.art_tx, &mut updated);
                }
                self.update_pos(&updated, true, None);
                state.players[idx] = updated;
                return true;
            }
            state.players.remove(idx);
            self.mark_pos_gone(name);
            return true;
        }
        if state.players.len() >= MAX_PLAYERS {
            return false;
        }
        if let Some(mut player) = load_player(bus, name, new_owner, state).await {
            if !is_file_url(&player.art_url) {
                resolve_non_file_art(&self.art, &state.art_tx, &mut player);
            }
            self.update_pos(&player, false, None);
            state.players.push(player);
            return true;
        }
        false
    }

    async fn handle_props_changed(
        &self,
        bus: &Connection,
        state: &mut WatcherState,
        msg: &Message,
    ) -> bool {
        let Some(sender) = msg.sender.as_deref() else {
            return false;
        };
        let Some(iface) = msg.body.first().and_then(Value::as_str) else {
            return false;
        };
        if iface != IFACE_ROOT && iface != IFACE_PLAYER {
            return false;
        }
        let ids: Vec<Arc<str>> = state
            .players
            .iter()
            .filter(|p| p.owner == sender)
            .map(|p| Arc::clone(&p.id))
            .collect();
        if ids.is_empty() {
            return false;
        }
        let mut any_touched = false;

        for id in ids {
            if self
                .handle_one_props_changed(bus, state, &id, iface, msg)
                .await
            {
                any_touched = true;
            }
        }
        any_touched
    }

    async fn handle_one_props_changed(
        &self,
        bus: &Connection,
        state: &mut WatcherState,
        id: &str,
        iface: &str,
        msg: &Message,
    ) -> bool {
        let Some(idx) = state.players.iter().position(|p| p.id.as_ref() == id) else {
            return false;
        };
        let changed = msg.body.get(1);
        let invalidated = msg.body.get(2).and_then(Value::items);
        let mut touched = false;
        let mut art_changed = false;
        let mut started_playing = false;

        match iface {
            IFACE_ROOT => {
                if let Some(dict) = changed {
                    touched |= apply_root_dict(&mut state.players[idx], dict);
                }
                if let Some(names) = invalidated {
                    for item in names {
                        let Some(prop) = item.as_str() else {
                            continue;
                        };
                        if matches!(prop, "Identity" | "DesktopEntry")
                            && let Ok(val) = get_prop(bus, id, PATH, IFACE_ROOT, prop).await
                            && let Some(cur) =
                                state.players.iter_mut().find(|p| p.id.as_ref() == id)
                        {
                            touched |= apply_root_prop(cur, prop, &val);
                        }
                    }
                }
            }
            IFACE_PLAYER => {
                let prev_playback = state.players[idx].playback;
                let prev_art_url = String::from(state.players[idx].art_url.as_str());
                if let Some(dict) = changed {
                    touched |= apply_player_dict(&mut state.players[idx], dict);
                }
                if let Some(names) = invalidated {
                    for item in names {
                        let Some(prop) = item.as_str() else {
                            continue;
                        };
                        if is_watched_player_prop(prop)
                            && let Ok(val) = get_prop(bus, id, PATH, IFACE_PLAYER, prop).await
                            && let Some(cur) =
                                state.players.iter_mut().find(|p| p.id.as_ref() == id)
                        {
                            touched |= apply_player_prop(cur, prop, &val);
                        }
                    }
                }
                if let Some(player) = state.players.iter().find(|p| p.id.as_ref() == id) {
                    started_playing =
                        player.playback == Playback::Playing && prev_playback != Playback::Playing;
                    art_changed = player.art_url != prev_art_url;
                }
            }
            _ => return false,
        }

        if started_playing {
            let seq = state.bump_played();
            if let Some(player) = state.players.iter_mut().find(|p| p.id.as_ref() == id) {
                player.last_played_seq = seq;
            }
        }
        if art_changed {
            let art_tx = Arc::clone(&state.art_tx);
            let art_url = state
                .players
                .iter()
                .find(|p| p.id.as_ref() == id)
                .map(|p| String::from(p.art_url.as_str()));
            if let Some(art_url) = art_url {
                if is_file_url(&art_url) {
                    let resolved = resolve_local_async(art_url).await.map(Arc::from);
                    if let Some(player) = state.players.iter_mut().find(|p| p.id.as_ref() == id) {
                        player.art = resolved;
                    }
                } else if let Some(player) = state.players.iter_mut().find(|p| p.id.as_ref() == id)
                {
                    resolve_non_file_art(&self.art, &art_tx, player);
                }
            }
        }
        if touched {
            if let Some(player) = state.players.iter().find(|p| p.id.as_ref() == id) {
                self.update_pos(player, false, None);
            }
            return true;
        }
        false
    }

    fn handle_seeked(&self, state: &WatcherState, msg: &Message) {
        let Some(sender) = msg.sender.as_deref() else {
            return;
        };
        let Some(pos_us) = msg.body.first().and_then(Value::as_int) else {
            return;
        };
        let Ok(pos_us) = u64::try_from(pos_us) else {
            return;
        };
        for player in state.players.iter().filter(|p| p.owner == sender) {
            self.update_pos(player, true, Some(pos_us));
        }
    }
}

fn is_file_url(raw: &str) -> bool {
    raw.trim_start()
        .as_bytes()
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"file:"))
}

fn resolve_non_file_art(
    art_store: &Arc<ArtStore>,
    art_tx: &Arc<mpsc::Sender<ArtResult>>,
    player: &mut TrackedPlayer,
) {
    match art_store.resolve_art_url(&player.art_url) {
        ArtOutcome::Immediate(path) => {
            player.art = path.map(Arc::from);
        }
        ArtOutcome::Fetch(url) => {
            player.art = None;
            if art_store.is_fetching_or_full(&url) {
                return;
            }
            let art_url: Arc<str> = Arc::from(url.as_str());
            let store = Arc::clone(art_store);
            let tx = Arc::clone(art_tx);
            spawn(async move {
                let resolved = store.fetch_remote(url).await.map(Arc::from);
                let _ = tx.send(ArtResult { art_url, resolved }).await;
            });
        }
    }
}

fn subscribe_all(bus: &Arc<Connection>) -> Result<(Subscription, Subscription, Subscription), ()> {
    use byard_dbus::Rule;

    let owners = bus
        .subscribe(
            Rule::new(DBUS, "NameOwnerChanged")
                .sender(DBUS)
                .path(DBUS_PATH)
                .first_in("org.mpris.MediaPlayer2"),
        )
        .map_err(|_| ())?;
    let props = bus
        .subscribe(Rule::new(PROPERTIES, "PropertiesChanged").path(PATH))
        .map_err(|_| ())?;
    let seek = bus
        .subscribe(Rule::new(IFACE_PLAYER, "Seeked").path(PATH))
        .map_err(|_| ())?;
    Ok((owners, props, seek))
}

async fn load_player(
    bus: &Connection,
    id: &str,
    owner: &str,
    state: &mut WatcherState,
) -> Option<TrackedPlayer> {
    let player_props = get_all(bus, id, PATH, IFACE_PLAYER).await.ok()?;
    let mut player = TrackedPlayer::new(id, owner, state.bump_added());
    if let Ok(root_props) = get_all(bus, id, PATH, IFACE_ROOT).await {
        apply_root_dict(&mut player, &root_props);
    }
    apply_player_dict(&mut player, &player_props);
    if player.playback == Playback::Playing {
        player.last_played_seq = state.bump_played();
    }
    if is_file_url(&player.art_url) {
        player.art = resolve_local_async(String::from(player.art_url.as_str()))
            .await
            .map(Arc::from);
    }
    Some(player)
}

fn missing_status(label: &str) -> ServiceStatus {
    ServiceStatus {
        state: ServiceState::Missing,
        message: format!("the {label} is not running"),
        owner: None,
    }
}
