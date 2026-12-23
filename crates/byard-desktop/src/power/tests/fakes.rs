use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use byard_core::bridge::HostValue;
use byard_dbus::{Ask, Connection, Fault, Message, OwnedName, Ownership, Served, Value};

use crate::dbus::PROPERTIES;
use crate::power::parse::{
    LOGIN1, LOGIN1_MANAGER, LOGIN1_PATH, LOGIN1_SESSION, UPOWER, UPOWER_DEVICE_IFACE,
    UPOWER_DISPLAY_DEVICE, UPOWER_PATH,
};
use crate::testing::{field, soon};

pub(super) const MOUSE_PATH: &str = "/org/freedesktop/UPower/devices/mouse_dev";
pub(super) const HEADSET_PATH: &str = "/org/freedesktop/UPower/devices/headset_dev";
pub(super) const LINE_POWER_PATH: &str = "/org/freedesktop/UPower/devices/line_power_AC";
pub(super) const ABSENT_PATH: &str = "/org/freedesktop/UPower/devices/keyboard_absent";
pub(super) const SESSION_PATH: &str = "/org/freedesktop/login1/session/c1";

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

async fn claim_name(bus: &Arc<Connection>, name: &str) -> OwnedName {
    let mut owned = bus.own_now(name).unwrap();
    let got = soon("own name", owned.next()).await.unwrap();
    assert!(
        matches!(got, Ownership::Owned),
        "could not own {name}: {got:?}"
    );
    owned
}

fn device_props(
    is_present: bool,
    kind_code: u32,
    power_supply: bool,
    percentage: f64,
    state: u32,
    model: &str,
) -> Value {
    Value::record([
        ("IsPresent", Value::Bool(is_present)),
        ("Type", Value::Uint32(kind_code)),
        ("PowerSupply", Value::Bool(power_supply)),
        ("Percentage", Value::Double(percentage)),
        ("State", Value::Uint32(state)),
        ("TimeToEmpty", Value::Int64(1800)),
        ("TimeToFull", Value::Int64(900)),
        ("Model", Value::Str(String::from(model))),
    ])
}

struct DeviceData {
    is_present: bool,
    kind_code: u32,
    power_supply: bool,
    percentage: f64,
    state: u32,
    model: String,
}

impl DeviceData {
    fn to_record(&self) -> Value {
        device_props(
            self.is_present,
            self.kind_code,
            self.power_supply,
            self.percentage,
            self.state,
            &self.model,
        )
    }
}

pub(super) struct FakeUPower {
    bus: Arc<Connection>,
    _name: OwnedName,
    _manager: Served,
    devices: Arc<Mutex<HashMap<String, DeviceData>>>,
    served: HashMap<String, Served>,
}

impl FakeUPower {
    pub(super) async fn start(address: &str) -> Self {
        let bus = soon("open upower bus", Connection::open(address))
            .await
            .unwrap();
        let name = claim_name(&bus, UPOWER).await;

        let mut initial = HashMap::new();
        initial.insert(
            String::from(UPOWER_DISPLAY_DEVICE),
            DeviceData {
                is_present: true,
                kind_code: 2,
                power_supply: true,
                percentage: 75.0,
                state: 2,
                model: String::from("System Battery"),
            },
        );
        initial.insert(
            String::from(MOUSE_PATH),
            DeviceData {
                is_present: true,
                kind_code: 5,
                power_supply: false,
                percentage: 60.0,
                state: 2,
                model: String::from("Wireless Mouse"),
            },
        );
        initial.insert(
            String::from(LINE_POWER_PATH),
            DeviceData {
                is_present: true,
                kind_code: 1,
                power_supply: true,
                percentage: 100.0,
                state: 4,
                model: String::from("AC Adapter"),
            },
        );
        initial.insert(
            String::from(ABSENT_PATH),
            DeviceData {
                is_present: false,
                kind_code: 6,
                power_supply: false,
                percentage: 40.0,
                state: 2,
                model: String::from("Absent Keyboard"),
            },
        );

        let devices = Arc::new(Mutex::new(initial));
        let mgr_devices = Arc::clone(&devices);
        let manager = bus
            .serve(UPOWER_PATH, UPOWER, "", move |req| match req.ask {
                Ask::Method("GetDisplayDevice", _) => {
                    Ok(vec![Value::Path(String::from(UPOWER_DISPLAY_DEVICE))])
                }
                Ask::Method("EnumerateDevices", _) => {
                    let paths = lock(&mgr_devices)
                        .keys()
                        .map(|path| Value::Path(String::from(path.as_str())))
                        .collect();
                    Ok(vec![Value::array("o", paths)])
                }
                _ => Err(Fault::unknown()),
            })
            .unwrap();

        let mut this = Self {
            bus,
            _name: name,
            _manager: manager,
            devices,
            served: HashMap::new(),
        };
        for path in [
            UPOWER_DISPLAY_DEVICE,
            MOUSE_PATH,
            LINE_POWER_PATH,
            ABSENT_PATH,
        ] {
            this.serve_device(path);
        }
        this
    }

