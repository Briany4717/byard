//! Pure `NetworkManager` state model, mapping functions, bounds, and Wi-Fi
//! settings builders.

use std::collections::BTreeMap;

use super::{Connection, Reach, WifiNetwork};
use crate::status::{ServiceState, ServiceStatus};
use crate::text::clean_name;

// NMState (NM-1.0.gir)
#[allow(dead_code)]
pub(crate) const NM_STATE_UNKNOWN: u32 = 0;
#[allow(dead_code)]
pub(crate) const NM_STATE_ASLEEP: u32 = 10;
#[allow(dead_code)]
pub(crate) const NM_STATE_DISCONNECTED: u32 = 20;
#[allow(dead_code)]
pub(crate) const NM_STATE_DISCONNECTING: u32 = 30;
#[allow(dead_code)]
pub(crate) const NM_STATE_CONNECTING: u32 = 40;
pub(crate) const NM_STATE_CONNECTED_LOCAL: u32 = 50;
pub(crate) const NM_STATE_CONNECTED_SITE: u32 = 60;
pub(crate) const NM_STATE_CONNECTED_GLOBAL: u32 = 70;

// NMConnectivityState (NM-1.0.gir)
#[cfg(test)]
pub(crate) const NM_CONNECTIVITY_UNKNOWN: u32 = 0;
pub(crate) const NM_CONNECTIVITY_NONE: u32 = 1;
pub(crate) const NM_CONNECTIVITY_PORTAL: u32 = 2;
pub(crate) const NM_CONNECTIVITY_LIMITED: u32 = 3;
pub(crate) const NM_CONNECTIVITY_FULL: u32 = 4;

// NMDeviceType (NM-1.0.gir)
pub(crate) const NM_DEVICE_TYPE_ETHERNET: u32 = 1;
pub(crate) const NM_DEVICE_TYPE_WIFI: u32 = 2;
pub(crate) const NM_DEVICE_TYPE_BT: u32 = 5;
pub(crate) const NM_DEVICE_TYPE_MODEM: u32 = 8;
pub(crate) const NM_DEVICE_TYPE_WIREGUARD: u32 = 29;

// NMActiveConnectionState (NM-1.0.gir)
#[allow(dead_code)]
pub(crate) const NM_ACTIVE_CONNECTION_STATE_UNKNOWN: u32 = 0;
#[allow(dead_code)]
pub(crate) const NM_ACTIVE_CONNECTION_STATE_ACTIVATING: u32 = 1;
pub(crate) const NM_ACTIVE_CONNECTION_STATE_ACTIVATED: u32 = 2;
#[allow(dead_code)]
pub(crate) const NM_ACTIVE_CONNECTION_STATE_DEACTIVATING: u32 = 3;
#[allow(dead_code)]
pub(crate) const NM_ACTIVE_CONNECTION_STATE_DEACTIVATED: u32 = 4;

// NMActiveConnectionStateReason (NM-1.0.gir)
pub(crate) const NM_AC_REASON_USER_DISCONNECTED: u32 = 2;
pub(crate) const NM_AC_REASON_DEVICE_DISCONNECTED: u32 = 3;
pub(crate) const NM_AC_REASON_SERVICE_STOPPED: u32 = 4;
pub(crate) const NM_AC_REASON_IP_CONFIG_INVALID: u32 = 5;
pub(crate) const NM_AC_REASON_CONNECT_TIMEOUT: u32 = 6;
pub(crate) const NM_AC_REASON_SERVICE_START_TIMEOUT: u32 = 7;
pub(crate) const NM_AC_REASON_SERVICE_START_FAILED: u32 = 8;
pub(crate) const NM_AC_REASON_NO_SECRETS: u32 = 9;
pub(crate) const NM_AC_REASON_LOGIN_FAILED: u32 = 10;
pub(crate) const NM_AC_REASON_CONNECTION_REMOVED: u32 = 11;
pub(crate) const NM_AC_REASON_DEPENDENCY_FAILED: u32 = 12;
pub(crate) const NM_AC_REASON_DEVICE_REALIZE_FAILED: u32 = 13;
pub(crate) const NM_AC_REASON_DEVICE_REMOVED: u32 = 14;

