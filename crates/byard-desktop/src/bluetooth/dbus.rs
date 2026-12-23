//! D-Bus backend for `Bluetooth` talking to `org.bluez`.

use std::sync::Arc;

use byard_core::bridge::Stream;
use byard_dbus::{Connection, DEADLINE, Event, Message, PATIENCE, RETRIES, Rule, Value};

use super::BluetoothDevice;
use super::model::{ADAPTER_IFACE, BluezState, DEVICE_IFACE, SERVICE, Snapshot};
use crate::dbus::{BusHandle, OBJECT_MANAGER, PROPERTIES, denied_message, map_error, set_prop};
use crate::error::ServiceError;
use crate::shared::{Reader, Say, Sources};
use crate::status::ServiceStatus;

pub(super) struct Backend {
    bus: Arc<BusHandle>,
    sources: Sources<(), Arc<Snapshot>>,
}

impl Backend {
    pub(super) fn system() -> Self {
        Self {
            bus: Arc::new(BusHandle::default()),
            sources: Sources::default(),
        }
    }

    #[cfg(test)]
    pub(super) fn on_address(address: impl Into<Arc<str>>) -> Self {
        Self {
            bus: Arc::new(BusHandle::on_address(address)),
            sources: Sources::default(),
        }
    }

    pub(super) fn status(&self) -> impl Stream<Item = ServiceStatus> + use<> {
        self.monitor().each_distinct(
            |a, b| a.status == b.status,
            |snapshot| copy_status(&snapshot.status),
        )
    }

    pub(super) fn radio(&self) -> impl Stream<Item = Option<bool>> + use<> {
        self.monitor()
            .each_distinct(|a, b| a.radio == b.radio, |snapshot| snapshot.radio)
    }

    pub(super) fn devices(&self) -> impl Stream<Item = Vec<BluetoothDevice>> + use<> {
        self.monitor().each_distinct(
            |a, b| a.devices == b.devices,
            |snapshot| snapshot.devices.iter().map(copy_device).collect(),
        )
    }

    pub(super) async fn set_radio(&self, on: bool) -> Result<(), ServiceError> {
        let conn = self
            .bus
            .open()
            .await
            .map_err(|err| map_error(SERVICE, err))?;
        let state = fetch_state(&conn).await?;
        let paths = state.adapter_paths();
        if paths.is_empty() {
            return Err(ServiceError::unsupported("no Bluetooth adapter found"));
        }
        for path in paths {
            set_prop(
                &conn,
                SERVICE,
                &path,
                ADAPTER_IFACE,
                "Powered",
                Value::Bool(on),
            )
            .await
            .map_err(|err| map_error(SERVICE, err))?;
        }
        Ok(())
    }

    pub(super) async fn connect(&self, id: String) -> Result<(), ServiceError> {
        let conn = self
            .bus
            .open()
            .await
            .map_err(|err| map_error(SERVICE, err))?;
        let state = fetch_state(&conn).await?;
        let Some((path, paired)) = state.find_device(&id) else {
            return Err(ServiceError::Gone { id });
        };
        if !paired {
            return Err(ServiceError::refused(
                "pairing is not supported; pair this device first",
            ));
        }
        conn.call_within(
            Message::call(SERVICE, &path, DEVICE_IFACE, "Connect"),
            PATIENCE,
        )
        .await
        .map_err(|err| map_error(SERVICE, err))?;
        Ok(())
    }

    pub(super) async fn disconnect(&self, id: String) -> Result<(), ServiceError> {
        let conn = self
            .bus
            .open()
            .await
            .map_err(|err| map_error(SERVICE, err))?;
        let state = fetch_state(&conn).await?;
        let Some((path, _)) = state.find_device(&id) else {
            return Err(ServiceError::Gone { id });
        };
        conn.call_within(
            Message::call(SERVICE, &path, DEVICE_IFACE, "Disconnect"),
            DEADLINE,
        )
        .await
        .map_err(|err| map_error(SERVICE, err))?;
        Ok(())
    }

    fn monitor(&self) -> Reader<Arc<Snapshot>> {
        let bus = Arc::clone(&self.bus);
        self.sources.follow((), move |say| run(bus, say))
    }

    #[cfg(test)]
    pub(super) fn running(&self) -> usize {
        self.sources.running()
    }
}

async fn run(bus: Arc<BusHandle>, say: Say<Arc<Snapshot>>) {
    let mut retries = RETRIES.iter();
    loop {
        if let Ok(conn) = bus.open().await {
            if run_on(&conn, &say).await {
                retries = RETRIES.iter();
            }
        }
        say.tell(Arc::new(Snapshot::missing()));
        if let Some(&wait) = retries.next() {
            tokio::time::sleep(wait).await;
        } else {
            bus.wait_for_bus().await;
            retries = RETRIES.iter();
        }
    }
}

enum Incoming {
    Added(Event),
    Removed(Event),
    Changed(Event),
}

enum OwnerState {
    Absent,
    Denied(Arc<str>),
    Ready(Arc<str>),
}

impl OwnerState {
    fn current(&self) -> Option<&Arc<str>> {
        match self {
            Self::Absent => None,
            Self::Denied(name) | Self::Ready(name) => Some(name),
        }
    }

    fn is_ready(&self) -> bool {
        matches!(self, Self::Ready(_))
    }
}

enum SyncOutcome {
    Ready,
    Denied,
    Missing,
}

