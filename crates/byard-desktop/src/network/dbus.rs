//! Linux `NetworkManager` backend over D-Bus (`org.freedesktop.NetworkManager`).

use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use byard_core::bridge::{Stream, feed, next_item};
use byard_dbus::{
    Connection as Bus, Error as BusError, Event, Message, PATIENCE, RETRIES, Rule, Subscription,
    Value,
};
use tokio::sync::Notify;
use tokio::task::AbortHandle;

use super::model::{
    MAX_DEVICES, NM_ACTIVE_CONNECTION_STATE_ACTIVATED, NM_ACTIVE_CONNECTION_STATE_DEACTIVATED,
    NM_DEVICE_TYPE_WIFI, NmState, Security, Snapshot, build_wifi_settings, reason_text,
    with_updated_password,
};
use super::sync::{Reload, handle_signal, read_device_paths, read_full_state, reload_state};
use super::{Connection, WifiNetwork};
use crate::dbus::{BusHandle, PROPERTIES, get_prop, map_error, set_prop};
use crate::error::ServiceError;
use crate::shared::{Say, Sources, spawn};
use crate::status::ServiceStatus;

pub(super) const NM: &str = "org.freedesktop.NetworkManager";
pub(super) const NM_PATH: &str = "/org/freedesktop/NetworkManager";
pub(super) const NM_SETTINGS_PATH: &str = "/org/freedesktop/NetworkManager/Settings";
pub(super) const NM_SETTINGS_IFACE: &str = "org.freedesktop.NetworkManager.Settings";
pub(super) const NM_SETTINGS_CONN_IFACE: &str =
    "org.freedesktop.NetworkManager.Settings.Connection";
pub(super) const NM_DEVICE_IFACE: &str = "org.freedesktop.NetworkManager.Device";
pub(super) const NM_WIRELESS_IFACE: &str = "org.freedesktop.NetworkManager.Device.Wireless";
pub(super) const NM_AP_IFACE: &str = "org.freedesktop.NetworkManager.AccessPoint";
pub(super) const NM_ACTIVE_IFACE: &str = "org.freedesktop.NetworkManager.Connection.Active";

const SERVICE_LABEL: &str = "NetworkManager";

#[derive(Default)]
struct ScanHint {
    live: bool,
    radio_on: bool,
    wireless: Vec<String>,
}

/// Aborts the background Wi-Fi scan task immediately when the last `wifi()`
/// stream is dropped.
struct ScanSession {
    abort: AbortHandle,
}

impl Drop for ScanSession {
    fn drop(&mut self) {
        self.abort.abort();
    }
}

struct Inner {
    bus: BusHandle,
    scan_interval: Duration,
    sources: Sources<(), Arc<Snapshot>>,
    scanner: Mutex<Weak<ScanSession>>,
    scan_wake: Arc<Notify>,
    scan_hint: Mutex<ScanHint>,
}

/// Linux `NetworkManager` backend.
pub(super) struct Backend {
    inner: Arc<Inner>,
}

impl Backend {
    pub(super) fn system(scan_interval: Duration) -> Self {
        Self::new(BusHandle::default(), scan_interval)
    }

    #[cfg(test)]
    pub(super) fn on_address(address: impl Into<Arc<str>>, scan_interval: Duration) -> Self {
        Self::new(BusHandle::on_address(address), scan_interval)
    }

    fn new(bus: BusHandle, scan_interval: Duration) -> Self {
        Self {
            inner: Arc::new(Inner {
                bus,
                scan_interval,
                sources: Sources::default(),
                scanner: Mutex::new(Weak::new()),
                scan_wake: Arc::new(Notify::new()),
                scan_hint: Mutex::new(ScanHint::default()),
            }),
        }
    }

    fn follow_monitor(&self) -> crate::shared::Reader<Arc<Snapshot>> {
        let inner = Arc::clone(&self.inner);
        self.inner
            .sources
            .follow((), move |say| monitor(inner, say))
    }

    pub(super) fn status(&self) -> impl Stream<Item = ServiceStatus> + use<> {
        self.follow_monitor().each_distinct(
            |a, b| a.status == b.status,
            |s| ServiceStatus {
                state: s.status.state,
                message: s.status.message.as_str().into(),
                owner: s.status.owner.as_deref().map(Into::into),
            },
        )
    }

    pub(super) fn connection(&self) -> impl Stream<Item = Option<Connection>> + use<> {
        self.follow_monitor().each_distinct(
            |a, b| a.connection == b.connection,
            |s| {
                s.connection.as_ref().map(|c| Connection {
                    kind: c.kind.as_str().into(),
                    name: c.name.as_str().into(),
                    bars: c.bars,
                    reach: c.reach,
                    vpn: c.vpn,
                })
            },
        )
    }

