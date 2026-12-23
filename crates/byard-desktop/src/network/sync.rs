//! D-Bus state loading and signal synchronization for `NetworkManager`.

use std::collections::BTreeMap;

use byard_dbus::{Connection as Bus, Error as BusError, Message, PATIENCE, Value};

use super::dbus::{
    Kind, NM, NM_ACTIVE_IFACE, NM_AP_IFACE, NM_DEVICE_IFACE, NM_PATH, NM_SETTINGS_CONN_IFACE,
    NM_SETTINGS_IFACE, NM_SETTINGS_PATH, NM_WIRELESS_IFACE,
};
use super::model::{
    ActiveConnInfo, ApInfo, DeviceInfo, MAX_ACTIVE_CONNECTIONS, MAX_APS_PER_DEVICE, MAX_DEVICES,
    MAX_SAVED_CONNECTIONS, NM_ACTIVE_CONNECTION_STATE_DEACTIVATED, NM_DEVICE_TYPE_WIFI, NmState,
    SavedConnInfo, Security,
};
use crate::dbus::{denied_message, get_all, is_missing_owner};

pub(super) enum Reload {
    Ready,
    Missing,
    Denied(String),
}

pub(super) async fn reload_state(bus: &Bus, state: &mut NmState) -> Reload {
    match read_full_state(bus).await {
        Ok(fresh) => {
            *state = fresh;
            Reload::Ready
        }
        Err(err) if is_missing_owner(&err) => Reload::Missing,
        Err(err) => match denied_message(&err) {
            Some(msg) => Reload::Denied(msg),
            None => Reload::Missing,
        },
    }
}

pub(super) async fn read_device_paths(bus: &Bus) -> Result<Vec<String>, BusError> {
    let reply = bus
        .call_within(Message::call(NM, NM_PATH, NM, "GetDevices"), PATIENCE)
        .await?;
    Ok(reply
        .body
        .into_iter()
        .next()
        .and_then(Value::into_items)
        .unwrap_or_default()
        .into_iter()
        .filter_map(Value::into_string)
        .collect())
}

pub(super) async fn read_full_state(bus: &Bus) -> Result<NmState, BusError> {
    let mut state = NmState::default();
    let props = get_all(bus, NM, NM_PATH, NM).await?;
    apply_manager_props(&mut state, &props);
    let active_paths = extract_paths(props.get("ActiveConnections"));
    for dev_path in read_device_paths(bus).await?.into_iter().take(MAX_DEVICES) {
        if let Ok(info) = fetch_device(bus, &dev_path).await {
            if info.device_type == NM_DEVICE_TYPE_WIFI {
                for ap_path in info.access_points.iter().take(MAX_APS_PER_DEVICE) {
                    if let Ok(ap) = fetch_ap(bus, &dev_path, ap_path).await {
                        state.aps.insert(ap_path.as_str().into(), ap);
                    }
                }
            }
            state.devices.insert(dev_path, info);
        }
    }
    for ac_path in active_paths.into_iter().take(MAX_ACTIVE_CONNECTIONS) {
        if let Ok(ac) = fetch_active_conn(bus, &ac_path).await {
            state.active.insert(ac_path, ac);
        }
    }
    let list_msg = Message::call(NM, NM_SETTINGS_PATH, NM_SETTINGS_IFACE, "ListConnections");
    if let Ok(reply) = bus.call_within(list_msg, PATIENCE).await {
        for conn_path in reply
            .body
            .into_iter()
            .next()
            .and_then(Value::into_items)
            .unwrap_or_default()
            .into_iter()
            .filter_map(Value::into_string)
            .take(MAX_SAVED_CONNECTIONS)
        {
            if let Ok(saved) = fetch_saved_conn(bus, &conn_path).await {
                state.saved.insert(conn_path, saved);
            }
        }
    }
    Ok(state)
}

async fn fetch_device(bus: &Bus, dev_path: &str) -> Result<DeviceInfo, BusError> {
    let props = get_all(bus, NM, dev_path, NM_DEVICE_IFACE).await?;
    let mut info = DeviceInfo {
        device_type: prop_u32(&props, "DeviceType").unwrap_or(0),
        ..DeviceInfo::default()
    };
    if info.device_type == NM_DEVICE_TYPE_WIFI
        && let Ok(wprops) = get_all(bus, NM, dev_path, NM_WIRELESS_IFACE).await
    {
        if let Some(ap) = wprops.get("ActiveAccessPoint").and_then(Value::as_str) {
            info.active_ap = ap.into();
        }
        info.access_points = extract_paths(wprops.get("AccessPoints"));
    }
    Ok(info)
}

