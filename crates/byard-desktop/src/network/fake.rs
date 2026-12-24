//! Fake `NetworkManager` D-Bus daemon used by `network::tests`.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use byard_dbus::{Ask, Connection as Bus, Fault, Message, OwnedName, Ownership, Served, Value};

use super::super::dbus::{
    NM, NM_ACTIVE_IFACE, NM_AP_IFACE, NM_DEVICE_IFACE, NM_PATH, NM_SETTINGS_CONN_IFACE,
    NM_SETTINGS_IFACE, NM_SETTINGS_PATH, NM_WIRELESS_IFACE,
};
use super::super::model::{
    NM_802_11_AP_FLAGS_PRIVACY, NM_802_11_AP_SEC_KEY_MGMT_802_1X, NM_802_11_AP_SEC_KEY_MGMT_PSK,
    NM_AC_REASON_NO_SECRETS, NM_ACTIVE_CONNECTION_STATE_ACTIVATED,
    NM_ACTIVE_CONNECTION_STATE_ACTIVATING, NM_ACTIVE_CONNECTION_STATE_DEACTIVATED,
    NM_CONNECTIVITY_FULL, NM_DEVICE_TYPE_ETHERNET, NM_DEVICE_TYPE_WIFI, NM_STATE_CONNECTED_GLOBAL,
    Security, build_wifi_settings,
};
use crate::dbus::PROPERTIES;

pub(super) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

struct FakeAp {
    ssid: Vec<u8>,
    strength: u8,
    flags: u32,
    wpa_flags: u32,
    rsn_flags: u32,
}

struct FakeActive {
    id: String,
    uuid: String,
    conn_type: String,
    state: u32,
    vpn: bool,
    conn_path: String,
    devices: Vec<String>,
}

pub(super) struct FakeState {
    state: u32,
    connectivity: u32,
    primary: String,
    wireless_enabled: bool,
    wireless_hw_enabled: bool,
    devices: BTreeMap<String, (u32, String, Vec<String>)>,
    aps: BTreeMap<String, FakeAp>,
    active: BTreeMap<String, FakeActive>,
    saved: BTreeMap<String, Value>,
    last_psk: Option<String>,
    pub(super) updated_count: usize,
    pub(super) expected_psk: Option<String>,
    pub(super) deny_all: bool,
    next_ac_id: u32,
}

impl FakeState {
    pub(super) fn new_default() -> Self {
        let psk = (NM_802_11_AP_FLAGS_PRIVACY, NM_802_11_AP_SEC_KEY_MGMT_PSK, 0);
        let mut devices = BTreeMap::new();
        devices.insert(
            "/org/freedesktop/NetworkManager/Devices/1".into(),
            (NM_DEVICE_TYPE_ETHERNET, "/".into(), Vec::new()),
        );
        devices.insert(
            "/org/freedesktop/NetworkManager/Devices/2".into(),
            (
                NM_DEVICE_TYPE_WIFI,
                "/org/freedesktop/NetworkManager/AccessPoint/1".into(),
                (1..=4)
                    .map(|i| format!("/org/freedesktop/NetworkManager/AccessPoint/{i}"))
                    .collect(),
            ),
        );
        let mut aps = BTreeMap::new();
        for (i, ssid, strength, (flags, wpa_flags, rsn_flags)) in [
            (1, &b"Home"[..], 70u8, psk),
            (2, &b"Home"[..], 90, psk),
            (3, &b"Cafe"[..], 50, (0, 0, 0)),
            (
                4,
                &b"Corp"[..],
                60,
                (
                    NM_802_11_AP_FLAGS_PRIVACY,
                    0,
                    NM_802_11_AP_SEC_KEY_MGMT_802_1X,
                ),
            ),
        ] {
            aps.insert(
                format!("/org/freedesktop/NetworkManager/AccessPoint/{i}"),
                FakeAp {
                    ssid: Vec::from(ssid),
                    strength,
                    flags,
                    wpa_flags,
                    rsn_flags,
                },
            );
        }
        let mut active = BTreeMap::new();
        active.insert(
            "/org/freedesktop/NetworkManager/ActiveConnection/1".into(),
            FakeActive {
                id: "Wired".into(),
                uuid: "u-wired".into(),
                conn_type: "802-3-ethernet".into(),
                state: NM_ACTIVE_CONNECTION_STATE_ACTIVATED,
                vpn: false,
                conn_path: "/org/freedesktop/NetworkManager/Settings/1".into(),
                devices: vec!["/org/freedesktop/NetworkManager/Devices/1".into()],
            },
        );
        let mut saved = BTreeMap::new();
        saved.insert(
            "/org/freedesktop/NetworkManager/Settings/2".into(),
            build_wifi_settings(b"Home", Security::Psk, Some("goodpass")),
        );
        Self {
            state: NM_STATE_CONNECTED_GLOBAL,
            connectivity: NM_CONNECTIVITY_FULL,
            primary: "/org/freedesktop/NetworkManager/ActiveConnection/1".into(),
            wireless_enabled: true,
            wireless_hw_enabled: true,
            devices,
            aps,
            active,
            saved,
            last_psk: None,
            updated_count: 0,
            expected_psk: Some("goodpass".into()),
            deny_all: false,
            next_ac_id: 10,
        }
    }

