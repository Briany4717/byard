//! D-Bus backend for [`crate::power::Power`] on Linux and Unix (RFC-0083 §7,
//! §10, §12).

use std::path::PathBuf;
use std::sync::Arc;

use byard_core::bridge::Stream;
use byard_dbus::{Connection, Error, Event, Message, Rule, Subscription, Value};

use crate::dbus::{Bus, PROPERTIES, Tries, call_action, get_all, get_name_owner, map_error};
use crate::power::backlight::BacklightState;
use crate::power::parse::{
    LOGIN1, LOGIN1_MANAGER, LOGIN1_PATH, LOGIN1_SESSION, MAX_DEVICES, PPD_HADESS, PPD_HADESS_PATH,
    PPD_UPOWER, PPD_UPOWER_PATH, UPOWER, UPOWER_DEVICE_IFACE, UPOWER_DEVICES_PREFIX,
    UPOWER_DISPLAY_DEVICE, UPOWER_PATH, copy_battery, copy_profiles, parse_battery, parse_profiles,
};
use crate::power::{Backlight, Battery, Profiles};
use crate::shared::{Reader, Say, Sources};
use crate::{ServiceError, ServiceState, ServiceStatus};

const NO_DAEMONS: &str = "UPower, logind and power-profiles-daemon are not running";

#[derive(Debug, PartialEq)]
struct Snapshot {
    status: ServiceStatus,
    battery: Option<Battery>,
    devices: Vec<Battery>,
    profiles: Option<Profiles>,
}

#[derive(Clone, Copy)]
struct Daemons(u8);

impl Daemons {
    const UPOWER: u8 = 1 << 0;
    const PPD_UPOWER: u8 = 1 << 1;
    const PPD_HADESS: u8 = 1 << 2;
    const LOGIN1: u8 = 1 << 3;

    const fn empty() -> Self {
        Self(0)
    }

    const fn has(self, flag: u8) -> bool {
        (self.0 & flag) != 0
    }

    const fn any(self) -> bool {
        self.0 != 0
    }

    fn set(&mut self, flag: u8, present: bool) {
        if present {
            self.0 |= flag;
        } else {
            self.0 &= !flag;
        }
    }
}

struct WatcherState {
    daemons: Daemons,
    battery: Option<Battery>,
    devices: Vec<Battery>,
    profiles: Option<Profiles>,
}

impl WatcherState {
    const fn new() -> Self {
        Self {
            daemons: Daemons::empty(),
            battery: None,
            devices: Vec::new(),
            profiles: None,
        }
    }

    fn reset(&mut self) {
        self.daemons = Daemons::empty();
        self.battery = None;
        self.devices.clear();
        self.profiles = None;
    }

    fn status(&self) -> ServiceStatus {
        if self.daemons.any() {
            ServiceStatus::plain(ServiceState::Ready)
        } else {
            ServiceStatus {
                state: ServiceState::Missing,
                message: String::from(NO_DAEMONS),
                owner: None,
            }
        }
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            status: self.status(),
            battery: self.battery.as_ref().map(copy_battery),
            devices: self.devices.iter().map(copy_battery).collect(),
            profiles: self.profiles.as_ref().map(copy_profiles),
        }
    }

    fn active_ppd(&self) -> Option<(&'static str, &'static str)> {
        if self.daemons.has(Daemons::PPD_UPOWER) {
            Some((PPD_UPOWER, PPD_UPOWER_PATH))
        } else if self.daemons.has(Daemons::PPD_HADESS) {
            Some((PPD_HADESS, PPD_HADESS_PATH))
        } else {
            None
        }
    }
}

struct Subscriptions {
    upower_added: Subscription,
    upower_removed: Subscription,
    upower_props: Subscription,
    ppd_upower_props: Subscription,
    ppd_hadess_props: Subscription,
    login1_watch: Subscription,
}

/// Shared D-Bus and backlight runtime state behind [`crate::power::Power`].
pub(super) struct Shared {
    bus: Arc<Bus>,
    sources: Sources<(), Snapshot>,
    backlights: Arc<BacklightState>,
}