    pub(super) fn wifi(&self) -> impl Stream<Item = Vec<WifiNetwork>> + use<> {
        let session = acquire_scanner(&self.inner);
        let inner = self.follow_monitor().each_distinct(
            |a, b| a.wifi == b.wifi,
            |s| {
                s.wifi
                    .iter()
                    .map(|w| WifiNetwork {
                        id: w.id.as_str().into(),
                        name: w.name.as_str().into(),
                        bars: w.bars,
                        secure: w.secure,
                        known: w.known,
                        active: w.active,
                    })
                    .collect()
            },
        );
        // Hold `session` in the returned stream future so dropping the last
        // `wifi()` stream aborts scanning immediately without lingering.
        feed(move |tx| async move {
            let _session = session;
            let mut inner = std::pin::pin!(inner);
            while let Some(item) = next_item(&mut inner).await {
                if tx.send(item).await.is_err() {
                    return;
                }
            }
        })
    }

    pub(super) fn radio(&self) -> impl Stream<Item = Option<bool>> + use<> {
        self.follow_monitor()
            .each_distinct(|a, b| a.radio == b.radio, |snap| snap.radio)
    }

    #[cfg(test)]
    pub(super) fn running_sources(&self) -> usize {
        self.inner.sources.running()
    }

    pub(super) async fn join(
        &self,
        id: String,
        password: Option<String>,
    ) -> Result<(), ServiceError> {
        let bus = self
            .inner
            .bus
            .open()
            .await
            .map_err(|e| map_error(SERVICE_LABEL, e))?;
        let state = read_full_state(&bus)
            .await
            .map_err(|e| map_error(SERVICE_LABEL, e))?;
        let Some(target) = state.find_join_target(&id) else {
            return Err(ServiceError::Gone { id });
        };
        if target.security == Security::Enterprise {
            return Err(ServiceError::unsupported(
                "enterprise Wi-Fi requires a full network editor",
            ));
        }

        // Subscribe before activation so fast transitions cannot be missed.
        let mut state_sub = bus
            .subscribe(
                Rule::new(NM_ACTIVE_IFACE, "StateChanged")
                    .sender(NM)
                    .under(NM_PATH),
            )
            .map_err(|e| map_error(SERVICE_LABEL, e))?;
        let mut prop_sub = bus
            .subscribe(
                Rule::new(PROPERTIES, "PropertiesChanged")
                    .sender(NM)
                    .under(NM_PATH),
            )
            .map_err(|e| map_error(SERVICE_LABEL, e))?;

        let active_path = activate_target(&bus, target, password.as_deref()).await?;

        if let Ok(val) = get_prop(&bus, NM, &active_path, NM_ACTIVE_IFACE, "State").await
            && val.as_int() == Some(i64::from(NM_ACTIVE_CONNECTION_STATE_ACTIVATED))
        {
            return Ok(());
        }
        wait_for_activation(&active_path, &mut state_sub, &mut prop_sub).await
    }

    pub(super) async fn leave(&self, id: String) -> Result<(), ServiceError> {
        let bus = self
            .inner
            .bus
            .open()
            .await
            .map_err(|e| map_error(SERVICE_LABEL, e))?;
        let state = read_full_state(&bus)
            .await
            .map_err(|e| map_error(SERVICE_LABEL, e))?;
        let Some(active_path) = state.find_leave_target(&id) else {
            return Err(ServiceError::Gone { id });
        };
        let deactivate =
            Message::call(NM, NM_PATH, NM, "DeactivateConnection").arg(Value::Path(active_path));
        bus.call_within(deactivate, Duration::from_secs(2))
            .await
            .map_err(|e| map_error(SERVICE_LABEL, e))?;
        Ok(())
    }

    pub(super) async fn set_radio(&self, on: bool) -> Result<(), ServiceError> {
        let bus = self
            .inner
            .bus
            .open()
            .await
            .map_err(|e| map_error(SERVICE_LABEL, e))?;
        let devices = read_device_paths(&bus)
            .await
            .map_err(|e| map_error(SERVICE_LABEL, e))?;
        let mut has_wifi = false;
        for dev_path in devices.into_iter().take(MAX_DEVICES) {
            if let Ok(val) = get_prop(&bus, NM, &dev_path, NM_DEVICE_IFACE, "DeviceType").await {
                if val.as_int() == Some(i64::from(NM_DEVICE_TYPE_WIFI)) {
                    has_wifi = true;
                    break;
                }
            }
        }
        if !has_wifi {
            return Err(ServiceError::unsupported("no Wi-Fi device is available"));
        }
        set_prop(&bus, NM, NM_PATH, NM, "WirelessEnabled", Value::Bool(on))
            .await
            .map_err(|e| map_error(SERVICE_LABEL, e))?;
        if on {
            self.inner.scan_wake.notify_one();
        }
        Ok(())
    }
}