async fn fetch_ap(bus: &Bus, dev_path: &str, ap_path: &str) -> Result<ApInfo, BusError> {
    let props = get_all(bus, NM, ap_path, NM_AP_IFACE).await?;
    let mut ap = ApInfo {
        device_path: dev_path.into(),
        ..ApInfo::default()
    };
    apply_ap_props(&mut ap, &props);
    Ok(ap)
}

async fn fetch_active_conn(bus: &Bus, ac_path: &str) -> Result<ActiveConnInfo, BusError> {
    let props = get_all(bus, NM, ac_path, NM_ACTIVE_IFACE).await?;
    let mut ac = ActiveConnInfo::default();
    apply_active_props(&mut ac, &props);
    Ok(ac)
}

async fn fetch_saved_conn(bus: &Bus, conn_path: &str) -> Result<SavedConnInfo, BusError> {
    let reply = bus
        .call_within(
            Message::call(NM, conn_path, NM_SETTINGS_CONN_IFACE, "GetSettings"),
            PATIENCE,
        )
        .await?;
    let settings = reply
        .body
        .into_iter()
        .next()
        .unwrap_or_else(|| Value::record([]));
    let mut info = SavedConnInfo::default();
    if let Some(conn) = settings.get("connection") {
        if let Some(v) = conn.get("id").and_then(Value::as_str) {
            info.id = v.into();
        }
        if let Some(v) = conn.get("uuid").and_then(Value::as_str) {
            info.uuid = v.into();
        }
        if let Some(v) = conn.get("type").and_then(Value::as_str) {
            info.conn_type = v.into();
        }
    }
    if let Some(ssid_val) = settings.get("802-11-wireless").and_then(|w| w.get("ssid")) {
        info.ssid = extract_bytes(ssid_val);
    }
    let key_mgmt = settings
        .get("802-11-wireless-security")
        .and_then(|s| s.get("key-mgmt"))
        .and_then(Value::as_str);
    info.security = Security::from_key_mgmt(key_mgmt);
    Ok(info)
}

fn prop_u32(props: &Value, name: &str) -> Option<u32> {
    props
        .get(name)
        .and_then(Value::as_int)
        .and_then(|v| u32::try_from(v).ok())
}

fn extract_bytes(val: &Value) -> Option<Vec<u8>> {
    match val.plain() {
        Value::Bytes(b) => Some(Vec::from(b.as_slice())),
        Value::Array(arr) => Some(
            arr.items()
                .iter()
                .filter_map(|v| v.as_int().and_then(|n| u8::try_from(n).ok()))
                .collect(),
        ),
        _ => None,
    }
}

fn extract_paths(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::items)
        .unwrap_or_default()
        .iter()
        .filter_map(Value::as_str)
        .map(Into::into)
        .collect()
}

fn apply_manager_props(state: &mut NmState, props: &Value) {
    if let Some(v) = prop_u32(props, "State") {
        state.state = v;
    }
    if let Some(v) = prop_u32(props, "Connectivity") {
        state.connectivity = v;
    }
    if let Some(v) = props.get("PrimaryConnection").and_then(Value::as_str) {
        state.primary_connection = v.into();
    }
    if let Some(v) = props.get("WirelessEnabled").and_then(Value::as_bool) {
        state.wireless_enabled = v;
    }
    if let Some(v) = props
        .get("WirelessHardwareEnabled")
        .and_then(Value::as_bool)
    {
        state.wireless_hw_enabled = v;
    }
}

fn apply_ap_props(ap: &mut ApInfo, props: &Value) {
    if let Some(bytes) = props.get("Ssid").and_then(extract_bytes) {
        ap.ssid = bytes;
    }
    if let Some(v) = props
        .get("Strength")
        .and_then(Value::as_int)
        .and_then(|n| u8::try_from(n.clamp(0, 100)).ok())
    {
        ap.strength = v;
    }
    if let Some(v) = prop_u32(props, "Flags") {
        ap.flags = v;
    }
    if let Some(v) = prop_u32(props, "WpaFlags") {
        ap.wpa_flags = v;
    }
    if let Some(v) = prop_u32(props, "RsnFlags") {
        ap.rsn_flags = v;
    }
}