impl Shared {
    pub(super) fn new(bus: Bus, backlight_root: PathBuf) -> Self {
        Self {
            bus: Arc::new(bus),
            sources: Sources::default(),
            backlights: Arc::new(BacklightState::new(backlight_root)),
        }
    }

    #[cfg(test)]
    pub(super) fn snapshot_sources_running(&self) -> usize {
        self.sources.running()
    }

    #[cfg(test)]
    pub(super) fn backlight_sources_running(&self) -> usize {
        self.backlights.sources_running()
    }

    fn follow_snapshots(self: &Arc<Self>) -> Reader<Snapshot> {
        let shared = Arc::clone(self);
        self.sources
            .follow((), |say| async move { shared.run_watcher(say).await })
    }

    pub(super) fn status(self: &Arc<Self>) -> impl Stream<Item = ServiceStatus> + Send {
        self.follow_snapshots().each(|snap| ServiceStatus {
            state: snap.status.state,
            message: String::from(snap.status.message.as_str()),
            owner: snap.status.owner.as_deref().map(String::from),
        })
    }

    pub(super) fn battery(self: &Arc<Self>) -> impl Stream<Item = Option<Battery>> + Send {
        self.follow_snapshots()
            .each(|snap| snap.battery.as_ref().map(copy_battery))
    }

    pub(super) fn devices(self: &Arc<Self>) -> impl Stream<Item = Vec<Battery>> + Send {
        self.follow_snapshots()
            .each(|snap| snap.devices.iter().map(copy_battery).collect())
    }

    pub(super) fn profiles(self: &Arc<Self>) -> impl Stream<Item = Option<Profiles>> + Send {
        self.follow_snapshots()
            .each(|snap| snap.profiles.as_ref().map(copy_profiles))
    }

    pub(super) fn backlights(self: &Arc<Self>) -> impl Stream<Item = Vec<Backlight>> + Send {
        self.backlights.follow()
    }

    pub(super) async fn set_profile(&self, name: String) -> Result<(), ServiceError> {
        if name.trim().is_empty() {
            return Err(ServiceError::refused("profile name cannot be empty"));
        }
        let bus = self
            .bus
            .open()
            .await
            .map_err(|err| map_error(err, "power-profiles-daemon", None))?;
        let (dest, path) = active_ppd_owner(&bus).await?;
        call_action(
            &bus,
            Message::call(dest, path, PROPERTIES, "Set")
                .arg(dest)
                .arg("ActiveProfile")
                .arg(Value::Str(name).into_variant()),
        )
        .await
        .map_err(|err| map_error(err, "power-profiles-daemon", None))?;
        Ok(())
    }

    pub(super) async fn set_backlight(&self, id: String, level: f64) -> Result<(), ServiceError> {
        let bus_kind = Arc::clone(&self.bus);
        self.backlights
            .set_level(id, level, move |id, raw| {
                let bus_kind = Arc::clone(&bus_kind);
                async move {
                    let bus = bus_kind
                        .open()
                        .await
                        .map_err(|err| map_error(err, "logind", None))?;
                    let session_path = resolve_session_path(&bus).await?;
                    call_action(
                        &bus,
                        Message::call(LOGIN1, &session_path, LOGIN1_SESSION, "SetBrightness")
                            .arg("backlight")
                            .arg(id)
                            .arg(raw),
                    )
                    .await
                    .map_err(|err| map_error(err, "logind", None))?;
                    Ok(())
                }
            })
            .await
    }

    pub(super) async fn lock(&self) -> Result<(), ServiceError> {
        self.call_session_action("Lock").await
    }

    pub(super) async fn log_out(&self) -> Result<(), ServiceError> {
        self.call_session_action("Terminate").await
    }

    pub(super) async fn suspend(&self) -> Result<(), ServiceError> {
        self.call_manager_action("Suspend").await
    }

    pub(super) async fn hibernate(&self) -> Result<(), ServiceError> {
        self.call_manager_action("Hibernate").await
    }

    pub(super) async fn restart(&self) -> Result<(), ServiceError> {
        self.call_manager_action("Reboot").await
    }

