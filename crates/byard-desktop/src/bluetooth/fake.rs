//! Fake `BlueZ` D-Bus daemon and value builders used by `bluetooth::tests`.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use byard_dbus::{Ask, Connection, Fault, Message, OwnedName, Ownership, Served, Value};

use super::super::model::{ADAPTER_IFACE, BATTERY_IFACE, DEVICE_IFACE, SERVICE};
use crate::dbus::{OBJECT_MANAGER, PROPERTIES};

pub(super) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(super) fn adapter_props(powered: bool) -> Value {
    Value::record([("Powered", Value::Bool(powered))])
}

pub(super) fn device_props(
    addr: &str,
    alias: &str,
    name: &str,
    icon: &str,
    conn: bool,
    paired: bool,
) -> Value {
    Value::record([
        ("Address", Value::Str(addr.into())),
        ("Alias", Value::Str(alias.into())),
        ("Name", Value::Str(name.into())),
        ("Icon", Value::Str(icon.into())),
        ("Connected", Value::Bool(conn)),
        ("Paired", Value::Bool(paired)),
    ])
}

pub(super) fn battery_props(percentage: u8) -> Value {
    Value::record([("Percentage", Value::Byte(percentage))])
}

pub(super) fn managed_objects(entries: Vec<(&str, Value)>) -> Value {
    let items = entries
        .into_iter()
        .map(|(p, i)| (Value::Path(p.into()), i))
        .collect();
    Value::dict("o", "a{sa{sv}}", items)
}

pub(super) fn iface_map(entries: Vec<(&str, Value)>) -> Value {
    let items = entries
        .into_iter()
        .map(|(i, p)| (Value::Str(i.into()), p))
        .collect();
    Value::dict("s", "a{sv}", items)
}

#[derive(Default)]
struct FakeAdapter {
    powered: bool,
}

pub(super) struct FakeDevice {
    pub(super) address: String,
    pub(super) alias: String,
    pub(super) name: String,
    pub(super) icon: String,
    pub(super) connected: bool,
    pub(super) paired: bool,
    pub(super) battery: Option<u8>,
}

#[derive(Default)]
pub(super) struct FakeModel {
    adapters: BTreeMap<String, FakeAdapter>,
    devices: BTreeMap<String, FakeDevice>,
    pub(super) deny_all: bool,
}

impl FakeModel {
    fn to_managed_objects(&self) -> Value {
        let mut entries = Vec::new();
        for (path, adapter) in &self.adapters {
            entries.push((
                Value::Path(path.as_str().into()),
                iface_map(vec![(ADAPTER_IFACE, adapter_props(adapter.powered))]),
            ));
        }
        for (path, dev) in &self.devices {
            let mut ifaces = vec![(
                DEVICE_IFACE,
                device_props(
                    &dev.address,
                    &dev.alias,
                    &dev.name,
                    &dev.icon,
                    dev.connected,
                    dev.paired,
                ),
            )];
            if let Some(pct) = dev.battery {
                ifaces.push((BATTERY_IFACE, battery_props(pct)));
            }
            entries.push((Value::Path(path.as_str().into()), iface_map(ifaces)));
        }
        Value::dict("o", "a{sa{sv}}", entries)
    }
}

pub(super) struct FakeBlueZ {
    bus: Arc<Connection>,
    model: Arc<Mutex<FakeModel>>,
    _owner: OwnedName,
    served: Vec<Served>,
}

impl FakeBlueZ {
    pub(super) async fn start(address: &str, model: FakeModel) -> Self {
        let bus = Connection::open(address).await.unwrap();
        let model = Arc::new(Mutex::new(model));
        let mut served = Vec::new();

        let om_model = Arc::clone(&model);
        served.push(
            bus.serve("/", OBJECT_MANAGER, "", move |req| match req.ask {
                Ask::Method("GetManagedObjects", _) => {
                    if lock(&om_model).deny_all {
                        return Err(Fault::new(
                            "org.freedesktop.DBus.Error.AccessDenied",
                            "policy refused",
                        ));
                    }
                    Ok(vec![lock(&om_model).to_managed_objects()])
                }
                _ => Err(Fault::unknown()),
            })
            .unwrap(),
        );

        let paths: Vec<String> = {
            let guard = lock(&model);
            let mut all: Vec<String> = guard.adapters.keys().map(|p| p.as_str().into()).collect();
            all.extend(guard.devices.keys().map(|p| p.as_str().into()));
            all
        };

        for path in paths {
            let is_adapter = lock(&model).adapters.contains_key(&path);
            if is_adapter {
                served.push(serve_adapter(&bus, &path, Arc::clone(&model)));
            } else {
                served.push(serve_device(&bus, &path, Arc::clone(&model)));
            }
        }

        let mut owner = bus.own(SERVICE).unwrap();
        assert_eq!(owner.next().await.unwrap(), Ownership::Owned);
        Self {
            bus,
            model,
            _owner: owner,
            served,
        }
    }

    fn emit_signal(&self, path: &str, iface: &str, member: &str, args: Vec<Value>) {
        let mut msg = Message::signal(path, iface, member);
        for arg in args {
            msg = msg.arg(arg);
        }
        self.bus.send(msg).unwrap();
    }

    pub(super) fn serve_new_device(&mut self, path: &str, dev: FakeDevice) {
        let mut ifaces = vec![(
            DEVICE_IFACE,
            device_props(
                &dev.address,
                &dev.alias,
                &dev.name,
                &dev.icon,
                dev.connected,
                dev.paired,
            ),
        )];
        if let Some(pct) = dev.battery {
            ifaces.push((BATTERY_IFACE, battery_props(pct)));
        }
        lock(&self.model).devices.insert(path.into(), dev);
        self.served
            .push(serve_device(&self.bus, path, Arc::clone(&self.model)));
        self.emit_signal(
            "/",
            OBJECT_MANAGER,
            "InterfacesAdded",
            vec![Value::Path(path.into()), iface_map(ifaces)],
        );
    }