async fn activate_target(
    bus: &Bus,
    target: super::model::JoinTarget,
    password: Option<&str>,
) -> Result<String, ServiceError> {
    if let Some(conn_path) = target.saved_conn_path {
        if let Some(pw) = password {
            if target.security.is_secure() && pw.is_empty() {
                return Err(ServiceError::refused(
                    "a password is required to join this network",
                ));
            }
            let get_msg = Message::call(NM, &conn_path, NM_SETTINGS_CONN_IFACE, "GetSettings");
            let reply = bus
                .call_within(get_msg, PATIENCE)
                .await
                .map_err(|e| map_error(SERVICE_LABEL, e))?;
            let settings = reply
                .body
                .into_iter()
                .next()
                .ok_or_else(|| ServiceError::refused("empty connection settings"))?;
            let updated = with_updated_password(settings, target.security, pw);
            let upd = Message::call(NM, &conn_path, NM_SETTINGS_CONN_IFACE, "Update").arg(updated);
            bus.call_within(upd, PATIENCE)
                .await
                .map_err(|e| map_error(SERVICE_LABEL, e))?;
        }
        let act = Message::call(NM, NM_PATH, NM, "ActivateConnection")
            .arg(Value::Path(conn_path))
            .arg(Value::Path(target.device_path))
            .arg(Value::Path(target.ap_path));
        let reply = bus
            .call_within(act, PATIENCE)
            .await
            .map_err(|e| map_error(SERVICE_LABEL, e))?;
        reply
            .body
            .into_iter()
            .next()
            .and_then(Value::into_string)
            .ok_or_else(|| ServiceError::refused("missing active connection path"))
    } else {
        if target.security.is_secure() && password.is_none_or(str::is_empty) {
            return Err(ServiceError::refused(
                "a password is required to join this network",
            ));
        }
        let settings = build_wifi_settings(&target.ssid_bytes, target.security, password);
        let add = Message::call(NM, NM_PATH, NM, "AddAndActivateConnection")
            .arg(settings)
            .arg(Value::Path(target.device_path))
            .arg(Value::Path(target.ap_path));
        let reply = bus
            .call_within(add, PATIENCE)
            .await
            .map_err(|e| map_error(SERVICE_LABEL, e))?;
        reply
            .body
            .into_iter()
            .nth(1)
            .and_then(Value::into_string)
            .ok_or_else(|| ServiceError::refused("missing active connection path"))
    }
}

async fn wait_for_activation(
    active_path: &str,
    state_sub: &mut Subscription,
    prop_sub: &mut Subscription,
) -> Result<(), ServiceError> {
    let deadline = tokio::time::sleep(PATIENCE);
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            () = &mut deadline => return Err(ServiceError::refused("connection timed out")),
            ev = state_sub.next() => match ev {
                Ok(Event::Signal(msg)) if msg.path.as_deref() == Some(active_path) => {
                    let st = msg
                        .body
                        .first()
                        .and_then(Value::as_int)
                        .and_then(|v| u32::try_from(v).ok())
                        .unwrap_or(0);
                    let reason = msg
                        .body
                        .get(1)
                        .and_then(Value::as_int)
                        .and_then(|v| u32::try_from(v).ok())
                        .unwrap_or(0);
                    if st == NM_ACTIVE_CONNECTION_STATE_ACTIVATED {
                        return Ok(());
                    }
                    if st == NM_ACTIVE_CONNECTION_STATE_DEACTIVATED {
                        return Err(ServiceError::refused(reason_text(reason)));
                    }
                }
                Ok(Event::Owner(None)) | Err(_) => {
                    return Err(ServiceError::Unavailable { service: SERVICE_LABEL.into() });
                }
                _ => {}
            },
            ev = prop_sub.next() => {
                if let Ok(Event::Signal(msg)) = ev
                    && msg.path.as_deref() == Some(active_path)
                    && msg.body.first().and_then(Value::as_str) == Some(NM_ACTIVE_IFACE)
                    && let Some(st) = msg
                        .body
                        .get(1)
                        .and_then(|c| c.get("State"))
                        .and_then(Value::as_int)
                        .and_then(|v| u32::try_from(v).ok())
                {
                    if st == NM_ACTIVE_CONNECTION_STATE_ACTIVATED {
                        return Ok(());
                    }
                    if st == NM_ACTIVE_CONNECTION_STATE_DEACTIVATED {
                        return Err(ServiceError::refused(reason_text(0)));
                    }
                }
            }
        }
    }
}