    pub(super) fn new_ethernet_only() -> Self {
        let mut devices = BTreeMap::new();
        devices.insert(
            "/org/freedesktop/NetworkManager/Devices/1".into(),
            (NM_DEVICE_TYPE_ETHERNET, "/".into(), Vec::new()),
        );
        let mut active = BTreeMap::new();
        active.insert(
            "/org/freedesktop/NetworkManager/ActiveConnection/1".into(),
            FakeActive {
                id: "Wired".into(),
                uuid: "u-wired".into(),
                conn_type: "802-3-ethernet".into(),
                state: NM_ACTIVE_CONNECTION_STATE_ACTIVATED,
                vpn: false,
                conn_path: "/org/freedesktop/NetworkManager/Settings/1".into(),
                devices: vec!["/org/freedesktop/NetworkManager/Devices/1".into()],
            },
        );
        Self {
            state: NM_STATE_CONNECTED_GLOBAL,
            connectivity: NM_CONNECTIVITY_FULL,
            primary: "/org/freedesktop/NetworkManager/ActiveConnection/1".into(),
            wireless_enabled: true,
            wireless_hw_enabled: true,
            devices,
            aps: BTreeMap::new(),
            active,
            saved: BTreeMap::new(),
            last_psk: None,
            updated_count: 0,
            expected_psk: None,
            deny_all: false,
            next_ac_id: 10,
        }
    }
}

pub(super) struct FakeNm {
    pub(super) bus: Arc<Bus>,
    pub(super) state: Arc<Mutex<FakeState>>,
    pub(super) scans: Arc<AtomicUsize>,
    served: Vec<Served>,
    _name: OwnedName,
}

fn finish_activation(bus: Arc<Bus>, st: Arc<Mutex<FakeState>>, ac_path: String, ok: bool) {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(15)).await;
        let (next_state, reason) = if ok {
            (NM_ACTIVE_CONNECTION_STATE_ACTIVATED, 0u32)
        } else {
            (
                NM_ACTIVE_CONNECTION_STATE_DEACTIVATED,
                NM_AC_REASON_NO_SECRETS,
            )
        };
        if let Some(ac) = lock(&st).active.get_mut(&ac_path) {
            ac.state = next_state;
        }
        let sig = Message::signal(&ac_path, NM_ACTIVE_IFACE, "StateChanged")
            .arg(Value::Uint32(next_state))
            .arg(Value::Uint32(reason));
        let _ = bus.send(sig);
    });
}