    pub(super) fn add_battery(&self, path: &str, pct: u8) {
        if let Some(dev) = lock(&self.model).devices.get_mut(path) {
            dev.battery = Some(pct);
        }
        self.emit_signal(
            "/",
            OBJECT_MANAGER,
            "InterfacesAdded",
            vec![
                Value::Path(path.into()),
                iface_map(vec![(BATTERY_IFACE, battery_props(pct))]),
            ],
        );
    }

    pub(super) fn emit_battery_changed(&self, path: &str, pct: u8) {
        if let Some(dev) = lock(&self.model).devices.get_mut(path) {
            dev.battery = Some(pct);
        }
        self.emit_signal(
            path,
            PROPERTIES,
            "PropertiesChanged",
            vec![
                Value::Str(BATTERY_IFACE.into()),
                battery_props(pct),
                Value::texts([]),
            ],
        );
    }

    pub(super) fn remove_battery(&self, path: &str) {
        if let Some(dev) = lock(&self.model).devices.get_mut(path) {
            dev.battery = None;
        }
        self.emit_signal(
            "/",
            OBJECT_MANAGER,
            "InterfacesRemoved",
            vec![Value::Path(path.into()), Value::texts([BATTERY_IFACE])],
        );
    }

    pub(super) fn emit_device_changed(&self, path: &str, changed: Value) {
        self.emit_signal(
            path,
            PROPERTIES,
            "PropertiesChanged",
            vec![Value::Str(DEVICE_IFACE.into()), changed, Value::texts([])],
        );
    }

    pub(super) fn remove_device(&self, path: &str) {
        lock(&self.model).devices.remove(path);
        self.emit_signal(
            "/",
            OBJECT_MANAGER,
            "InterfacesRemoved",
            vec![Value::Path(path.into()), Value::texts([DEVICE_IFACE])],
        );
    }
}

fn serve_adapter(bus: &Arc<Connection>, path: &str, model: Arc<Mutex<FakeModel>>) -> Served {
    let adapter_path: String = path.into();
    let bus_ref = Arc::clone(bus);
    bus.serve(path, ADAPTER_IFACE, "", move |req| match req.ask {
        Ask::Get("Powered") => {
            let powered = lock(&model)
                .adapters
                .get(&adapter_path)
                .is_some_and(|a| a.powered);
            Ok(vec![Value::Bool(powered).into_variant()])
        }
        Ask::Set("Powered", val) => {
            let Some(on) = val.as_bool() else {
                return Err(Fault::arguments("Powered must be bool"));
            };
            if let Some(adapter) = lock(&model).adapters.get_mut(&adapter_path) {
                adapter.powered = on;
            }
            let _ = bus_ref.send(
                Message::signal(&adapter_path, PROPERTIES, "PropertiesChanged")
                    .arg(ADAPTER_IFACE)
                    .arg(adapter_props(on))
                    .arg(Value::texts([])),
            );
            Ok(Vec::new())
        }
        _ => Err(Fault::unknown()),
    })
    .unwrap()
}

fn serve_device(bus: &Arc<Connection>, path: &str, model: Arc<Mutex<FakeModel>>) -> Served {
    let dev_path: String = path.into();
    let bus_ref = Arc::clone(bus);
    bus.serve(path, DEVICE_IFACE, "", move |req| match req.ask {
        Ask::Method("Connect", _) => {
            let mut guard = lock(&model);
            let Some(dev) = guard.devices.get_mut(&dev_path) else {
                return Err(Fault::unknown());
            };
            dev.connected = true;
            drop(guard);
            let _ = bus_ref.send(
                Message::signal(&dev_path, PROPERTIES, "PropertiesChanged")
                    .arg(DEVICE_IFACE)
                    .arg(Value::record([("Connected", Value::Bool(true))]))
                    .arg(Value::texts([])),
            );
            Ok(Vec::new())
        }
        Ask::Method("Disconnect", _) => {
            let mut guard = lock(&model);
            let Some(dev) = guard.devices.get_mut(&dev_path) else {
                return Err(Fault::unknown());
            };
            dev.connected = false;
            drop(guard);
            let _ = bus_ref.send(
                Message::signal(&dev_path, PROPERTIES, "PropertiesChanged")
                    .arg(DEVICE_IFACE)
                    .arg(Value::record([("Connected", Value::Bool(false))]))
                    .arg(Value::texts([])),
            );
            Ok(Vec::new())
        }
        _ => Err(Fault::unknown()),
    })
    .unwrap()
}

pub(super) fn sample_model() -> FakeModel {
    let mut model = FakeModel::default();
    model
        .adapters
        .insert("/org/bluez/hci0".into(), FakeAdapter { powered: true });
    model.devices.insert(
        "/org/bluez/hci0/dev_AA_11".into(),
        FakeDevice {
            address: "AA:11:22:33:44:55".into(),
            alias: "Headphones".into(),
            name: "WH-1000".into(),
            icon: "audio-headphones".into(),
            connected: false,
            paired: true,
            battery: Some(80),
        },
    );
    model.devices.insert(
        "/org/bluez/hci0/dev_BB_22".into(),
        FakeDevice {
            address: "BB:22:33:44:55:66".into(),
            alias: "Stranger".into(),
            name: "Stranger".into(),
            icon: String::new(),
            connected: false,
            paired: false,
            battery: None,
        },
    );
    model
}