fn apply_active_props(ac: &mut ActiveConnInfo, props: &Value) {
    if let Some(v) = props.get("Id").and_then(Value::as_str) {
        ac.id = v.into();
    }
    if let Some(v) = props.get("Uuid").and_then(Value::as_str) {
        ac.uuid = v.into();
    }
    if let Some(v) = props.get("Type").and_then(Value::as_str) {
        ac.conn_type = v.into();
    }
    if let Some(v) = prop_u32(props, "State") {
        ac.state = v;
    }
    if let Some(v) = props.get("Vpn").and_then(Value::as_bool) {
        ac.vpn = v;
    }
    if let Some(v) = props.get("Default").and_then(Value::as_bool) {
        ac.default = v;
    }
    if let Some(v) = props.get("Default6").and_then(Value::as_bool) {
        ac.default6 = v;
    }
    if let Some(v) = props.get("Connection").and_then(Value::as_str) {
        ac.connection_path = v.into();
    }
    if let Some(devs) = props.get("Devices") {
        ac.devices = extract_paths(Some(devs));
    }
}

pub(super) async fn handle_signal(
    bus: &Bus,
    state: &mut NmState,
    kind: Kind,
    msg: &Message,
) -> bool {
    match kind {
        Kind::Props => handle_props_changed(bus, state, msg).await,
        Kind::StateChanged => {
            if let Some(v) = msg
                .body
                .first()
                .and_then(Value::as_int)
                .and_then(|n| u32::try_from(n).ok())
            {
                state.state = v;
                true
            } else {
                false
            }
        }
        Kind::DeviceAdded => handle_device_added(bus, state, msg).await,
        Kind::DeviceRemoved => {
            let Some(dev_path) = msg.body.first().and_then(Value::as_str) else {
                return false;
            };
            state.devices.remove(dev_path);
            state.aps.retain(|_, ap| ap.device_path != dev_path);
            true
        }
        Kind::ApAdded => handle_ap_added(bus, state, msg).await,
        Kind::ApRemoved => handle_ap_removed(state, msg),
        Kind::NewConn => {
            let Some(conn_path) = msg.body.first().and_then(Value::as_str) else {
                return false;
            };
            if state.saved.len() >= MAX_SAVED_CONNECTIONS && !state.saved.contains_key(conn_path) {
                return false;
            }
            let Ok(saved) = fetch_saved_conn(bus, conn_path).await else {
                return false;
            };
            state.saved.insert(conn_path.into(), saved);
            true
        }
        Kind::ConnRemoved => {
            let Some(conn_path) = msg.body.first().and_then(Value::as_str) else {
                return false;
            };
            state.saved.remove(conn_path).is_some()
        }
        Kind::ConnUpdated => {
            let Some(conn_path) = msg.path.as_deref() else {
                return false;
            };
            let Ok(saved) = fetch_saved_conn(bus, conn_path).await else {
                return false;
            };
            state.saved.insert(conn_path.into(), saved);
            true
        }
        Kind::ActiveState => handle_active_state(bus, state, msg).await,
    }
}