// NM80211ApFlags (NM-1.0.gir)
pub(crate) const NM_802_11_AP_FLAGS_PRIVACY: u32 = 1;

// NM80211ApSecurityFlags (NM-1.0.gir)
pub(crate) const NM_802_11_AP_SEC_KEY_MGMT_PSK: u32 = 256;
pub(crate) const NM_802_11_AP_SEC_KEY_MGMT_802_1X: u32 = 512;
pub(crate) const NM_802_11_AP_SEC_KEY_MGMT_SAE: u32 = 1024;
pub(crate) const NM_802_11_AP_SEC_KEY_MGMT_EAP_SUITE_B_192: u32 = 8192;

// Collection bounds
pub(crate) const MAX_DEVICES: usize = 128;
pub(crate) const MAX_APS_PER_DEVICE: usize = 256;
pub(crate) const MAX_ACTIVE_CONNECTIONS: usize = 128;
pub(crate) const MAX_SAVED_CONNECTIONS: usize = 512;
pub(crate) const MAX_WIFI_NETWORKS: usize = 256;

/// Security class of a Wi-Fi access point or saved connection profile.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Security {
    #[default]
    Open,
    Wep,
    Psk,
    Sae,
    Enterprise,
}

impl Security {
    /// Short identifier prefix used in `WifiNetwork::id`.
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Wep => "wep",
            Self::Psk => "psk",
            Self::Sae => "sae",
            Self::Enterprise => "enterprise",
        }
    }

    /// Whether joining requires a secret or credentials.
    pub(crate) const fn is_secure(self) -> bool {
        !matches!(self, Self::Open)
    }

    /// `NetworkManager` `802-11-wireless-security.key-mgmt` value.
    #[cfg(all(unix, not(target_os = "macos")))]
    pub(crate) const fn key_mgmt(self) -> Option<&'static str> {
        match self {
            Self::Open => None,
            Self::Wep => Some("none"),
            Self::Psk => Some("wpa-psk"),
            Self::Sae => Some("sae"),
            Self::Enterprise => Some("wpa-eap"),
        }
    }

    /// Parses a saved connection profile's `key-mgmt` value.
    pub(crate) fn from_key_mgmt(key_mgmt: Option<&str>) -> Self {
        match key_mgmt {
            None | Some("") => Self::Open,
            Some("none" | "ieee8021x") => Self::Wep,
            Some("sae") => Self::Sae,
            Some("wpa-eap" | "wpa-eap-suite-b-192") => Self::Enterprise,
            Some(_) => Self::Psk,
        }
    }

    /// Whether a saved connection profile with `self` can connect to an AP with
    /// `ap_security`.
    pub(crate) const fn matches_ap(self, ap_security: Self) -> bool {
        match (self, ap_security) {
            (Self::Psk, Self::Sae) | (Self::Sae, Self::Psk) => true,
            _ => self as u8 == ap_security as u8,
        }
    }
}

/// Classifies an access point from its NM flags.
///
/// For WPA2/WPA3 transition APs where both `KEY_MGMT_PSK` and `KEY_MGMT_SAE`
/// are advertised, `Security::Psk` is selected so older and newer
/// supplicants connect cleanly.
pub(crate) const fn security_of(flags: u32, wpa_flags: u32, rsn_flags: u32) -> Security {
    let any = wpa_flags | rsn_flags;
    if any & (NM_802_11_AP_SEC_KEY_MGMT_802_1X | NM_802_11_AP_SEC_KEY_MGMT_EAP_SUITE_B_192) != 0 {
        Security::Enterprise
    } else if any & NM_802_11_AP_SEC_KEY_MGMT_PSK != 0 {
        Security::Psk
    } else if rsn_flags & NM_802_11_AP_SEC_KEY_MGMT_SAE != 0 {
        Security::Sae
    } else if flags & NM_802_11_AP_FLAGS_PRIVACY != 0 {
        Security::Wep
    } else {
        Security::Open
    }
}

/// Builds a stable Wi-Fi network identifier from its security class and cleaned
/// SSID.
pub(crate) fn network_id(security: Security, name: &str) -> String {
    format!("{}:{name}", security.as_str())
}