fn acquire_scanner(inner: &Arc<Inner>) -> Arc<ScanSession> {
    let mut slot = lock(&inner.scanner);
    if let Some(existing) = slot.upgrade() {
        return existing;
    }
    let handle = spawn(scan_loop(Arc::clone(inner)));
    let session = Arc::new(ScanSession {
        abort: handle.abort_handle(),
    });
    *slot = Arc::downgrade(&session);
    session
}

async fn scan_loop(inner: Arc<Inner>) {
    let mut bus: Option<Arc<Bus>> = None;
    loop {
        let (live, radio_on, wireless) = {
            let h = lock(&inner.scan_hint);
            (
                h.live,
                h.radio_on,
                h.wireless
                    .iter()
                    .map(|s| s.as_str().into())
                    .collect::<Vec<String>>(),
            )
        };
        if !live || !radio_on || wireless.is_empty() {
            inner.scan_wake.notified().await;
            continue;
        }
        let conn = if let Some(existing) = bus.as_ref() {
            Arc::clone(existing)
        } else if let Ok(opened) = inner.bus.open().await {
            bus = Some(Arc::clone(&opened));
            opened
        } else {
            tokio::select! {
                () = tokio::time::sleep(inner.scan_interval) => {}
                () = inner.scan_wake.notified() => {}
            }
            continue;
        };
        for dev_path in &wireless {
            let req = Message::call(NM, dev_path, NM_WIRELESS_IFACE, "RequestScan")
                .arg(Value::record([]));
            if let Err(err) = conn.call_within(req, Duration::from_secs(2)).await
                && matches!(err, BusError::Closed(_) | BusError::NoBus(_))
            {
                bus = None;
                break;
            }
        }
        tokio::select! {
            () = tokio::time::sleep(inner.scan_interval) => {}
            () = inner.scan_wake.notified() => {}
        }
    }
}

fn update_scan_hint(inner: &Inner, live: bool, state: &NmState) {
    let mut hint = lock(&inner.scan_hint);
    let was_ready = hint.live && hint.radio_on && !hint.wireless.is_empty();
    hint.live = live;
    hint.radio_on = live && state.wireless_enabled && state.wireless_hw_enabled;
    hint.wireless = if live {
        state.wireless_devices()
    } else {
        Vec::new()
    };
    let is_ready = hint.live && hint.radio_on && !hint.wireless.is_empty();
    drop(hint);
    if is_ready && !was_ready {
        inner.scan_wake.notify_one();
    }
}