async fn handle_props_changed(bus: &Bus, state: &mut NmState, msg: &Message) -> bool {
    let (Some(path), Some(iface), Some(changed)) = (
        msg.path.as_deref(),
        msg.body.first().and_then(Value::as_str),
        msg.body.get(1),
    ) else {
        return false;
    };
    match iface {
        NM if path == NM_PATH => {
            apply_manager_props(state, changed);
            if changed.get("ActiveConnections").is_some() {
                let mut kept = BTreeMap::new();
                for ac_path in extract_paths(changed.get("ActiveConnections"))
                    .into_iter()
                    .take(MAX_ACTIVE_CONNECTIONS)
                {
                    if let Some(existing) = state.active.remove(&ac_path) {
                        kept.insert(ac_path, existing);
                    } else if let Ok(ac) = fetch_active_conn(bus, &ac_path).await {
                        kept.insert(ac_path, ac);
                    }
                }
                state.active = kept;
            }
            true
        }
        NM_DEVICE_IFACE => match state.devices.get_mut(path) {
            Some(dev) => {
                if let Some(ty) = prop_u32(changed, "DeviceType") {
                    dev.device_type = ty;
                }
                true
            }
            None => false,
        },
        NM_WIRELESS_IFACE => match state.devices.get_mut(path) {
            Some(dev) => {
                if let Some(ap) = changed.get("ActiveAccessPoint").and_then(Value::as_str) {
                    dev.active_ap = ap.into();
                }
                true
            }
            None => false,
        },
        NM_AP_IFACE => match state.aps.get_mut(path) {
            Some(ap) => {
                apply_ap_props(ap, changed);
                true
            }
            None => false,
        },
        NM_ACTIVE_IFACE => {
            if let Some(ac) = state.active.get_mut(path) {
                apply_active_props(ac, changed);
                return true;
            }
            if prop_u32(changed, "State") == Some(NM_ACTIVE_CONNECTION_STATE_DEACTIVATED) {
                return false;
            }
            if state.active.len() < MAX_ACTIVE_CONNECTIONS
                && let Ok(ac) = fetch_active_conn(bus, path).await
                && ac.state != NM_ACTIVE_CONNECTION_STATE_DEACTIVATED
            {
                state.active.insert(path.into(), ac);
                return true;
            }
            false
        }
        _ => false,
    }
}

async fn handle_device_added(bus: &Bus, state: &mut NmState, msg: &Message) -> bool {
    let Some(dev_path) = msg.body.first().and_then(Value::as_str) else {
        return false;
    };
    if state.devices.len() >= MAX_DEVICES && !state.devices.contains_key(dev_path) {
        return false;
    }
    let Ok(info) = fetch_device(bus, dev_path).await else {
        return false;
    };
    if info.device_type == NM_DEVICE_TYPE_WIFI {
        for ap_path in info.access_points.iter().take(MAX_APS_PER_DEVICE) {
            if let Ok(ap) = fetch_ap(bus, dev_path, ap_path).await {
                state.aps.insert(ap_path.as_str().into(), ap);
            }
        }
    }
    state.devices.insert(dev_path.into(), info);
    true
}

async fn handle_ap_added(bus: &Bus, state: &mut NmState, msg: &Message) -> bool {
    let (Some(dev_path), Some(ap_path)) = (
        msg.path.as_deref(),
        msg.body.first().and_then(Value::as_str),
    ) else {
        return false;
    };
    let count = state
        .aps
        .values()
        .filter(|ap| ap.device_path == dev_path)
        .count();
    if count >= MAX_APS_PER_DEVICE && !state.aps.contains_key(ap_path) {
        return false;
    }
    let Ok(ap) = fetch_ap(bus, dev_path, ap_path).await else {
        return false;
    };
    state.aps.insert(ap_path.into(), ap);
    if let Some(dev) = state.devices.get_mut(dev_path)
        && !dev.access_points.iter().any(|p| p == ap_path)
    {
        dev.access_points.push(ap_path.into());
    }
    true
}

fn handle_ap_removed(state: &mut NmState, msg: &Message) -> bool {
    let (Some(dev_path), Some(ap_path)) = (
        msg.path.as_deref(),
        msg.body.first().and_then(Value::as_str),
    ) else {
        return false;
    };
    state.aps.remove(ap_path);
    if let Some(dev) = state.devices.get_mut(dev_path) {
        dev.access_points.retain(|p| p != ap_path);
        if dev.active_ap == ap_path {
            dev.active_ap.clear();
        }
    }
    true
}

async fn handle_active_state(bus: &Bus, state: &mut NmState, msg: &Message) -> bool {
    let (Some(ac_path), Some(ac_state)) = (
        msg.path.as_deref(),
        msg.body
            .first()
            .and_then(Value::as_int)
            .and_then(|n| u32::try_from(n).ok()),
    ) else {
        return false;
    };
    if let Some(ac) = state.active.get_mut(ac_path) {
        ac.state = ac_state;
        return true;
    }
    if ac_state == NM_ACTIVE_CONNECTION_STATE_DEACTIVATED {
        return false;
    }
    if state.active.len() < MAX_ACTIVE_CONNECTIONS
        && let Ok(ac) = fetch_active_conn(bus, ac_path).await
        && ac.state != NM_ACTIVE_CONNECTION_STATE_DEACTIVATED
    {
        state.active.insert(ac_path.into(), ac);
        return true;
    }
    false
}
