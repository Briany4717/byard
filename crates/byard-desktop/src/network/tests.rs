//! Unit and private D-Bus tests for `Network`.

use byard_core::bridge::Controller;

use super::model::{
    ActiveConnInfo, ApInfo, DeviceInfo, MAX_WIFI_NETWORKS, NM_802_11_AP_FLAGS_PRIVACY,
    NM_802_11_AP_SEC_KEY_MGMT_802_1X, NM_802_11_AP_SEC_KEY_MGMT_EAP_SUITE_B_192,
    NM_802_11_AP_SEC_KEY_MGMT_PSK, NM_802_11_AP_SEC_KEY_MGMT_SAE,
    NM_ACTIVE_CONNECTION_STATE_ACTIVATED, NM_CONNECTIVITY_FULL, NM_CONNECTIVITY_LIMITED,
    NM_CONNECTIVITY_NONE, NM_CONNECTIVITY_PORTAL, NM_CONNECTIVITY_UNKNOWN, NM_DEVICE_TYPE_ETHERNET,
    NM_DEVICE_TYPE_WIFI, NM_STATE_CONNECTED_GLOBAL, NM_STATE_CONNECTED_LOCAL,
    NM_STATE_CONNECTED_SITE, NM_STATE_DISCONNECTED, NmState, SavedConnInfo, Security, map_kind,
    map_reach, network_id, security_of, strength_to_bars,
};
use super::{Network, Reach};

#[test]
fn security_classification_and_network_ids() {
    assert_eq!(security_of(0, 0, 0), Security::Open);
    assert!(!Security::Open.is_secure());
    assert_eq!(security_of(NM_802_11_AP_FLAGS_PRIVACY, 0, 0), Security::Wep);
    assert!(Security::Wep.is_secure());
    assert_eq!(
        security_of(NM_802_11_AP_FLAGS_PRIVACY, NM_802_11_AP_SEC_KEY_MGMT_PSK, 0),
        Security::Psk
    );
    assert_eq!(
        security_of(NM_802_11_AP_FLAGS_PRIVACY, 0, NM_802_11_AP_SEC_KEY_MGMT_SAE),
        Security::Sae
    );
    assert_eq!(
        security_of(
            NM_802_11_AP_FLAGS_PRIVACY,
            NM_802_11_AP_SEC_KEY_MGMT_PSK,
            NM_802_11_AP_SEC_KEY_MGMT_SAE
        ),
        Security::Psk
    );
    assert_eq!(
        security_of(
            NM_802_11_AP_FLAGS_PRIVACY,
            0,
            NM_802_11_AP_SEC_KEY_MGMT_802_1X
        ),
        Security::Enterprise
    );
    assert_eq!(
        security_of(
            NM_802_11_AP_FLAGS_PRIVACY,
            0,
            NM_802_11_AP_SEC_KEY_MGMT_EAP_SUITE_B_192
        ),
        Security::Enterprise
    );
    assert_eq!(network_id(Security::Open, "Cafe"), "open:Cafe");
    assert_eq!(network_id(Security::Psk, "Home"), "psk:Home");
    assert_eq!(network_id(Security::Sae, "Mesh"), "sae:Mesh");
    assert_eq!(network_id(Security::Enterprise, "Corp"), "enterprise:Corp");
}