impl FakeNm {
    pub(super) async fn start(address: &str, initial: FakeState) -> Self {
        let bus = Bus::open(address).await.unwrap();
        let state = Arc::new(Mutex::new(initial));
        let scans = Arc::new(AtomicUsize::new(0));
        let mut name = bus.own(NM).unwrap();
        assert_eq!(name.next().await.unwrap(), Ownership::Owned);
        let mut served = Vec::new();

        served.push(serve_manager(&bus, &state));
        served.push(serve_settings(&bus, &state));
        serve_devices(&bus, &state, &scans, &mut served);
        serve_aps(&bus, &state, &mut served);
        serve_active_conns(&bus, &state, &mut served);
        serve_saved_conns(&bus, &state, &mut served);

        Self {
            bus,
            state,
            scans,
            served,
            _name: name,
        }
    }

    pub(super) fn add_wifi_device(&mut self, dev_path: &str) {
        lock(&self.state).devices.insert(
            dev_path.into(),
            (NM_DEVICE_TYPE_WIFI, "/".into(), Vec::new()),
        );
        serve_one_device(
            &self.bus,
            &self.state,
            &self.scans,
            dev_path,
            &mut self.served,
        );
        let sig = Message::signal(NM_PATH, NM, "DeviceAdded").arg(Value::Path(dev_path.into()));
        let _ = self.bus.send(sig);
    }
}

fn serve_manager(bus: &Arc<Bus>, state: &Arc<Mutex<FakeState>>) -> Served {
    let st = Arc::clone(state);
    let weak_bus = Arc::downgrade(bus);
    bus.serve(NM_PATH, NM, "", move |req| match req.ask {
        Ask::GetAll => {
            if lock(&st).deny_all {
                return Err(Fault::new(
                    "org.freedesktop.DBus.Error.AccessDenied",
                    "policy refused",
                ));
            }
            Ok(vec![manager_props(&lock(&st))])
        }
        Ask::Get(p) => manager_prop(&lock(&st), p)
            .map(|v| vec![v.into_variant()])
            .ok_or_else(Fault::unknown),
        Ask::Set("WirelessEnabled", val) => {
            let on = val.as_bool().unwrap_or(false);
            lock(&st).wireless_enabled = on;
            if let Some(b) = weak_bus.upgrade() {
                emit_props(&b, NM_PATH, NM, [("WirelessEnabled", Value::Bool(on))]);
            }
            Ok(Vec::new())
        }
        Ask::Method("GetDevices", _) => {
            let items = lock(&st)
                .devices
                .keys()
                .map(|p| Value::Path(p.as_str().into()))
                .collect();
            Ok(vec![Value::array("o", items)])
        }
        Ask::Method("ActivateConnection", args) => Ok(handle_activate(&weak_bus, &st, &args)),
        Ask::Method("AddAndActivateConnection", args) => {
            Ok(handle_add_and_activate(&weak_bus, &st, &args))
        }
        Ask::Method("DeactivateConnection", args) => {
            lock(&st)
                .active
                .remove(args.first().and_then(Value::as_str).unwrap_or(""));
            Ok(Vec::new())
        }
        _ => Err(Fault::unknown()),
    })
    .unwrap()
}

fn handle_activate(weak_bus: &Weak<Bus>, st: &Arc<Mutex<FakeState>>, args: &[Value]) -> Vec<Value> {
    let conn_path = args.first().and_then(Value::as_str).unwrap_or("/").into();
    let dev_path = args.get(1).and_then(Value::as_str).unwrap_or("/").into();
    let (ac_path, ok) = {
        let mut s = lock(st);
        let id = s.next_ac_id;
        s.next_ac_id += 1;
        let ac_path = format!("/org/freedesktop/NetworkManager/ActiveConnection/{id}");
        let ok = s.last_psk.is_none() || s.last_psk.as_deref() == s.expected_psk.as_deref();
        s.active.insert(
            ac_path.as_str().into(),
            FakeActive {
                id: "Joined".into(),
                uuid: format!("u-{id}"),
                conn_type: "802-11-wireless".into(),
                state: NM_ACTIVE_CONNECTION_STATE_ACTIVATING,
                vpn: false,
                conn_path,
                devices: vec![dev_path],
            },
        );
        (ac_path, ok)
    };
    if let Some(b) = weak_bus.upgrade() {
        finish_activation(b, Arc::clone(st), ac_path.as_str().into(), ok);
    }
    vec![Value::Path(ac_path)]
}