/// Maps signal strength percentage (`0..=100`) to `0..=4` bars.
pub(crate) const fn strength_to_bars(strength: u8) -> i64 {
    match strength {
        0 => 0,
        1..=25 => 1,
        26..=50 => 2,
        51..=75 => 3,
        _ => 4,
    }
}

/// Maps `NetworkManager` connectivity and overall state to [`Reach`].
pub(crate) const fn map_reach(connectivity: u32, state: u32) -> Reach {
    match connectivity {
        NM_CONNECTIVITY_FULL => Reach::Internet,
        NM_CONNECTIVITY_PORTAL => Reach::Portal,
        NM_CONNECTIVITY_LIMITED => Reach::Local,
        NM_CONNECTIVITY_NONE => Reach::None,
        _ => match state {
            NM_STATE_CONNECTED_GLOBAL => Reach::Internet,
            NM_STATE_CONNECTED_LOCAL | NM_STATE_CONNECTED_SITE => Reach::Local,
            _ => Reach::None,
        },
    }
}

/// Maps an active connection's `Type` and optional `DeviceType` to a display
/// kind.
pub(crate) fn map_kind(conn_type: &str, device_type: Option<u32>) -> String {
    let kind = match conn_type {
        "802-11-wireless" => "wifi",
        "802-3-ethernet" => "ethernet",
        "gsm" | "cdma" => "cellular",
        "bluetooth" => "bluetooth",
        "wireguard" | "vpn" => "vpn",
        "bridge" => "bridge",
        "bond" => "bond",
        "vlan" => "vlan",
        "tun" => "tun",
        "loopback" => "loopback",
        _ => match device_type {
            Some(NM_DEVICE_TYPE_ETHERNET) => "ethernet",
            Some(NM_DEVICE_TYPE_WIFI) => "wifi",
            Some(NM_DEVICE_TYPE_BT) => "bluetooth",
            Some(NM_DEVICE_TYPE_MODEM) => "cellular",
            Some(NM_DEVICE_TYPE_WIREGUARD) => "vpn",
            _ => "other",
        },
    };
    kind.into()
}

/// Human-readable message for an `NMActiveConnectionStateReason`.
/// Never mentions or echoes any secret or password.
pub(crate) const fn reason_text(reason: u32) -> &'static str {
    match reason {
        NM_AC_REASON_USER_DISCONNECTED => "connection was disconnected",
        NM_AC_REASON_DEVICE_DISCONNECTED => "device disconnected",
        NM_AC_REASON_SERVICE_STOPPED => "network service stopped",
        NM_AC_REASON_IP_CONFIG_INVALID => "invalid IP configuration",
        NM_AC_REASON_CONNECT_TIMEOUT => "connection timed out",
        NM_AC_REASON_SERVICE_START_TIMEOUT => "network service timed out",
        NM_AC_REASON_SERVICE_START_FAILED => "network service failed to start",
        NM_AC_REASON_NO_SECRETS => "authentication failed or password required",
        NM_AC_REASON_LOGIN_FAILED => "login failed",
        NM_AC_REASON_CONNECTION_REMOVED => "connection profile was removed",
        NM_AC_REASON_DEPENDENCY_FAILED => "connection dependency failed",
        NM_AC_REASON_DEVICE_REALIZE_FAILED => "network device could not be initialized",
        NM_AC_REASON_DEVICE_REMOVED => "network device was removed",
        _ => "could not activate connection",
    }
}

/// Snapshot emitted by the shared D-Bus monitor.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Snapshot {
    pub(crate) status: ServiceStatus,
    pub(crate) connection: Option<Connection>,
    pub(crate) wifi: Vec<WifiNetwork>,
    pub(crate) radio: Option<bool>,
}

impl Snapshot {
    /// Emitted when `NetworkManager` is not running on the bus.
    pub(crate) fn missing() -> Self {
        Self {
            status: ServiceStatus::plain(ServiceState::Missing),
            connection: None,
            wifi: Vec::new(),
            radio: None,
        }
    }