async fn run_on(conn: &Arc<Connection>, say: &Say<Arc<Snapshot>>) -> bool {
    let Ok(mut added) = conn.subscribe(
        Rule::new(OBJECT_MANAGER, "InterfacesAdded")
            .sender(SERVICE)
            .path("/"),
    ) else {
        return false;
    };
    let Ok(mut removed) = conn.subscribe(
        Rule::new(OBJECT_MANAGER, "InterfacesRemoved")
            .sender(SERVICE)
            .path("/"),
    ) else {
        return false;
    };
    let Ok(mut changed) = conn.subscribe(
        Rule::new(PROPERTIES, "PropertiesChanged")
            .sender(SERVICE)
            .under("/org/bluez"),
    ) else {
        return false;
    };

    let mut state = BluezState::default();
    let mut owner = OwnerState::Absent;
    let mut heard = false;

    loop {
        let incoming = tokio::select! {
            ev = added.next() => match ev {
                Ok(event) => Incoming::Added(event),
                Err(_) => return heard,
            },
            ev = removed.next() => match ev {
                Ok(event) => Incoming::Removed(event),
                Err(_) => return heard,
            },
            ev = changed.next() => match ev {
                Ok(event) => Incoming::Changed(event),
                Err(_) => return heard,
            },
        };
        heard = true;
        handle_event(incoming, conn, &mut state, &mut owner, say).await;
    }
}

async fn handle_event(
    incoming: Incoming,
    conn: &Connection,
    state: &mut BluezState,
    owner: &mut OwnerState,
    say: &Say<Arc<Snapshot>>,
) {
    match incoming {
        Incoming::Added(Event::Owner(None)) => {
            *owner = OwnerState::Absent;
            state.clear();
            say.tell(Arc::new(Snapshot::missing()));
        }
        Incoming::Added(Event::Owner(Some(new_owner))) => {
            if owner.current() != Some(&new_owner) {
                *owner = match sync_state(conn, state, say).await {
                    SyncOutcome::Ready => OwnerState::Ready(new_owner),
                    SyncOutcome::Denied => OwnerState::Denied(new_owner),
                    SyncOutcome::Missing => OwnerState::Absent,
                };
            }
        }
        Incoming::Removed(Event::Owner(_)) | Incoming::Changed(Event::Owner(_)) => {}
        Incoming::Added(Event::Missed)
        | Incoming::Removed(Event::Missed)
        | Incoming::Changed(Event::Missed) => {
            if owner.is_ready() {
                match sync_state(conn, state, say).await {
                    SyncOutcome::Ready => {}
                    SyncOutcome::Denied => {
                        if let OwnerState::Ready(cur) = std::mem::replace(owner, OwnerState::Absent)
                        {
                            *owner = OwnerState::Denied(cur);
                        }
                    }
                    SyncOutcome::Missing => *owner = OwnerState::Absent,
                }
            }
        }
        Incoming::Added(Event::Signal(signal)) => {
            if owner.is_ready()
                && let [path, ifaces] = &signal.body[..]
                && let Some(path) = path.as_str()
            {
                state.apply_interfaces_added(path, ifaces);
                say.tell(Arc::new(state.snapshot()));
            }
        }
        Incoming::Removed(Event::Signal(signal)) => {
            if owner.is_ready()
                && let [path, ifaces] = &signal.body[..]
                && let Some(path) = path.as_str()
            {
                state.apply_interfaces_removed(path, ifaces);
                say.tell(Arc::new(state.snapshot()));
            }
        }
        Incoming::Changed(Event::Signal(signal)) => {
            if owner.is_ready()
                && let Some(path) = signal.path.as_deref()
                && let [iface, props, invalidated] = &signal.body[..]
                && let Some(iface) = iface.as_str()
            {
                state.apply_properties_changed(path, iface, props, invalidated);
                say.tell(Arc::new(state.snapshot()));
            }
        }
    }
}

async fn sync_state(
    conn: &Connection,
    state: &mut BluezState,
    say: &Say<Arc<Snapshot>>,
) -> SyncOutcome {
    state.clear();
    match get_managed_objects(conn).await {
        Ok(objects) => {
            state.apply_managed_objects(&objects);
            say.tell(Arc::new(state.snapshot()));
            SyncOutcome::Ready
        }
        Err(err) => {
            if let Some(msg) = denied_message(&err) {
                say.tell(Arc::new(Snapshot::denied(msg)));
                SyncOutcome::Denied
            } else {
                say.tell(Arc::new(Snapshot::missing()));
                SyncOutcome::Missing
            }
        }
    }
}

async fn get_managed_objects(conn: &Connection) -> Result<Value, byard_dbus::Error> {
    let answer = conn
        .call(Message::call(
            SERVICE,
            "/",
            OBJECT_MANAGER,
            "GetManagedObjects",
        ))
        .await?;
    answer
        .body
        .into_iter()
        .next()
        .ok_or(byard_dbus::Error::Invalid("empty GetManagedObjects reply"))
}

async fn fetch_state(conn: &Connection) -> Result<BluezState, ServiceError> {
    let objects = get_managed_objects(conn)
        .await
        .map_err(|err| map_error(SERVICE, err))?;
    let mut state = BluezState::default();
    state.apply_managed_objects(&objects);
    Ok(state)
}

fn copy_status(status: &ServiceStatus) -> ServiceStatus {
    ServiceStatus {
        state: status.state,
        message: status.message.as_str().into(),
        owner: status.owner.as_deref().map(Into::into),
    }
}

fn copy_device(device: &BluetoothDevice) -> BluetoothDevice {
    BluetoothDevice {
        id: device.id.as_str().into(),
        name: device.name.as_str().into(),
        icon: device.icon.as_str().into(),
        connected: device.connected,
        paired: device.paired,
        level: device.level,
    }
}