fn handle_add_and_activate(
    weak_bus: &Weak<Bus>,
    st: &Arc<Mutex<FakeState>>,
    args: &[Value],
) -> Vec<Value> {
    let psk = args
        .first()
        .and_then(|s| s.get("802-11-wireless-security"))
        .and_then(|sec| sec.get("psk"))
        .and_then(Value::as_str)
        .map(Into::into);
    let dev_path = args.get(1).and_then(Value::as_str).unwrap_or("/").into();
    let (conn_path, ac_path, ok) = {
        let mut s = lock(st);
        let id = s.next_ac_id;
        s.next_ac_id += 1;
        let conn_path = format!("/org/freedesktop/NetworkManager/Settings/{id}");
        let ac_path = format!("/org/freedesktop/NetworkManager/ActiveConnection/{id}");
        let ok = psk
            .as_deref()
            .is_none_or(|pw| s.expected_psk.as_deref() == Some(pw));
        s.last_psk = psk;
        s.active.insert(
            ac_path.as_str().into(),
            FakeActive {
                id: "Added".into(),
                uuid: format!("u-{id}"),
                conn_type: "802-11-wireless".into(),
                state: NM_ACTIVE_CONNECTION_STATE_ACTIVATING,
                vpn: false,
                conn_path: conn_path.as_str().into(),
                devices: vec![dev_path],
            },
        );
        (conn_path, ac_path, ok)
    };
    if let Some(b) = weak_bus.upgrade() {
        finish_activation(b, Arc::clone(st), ac_path.as_str().into(), ok);
    }
    vec![Value::Path(conn_path), Value::Path(ac_path)]
}

fn serve_settings(bus: &Arc<Bus>, state: &Arc<Mutex<FakeState>>) -> Served {
    let st = Arc::clone(state);
    bus.serve(
        NM_SETTINGS_PATH,
        NM_SETTINGS_IFACE,
        "",
        move |req| match req.ask {
            Ask::Method("ListConnections", _) => {
                let items = lock(&st)
                    .saved
                    .keys()
                    .map(|p| Value::Path(p.as_str().into()))
                    .collect();
                Ok(vec![Value::array("o", items)])
            }
            _ => Err(Fault::unknown()),
        },
    )
    .unwrap()
}

fn serve_devices(
    bus: &Arc<Bus>,
    state: &Arc<Mutex<FakeState>>,
    scans: &Arc<AtomicUsize>,
    served: &mut Vec<Served>,
) {
    let dev_keys: Vec<String> = lock(state)
        .devices
        .keys()
        .map(|p| p.as_str().into())
        .collect();
    for dev_path in dev_keys {
        serve_one_device(bus, state, scans, &dev_path, served);
    }
}

fn serve_one_device(
    bus: &Arc<Bus>,
    state: &Arc<Mutex<FakeState>>,
    scans: &Arc<AtomicUsize>,
    dev_path: &str,
    served: &mut Vec<Served>,
) {
    let st = Arc::clone(state);
    let p: String = dev_path.into();
    served.push(
        bus.serve(dev_path, NM_DEVICE_IFACE, "", move |req| {
            let s = lock(&st);
            let Some((ty, _, _)) = s.devices.get(&p) else {
                return Err(Fault::unknown());
            };
            match req.ask {
                Ask::GetAll => Ok(vec![Value::record([("DeviceType", Value::Uint32(*ty))])]),
                Ask::Get("DeviceType") => Ok(vec![Value::Uint32(*ty).into_variant()]),
                _ => Err(Fault::unknown()),
            }
        })
        .unwrap(),
    );
    if lock(state).devices.get(dev_path).map(|d| d.0) == Some(NM_DEVICE_TYPE_WIFI) {
        let st = Arc::clone(state);
        let sc = Arc::clone(scans);
        let p: String = dev_path.into();
        served.push(
            bus.serve(dev_path, NM_WIRELESS_IFACE, "", move |req| match req.ask {
                Ask::GetAll => {
                    let s = lock(&st);
                    let Some((_, active_ap, aps)) = s.devices.get(&p) else {
                        return Err(Fault::unknown());
                    };
                    let ap_vals = aps.iter().map(|a| Value::Path(a.as_str().into())).collect();
                    Ok(vec![Value::record([
                        ("ActiveAccessPoint", Value::Path(active_ap.as_str().into())),
                        ("AccessPoints", Value::array("o", ap_vals)),
                    ])])
                }
                Ask::Method("RequestScan", _) => {
                    sc.fetch_add(1, Ordering::SeqCst);
                    Ok(Vec::new())
                }
                _ => Err(Fault::unknown()),
            })
            .unwrap(),
        );
    }
}