    /// Emitted when `NetworkManager` refuses access over D-Bus.
    pub(crate) fn denied(message: String) -> Self {
        Self {
            status: ServiceStatus {
                state: ServiceState::Denied,
                message,
                owner: None,
            },
            connection: None,
            wifi: Vec::new(),
            radio: None,
        }
    }
}

/// Metadata for a `NetworkManager` device object.
#[derive(Debug, Default)]
pub(crate) struct DeviceInfo {
    pub(crate) device_type: u32,
    pub(crate) active_ap: String,
    pub(crate) access_points: Vec<String>,
}

/// Metadata for a Wi-Fi access point object.
#[derive(Debug, Default)]
pub(crate) struct ApInfo {
    pub(crate) device_path: String,
    pub(crate) ssid: Vec<u8>,
    pub(crate) strength: u8,
    pub(crate) flags: u32,
    pub(crate) wpa_flags: u32,
    pub(crate) rsn_flags: u32,
}

/// Metadata for an active connection object.
#[derive(Debug, Default)]
pub(crate) struct ActiveConnInfo {
    pub(crate) id: String,
    pub(crate) uuid: String,
    pub(crate) conn_type: String,
    pub(crate) state: u32,
    pub(crate) vpn: bool,
    pub(crate) default: bool,
    pub(crate) default6: bool,
    pub(crate) connection_path: String,
    pub(crate) devices: Vec<String>,
}

/// Metadata for a saved `Settings.Connection` profile.
#[derive(Debug, Default)]
pub(crate) struct SavedConnInfo {
    pub(crate) id: String,
    pub(crate) uuid: String,
    pub(crate) conn_type: String,
    pub(crate) ssid: Option<Vec<u8>>,
    pub(crate) security: Security,
}

/// Target resolved by [`NmState::find_join_target`].
#[derive(Debug)]
pub(crate) struct JoinTarget {
    pub(crate) device_path: String,
    pub(crate) ap_path: String,
    pub(crate) ssid_bytes: Vec<u8>,
    pub(crate) security: Security,
    pub(crate) saved_conn_path: Option<String>,
}

/// In-memory mirror of the relevant `NetworkManager` D-Bus object tree.
#[derive(Debug, Default)]
pub(crate) struct NmState {
    pub(crate) state: u32,
    pub(crate) connectivity: u32,
    pub(crate) primary_connection: String,
    pub(crate) wireless_enabled: bool,
    pub(crate) wireless_hw_enabled: bool,
    pub(crate) devices: BTreeMap<String, DeviceInfo>,
    pub(crate) aps: BTreeMap<String, ApInfo>,
    pub(crate) active: BTreeMap<String, ActiveConnInfo>,
    pub(crate) saved: BTreeMap<String, SavedConnInfo>,
}

struct DedupWifi {
    id: String,
    name: String,
    security: Security,
    strength: u8,
    bars: i64,
    known: bool,
    active: bool,
    device_path: String,
    ap_path: String,
    ssid_bytes: Vec<u8>,
    saved_conn_path: Option<String>,
}

impl NmState {
    /// Clears all tracked `NetworkManager` objects and manager properties.
    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    /// Returns whether at least one wireless device exists.
    pub(crate) fn has_wireless(&self) -> bool {
        self.devices
            .values()
            .any(|dev| dev.device_type == NM_DEVICE_TYPE_WIFI)
    }

    /// Returns object paths of all wireless devices.
    pub(crate) fn wireless_devices(&self) -> Vec<String> {
        self.devices
            .iter()
            .filter(|(_, dev)| dev.device_type == NM_DEVICE_TYPE_WIFI)
            .map(|(path, _)| path.as_str().into())
            .collect()
    }

    /// Builds a deduplicated, sorted [`Snapshot`] with `ServiceState::Ready`.
    pub(crate) fn snapshot(&self) -> Snapshot {
        let radio = self
            .has_wireless()
            .then_some(self.wireless_enabled && self.wireless_hw_enabled);
        let connection = self.build_connection();
        let mut wifi: Vec<WifiNetwork> = self
            .collect_wifi()
            .into_iter()
            .map(|entry| WifiNetwork {
                id: entry.id,
                name: entry.name,
                bars: entry.bars,
                secure: entry.security.is_secure(),
                known: entry.known,
                active: entry.active,
            })
            .collect();
        wifi.truncate(MAX_WIFI_NETWORKS);
        Snapshot {
            status: ServiceStatus::plain(ServiceState::Ready),
            connection,
            wifi,
            radio,
        }
    }