#[test]
fn bars_reach_and_kind_mappings() {
    for (s, b) in [
        (0, 0),
        (1, 1),
        (25, 1),
        (26, 2),
        (50, 2),
        (51, 3),
        (75, 3),
        (76, 4),
        (100, 4),
    ] {
        assert_eq!(strength_to_bars(s), b);
    }
    assert_eq!(map_reach(NM_CONNECTIVITY_FULL, 0), Reach::Internet);
    assert_eq!(map_reach(NM_CONNECTIVITY_PORTAL, 0), Reach::Portal);
    assert_eq!(map_reach(NM_CONNECTIVITY_LIMITED, 0), Reach::Local);
    assert_eq!(
        map_reach(NM_CONNECTIVITY_NONE, NM_STATE_CONNECTED_GLOBAL),
        Reach::None
    );
    assert_eq!(
        map_reach(NM_CONNECTIVITY_UNKNOWN, NM_STATE_CONNECTED_GLOBAL),
        Reach::Internet
    );
    assert_eq!(
        map_reach(NM_CONNECTIVITY_UNKNOWN, NM_STATE_CONNECTED_SITE),
        Reach::Local
    );
    assert_eq!(
        map_reach(NM_CONNECTIVITY_UNKNOWN, NM_STATE_CONNECTED_LOCAL),
        Reach::Local
    );
    assert_eq!(
        map_reach(NM_CONNECTIVITY_UNKNOWN, NM_STATE_DISCONNECTED),
        Reach::None
    );

    assert_eq!(map_kind("802-11-wireless", None), "wifi");
    assert_eq!(map_kind("802-3-ethernet", None), "ethernet");
    assert_eq!(map_kind("gsm", None), "cellular");
    assert_eq!(map_kind("wireguard", None), "vpn");
    assert_eq!(map_kind("vpn", None), "vpn");
    assert_eq!(
        map_kind("unknown", Some(NM_DEVICE_TYPE_ETHERNET)),
        "ethernet"
    );
    assert_eq!(map_kind("unknown", Some(NM_DEVICE_TYPE_WIFI)), "wifi");
    assert_eq!(map_kind("unknown", Some(99)), "other");
}

#[test]
fn dedup_sort_hidden_sanitization_and_bounds() {
    let mut state = NmState {
        state: NM_STATE_CONNECTED_GLOBAL,
        connectivity: NM_CONNECTIVITY_FULL,
        primary_connection: "/ac/wifi".into(),
        wireless_enabled: true,
        wireless_hw_enabled: true,
        ..NmState::default()
    };
    state.devices.insert(
        "/dev/w0".into(),
        DeviceInfo {
            device_type: NM_DEVICE_TYPE_WIFI,
            active_ap: "/ap/home_weak".into(),
            access_points: vec![
                "/ap/hidden".into(),
                "/ap/home_weak".into(),
                "/ap/home_strong".into(),
                "/ap/known".into(),
                "/ap/open".into(),
                "/ap/ctrl".into(),
            ],
        },
    );
    let psk = (NM_802_11_AP_FLAGS_PRIVACY, NM_802_11_AP_SEC_KEY_MGMT_PSK);
    for (path, ssid, strength, (flags, wpa)) in [
        ("/ap/hidden", &b""[..], 99u8, (0, 0)),
        ("/ap/home_weak", &b"Home"[..], 20, psk),
        ("/ap/home_strong", &b"Home"[..], 85, psk),
        ("/ap/known", &b"Office"[..], 40, psk),
        ("/ap/open", &b"Cafe"[..], 90, (0, 0)),
        ("/ap/ctrl", &b"Bad\x07\x1bName"[..], 30, (0, 0)),
    ] {
        state.aps.insert(
            path.into(),
            ApInfo {
                device_path: "/dev/w0".into(),
                ssid: Vec::from(ssid),
                strength,
                flags,
                wpa_flags: wpa,
                rsn_flags: 0,
            },
        );
    }
    state.active.insert(
        "/ac/wifi".into(),
        ActiveConnInfo {
            id: "Home".into(),
            uuid: "u-home".into(),
            conn_type: "802-11-wireless".into(),
            state: NM_ACTIVE_CONNECTION_STATE_ACTIVATED,
            vpn: false,
            default: true,
            default6: false,
            connection_path: "/conn/home".into(),
            devices: vec!["/dev/w0".into()],
        },
    );
    state.saved.insert(
        "/conn/office".into(),
        SavedConnInfo {
            id: "Office".into(),
            uuid: "u-office".into(),
            conn_type: "802-11-wireless".into(),
            ssid: Some(b"Office".into()),
            security: Security::Psk,
        },
    );

    let snap = state.snapshot();
    assert_eq!(snap.radio, Some(true));
    assert_eq!(snap.wifi.len(), 4);
    assert_eq!(snap.wifi[0].id, "psk:Home");
    assert!(snap.wifi[0].active);
    assert_eq!(snap.wifi[0].bars, 4);
    assert_eq!(snap.wifi[1].id, "psk:Office");
    assert!(snap.wifi[1].known);
    assert_eq!(snap.wifi[2].id, "open:Cafe");
    assert!(!snap.wifi[3].name.contains('\x07'));
    assert!(!snap.wifi[3].name.contains('\x1b'));

    for i in 0..300u32 {
        state.aps.insert(
            format!("/ap/bulk/{i}"),
            ApInfo {
                device_path: "/dev/w0".into(),
                ssid: format!("Net-{i:03}").into_bytes(),
                strength: 50,
                flags: 0,
                wpa_flags: 0,
                rsn_flags: 0,
            },
        );
    }
    assert_eq!(state.snapshot().wifi.len(), MAX_WIFI_NETWORKS);
}