    fn serve_device(&mut self, path: &str) {
        let key = String::from(path);
        let devices = Arc::clone(&self.devices);
        let served = self
            .bus
            .serve(path, UPOWER_DEVICE_IFACE, "", move |req| {
                let record = lock(&devices)
                    .get(key.as_str())
                    .map(DeviceData::to_record)
                    .ok_or_else(Fault::unknown)?;
                match req.ask {
                    Ask::GetAll => Ok(vec![record]),
                    Ask::Get(name) => record
                        .get(name)
                        .map(|val| vec![val.to_owned_value().into_variant()])
                        .ok_or_else(Fault::unknown),
                    _ => Err(Fault::unknown()),
                }
            })
            .unwrap();
        self.served.insert(String::from(path), served);
    }

    pub(super) fn set_percentage(&self, path: &str, percentage: f64) {
        if let Some(dev) = lock(&self.devices).get_mut(path) {
            dev.percentage = percentage;
        }
        self.bus
            .send(
                Message::signal(path, PROPERTIES, "PropertiesChanged")
                    .arg(UPOWER_DEVICE_IFACE)
                    .arg(Value::record([("Percentage", Value::Double(percentage))]))
                    .arg(Value::texts([])),
            )
            .unwrap();
    }

    pub(super) fn add_headset(&mut self) {
        lock(&self.devices).insert(
            String::from(HEADSET_PATH),
            DeviceData {
                is_present: true,
                kind_code: 17,
                power_supply: false,
                percentage: 90.0,
                state: 1,
                model: String::from("Studio Headset"),
            },
        );
        self.serve_device(HEADSET_PATH);
        self.bus
            .send(
                Message::signal(UPOWER_PATH, UPOWER, "DeviceAdded")
                    .arg(Value::Path(String::from(HEADSET_PATH))),
            )
            .unwrap();
    }

    pub(super) fn remove_headset(&mut self) {
        self.served.remove(HEADSET_PATH);
        lock(&self.devices).remove(HEADSET_PATH);
        self.bus
            .send(
                Message::signal(UPOWER_PATH, UPOWER, "DeviceRemoved")
                    .arg(Value::Path(String::from(HEADSET_PATH))),
            )
            .unwrap();
    }
}

struct PpdState {
    active: String,
    profiles: Vec<&'static str>,
    degraded: &'static str,
    deny: bool,
}

pub(super) struct FakePpd {
    bus: Arc<Connection>,
    _name: OwnedName,
    _served: Served,
    path: &'static str,
    iface: &'static str,
    state: Arc<Mutex<PpdState>>,
}

