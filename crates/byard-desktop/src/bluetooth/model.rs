//! Pure state model for `BlueZ` D-Bus objects (`org.bluez`).

use std::collections::BTreeMap;

use byard_dbus::Value;

use super::BluetoothDevice;
use crate::status::{ServiceState, ServiceStatus};
use crate::text::clean_name;

pub(super) const SERVICE: &str = "org.bluez";
pub(super) const ADAPTER_IFACE: &str = "org.bluez.Adapter1";
pub(super) const DEVICE_IFACE: &str = "org.bluez.Device1";
pub(super) const BATTERY_IFACE: &str = "org.bluez.Battery1";

pub(super) const MAX_BLUETOOTH_DEVICES: usize = 256;
pub(super) const MAX_ADAPTERS: usize = 32;
pub(super) const MAX_RAW_DEVICES: usize = 1024;

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct AdapterInfo {
    pub(super) powered: bool,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct DeviceInfo {
    pub(super) address: String,
    pub(super) alias: String,
    pub(super) name: String,
    pub(super) icon: String,
    pub(super) connected: bool,
    pub(super) paired: bool,
}

#[derive(Debug, PartialEq)]
pub(super) struct Snapshot {
    pub(super) status: ServiceStatus,
    pub(super) radio: Option<bool>,
    pub(super) devices: Vec<BluetoothDevice>,
}

impl Snapshot {
    pub(super) fn missing() -> Self {
        Self {
            status: ServiceStatus::plain(ServiceState::Missing),
            radio: None,
            devices: Vec::new(),
        }
    }

    pub(super) fn denied(message: String) -> Self {
        Self {
            status: ServiceStatus {
                state: ServiceState::Denied,
                message,
                owner: None,
            },
            radio: None,
            devices: Vec::new(),
        }
    }
}

/// Mirror of the `BlueZ` object tree received via `ObjectManager` and
/// `PropertiesChanged`.
#[derive(Debug, Default)]
pub(super) struct BluezState {
    adapters: BTreeMap<String, AdapterInfo>,
    devices: BTreeMap<String, DeviceInfo>,
    /// Stored separately by object path so `Battery1` arriving before
    /// `Device1` (or removed independently) never loses battery state.
    batteries: BTreeMap<String, u8>,
}

impl BluezState {
    pub(super) fn clear(&mut self) {
        self.adapters.clear();
        self.devices.clear();
        self.batteries.clear();
    }

    pub(super) fn apply_managed_objects(&mut self, value: &Value) {
        let Some(entries) = value.entries() else {
            return;
        };
        for (path, ifaces) in entries {
            let Some(path) = path.as_str() else {
                continue;
            };
            self.apply_interfaces_added(path, ifaces);
        }
    }

    pub(super) fn apply_interfaces_added(&mut self, path: &str, ifaces: &Value) {
        let Some(entries) = ifaces.entries() else {
            return;
        };
        for (iface, props) in entries {
            let Some(iface) = iface.as_str() else {
                continue;
            };
            match iface {
                ADAPTER_IFACE => self.upsert_adapter(path, props),
                DEVICE_IFACE => self.upsert_device(path, props),
                BATTERY_IFACE => self.upsert_battery(path, props),
                _ => {}
            }
        }
    }

    pub(super) fn apply_interfaces_removed(&mut self, path: &str, ifaces: &Value) {
        let Some(items) = ifaces.items() else {
            return;
        };
        for item in items {
            let Some(iface) = item.as_str() else {
                continue;
            };
            match iface {
                ADAPTER_IFACE => {
                    self.adapters.remove(path);
                }
                DEVICE_IFACE => {
                    self.devices.remove(path);
                }
                BATTERY_IFACE => {
                    self.batteries.remove(path);
                }
                _ => {}
            }
        }
    }

    pub(super) fn apply_properties_changed(
        &mut self,
        path: &str,
        iface: &str,
        changed: &Value,
        invalidated: &Value,
    ) {
        match iface {
            ADAPTER_IFACE => {
                if let Some(adapter) = self.adapters.get_mut(path) {
                    apply_adapter_props(adapter, changed);
                    if let Some(items) = invalidated.items() {
                        for item in items {
                            if item.as_str() == Some("Powered") {
                                adapter.powered = false;
                            }
                        }
                    }
                }
            }
            DEVICE_IFACE => {
                if let Some(device) = self.devices.get_mut(path) {
                    apply_device_props(device, changed);
                    if let Some(items) = invalidated.items() {
                        apply_device_invalidated(device, items);
                    }
                }
            }
            BATTERY_IFACE => {
                if let Some(percentage) = read_percentage(changed) {
                    self.set_battery(path, percentage);
                }
                if let Some(items) = invalidated.items() {
                    for item in items {
                        if item.as_str() == Some("Percentage") {
                            self.batteries.remove(path);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    pub(super) fn snapshot(&self) -> Snapshot {
        let radio = if self.adapters.is_empty() {
            None
        } else {
            Some(self.adapters.values().any(|adapter| adapter.powered))
        };

        let mut dedup: BTreeMap<String, BluetoothDevice> = BTreeMap::new();
        for (path, dev) in &self.devices {
            let id = device_id(path, &dev.address);
            if id.is_empty() {
                continue;
            }
            let name = display_name(dev, &id);
            let icon = format_icon(&dev.icon);
            let level = self
                .batteries
                .get(path)
                .copied()
                .map(|pct| f64::from(pct.min(100)) / 100.0);
            let candidate = BluetoothDevice {
                id,
                name,
                icon,
                connected: dev.connected,
                paired: dev.paired,
                level,
            };
            let replace = match dedup.get(&candidate.id) {
                None => true,
                Some(existing) => {
                    (candidate.connected, candidate.paired) > (existing.connected, existing.paired)
                }
            };
            if replace {
                dedup.insert(candidate.id.as_str().into(), candidate);
            }
        }

        let mut devices: Vec<BluetoothDevice> = dedup.into_values().collect();
        devices.sort_by(|a, b| {
            b.connected
                .cmp(&a.connected)
                .then_with(|| b.paired.cmp(&a.paired))
                .then_with(|| a.name.cmp(&b.name))
                .then_with(|| a.id.cmp(&b.id))
        });
        devices.truncate(MAX_BLUETOOTH_DEVICES);

        Snapshot {
            status: ServiceStatus::plain(ServiceState::Ready),
            radio,
            devices,
        }
    }

    pub(super) fn adapter_paths(&self) -> Vec<String> {
        self.adapters
            .keys()
            .map(|path| path.as_str().into())
            .collect()
    }

    /// Returns `(object_path, paired)` for the device matching `id`.
    pub(super) fn find_device(&self, id: &str) -> Option<(String, bool)> {
        let mut best: Option<(&str, &DeviceInfo)> = None;
        for (path, dev) in &self.devices {
            if device_id(path, &dev.address) != id {
                continue;
            }
            let replace = match best {
                None => true,
                Some((_, existing)) => {
                    (dev.connected, dev.paired) > (existing.connected, existing.paired)
                }
            };
            if replace {
                best = Some((path.as_str(), dev));
            }
        }
        best.map(|(path, dev)| (path.into(), dev.paired))
    }

    fn upsert_adapter(&mut self, path: &str, props: &Value) {
        if let Some(adapter) = self.adapters.get_mut(path) {
            apply_adapter_props(adapter, props);
            return;
        }
        if self.adapters.len() >= MAX_ADAPTERS {
            return;
        }
        let mut adapter = AdapterInfo::default();
        apply_adapter_props(&mut adapter, props);
        self.adapters.insert(path.into(), adapter);
    }

    fn upsert_device(&mut self, path: &str, props: &Value) {
        if let Some(device) = self.devices.get_mut(path) {
            apply_device_props(device, props);
            return;
        }
        if self.devices.len() >= MAX_RAW_DEVICES {
            return;
        }
        let mut device = DeviceInfo::default();
        apply_device_props(&mut device, props);
        self.devices.insert(path.into(), device);
    }

    fn upsert_battery(&mut self, path: &str, props: &Value) {
        if let Some(percentage) = read_percentage(props) {
            self.set_battery(path, percentage);
        }
    }

    fn set_battery(&mut self, path: &str, percentage: u8) {
        if let Some(slot) = self.batteries.get_mut(path) {
            *slot = percentage;
            return;
        }
        if self.batteries.len() >= MAX_RAW_DEVICES {
            return;
        }
        self.batteries.insert(path.into(), percentage);
    }
}

fn apply_adapter_props(adapter: &mut AdapterInfo, props: &Value) {
    if let Some(powered) = props.get("Powered").and_then(Value::as_bool) {
        adapter.powered = powered;
    }
}

fn apply_device_props(device: &mut DeviceInfo, props: &Value) {
    if let Some(address) = props.get("Address").and_then(Value::as_str) {
        set_string(&mut device.address, address);
    }
    if let Some(alias) = props.get("Alias").and_then(Value::as_str) {
        set_string(&mut device.alias, alias);
    }
    if let Some(name) = props.get("Name").and_then(Value::as_str) {
        set_string(&mut device.name, name);
    }
    if let Some(icon) = props.get("Icon").and_then(Value::as_str) {
        set_string(&mut device.icon, icon);
    }
    if let Some(connected) = props.get("Connected").and_then(Value::as_bool) {
        device.connected = connected;
    }
    if let Some(paired) = props.get("Paired").and_then(Value::as_bool) {
        device.paired = paired;
    }
}

fn apply_device_invalidated(device: &mut DeviceInfo, items: &[Value]) {
    for item in items {
        match item.as_str() {
            Some("Address") => device.address.clear(),
            Some("Alias") => device.alias.clear(),
            Some("Name") => device.name.clear(),
            Some("Icon") => device.icon.clear(),
            Some("Connected") => device.connected = false,
            Some("Paired") => device.paired = false,
            _ => {}
        }
    }
}

fn read_percentage(props: &Value) -> Option<u8> {
    let raw = props.get("Percentage").and_then(Value::as_int)?;
    u8::try_from(raw.clamp(0, 100)).ok()
}

fn set_string(target: &mut String, value: &str) {
    target.clear();
    target.push_str(value);
}

fn device_id(path: &str, address: &str) -> String {
    let cleaned = clean_name(address);
    if cleaned.is_empty() {
        clean_name(path)
    } else {
        cleaned
    }
}

fn display_name(dev: &DeviceInfo, fallback_id: &str) -> String {
    for raw in [&dev.alias, &dev.name, &dev.address] {
        let cleaned = clean_name(raw);
        if !cleaned.is_empty() {
            return cleaned;
        }
    }
    fallback_id.into()
}

fn format_icon(raw: &str) -> String {
    let cleaned = clean_name(raw);
    if cleaned.is_empty() {
        String::new()
    } else {
        format!("icon:{cleaned}")
    }
}