#[test]
fn descriptor_marks_join_password_as_secret() {
    let network = Network::default();
    let descriptor = network.descriptor().unwrap();
    let join = descriptor
        .methods
        .iter()
        .find(|m| m.name == "join")
        .unwrap();
    assert!(!join.is_secret(0));
    assert!(join.is_secret(1));
}

#[cfg(all(unix, not(target_os = "macos")))]
#[path = "fake.rs"]
mod fake;

#[cfg(all(unix, not(target_os = "macos")))]
mod dbus_tests {
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    use byard_core::bridge::HostValue;
    use byard_dbus::testing::PrivateBus;
    use byard_dbus::{Message, Value};

    use super::super::Network;
    use super::super::dbus::{Kind, NM, NM_ACTIVE_IFACE, NM_PATH};
    use super::super::model::{
        NM_AC_REASON_USER_DISCONNECTED, NM_ACTIVE_CONNECTION_STATE_DEACTIVATED,
        NM_CONNECTIVITY_PORTAL, NmState, Security, build_wifi_settings, with_updated_password,
    };
    use super::super::sync::handle_signal;
    use super::fake::{FakeNm, FakeState, emit_props, lock};
    use crate::testing::{call, field, kind, open, soon, text};

    #[test]
    fn build_and_update_wifi_settings() {
        let open_s = build_wifi_settings(b"Cafe", Security::Open, None);
        assert!(open_s.get("802-11-wireless-security").is_none());
        let psk_s = build_wifi_settings(b"Home", Security::Psk, Some("s3cr3t"));
        assert_eq!(
            psk_s
                .get("802-11-wireless-security")
                .and_then(|s| s.get("key-mgmt"))
                .and_then(Value::as_str),
            Some("wpa-psk")
        );
        assert_eq!(
            psk_s
                .get("802-11-wireless-security")
                .and_then(|s| s.get("psk"))
                .and_then(Value::as_str),
            Some("s3cr3t")
        );
        let updated = with_updated_password(psk_s, Security::Psk, "n3wpass");
        assert_eq!(
            updated
                .get("802-11-wireless-security")
                .and_then(|s| s.get("psk"))
                .and_then(Value::as_str),
            Some("n3wpass")
        );
    }