impl FakePpd {
    pub(super) async fn start(address: &str, iface: &'static str, path: &'static str) -> Self {
        let bus = soon("open ppd bus", Connection::open(address))
            .await
            .unwrap();
        let name = claim_name(&bus, iface).await;
        let state = Arc::new(Mutex::new(PpdState {
            active: String::from("balanced"),
            profiles: vec!["power-saver", "balanced", "performance"],
            degraded: "lap-detected",
            deny: false,
        }));
        let shared = Arc::clone(&state);
        let served = bus
            .serve(path, iface, "", move |req| match req.ask {
                Ask::GetAll => {
                    let s = lock(&shared);
                    Ok(vec![ppd_record(&s)])
                }
                Ask::Get(prop) => {
                    let s = lock(&shared);
                    ppd_record(&s)
                        .get(prop)
                        .map(|val| vec![val.to_owned_value().into_variant()])
                        .ok_or_else(Fault::unknown)
                }
                Ask::Set("ActiveProfile", value) => {
                    let mut s = lock(&shared);
                    if s.deny {
                        return Err(Fault::new(
                            "org.freedesktop.DBus.Error.AccessDenied",
                            "denied",
                        ));
                    }
                    let Some(next) = value.as_str() else {
                        return Err(Fault::arguments("profile must be a string"));
                    };
                    if !s.profiles.contains(&next) {
                        return Err(Fault::new(
                            "org.freedesktop.DBus.Error.InvalidArgs",
                            "unknown profile",
                        ));
                    }
                    s.active = String::from(next);
                    Ok(vec![])
                }
                _ => Err(Fault::unknown()),
            })
            .unwrap();

        Self {
            bus,
            _name: name,
            _served: served,
            path,
            iface,
            state,
        }
    }

    pub(super) fn emit_active(&self) {
        let active = String::from(lock(&self.state).active.as_str());
        self.bus
            .send(
                Message::signal(self.path, PROPERTIES, "PropertiesChanged")
                    .arg(self.iface)
                    .arg(Value::record([("ActiveProfile", Value::Str(active))]))
                    .arg(Value::texts([])),
            )
            .unwrap();
    }
}

fn ppd_record(state: &PpdState) -> Value {
    let entries = state
        .profiles
        .iter()
        .map(|name| Value::record([("Profile", Value::Str(String::from(*name)))]))
        .collect();
    Value::record([
        (
            "ActiveProfile",
            Value::Str(String::from(state.active.as_str())),
        ),
        ("Profiles", Value::array("a{sv}", entries)),
        (
            "PerformanceDegraded",
            Value::Str(String::from(state.degraded)),
        ),
    ])
}

pub(super) struct FakeLogin1 {
    _bus: Arc<Connection>,
    _name: OwnedName,
    _manager: Served,
    _session: Served,
    calls: Arc<Mutex<Vec<String>>>,
    deny: Arc<AtomicBool>,
    no_such_session: Arc<AtomicBool>,
}

impl FakeLogin1 {
    pub(super) async fn start(address: &str) -> Self {
        let bus = soon("open login1 bus", Connection::open(address))
            .await
            .unwrap();
        let name = claim_name(&bus, LOGIN1).await;
        let calls = Arc::new(Mutex::new(Vec::new()));
        let deny = Arc::new(AtomicBool::new(false));
        let no_such_session = Arc::new(AtomicBool::new(false));

        let mgr_calls = Arc::clone(&calls);
        let mgr_deny = Arc::clone(&deny);
        let mgr_no_such = Arc::clone(&no_such_session);
        let manager = bus
            .serve(LOGIN1_PATH, LOGIN1_MANAGER, "", move |req| match req.ask {
                Ask::Method("GetSession", _) => {
                    if mgr_no_such.load(Ordering::SeqCst) {
                        lock(&mgr_calls).push(String::from("GetSession(NoSuchSession)"));
                        return Err(Fault::new(
                            "org.freedesktop.login1.NoSuchSession",
                            "no such session",
                        ));
                    }
                    Ok(vec![Value::Path(String::from(SESSION_PATH))])
                }
                Ask::Method("GetSessionByPID", _) => {
                    if mgr_no_such.load(Ordering::SeqCst) {
                        lock(&mgr_calls).push(String::from("GetSessionByPID"));
                    }
                    Ok(vec![Value::Path(String::from(SESSION_PATH))])
                }
                Ask::Method(member, args)
                    if matches!(member, "Suspend" | "Hibernate" | "Reboot" | "PowerOff") =>
                {
                    if mgr_deny.load(Ordering::SeqCst) {
                        return Err(Fault::new(
                            "org.freedesktop.DBus.Error.AccessDenied",
                            "not allowed",
                        ));
                    }
                    let interactive = args.first().and_then(Value::as_bool);
                    lock(&mgr_calls).push(format!("{member}({interactive:?})"));
                    Ok(vec![])
                }
                _ => Err(Fault::unknown()),
            })
            .unwrap();

        let ses_calls = Arc::clone(&calls);
        let ses_deny = Arc::clone(&deny);
        let session = bus
            .serve(SESSION_PATH, LOGIN1_SESSION, "", move |req| match req.ask {
                Ask::Method(member, _) if matches!(member, "Lock" | "Terminate") => {
                    if ses_deny.load(Ordering::SeqCst) {
                        return Err(Fault::new(
                            "org.freedesktop.DBus.Error.AccessDenied",
                            "not allowed",
                        ));
                    }
                    lock(&ses_calls).push(String::from(member));
                    Ok(vec![])
                }
                Ask::Method("SetBrightness", args) => {
                    if ses_deny.load(Ordering::SeqCst) {
                        return Err(Fault::new(
                            "org.freedesktop.DBus.Error.AccessDenied",
                            "not allowed",
                        ));
                    }
                    let subsystem = args.first().and_then(Value::as_str).unwrap_or_default();
                    let id = args.get(1).and_then(Value::as_str).unwrap_or_default();
                    let raw = args.get(2).and_then(Value::as_int).unwrap_or(-1);
                    lock(&ses_calls).push(format!("SetBrightness({subsystem},{id},{raw})"));
                    Ok(vec![])
                }
                _ => Err(Fault::unknown()),
            })
            .unwrap();

        Self {
            _bus: bus,
            _name: name,
            _manager: manager,
            _session: session,
            calls,
            deny,
            no_such_session,
        }
    }