    pub(super) async fn power_off(&self) -> Result<(), ServiceError> {
        self.call_manager_action("PowerOff").await
    }

    async fn call_session_action(&self, member: &str) -> Result<(), ServiceError> {
        let bus = self
            .bus
            .open()
            .await
            .map_err(|err| map_error(err, "logind", None))?;
        let session_path = resolve_session_path(&bus).await?;
        call_action(
            &bus,
            Message::call(LOGIN1, &session_path, LOGIN1_SESSION, member),
        )
        .await
        .map_err(|err| map_error(err, "logind", None))?;
        Ok(())
    }

    async fn call_manager_action(&self, member: &str) -> Result<(), ServiceError> {
        let bus = self
            .bus
            .open()
            .await
            .map_err(|err| map_error(err, "logind", None))?;
        call_action(
            &bus,
            Message::call(LOGIN1, LOGIN1_PATH, LOGIN1_MANAGER, member).arg(false),
        )
        .await
        .map_err(|err| map_error(err, "logind", None))?;
        Ok(())
    }

    async fn run_watcher(&self, say: Say<Snapshot>) {
        let mut tries = Tries::new();
        let mut state = WatcherState::new();

        loop {
            let Ok(bus) = self.bus.open().await else {
                reset_missing(&mut state, &say);
                if !tries.again(&self.bus).await {
                    return;
                }
                continue;
            };

            // Subscribe before querying initial state so no change is missed.
            let Ok(mut subs) = subscribe_all(&bus) else {
                reset_missing(&mut state, &say);
                if !tries.again(&self.bus).await {
                    return;
                }
                continue;
            };

            if initial_load(&bus, &mut state).await.is_err() {
                reset_missing(&mut state, &say);
                if !tries.again(&self.bus).await {
                    return;
                }
                continue;
            }

            say.tell(state.snapshot());

            tries.found();
            let ended = watch_loop(&bus, &mut state, &mut subs, &say).await;
            if ended {
                reset_missing(&mut state, &say);
                if !tries.again(&self.bus).await {
                    return;
                }
            }
        }
    }
}

fn reset_missing(state: &mut WatcherState, say: &Say<Snapshot>) {
    state.reset();
    say.tell(Snapshot {
        status: ServiceStatus {
            state: ServiceState::Missing,
            message: "the system bus is not running".into(),
            owner: None,
        },
        battery: None,
        devices: Vec::new(),
        profiles: None,
    });
}

fn subscribe_all(bus: &Arc<Connection>) -> Result<Subscriptions, Error> {
    let upower_added = bus.subscribe(
        Rule::new(UPOWER, "DeviceAdded")
            .sender(UPOWER)
            .path(UPOWER_PATH),
    )?;
    let upower_removed = bus.subscribe(
        Rule::new(UPOWER, "DeviceRemoved")
            .sender(UPOWER)
            .path(UPOWER_PATH),
    )?;
    let upower_props = bus.subscribe(
        Rule::new(PROPERTIES, "PropertiesChanged")
            .sender(UPOWER)
            .under(UPOWER_DEVICES_PREFIX),
    )?;
    let ppd_upower_props = bus.subscribe(
        Rule::new(PROPERTIES, "PropertiesChanged")
            .sender(PPD_UPOWER)
            .path(PPD_UPOWER_PATH),
    )?;
    let ppd_hadess_props = bus.subscribe(
        Rule::new(PROPERTIES, "PropertiesChanged")
            .sender(PPD_HADESS)
            .path(PPD_HADESS_PATH),
    )?;
    let login1_watch = bus.watch(LOGIN1)?;
    Ok(Subscriptions {
        upower_added,
        upower_removed,
        upower_props,
        ppd_upower_props,
        ppd_hadess_props,
        login1_watch,
    })
}