    #[tokio::test]
    async fn state_reach_wifi_dedup_and_scan_lifecycle() {
        let Some(private) = PrivateBus::start() else {
            return;
        };
        let nm = FakeNm::start(&private.address(), FakeState::new_default()).await;
        let network = Network::on_address(private.address(), Duration::from_millis(50));

        let mut conn = open(&network, "connection", Vec::new());
        let first = conn.until(|v| !matches!(v, HostValue::Unit)).await;
        assert_eq!(field(&first, "kind"), &text("ethernet"));
        assert_eq!(field(&first, "bars"), &HostValue::Int(4));
        assert_eq!(field(&first, "reach"), &text("internet"));
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert_eq!(nm.scans.load(Ordering::SeqCst), 0);

        emit_props(
            &nm.bus,
            NM_PATH,
            NM,
            [("Connectivity", Value::Uint32(NM_CONNECTIVITY_PORTAL))],
        );
        conn.until(|v| field(v, "reach") == &text("portal")).await;

        let mut wifi_readers: Vec<_> = (0..5).map(|_| open(&network, "wifi", Vec::new())).collect();
        let list = wifi_readers[0]
            .until(|v| matches!(v, HostValue::List(items) if items.len() == 3))
            .await;
        if let HostValue::List(items) = list {
            assert_eq!(field(&items[0], "id"), &text("psk:Home"));
            assert_eq!(field(&items[0], "known"), &HostValue::Bool(true));
            assert_eq!(field(&items[0], "bars"), &HostValue::Int(4));
        } else {
            panic!("expected wifi list");
        }
        soon("at least two scans while open", async {
            while nm.scans.load(Ordering::SeqCst) < 2 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;

        drop(wifi_readers);
        tokio::time::sleep(Duration::from_millis(40)).await;
        let stopped_at = nm.scans.load(Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(160)).await;
        assert_eq!(nm.scans.load(Ordering::SeqCst), stopped_at);
    }

    #[tokio::test]
    async fn join_leave_radio_and_errors() {
        let Some(private) = PrivateBus::start() else {
            return;
        };
        let nm = FakeNm::start(&private.address(), FakeState::new_default()).await;
        let network = Network::on_address(private.address(), Duration::from_secs(30));

        assert!(
            call(&network, "join", vec![text("open:Cafe"), HostValue::Unit])
                .await
                .is_ok()
        );
        assert!(
            call(&network, "join", vec![text("psk:Home"), HostValue::Unit])
                .await
                .is_ok()
        );

        lock(&nm.state).expected_psk = Some("newpass".into());
        assert!(
            call(&network, "join", vec![text("psk:Home"), text("newpass")])
                .await
                .is_ok()
        );
        assert_eq!(lock(&nm.state).updated_count, 1);

        let secret = "top-secret-wrong-pw";
        let err = call(&network, "join", vec![text("psk:Home"), text(secret)])
            .await
            .unwrap_err();
        assert_eq!(kind(&err), "refused");
        assert!(!format!("{err:?}").contains(secret));

        let err = call(&network, "join", vec![text("enterprise:Corp"), text("pw")])
            .await
            .unwrap_err();
        assert_eq!(kind(&err), "unsupported");

        let err = call(
            &network,
            "join",
            vec![text("psk:DoesNotExist"), HostValue::Unit],
        )
        .await
        .unwrap_err();
        assert_eq!(kind(&err), "gone");

        assert!(call(&network, "leave", vec![text("Wired")]).await.is_ok());
        let err = call(&network, "leave", vec![text("Wired")])
            .await
            .unwrap_err();
        assert_eq!(kind(&err), "gone");

        let mut radio = open(&network, "radio", Vec::new());
        radio.until(|v| v == &HostValue::Bool(true)).await;
        assert!(
            call(&network, "setRadio", vec![HostValue::Bool(false)])
                .await
                .is_ok()
        );
        radio.until(|v| v == &HostValue::Bool(false)).await;
        assert!(
            call(&network, "setRadio", vec![HostValue::Bool(true)])
                .await
                .is_ok()
        );
        radio.until(|v| v == &HostValue::Bool(true)).await;
    }

    #[tokio::test]
    async fn lifecycle_missing_start_stop_restart() {
        let Some(private) = PrivateBus::start() else {
            return;
        };
        let network = Network::on_address(private.address(), Duration::from_secs(30));
        let mut status = open(&network, "status", Vec::new());
        status
            .until(|v| field(v, "state") == &text("missing"))
            .await;

        let nm = FakeNm::start(&private.address(), FakeState::new_default()).await;
        status.until(|v| field(v, "state") == &text("ready")).await;

        drop(nm);
        status
            .until(|v| field(v, "state") == &text("missing"))
            .await;

        let _nm2 = FakeNm::start(&private.address(), FakeState::new_default()).await;
        status.until(|v| field(v, "state") == &text("ready")).await;
    }

    #[tokio::test]
    async fn hotplug_wifi_device_wakes_open_scanner() {
        let Some(private) = PrivateBus::start() else {
            return;
        };
        let mut nm = FakeNm::start(&private.address(), FakeState::new_ethernet_only()).await;
        let network = Network::on_address(private.address(), Duration::from_secs(30));

        let mut status = open(&network, "status", Vec::new());
        let mut radio = open(&network, "radio", Vec::new());
        let mut wifi = open(&network, "wifi", Vec::new());
        status.until(|v| field(v, "state") == &text("ready")).await;
        radio.until(|v| v == &HostValue::Unit).await;
        wifi.until(|v| matches!(v, HostValue::List(items) if items.is_empty()))
            .await;
        assert_eq!(nm.scans.load(Ordering::SeqCst), 0);

        nm.add_wifi_device("/org/freedesktop/NetworkManager/Devices/2");
        radio.until(|v| v == &HostValue::Bool(true)).await;
        soon("hot-plugged Wi-Fi scan", async {
            while nm.scans.load(Ordering::SeqCst) == 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        assert!(nm.scans.load(Ordering::SeqCst) >= 1);
    }

    #[tokio::test]
    async fn ten_connection_readers_share_one_source() {
        let Some(private) = PrivateBus::start() else {
            return;
        };
        let _nm = FakeNm::start(&private.address(), FakeState::new_default()).await;
        let network = Network::on_address(private.address(), Duration::from_secs(30));
        let mut readers: Vec<_> = (0..10)
            .map(|_| open(&network, "connection", Vec::new()))
            .collect();
        for reader in &mut readers {
            reader.until(|v| !matches!(v, HostValue::Unit)).await;
        }
        assert_eq!(network.backend.running_sources(), 1);
        drop(readers);
        soon("shared source stops after linger", async {
            while network.backend.running_sources() != 0 {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await;
    }

    #[tokio::test]
    async fn denied_status_recovers_after_daemon_restart() {
        let Some(private) = PrivateBus::start() else {
            return;
        };
        let mut denied = FakeState::new_default();
        denied.deny_all = true;
        let nm = FakeNm::start(&private.address(), denied).await;
        let network = Network::on_address(private.address(), Duration::from_secs(30));

        let mut status = open(&network, "status", Vec::new());
        let mut conn = open(&network, "connection", Vec::new());
        let denied_status = status.until(|v| field(v, "state") == &text("denied")).await;
        assert_eq!(field(&denied_status, "message"), &text("policy refused"));
        conn.until(|v| matches!(v, HostValue::Unit)).await;

        drop(nm);
        status
            .until(|v| field(v, "state") == &text("missing"))
            .await;

        let _nm2 = FakeNm::start(&private.address(), FakeState::new_default()).await;
        status.until(|v| field(v, "state") == &text("ready")).await;
        let ready_conn = conn.until(|v| !matches!(v, HostValue::Unit)).await;
        assert_eq!(field(&ready_conn, "kind"), &text("ethernet"));
    }

    #[tokio::test]
    async fn stale_deactivated_active_connection_signal_is_ignored() {
        let Some(private) = PrivateBus::start() else {
            return;
        };
        let nm = FakeNm::start(&private.address(), FakeState::new_default()).await;
        let ac_path = "/org/freedesktop/NetworkManager/ActiveConnection/1";
        let mut state = NmState::default();

        let state_msg = Message::signal(ac_path, NM_ACTIVE_IFACE, "StateChanged")
            .arg(Value::Uint32(NM_ACTIVE_CONNECTION_STATE_DEACTIVATED))
            .arg(Value::Uint32(NM_AC_REASON_USER_DISCONNECTED));
        assert!(!handle_signal(&nm.bus, &mut state, Kind::ActiveState, &state_msg).await);
        assert!(state.active.is_empty());

        let props_msg = Message::signal(
            ac_path,
            "org.freedesktop.DBus.Properties",
            "PropertiesChanged",
        )
        .arg(NM_ACTIVE_IFACE)
        .arg(Value::record([(
            "State",
            Value::Uint32(NM_ACTIVE_CONNECTION_STATE_DEACTIVATED),
        )]))
        .arg(Value::texts([]));
        assert!(!handle_signal(&nm.bus, &mut state, Kind::Props, &props_msg).await);
        assert!(state.active.is_empty());
    }
}
