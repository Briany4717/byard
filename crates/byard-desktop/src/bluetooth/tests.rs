//! Unit and private-bus tests for `Bluetooth`.

#[cfg(all(unix, not(target_os = "macos")))]
#[path = "fake.rs"]
mod fake;

#[cfg(all(unix, not(target_os = "macos")))]
mod unix {
    use std::time::Duration;

    use byard_core::bridge::HostValue;
    use byard_dbus::Value;
    use byard_dbus::testing::PrivateBus;

    use super::super::Bluetooth;
    use super::super::model::{
        ADAPTER_IFACE, BATTERY_IFACE, BluezState, DEVICE_IFACE, MAX_BLUETOOTH_DEVICES,
    };
    use super::fake::{
        FakeBlueZ, FakeDevice, FakeModel, adapter_props, battery_props, device_props, iface_map,
        managed_objects, sample_model,
    };
    use crate::status::ServiceState;
    use crate::testing::{call, field, kind, open, soon, text};

    fn as_list(value: &HostValue) -> &[HostValue] {
        match value {
            HostValue::List(items) => items,
            other => panic!("expected list, got {other:?}"),
        }
    }

    fn device_ids(list: &HostValue) -> Vec<&str> {
        as_list(list)
            .iter()
            .filter_map(|item| match field(item, "id") {
                HostValue::Str(id) => Some(id.as_str()),
                _ => None,
            })
            .collect()
    }