async fn initial_load(bus: &Connection, state: &mut WatcherState) -> Result<(), Error> {
    state.reset();
    state.daemons.set(
        Daemons::UPOWER,
        get_name_owner(bus, UPOWER).await?.is_some(),
    );
    state.daemons.set(
        Daemons::PPD_UPOWER,
        get_name_owner(bus, PPD_UPOWER).await?.is_some(),
    );
    state.daemons.set(
        Daemons::PPD_HADESS,
        get_name_owner(bus, PPD_HADESS).await?.is_some(),
    );
    state.daemons.set(
        Daemons::LOGIN1,
        get_name_owner(bus, LOGIN1).await?.is_some(),
    );

    if state.daemons.has(Daemons::UPOWER) {
        reload_upower(bus, state).await?;
    }
    reload_active_profiles(bus, state).await?;
    Ok(())
}

async fn watch_loop(
    bus: &Connection,
    state: &mut WatcherState,
    subs: &mut Subscriptions,
    say: &Say<Snapshot>,
) -> bool {
    loop {
        tokio::select! {
            event = subs.upower_added.next() => {
                if handle_upower_added(bus, state, say, event).await {
                    return true;
                }
            }
            event = subs.upower_removed.next() => {
                match event {
                    Ok(Event::Signal(_) | Event::Missed) => {
                        if state.daemons.has(Daemons::UPOWER) {
                            if reload_upower(bus, state).await.is_err() {
                                return true;
                            }
                            say.tell(state.snapshot());
                        }
                    }
                    Ok(Event::Owner(_)) => {}
                    Err(_) => return true,
                }
            }
            event = subs.upower_props.next() => {
                if handle_upower_props(bus, state, say, event).await {
                    return true;
                }
            }
            event = subs.ppd_upower_props.next() => {
                if handle_ppd_upower(bus, state, say, event).await {
                    return true;
                }
            }
            event = subs.ppd_hadess_props.next() => {
                if handle_ppd_hadess(bus, state, say, event).await {
                    return true;
                }
            }
            event = subs.login1_watch.next() => {
                if handle_login1(bus, state, say, event).await {
                    return true;
                }
            }
        }
    }
}

async fn handle_upower_added(
    bus: &Connection,
    state: &mut WatcherState,
    say: &Say<Snapshot>,
    event: Result<Event, Error>,
) -> bool {
    match event {
        Ok(Event::Owner(Some(_))) => {
            state.daemons.set(Daemons::UPOWER, true);
            if reload_upower(bus, state).await.is_err() {
                return true;
            }
            say.tell(state.snapshot());
        }
        Ok(Event::Owner(None)) => {
            state.daemons.set(Daemons::UPOWER, false);
            state.battery = None;
            state.devices.clear();
            say.tell(state.snapshot());
        }
        Ok(Event::Signal(_) | Event::Missed) => {
            if state.daemons.has(Daemons::UPOWER) {
                if reload_upower(bus, state).await.is_err() {
                    return true;
                }
                say.tell(state.snapshot());
            }
        }
        Err(_) => return true,
    }
    false
}

async fn handle_upower_props(
    bus: &Connection,
    state: &mut WatcherState,
    say: &Say<Snapshot>,
    event: Result<Event, Error>,
) -> bool {
    match event {
        Ok(Event::Signal(msg)) => {
            if state.daemons.has(Daemons::UPOWER) {
                let path = msg.path.as_deref();
                if reload_upower_path(bus, state, path).await.is_err() {
                    return true;
                }
                say.tell(state.snapshot());
            }
        }
        Ok(Event::Missed) => {
            if state.daemons.has(Daemons::UPOWER) {
                if reload_upower(bus, state).await.is_err() {
                    return true;
                }
                say.tell(state.snapshot());
            }
        }
        Ok(Event::Owner(_)) => {}
        Err(_) => return true,
    }
    false
}

async fn handle_ppd_upower(
    bus: &Connection,
    state: &mut WatcherState,
    say: &Say<Snapshot>,
    event: Result<Event, Error>,
) -> bool {
    match event {
        Ok(Event::Owner(owner)) => {
            state.daemons.set(Daemons::PPD_UPOWER, owner.is_some());
            if reload_active_profiles(bus, state).await.is_err() {
                return true;
            }
            say.tell(state.snapshot());
        }
        Ok(Event::Signal(_) | Event::Missed) => {
            if state.daemons.has(Daemons::PPD_UPOWER) {
                if reload_active_profiles(bus, state).await.is_err() {
                    return true;
                }
                say.tell(state.snapshot());
            }
        }
        Err(_) => return true,
    }
    false
}