    /// Resolves a Wi-Fi network `id` to the best matching access point and any
    /// compatible saved profile.
    pub(crate) fn find_join_target(&self, id: &str) -> Option<JoinTarget> {
        let entry = self
            .collect_wifi()
            .into_iter()
            .find(|entry| entry.id == id)?;
        Some(JoinTarget {
            device_path: entry.device_path,
            ap_path: entry.ap_path,
            ssid_bytes: entry.ssid_bytes,
            security: entry.security,
            saved_conn_path: entry.saved_conn_path,
        })
    }

    /// Resolves a leave `id` to an active connection object path.
    /// Matches either a Wi-Fi network `id` or an active connection's `Id`,
    /// cleaned `Id`, or `Uuid`.
    pub(crate) fn find_leave_target(&self, id: &str) -> Option<String> {
        // First, check if `id` identifies an active Wi-Fi network.
        for (ac_path, ac) in &self.active {
            if ac.state != NM_ACTIVE_CONNECTION_STATE_ACTIVATED
                && ac.state != NM_ACTIVE_CONNECTION_STATE_ACTIVATING
            {
                continue;
            }
            if ac.conn_type == "802-11-wireless" {
                for dev_path in &ac.devices {
                    if let Some(dev) = self.devices.get(dev_path) {
                        if let Some(ap) = self.aps.get(&dev.active_ap) {
                            let name = cleaned_ssid(&ap.ssid);
                            if !name.is_empty() {
                                let sec = security_of(ap.flags, ap.wpa_flags, ap.rsn_flags);
                                if network_id(sec, &name) == id {
                                    return Some(ac_path.as_str().into());
                                }
                            }
                        }
                    }
                }
                if let Some(saved) = self.saved.get(&ac.connection_path) {
                    if let Some(ssid) = &saved.ssid {
                        let name = cleaned_ssid(ssid);
                        if !name.is_empty() && network_id(saved.security, &name) == id {
                            return Some(ac_path.as_str().into());
                        }
                    }
                }
            }
        }
        // Fallback: match active connection Id, cleaned Id, or Uuid.
        for (ac_path, ac) in &self.active {
            if ac.state != NM_ACTIVE_CONNECTION_STATE_ACTIVATED
                && ac.state != NM_ACTIVE_CONNECTION_STATE_ACTIVATING
            {
                continue;
            }
            if ac.id == id || ac.uuid == id || clean_name(&ac.id) == id {
                return Some(ac_path.as_str().into());
            }
        }
        None
    }

    fn is_vpn_active(ac: &ActiveConnInfo) -> bool {
        ac.vpn || ac.conn_type == "vpn" || ac.conn_type == "wireguard"
    }

    fn build_connection(&self) -> Option<Connection> {
        let primary = self
            .active
            .get(&self.primary_connection)
            .filter(|_| self.primary_connection != "/" && !self.primary_connection.is_empty())
            .filter(|ac| ac.state == NM_ACTIVE_CONNECTION_STATE_ACTIVATED)
            .or_else(|| {
                self.active.values().find(|ac| {
                    ac.state == NM_ACTIVE_CONNECTION_STATE_ACTIVATED
                        && (ac.default || ac.default6)
                        && !Self::is_vpn_active(ac)
                })
            })
            .or_else(|| {
                self.active.values().find(|ac| {
                    ac.state == NM_ACTIVE_CONNECTION_STATE_ACTIVATED && !Self::is_vpn_active(ac)
                })
            })
            .or_else(|| {
                self.active
                    .values()
                    .find(|ac| ac.state == NM_ACTIVE_CONNECTION_STATE_ACTIVATED)
            })?;

        let first_device = primary
            .devices
            .first()
            .and_then(|path| self.devices.get(path));
        let kind = map_kind(&primary.conn_type, first_device.map(|d| d.device_type));
        let vpn = Self::is_vpn_active(primary)
            || self.active.values().any(|ac| {
                ac.state == NM_ACTIVE_CONNECTION_STATE_ACTIVATED && Self::is_vpn_active(ac)
            });

        let (name, bars) = if kind == "wifi" {
            let active_ap = first_device
                .filter(|d| !d.active_ap.is_empty() && d.active_ap != "/")
                .and_then(|d| self.aps.get(&d.active_ap));
            match active_ap {
                Some(ap) => {
                    let ssid = cleaned_ssid(&ap.ssid);
                    let display = if ssid.is_empty() {
                        clean_name(&primary.id)
                    } else {
                        ssid
                    };
                    (display, strength_to_bars(ap.strength))
                }
                None => (clean_name(&primary.id), 0),
            }
        } else {
            (clean_name(&primary.id), 4)
        };

        Some(Connection {
            kind,
            name,
            bars,
            reach: map_reach(self.connectivity, self.state),
            vpn,
        })
    }