async fn monitor(inner: Arc<Inner>, say: Say<Arc<Snapshot>>) {
    let mut retries = RETRIES.iter();
    loop {
        if let Ok(bus) = inner.bus.open().await {
            if monitor_on(&inner, &bus, &say).await {
                retries = RETRIES.iter();
            }
        } else {
            update_scan_hint(&inner, false, &NmState::default());
            say.tell(Arc::new(Snapshot::missing()));
        }
        if let Some(&wait) = retries.next() {
            tokio::time::sleep(wait).await;
        } else {
            inner.bus.wait_for_bus().await;
            retries = RETRIES.iter();
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Kind {
    Props,
    DeviceAdded,
    DeviceRemoved,
    StateChanged,
    ApAdded,
    ApRemoved,
    NewConn,
    ConnRemoved,
    ConnUpdated,
    ActiveState,
}

struct Subs {
    props: Subscription,
    dev_add: Subscription,
    dev_rem: Subscription,
    state: Subscription,
    ap_add: Subscription,
    ap_rem: Subscription,
    conn_new: Subscription,
    conn_rem: Subscription,
    conn_upd: Subscription,
    ac_state: Subscription,
}

impl Subs {
    fn open(bus: &Arc<Bus>) -> Result<Self, BusError> {
        Ok(Self {
            props: bus.subscribe(
                Rule::new(PROPERTIES, "PropertiesChanged")
                    .sender(NM)
                    .under(NM_PATH),
            )?,
            dev_add: bus.subscribe(Rule::new(NM, "DeviceAdded").sender(NM).path(NM_PATH))?,
            dev_rem: bus.subscribe(Rule::new(NM, "DeviceRemoved").sender(NM).path(NM_PATH))?,
            state: bus.subscribe(Rule::new(NM, "StateChanged").sender(NM).path(NM_PATH))?,
            ap_add: bus.subscribe(
                Rule::new(NM_WIRELESS_IFACE, "AccessPointAdded")
                    .sender(NM)
                    .under(NM_PATH),
            )?,
            ap_rem: bus.subscribe(
                Rule::new(NM_WIRELESS_IFACE, "AccessPointRemoved")
                    .sender(NM)
                    .under(NM_PATH),
            )?,
            conn_new: bus.subscribe(
                Rule::new(NM_SETTINGS_IFACE, "NewConnection")
                    .sender(NM)
                    .path(NM_SETTINGS_PATH),
            )?,
            conn_rem: bus.subscribe(
                Rule::new(NM_SETTINGS_IFACE, "ConnectionRemoved")
                    .sender(NM)
                    .path(NM_SETTINGS_PATH),
            )?,
            conn_upd: bus.subscribe(
                Rule::new(NM_SETTINGS_CONN_IFACE, "Updated")
                    .sender(NM)
                    .under(NM_SETTINGS_PATH),
            )?,
            ac_state: bus.subscribe(
                Rule::new(NM_ACTIVE_IFACE, "StateChanged")
                    .sender(NM)
                    .under(NM_PATH),
            )?,
        })
    }

    async fn next(&mut self) -> Option<(Kind, Event)> {
        tokio::select! {
            ev = self.props.next() => ev.ok().map(|e| (Kind::Props, e)),
            ev = self.dev_add.next() => ev.ok().map(|e| (Kind::DeviceAdded, e)),
            ev = self.dev_rem.next() => ev.ok().map(|e| (Kind::DeviceRemoved, e)),
            ev = self.state.next() => ev.ok().map(|e| (Kind::StateChanged, e)),
            ev = self.ap_add.next() => ev.ok().map(|e| (Kind::ApAdded, e)),
            ev = self.ap_rem.next() => ev.ok().map(|e| (Kind::ApRemoved, e)),
            ev = self.conn_new.next() => ev.ok().map(|e| (Kind::NewConn, e)),
            ev = self.conn_rem.next() => ev.ok().map(|e| (Kind::ConnRemoved, e)),
            ev = self.conn_upd.next() => ev.ok().map(|e| (Kind::ConnUpdated, e)),
            ev = self.ac_state.next() => ev.ok().map(|e| (Kind::ActiveState, e)),
        }
    }
}

async fn monitor_on(inner: &Inner, bus: &Arc<Bus>, say: &Say<Arc<Snapshot>>) -> bool {
    let Ok(mut subs) = Subs::open(bus) else {
        return false;
    };
    let mut state = NmState::default();
    let mut live = false;
    let mut heard = false;
    let mut reported_missing = false;

    while let Some((kind, event)) = subs.next().await {
        heard = true;
        match (kind, event) {
            (Kind::Props, Event::Owner(None)) => {
                if live || !reported_missing {
                    state.clear();
                    live = false;
                    reported_missing = true;
                    update_scan_hint(inner, false, &state);
                    say.tell(Arc::new(Snapshot::missing()));
                }
            }
            (Kind::Props, Event::Owner(Some(_)) | Event::Missed) | (_, Event::Missed) => {
                match reload_state(bus, &mut state).await {
                    Reload::Ready => {
                        live = true;
                        reported_missing = false;
                        update_scan_hint(inner, true, &state);
                        say.tell(Arc::new(state.snapshot()));
                    }
                    Reload::Denied(msg) => {
                        state.clear();
                        live = false;
                        reported_missing = false;
                        update_scan_hint(inner, false, &state);
                        say.tell(Arc::new(Snapshot::denied(msg)));
                    }
                    Reload::Missing => {
                        if matches!(kind, Kind::Props) {
                            state.clear();
                            live = false;
                            reported_missing = true;
                            update_scan_hint(inner, false, &state);
                            say.tell(Arc::new(Snapshot::missing()));
                        }
                    }
                }
            }
            (_, Event::Owner(None)) => {
                if live {
                    state.clear();
                    live = false;
                    reported_missing = true;
                    update_scan_hint(inner, false, &state);
                    say.tell(Arc::new(Snapshot::missing()));
                }
            }
            (_, Event::Owner(Some(_))) => {}
            (kind, Event::Signal(msg)) => {
                if live && handle_signal(bus, &mut state, kind, &msg).await {
                    update_scan_hint(inner, true, &state);
                    say.tell(Arc::new(state.snapshot()));
                }
            }
        }
    }
    heard
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