async fn handle_ppd_hadess(
    bus: &Connection,
    state: &mut WatcherState,
    say: &Say<Snapshot>,
    event: Result<Event, Error>,
) -> bool {
    match event {
        Ok(Event::Owner(Some(_))) => {
            state.daemons.set(Daemons::PPD_HADESS, true);
            if !state.daemons.has(Daemons::PPD_UPOWER) {
                if reload_active_profiles(bus, state).await.is_err() {
                    return true;
                }
                say.tell(state.snapshot());
            }
        }
        Ok(Event::Owner(None)) => {
            state.daemons.set(Daemons::PPD_HADESS, false);
            if !state.daemons.has(Daemons::PPD_UPOWER) {
                state.profiles = None;
                say.tell(state.snapshot());
            }
        }
        Ok(Event::Signal(_) | Event::Missed) => {
            if state.daemons.has(Daemons::PPD_HADESS) && !state.daemons.has(Daemons::PPD_UPOWER) {
                if reload_active_profiles(bus, state).await.is_err() {
                    return true;
                }
                say.tell(state.snapshot());
            }
        }
        Err(_) => return true,
    }
    false
}

async fn handle_login1(
    bus: &Connection,
    state: &mut WatcherState,
    say: &Say<Snapshot>,
    event: Result<Event, Error>,
) -> bool {
    match event {
        Ok(Event::Owner(owner)) => {
            state.daemons.set(Daemons::LOGIN1, owner.is_some());
            say.tell(state.snapshot());
        }
        Ok(Event::Missed) => {
            let Ok(owner) = get_name_owner(bus, LOGIN1).await else {
                return true;
            };
            state.daemons.set(Daemons::LOGIN1, owner.is_some());
            say.tell(state.snapshot());
        }
        Ok(Event::Signal(_)) => {}
        Err(_) => return true,
    }
    false
}

async fn reload_upower(bus: &Connection, state: &mut WatcherState) -> Result<(), Error> {
    state.battery = load_display_device(bus).await?;
    state.devices = load_peripheral_devices(bus).await?;
    Ok(())
}

async fn reload_upower_path(
    bus: &Connection,
    state: &mut WatcherState,
    path: Option<&str>,
) -> Result<(), Error> {
    let Some(path) = path else {
        return reload_upower(bus, state).await;
    };
    if path == UPOWER_DISPLAY_DEVICE {
        state.battery = load_display_device(bus).await?;
        return Ok(());
    }
    if !path.starts_with(UPOWER_DEVICES_PREFIX) {
        return Ok(());
    }
    match get_all(bus, UPOWER, path, UPOWER_DEVICE_IFACE).await {
        Ok(props) => {
            if let Some(updated) = parse_battery(path, &props, false) {
                if let Some(existing) = state.devices.iter_mut().find(|d| d.id == updated.id) {
                    *existing = updated;
                } else if state.devices.len() < MAX_DEVICES {
                    state.devices.push(updated);
                }
                sort_devices(&mut state.devices);
            } else {
                state.devices.retain(|d| d.id != path);
            }
            Ok(())
        }
        Err(err) if is_bus_dead(&err) => Err(err),
        Err(_) => reload_upower(bus, state).await,
    }
}

async fn load_display_device(bus: &Connection) -> Result<Option<Battery>, Error> {
    let reply = match bus
        .call(Message::call(
            UPOWER,
            UPOWER_PATH,
            UPOWER,
            "GetDisplayDevice",
        ))
        .await
    {
        Ok(reply) => reply,
        Err(err) if is_bus_dead(&err) => return Err(err),
        Err(_) => return Ok(None),
    };
    let Some(path) = reply.body.into_iter().next().and_then(into_path_string) else {
        return Ok(None);
    };
    match get_all(bus, UPOWER, &path, UPOWER_DEVICE_IFACE).await {
        Ok(props) => Ok(parse_battery(&path, &props, true)),
        Err(err) if is_bus_dead(&err) => Err(err),
        Err(_) => Ok(None),
    }
}