    fn saved_match(&self, ssid_bytes: &[u8], name: &str, security: Security) -> Option<String> {
        for (path, saved) in &self.saved {
            if saved.conn_type != "802-11-wireless" {
                continue;
            }
            let ssid_matches = match &saved.ssid {
                Some(bytes) => bytes.as_slice() == ssid_bytes || cleaned_ssid(bytes) == name,
                None => false,
            };
            if ssid_matches && saved.security.matches_ap(security) {
                return Some(path.as_str().into());
            }
        }
        None
    }

    fn collect_wifi(&self) -> Vec<DedupWifi> {
        let mut active_aps: Vec<&str> = Vec::new();
        for ac in self.active.values() {
            if ac.state == NM_ACTIVE_CONNECTION_STATE_ACTIVATED && ac.conn_type == "802-11-wireless"
            {
                for dev_path in &ac.devices {
                    if let Some(dev) = self.devices.get(dev_path) {
                        if !dev.active_ap.is_empty() && dev.active_ap != "/" {
                            active_aps.push(&dev.active_ap);
                        }
                    }
                }
            }
        }

        let mut dedup: BTreeMap<String, DedupWifi> = BTreeMap::new();
        for (dev_path, dev) in &self.devices {
            if dev.device_type != NM_DEVICE_TYPE_WIFI {
                continue;
            }
            for (ap_path, ap) in &self.aps {
                if ap.device_path != *dev_path {
                    continue;
                }
                let name = cleaned_ssid(&ap.ssid);
                if name.is_empty() {
                    continue;
                }
                let security = security_of(ap.flags, ap.wpa_flags, ap.rsn_flags);
                let id = network_id(security, &name);
                let bars = strength_to_bars(ap.strength);
                let active = dev.active_ap == *ap_path && active_aps.contains(&ap_path.as_str());
                let saved_conn_path = self.saved_match(&ap.ssid, &name, security);
                let known = saved_conn_path.is_some();

                match dedup.get_mut(&id) {
                    Some(existing) => {
                        let became_active = active && !existing.active;
                        existing.active |= active;
                        existing.known |= known;
                        if existing.saved_conn_path.is_none() && saved_conn_path.is_some() {
                            existing.saved_conn_path = saved_conn_path;
                        }
                        let stronger = ap.strength > existing.strength;
                        if stronger {
                            existing.strength = ap.strength;
                            existing.bars = bars;
                        }
                        if became_active || (stronger && !existing.active) {
                            existing.device_path = dev_path.as_str().into();
                            existing.ap_path = ap_path.as_str().into();
                            existing.ssid_bytes = Vec::from(ap.ssid.as_slice());
                        }
                    }
                    None => {
                        dedup.insert(
                            id.as_str().into(),
                            DedupWifi {
                                id,
                                name,
                                security,
                                strength: ap.strength,
                                bars,
                                known,
                                active,
                                device_path: dev_path.as_str().into(),
                                ap_path: ap_path.as_str().into(),
                                ssid_bytes: Vec::from(ap.ssid.as_slice()),
                                saved_conn_path,
                            },
                        );
                    }
                }
            }
        }

        let mut list: Vec<DedupWifi> = dedup.into_values().collect();
        list.sort_by(|a, b| {
            b.active
                .cmp(&a.active)
                .then_with(|| b.known.cmp(&a.known))
                .then_with(|| b.bars.cmp(&a.bars))
                .then_with(|| a.name.cmp(&b.name))
                .then_with(|| a.id.cmp(&b.id))
        });
        list
    }
}