fn serve_aps(bus: &Arc<Bus>, state: &Arc<Mutex<FakeState>>, served: &mut Vec<Served>) {
    let ap_keys: Vec<String> = lock(state).aps.keys().map(|p| p.as_str().into()).collect();
    for ap_path in ap_keys {
        let st = Arc::clone(state);
        let p: String = ap_path.as_str().into();
        served.push(
            bus.serve(&ap_path, NM_AP_IFACE, "", move |req| match req.ask {
                Ask::GetAll => {
                    let s = lock(&st);
                    let Some(ap) = s.aps.get(&p) else {
                        return Err(Fault::unknown());
                    };
                    Ok(vec![Value::record([
                        ("Ssid", Value::Bytes(Vec::from(ap.ssid.as_slice()))),
                        ("Strength", Value::Byte(ap.strength)),
                        ("Flags", Value::Uint32(ap.flags)),
                        ("WpaFlags", Value::Uint32(ap.wpa_flags)),
                        ("RsnFlags", Value::Uint32(ap.rsn_flags)),
                    ])])
                }
                _ => Err(Fault::unknown()),
            })
            .unwrap(),
        );
    }
}

fn serve_active_conns(bus: &Arc<Bus>, state: &Arc<Mutex<FakeState>>, served: &mut Vec<Served>) {
    let active_keys: Vec<String> = lock(state)
        .active
        .keys()
        .map(|p| p.as_str().into())
        .collect();
    for ac_path in active_keys {
        let st = Arc::clone(state);
        let p: String = ac_path.as_str().into();
        served.push(
            bus.serve(&ac_path, NM_ACTIVE_IFACE, "", move |req| match req.ask {
                Ask::GetAll => {
                    let s = lock(&st);
                    let Some(ac) = s.active.get(&p) else {
                        return Err(Fault::unknown());
                    };
                    let devs = ac
                        .devices
                        .iter()
                        .map(|d| Value::Path(d.as_str().into()))
                        .collect();
                    Ok(vec![Value::record([
                        ("Id", Value::Str(ac.id.as_str().into())),
                        ("Uuid", Value::Str(ac.uuid.as_str().into())),
                        ("Type", Value::Str(ac.conn_type.as_str().into())),
                        ("State", Value::Uint32(ac.state)),
                        ("Vpn", Value::Bool(ac.vpn)),
                        ("Default", Value::Bool(true)),
                        ("Default6", Value::Bool(false)),
                        ("Connection", Value::Path(ac.conn_path.as_str().into())),
                        ("Devices", Value::array("o", devs)),
                    ])])
                }
                Ask::Get("State") => {
                    let s = lock(&st);
                    let Some(ac) = s.active.get(&p) else {
                        return Err(Fault::unknown());
                    };
                    Ok(vec![Value::Uint32(ac.state).into_variant()])
                }
                _ => Err(Fault::unknown()),
            })
            .unwrap(),
        );
    }
}