async fn load_peripheral_devices(bus: &Connection) -> Result<Vec<Battery>, Error> {
    let reply = match bus
        .call(Message::call(
            UPOWER,
            UPOWER_PATH,
            UPOWER,
            "EnumerateDevices",
        ))
        .await
    {
        Ok(reply) => reply,
        Err(err) if is_bus_dead(&err) => return Err(err),
        Err(_) => return Ok(Vec::new()),
    };
    let Some(items) = reply.body.into_iter().next().and_then(Value::into_items) else {
        return Ok(Vec::new());
    };

    let mut devices = Vec::new();
    for item in items {
        if devices.len() >= MAX_DEVICES {
            break;
        }
        let Some(path) = into_path_string(item) else {
            continue;
        };
        if path == UPOWER_DISPLAY_DEVICE {
            continue;
        }
        let props = match get_all(bus, UPOWER, &path, UPOWER_DEVICE_IFACE).await {
            Ok(props) => props,
            Err(err) if is_bus_dead(&err) => return Err(err),
            Err(_) => continue,
        };
        if let Some(battery) = parse_battery(&path, &props, false) {
            devices.push(battery);
        }
    }
    sort_devices(&mut devices);
    Ok(devices)
}

fn sort_devices(devices: &mut [Battery]) {
    devices.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
}

async fn reload_active_profiles(bus: &Connection, state: &mut WatcherState) -> Result<(), Error> {
    let Some((dest, path)) = state.active_ppd() else {
        state.profiles = None;
        return Ok(());
    };
    match get_all(bus, dest, path, dest).await {
        Ok(props) => {
            state.profiles = parse_profiles(&props);
            Ok(())
        }
        Err(err) if is_bus_dead(&err) => Err(err),
        Err(_) => {
            state.profiles = None;
            Ok(())
        }
    }
}

async fn active_ppd_owner(bus: &Connection) -> Result<(&'static str, &'static str), ServiceError> {
    if get_name_owner(bus, PPD_UPOWER)
        .await
        .map_err(|err| map_error(err, "power-profiles-daemon", None))?
        .is_some()
    {
        return Ok((PPD_UPOWER, PPD_UPOWER_PATH));
    }
    if get_name_owner(bus, PPD_HADESS)
        .await
        .map_err(|err| map_error(err, "power-profiles-daemon", None))?
        .is_some()
    {
        return Ok((PPD_HADESS, PPD_HADESS_PATH));
    }
    Err(ServiceError::Unavailable {
        service: String::from("power-profiles-daemon"),
    })
}

async fn resolve_session_path(bus: &Connection) -> Result<String, ServiceError> {
    let session_id = match std::env::var("XDG_SESSION_ID") {
        Ok(id) if !id.is_empty() => id,
        _ => String::from("auto"),
    };
    let reply = match call_action(
        bus,
        Message::call(LOGIN1, LOGIN1_PATH, LOGIN1_MANAGER, "GetSession").arg(session_id),
    )
    .await
    {
        Ok(reply) => reply,
        Err(Error::Refused { name, .. })
            if name.contains("NoSuchSession")
                || name.contains("UnknownMethod")
                || name.contains("InvalidArgs") =>
        {
            call_action(
                bus,
                Message::call(LOGIN1, LOGIN1_PATH, LOGIN1_MANAGER, "GetSessionByPID").arg(0u32),
            )
            .await
            .map_err(|err| map_error(err, "logind", None))?
        }
        Err(err) => return Err(map_error(err, "logind", None)),
    };
    reply
        .body
        .into_iter()
        .next()
        .and_then(into_path_string)
        .ok_or_else(|| ServiceError::refused("logind returned no session path"))
}

fn into_path_string(value: Value) -> Option<String> {
    match value {
        Value::Path(path) | Value::Str(path) => Some(path),
        _ => None,
    }
}

const fn is_bus_dead(err: &Error) -> bool {
    matches!(err, Error::NoBus(_) | Error::Closed(_))
}