    pub(super) fn set_deny(&self, deny: bool) {
        self.deny.store(deny, Ordering::SeqCst);
    }

    pub(super) fn set_no_such_session(&self, reject: bool) {
        self.no_such_session.store(reject, Ordering::SeqCst);
    }

    pub(super) fn recorded(&self) -> Vec<String> {
        lock(&self.calls)
            .iter()
            .map(|entry| String::from(entry.as_str()))
            .collect()
    }
}

trait OwnedValue {
    fn to_owned_value(&self) -> Value;
}

impl OwnedValue for Value {
    fn to_owned_value(&self) -> Value {
        match self {
            Value::Byte(v) => Value::Byte(*v),
            Value::Bool(v) => Value::Bool(*v),
            Value::Int16(v) => Value::Int16(*v),
            Value::Uint16(v) => Value::Uint16(*v),
            Value::Int32(v) => Value::Int32(*v),
            Value::Uint32(v) => Value::Uint32(*v),
            Value::Int64(v) => Value::Int64(*v),
            Value::Uint64(v) => Value::Uint64(*v),
            Value::Double(v) => Value::Double(*v),
            Value::Str(s) => Value::Str(String::from(s.as_str())),
            Value::Path(s) => Value::Path(String::from(s.as_str())),
            Value::Signature(s) => Value::Signature(String::from(s.as_str())),
            Value::Descriptor(v) => Value::Descriptor(*v),
            Value::Bytes(bytes) => Value::Bytes(Vec::from(bytes.as_slice())),
            Value::Array(_) => {
                let items = self.items().map_or_else(Vec::new, |slice| {
                    slice.iter().map(OwnedValue::to_owned_value).collect()
                });
                let sig = self.signature();
                let elem = sig.strip_prefix('a').unwrap_or("s");
                Value::array(elem, items)
            }
            Value::Dict(_) => {
                let entries = self.entries().map_or_else(Vec::new, |slice| {
                    slice
                        .iter()
                        .map(|(k, v)| (k.to_owned_value(), v.to_owned_value()))
                        .collect()
                });
                Value::dict("s", "v", entries)
            }
            Value::Struct(items) => {
                Value::Struct(items.iter().map(OwnedValue::to_owned_value).collect())
            }
            Value::Variant(inner) => inner.to_owned_value().into_variant(),
        }
    }
}

pub(super) fn battery_level(value: &HostValue) -> Option<f64> {
    match field(value, "level") {
        HostValue::Float(v) => Some(*v),
        _ => None,
    }
}

pub(super) fn list_ids(value: &HostValue) -> Vec<String> {
    let HostValue::List(items) = value else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| match field(item, "id") {
            HostValue::Str(id) => Some(String::from(id.as_str())),
            _ => None,
        })
        .collect()
}