fn serve_saved_conns(bus: &Arc<Bus>, state: &Arc<Mutex<FakeState>>, served: &mut Vec<Served>) {
    let saved_keys: Vec<String> = lock(state)
        .saved
        .keys()
        .map(|p| p.as_str().into())
        .collect();
    for conn_path in saved_keys {
        let st = Arc::clone(state);
        let p: String = conn_path.as_str().into();
        served.push(
            bus.serve(
                &conn_path,
                NM_SETTINGS_CONN_IFACE,
                "",
                move |req| match req.ask {
                    Ask::Method("GetSettings", _) => lock(&st)
                        .saved
                        .get(&p)
                        .map(|v| vec![copy_val(v)])
                        .ok_or_else(Fault::unknown),
                    Ask::Method("Update", args) => {
                        let Some(updated) = args.into_iter().next() else {
                            return Err(Fault::arguments("missing settings"));
                        };
                        let psk = updated
                            .get("802-11-wireless-security")
                            .and_then(|s| s.get("psk"))
                            .and_then(Value::as_str)
                            .map(Into::into);
                        let mut s = lock(&st);
                        s.updated_count += 1;
                        s.last_psk = psk;
                        s.saved.insert(p.as_str().into(), updated);
                        Ok(Vec::new())
                    }
                    _ => Err(Fault::unknown()),
                },
            )
            .unwrap(),
        );
    }
}

fn copy_val(v: &Value) -> Value {
    match v {
        Value::Byte(x) => Value::Byte(*x),
        Value::Bool(x) => Value::Bool(*x),
        Value::Int16(x) => Value::Int16(*x),
        Value::Uint16(x) => Value::Uint16(*x),
        Value::Int32(x) => Value::Int32(*x),
        Value::Uint32(x) => Value::Uint32(*x),
        Value::Int64(x) => Value::Int64(*x),
        Value::Uint64(x) => Value::Uint64(*x),
        Value::Double(x) => Value::Double(*x),
        Value::Str(s) => Value::Str(s.as_str().into()),
        Value::Path(s) => Value::Path(s.as_str().into()),
        Value::Signature(s) => Value::Signature(s.as_str().into()),
        Value::Descriptor(x) => Value::Descriptor(*x),
        Value::Bytes(b) => Value::Bytes(Vec::from(b.as_slice())),
        Value::Array(a) => Value::array(a.element(), a.items().iter().map(copy_val).collect()),
        Value::Dict(d) => {
            let sig = d.entry_signature();
            let (k_ty, v_ty) = if let Some(rest) = sig.strip_prefix('s') {
                ("s", rest)
            } else if let Some(rest) = sig.strip_prefix('o') {
                ("o", rest)
            } else {
                ("s", "v")
            };
            Value::dict(
                k_ty,
                v_ty,
                d.entries()
                    .iter()
                    .map(|(k, val)| (copy_val(k), copy_val(val)))
                    .collect(),
            )
        }
        Value::Struct(items) => Value::Struct(items.iter().map(copy_val).collect()),
        Value::Variant(inner) => copy_val(inner).into_variant(),
    }
}

fn manager_props(s: &FakeState) -> Value {
    let active_vals = s
        .active
        .keys()
        .map(|p| Value::Path(p.as_str().into()))
        .collect();
    Value::record([
        ("State", Value::Uint32(s.state)),
        ("Connectivity", Value::Uint32(s.connectivity)),
        ("PrimaryConnection", Value::Path(s.primary.as_str().into())),
        ("ActiveConnections", Value::array("o", active_vals)),
        ("WirelessEnabled", Value::Bool(s.wireless_enabled)),
        (
            "WirelessHardwareEnabled",
            Value::Bool(s.wireless_hw_enabled),
        ),
    ])
}

fn manager_prop(s: &FakeState, name: &str) -> Option<Value> {
    match name {
        "State" => Some(Value::Uint32(s.state)),
        "Connectivity" => Some(Value::Uint32(s.connectivity)),
        "PrimaryConnection" => Some(Value::Path(s.primary.as_str().into())),
        "WirelessEnabled" => Some(Value::Bool(s.wireless_enabled)),
        "WirelessHardwareEnabled" => Some(Value::Bool(s.wireless_hw_enabled)),
        _ => None,
    }
}

pub(super) fn emit_props<'a>(
    bus: &Bus,
    path: &str,
    iface: &str,
    changed: impl IntoIterator<Item = (&'a str, Value)>,
) {
    let _ = bus.send(
        Message::signal(path, PROPERTIES, "PropertiesChanged")
            .arg(iface)
            .arg(Value::record(changed))
            .arg(Value::texts([])),
    );
}