    fn find_host_device<'a>(list: &'a HostValue, id: &str) -> Option<&'a HostValue> {
        as_list(list)
            .iter()
            .find(|item| *field(item, "id") == text(id))
    }

    // ------------------------------------------------------------------
    // Pure model unit tests
    // ------------------------------------------------------------------

    #[test]
    fn parses_managed_objects_and_updates_via_signals() {
        let mut state = BluezState::default();
        let initial = managed_objects(vec![
            (
                "/org/bluez/hci0",
                iface_map(vec![(ADAPTER_IFACE, adapter_props(true))]),
            ),
            (
                "/org/bluez/hci0/dev_AA_BB",
                iface_map(vec![
                    (
                        DEVICE_IFACE,
                        device_props(
                            "AA:BB:CC:DD:EE:01",
                            "Studio Cans",
                            "Headphones",
                            "audio-headphones",
                            true,
                            true,
                        ),
                    ),
                    (BATTERY_IFACE, battery_props(85)),
                ]),
            ),
        ]);
        state.apply_managed_objects(&initial);

        let snap = state.snapshot();
        assert_eq!(snap.status.state, ServiceState::Ready);
        assert_eq!(snap.radio, Some(true));
        assert_eq!(snap.devices.len(), 1);
        assert_eq!(snap.devices[0].id, "AA:BB:CC:DD:EE:01");
        assert_eq!(snap.devices[0].name, "Studio Cans");
        assert_eq!(snap.devices[0].icon, "icon:audio-headphones");
        assert!(snap.devices[0].connected);
        assert!(snap.devices[0].paired);
        assert_eq!(snap.devices[0].level, Some(0.85));

        state.apply_properties_changed(
            "/org/bluez/hci0",
            ADAPTER_IFACE,
            &Value::record([("Powered", Value::Bool(false))]),
            &Value::texts([]),
        );
        state.apply_properties_changed(
            "/org/bluez/hci0/dev_AA_BB",
            DEVICE_IFACE,
            &Value::record([("Connected", Value::Bool(false))]),
            &Value::texts([]),
        );
        state.apply_properties_changed(
            "/org/bluez/hci0/dev_AA_BB",
            BATTERY_IFACE,
            &Value::record([("Percentage", Value::Byte(42))]),
            &Value::texts([]),
        );

        let snap = state.snapshot();
        assert_eq!(snap.radio, Some(false));
        assert!(!snap.devices[0].connected);
        assert_eq!(snap.devices[0].level, Some(0.42));

        state.apply_interfaces_removed("/org/bluez/hci0/dev_AA_BB", &Value::texts([BATTERY_IFACE]));
        assert_eq!(state.snapshot().devices[0].level, None);

        state.apply_interfaces_removed("/org/bluez/hci0/dev_AA_BB", &Value::texts([DEVICE_IFACE]));
        assert_eq!(state.snapshot().devices, Vec::new());
    }

    #[test]
    fn battery_before_device_is_preserved_and_invalidated_clears_level() {
        let mut state = BluezState::default();
        let path = "/org/bluez/hci0/dev_11_22";

        state.apply_interfaces_added(path, &iface_map(vec![(BATTERY_IFACE, battery_props(77))]));
        assert_eq!(state.snapshot().devices, Vec::new());

        state.apply_interfaces_added(
            path,
            &iface_map(vec![(
                DEVICE_IFACE,
                device_props("11:22:33:44:55:66", "Mouse", "", "input-mouse", false, true),
            )]),
        );
        let snap = state.snapshot();
        assert_eq!(snap.devices.len(), 1);
        assert_eq!(snap.devices[0].level, Some(0.77));

        state.apply_properties_changed(
            path,
            BATTERY_IFACE,
            &Value::record([]),
            &Value::texts(["Percentage"]),
        );
        assert_eq!(state.snapshot().devices[0].level, None);
    }

    #[test]
    fn name_fallback_icon_formatting_and_sanitization() {
        let mut state = BluezState::default();
        let objs = managed_objects(vec![
            (
                "/org/bluez/hci0/dev_1",
                iface_map(vec![(
                    DEVICE_IFACE,
                    device_props(
                        "00:00:00:00:00:01",
                        "Bad\0Name\u{202E}!",
                        "Fallback",
                        "audio-headset",
                        false,
                        true,
                    ),
                )]),
            ),
            (
                "/org/bluez/hci0/dev_2",
                iface_map(vec![(
                    DEVICE_IFACE,
                    device_props("00:00:00:00:00:02", "", "OnlyName", "", false, true),
                )]),
            ),
            (
                "/org/bluez/hci0/dev_3",
                iface_map(vec![(
                    DEVICE_IFACE,
                    device_props("00:00:00:00:00:03", "", "", "", false, false),
                )]),
            ),
        ]);
        state.apply_managed_objects(&objs);

        let devices = state.snapshot().devices;
        assert_eq!(devices.len(), 3);
        assert_eq!(devices[0].name, "BadName!");
        assert_eq!(devices[0].icon, "icon:audio-headset");
        assert_eq!(devices[1].name, "OnlyName");
        assert_eq!(devices[1].icon, "");
        assert_eq!(devices[2].name, "00:00:00:00:00:03");
        assert_eq!(devices[2].icon, "");
    }

    #[test]
    fn sorts_connected_then_paired_and_truncates_preserving_priority() {
        let mut state = BluezState::default();
        let mut entries = Vec::new();

        for i in 0..(MAX_BLUETOOTH_DEVICES + 20) {
            let path = format!("/org/bluez/hci0/dev_{i:04}");
            let addr = format!("AA:BB:CC:DD:{:02X}:{:02X}", (i >> 8) & 0xFF, i & 0xFF);
            let name = format!("Unpaired {i:04}");
            let ifaces = iface_map(vec![(
                DEVICE_IFACE,
                device_props(&addr, &name, "", "", false, false),
            )]);
            state.apply_interfaces_added(&path, &ifaces);
        }

        entries.push((
            "/org/bluez/hci0/dev_paired",
            iface_map(vec![(
                DEVICE_IFACE,
                device_props("FF:FF:FF:FF:FF:02", "Zebra Paired", "", "", false, true),
            )]),
        ));
        entries.push((
            "/org/bluez/hci0/dev_conn",
            iface_map(vec![(
                DEVICE_IFACE,
                device_props("FF:FF:FF:FF:FF:01", "Zebra Connected", "", "", true, true),
            )]),
        ));
        state.apply_managed_objects(&managed_objects(entries));

        let devices = state.snapshot().devices;
        assert_eq!(devices.len(), MAX_BLUETOOTH_DEVICES);
        assert_eq!(devices[0].id, "FF:FF:FF:FF:FF:01");
        assert!(devices[0].connected);
        assert_eq!(devices[1].id, "FF:FF:FF:FF:FF:02");
        assert!(devices[1].paired);
    }

    #[tokio::test]
    async fn adapter_radio_and_no_adapter_case() {
        let Some(bus) = PrivateBus::start() else {
            return;
        };
        let address = bus.address();
        let fake = FakeBlueZ::start(&address, sample_model()).await;
        let bt = Bluetooth::on_address(address.as_str());

        let mut radio = open(&bt, "radio", Vec::new());
        assert_eq!(
            radio.until(|v| *v == HostValue::Bool(true)).await,
            HostValue::Bool(true)
        );

        assert_eq!(
            call(&bt, "setRadio", vec![HostValue::Bool(false)]).await,
            Ok(HostValue::Unit)
        );
        assert_eq!(
            radio.until(|v| *v == HostValue::Bool(false)).await,
            HostValue::Bool(false)
        );
        drop(fake);
        drop(radio);

        let empty = FakeBlueZ::start(&address, FakeModel::default()).await;
        let bt_empty = Bluetooth::on_address(address.as_str());
        let mut status = open(&bt_empty, "status", Vec::new());
        let mut radio_empty = open(&bt_empty, "radio", Vec::new());
        status.until(|v| *field(v, "state") == text("ready")).await;
        assert_eq!(
            radio_empty.until(|v| *v == HostValue::Unit).await,
            HostValue::Unit
        );

        let err = call(&bt_empty, "setRadio", vec![HostValue::Bool(true)])
            .await
            .unwrap_err();
        assert_eq!(kind(&err), "unsupported");
        drop(empty);
    }

    #[tokio::test]
    async fn devices_dynamic_signals_and_battery_lifecycle() {
        let Some(bus) = PrivateBus::start() else {
            return;
        };
        let address = bus.address();
        let mut fake = FakeBlueZ::start(&address, sample_model()).await;
        let bt = Bluetooth::on_address(address.as_str());
        let mut status = open(&bt, "status", Vec::new());
        let mut radio = open(&bt, "radio", Vec::new());
        let mut devices = open(&bt, "devices", Vec::new());

        status.until(|v| *field(v, "state") == text("ready")).await;
        radio.until(|v| *v == HostValue::Bool(true)).await;
        let list = devices.until(|v| as_list(v).len() == 2).await;
        assert_eq!(
            device_ids(&list),
            vec!["AA:11:22:33:44:55", "BB:22:33:44:55:66"]
        );

        fake.serve_new_device(
            "/org/bluez/hci0/dev_CC_33",
            FakeDevice {
                address: "CC:33:44:55:66:77".into(),
                alias: "Keyboard".into(),
                name: "Keychron".into(),
                icon: "input-keyboard".into(),
                connected: false,
                paired: true,
                battery: None,
            },
        );
        let list = devices.until(|v| as_list(v).len() == 3).await;
        let kb = find_host_device(&list, "CC:33:44:55:66:77").unwrap();
        assert_eq!(*field(kb, "level"), HostValue::Unit);

        fake.add_battery("/org/bluez/hci0/dev_CC_33", 55);
        let list = devices
            .until(|v| {
                find_host_device(v, "CC:33:44:55:66:77")
                    .is_some_and(|d| *field(d, "level") == HostValue::Float(0.55))
            })
            .await;
        assert!(find_host_device(&list, "CC:33:44:55:66:77").is_some());

        fake.emit_battery_changed("/org/bluez/hci0/dev_CC_33", 90);
        devices
            .until(|v| {
                find_host_device(v, "CC:33:44:55:66:77")
                    .is_some_and(|d| *field(d, "level") == HostValue::Float(0.9))
            })
            .await;
        assert!(
            radio.is_quiet().await,
            "battery update must not emit on radio"
        );
        assert!(
            status.is_quiet().await,
            "battery update must not emit on status"
        );

        fake.emit_device_changed(
            "/org/bluez/hci0/dev_CC_33",
            Value::record([("Alias", Value::Str("Desk Board".into()))]),
        );
        devices
            .until(|v| {
                find_host_device(v, "CC:33:44:55:66:77")
                    .is_some_and(|d| *field(d, "name") == text("Desk Board"))
            })
            .await;

        fake.remove_battery("/org/bluez/hci0/dev_CC_33");
        devices
            .until(|v| {
                find_host_device(v, "CC:33:44:55:66:77")
                    .is_some_and(|d| *field(d, "level") == HostValue::Unit)
            })
            .await;

        fake.remove_device("/org/bluez/hci0/dev_CC_33");
        devices.until(|v| as_list(v).len() == 2).await;
    }

    #[tokio::test]
    async fn connect_and_disconnect_enforce_pairing_and_existence() {
        let Some(bus) = PrivateBus::start() else {
            return;
        };
        let address = bus.address();
        let _fake = FakeBlueZ::start(&address, sample_model()).await;
        let bt = Bluetooth::on_address(address.as_str());
        let mut devices = open(&bt, "devices", Vec::new());
        devices.until(|v| as_list(v).len() == 2).await;

        let err = call(&bt, "connect", vec![text("BB:22:33:44:55:66")])
            .await
            .unwrap_err();
        assert_eq!(kind(&err), "refused");

        let err = call(&bt, "connect", vec![text("99:99:99:99:99:99")])
            .await
            .unwrap_err();
        assert_eq!(kind(&err), "gone");

        let err = call(&bt, "disconnect", vec![text("99:99:99:99:99:99")])
            .await
            .unwrap_err();
        assert_eq!(kind(&err), "gone");

        assert_eq!(
            call(&bt, "connect", vec![text("AA:11:22:33:44:55")]).await,
            Ok(HostValue::Unit)
        );
        devices
            .until(|v| {
                find_host_device(v, "AA:11:22:33:44:55")
                    .is_some_and(|d| *field(d, "connected") == HostValue::Bool(true))
            })
            .await;

        assert_eq!(
            call(&bt, "disconnect", vec![text("AA:11:22:33:44:55")]).await,
            Ok(HostValue::Unit)
        );
        devices
            .until(|v| {
                find_host_device(v, "AA:11:22:33:44:55")
                    .is_some_and(|d| *field(d, "connected") == HostValue::Bool(false))
            })
            .await;
    }

    #[tokio::test]
    async fn bluez_lifecycle_missing_start_stop_restart() {
        let Some(bus) = PrivateBus::start() else {
            return;
        };
        let address = bus.address();
        let bt = Bluetooth::on_address(address.as_str());

        let mut status = open(&bt, "status", Vec::new());
        let mut radio = open(&bt, "radio", Vec::new());
        let mut devices = open(&bt, "devices", Vec::new());

        status
            .until(|v| *field(v, "state") == text("missing"))
            .await;
        assert_eq!(
            radio.until(|v| *v == HostValue::Unit).await,
            HostValue::Unit
        );
        assert_eq!(
            as_list(&devices.until(|v| as_list(v).is_empty()).await).len(),
            0
        );

        let err = call(&bt, "setRadio", vec![HostValue::Bool(true)])
            .await
            .unwrap_err();
        assert_eq!(kind(&err), "unavailable");

        let fake1 = FakeBlueZ::start(&address, sample_model()).await;
        status.until(|v| *field(v, "state") == text("ready")).await;
        radio.until(|v| *v == HostValue::Bool(true)).await;
        let list1 = devices.until(|v| as_list(v).len() == 2).await;
        let ids1: Vec<String> = device_ids(&list1).into_iter().map(Into::into).collect();

        drop(fake1);
        status
            .until(|v| *field(v, "state") == text("missing"))
            .await;
        radio.until(|v| *v == HostValue::Unit).await;
        devices.until(|v| as_list(v).is_empty()).await;

        let fake2 = FakeBlueZ::start(&address, sample_model()).await;
        status.until(|v| *field(v, "state") == text("ready")).await;
        radio.until(|v| *v == HostValue::Bool(true)).await;
        let list2 = devices.until(|v| as_list(v).len() == 2).await;
        let ids2: Vec<String> = device_ids(&list2).into_iter().map(Into::into).collect();
        assert_eq!(ids1, ids2);
        drop(fake2);
    }

    #[tokio::test]
    async fn ten_readers_share_one_source_and_stop_after_linger() {
        let Some(bus) = PrivateBus::start() else {
            return;
        };
        let address = bus.address();
        let _fake = FakeBlueZ::start(&address, sample_model()).await;
        let bt = Bluetooth::on_address(address.as_str());

        let mut streams = Vec::new();
        for _ in 0..10 {
            streams.push(open(&bt, "devices", Vec::new()));
        }
        for stream in &mut streams {
            stream.until(|v| as_list(v).len() == 2).await;
        }
        assert_eq!(bt.backend.running(), 1);

        drop(streams);
        soon("shared source stops after linger", async {
            while bt.backend.running() != 0 {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await;
    }

    #[tokio::test]
    async fn denied_status_recovers_after_daemon_restart() {
        let Some(bus) = PrivateBus::start() else {
            return;
        };
        let address = bus.address();
        let mut denied = FakeModel::default();
        denied.deny_all = true;
        let fake = FakeBlueZ::start(&address, denied).await;
        let bt = Bluetooth::on_address(address.as_str());

        let mut status = open(&bt, "status", Vec::new());
        let mut devices = open(&bt, "devices", Vec::new());

        status
            .until(|v| {
                *field(v, "state") == text("denied")
                    && *field(v, "message") == text("policy refused")
            })
            .await;
        devices.until(|v| as_list(v).is_empty()).await;

        drop(fake);
        status
            .until(|v| *field(v, "state") == text("missing"))
            .await;

        let fake = FakeBlueZ::start(&address, sample_model()).await;
        status.until(|v| *field(v, "state") == text("ready")).await;
        devices.until(|v| as_list(v).len() == 2).await;
        drop(fake);
    }
}