/// Converts raw SSID bytes to a cleaned display name.
pub(crate) fn cleaned_ssid(bytes: &[u8]) -> String {
    let raw = String::from_utf8_lossy(bytes);
    clean_name(&raw)
}

/// Builds an `a{sa{sv}}` dictionary for `NetworkManager` `AddAndActivateConnection`.
#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) fn build_wifi_settings(
    ssid_bytes: &[u8],
    security: Security,
    password: Option<&str>,
) -> byard_dbus::Value {
    use byard_dbus::Value;

    let name = cleaned_ssid(ssid_bytes);
    let mut sections: Vec<(Value, Value)> = Vec::with_capacity(3);

    let connection = Value::record([
        ("type", Value::Str("802-11-wireless".into())),
        ("id", Value::Str(name)),
    ]);
    sections.push((Value::Str("connection".into()), connection));

    let wireless = Value::record([
        ("ssid", Value::Bytes(Vec::from(ssid_bytes))),
        ("mode", Value::Str("infrastructure".into())),
    ]);
    sections.push((Value::Str("802-11-wireless".into()), wireless));

    if let Some(key_mgmt) = security.key_mgmt() {
        let mut sec_fields: Vec<(&str, Value)> = vec![("key-mgmt", Value::Str(key_mgmt.into()))];
        if let Some(pw) = password {
            match security {
                Security::Wep => {
                    sec_fields.push(("wep-key0", Value::Str(pw.into())));
                }
                Security::Psk | Security::Sae => {
                    sec_fields.push(("psk", Value::Str(pw.into())));
                }
                Security::Open | Security::Enterprise => {}
            }
        }
        sections.push((
            Value::Str("802-11-wireless-security".into()),
            Value::record(sec_fields),
        ));
    }

    Value::dict("s", "a{sv}", sections)
}

/// Returns a copy of a `Settings.Connection` `a{sa{sv}}` dictionary with the
/// Wi-Fi password updated in `802-11-wireless-security`.
#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) fn with_updated_password(
    settings: byard_dbus::Value,
    security: Security,
    password: &str,
) -> byard_dbus::Value {
    use byard_dbus::Value;

    let secret_key = match security {
        Security::Wep => "wep-key0",
        Security::Open | Security::Enterprise => return settings,
        Security::Psk | Security::Sae => "psk",
    };

    let mut sections: Vec<(Value, Value)> = Vec::new();
    let mut updated_sec = false;

    if let Value::Dict(dict) = settings {
        for (key, value) in dict.into_entries() {
            if key.as_str() == Some("802-11-wireless-security") {
                let mut fields: Vec<(Value, Value)> = Vec::new();
                let mut had_secret = false;
                if let Value::Dict(sec_dict) = value {
                    for (fk, fv) in sec_dict.into_entries() {
                        if fk.as_str() == Some(secret_key) {
                            fields.push((fk, Value::Str(password.into()).into_variant()));
                            had_secret = true;
                        } else {
                            fields.push((fk, fv));
                        }
                    }
                }
                if !had_secret {
                    fields.push((
                        Value::Str(secret_key.into()),
                        Value::Str(password.into()).into_variant(),
                    ));
                }
                sections.push((key, Value::dict("s", "v", fields)));
                updated_sec = true;
            } else {
                sections.push((key, value));
            }
        }
    }

    if !updated_sec {
        let key_mgmt = security.key_mgmt().unwrap_or("wpa-psk");
        let sec = Value::record([
            ("key-mgmt", Value::Str(key_mgmt.into())),
            (secret_key, Value::Str(password.into())),
        ]);
        sections.push((Value::Str("802-11-wireless-security".into()), sec));
    }

    Value::dict("s", "a{sv}", sections)
}
