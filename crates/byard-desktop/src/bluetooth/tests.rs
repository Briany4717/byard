//! Unit and private-bus tests for `Bluetooth`.

#[cfg(all(unix, not(target_os = "macos")))]
mod unix {
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
    use std::time::Duration;

    use byard_core::bridge::HostValue;
    use byard_dbus::testing::PrivateBus;
    use byard_dbus::{Ask, Connection, Fault, Message, OwnedName, Ownership, Served, Value};

    use super::super::Bluetooth;
    use super::super::model::{
        ADAPTER_IFACE, BATTERY_IFACE, BluezState, DEVICE_IFACE, MAX_BLUETOOTH_DEVICES, SERVICE,
    };
    use crate::dbus::{OBJECT_MANAGER, PROPERTIES};
    use crate::status::ServiceState;
    use crate::testing::{call, field, kind, open, soon, text};

    fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
        mutex.lock().unwrap_or_else(PoisonError::into_inner)
    }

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

    fn adapter_props(powered: bool) -> Value {
        Value::record([("Powered", Value::Bool(powered))])
    }

    fn device_props(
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

    fn battery_props(percentage: u8) -> Value {
        Value::record([("Percentage", Value::Byte(percentage))])
    }

    fn managed_objects(entries: Vec<(&str, Value)>) -> Value {
        let items = entries
            .into_iter()
            .map(|(p, i)| (Value::Path(p.into()), i))
            .collect();
        Value::dict("o", "a{sa{sv}}", items)
    }

    fn iface_map(entries: Vec<(&str, Value)>) -> Value {
        let items = entries
            .into_iter()
            .map(|(i, p)| (Value::Str(i.into()), p))
            .collect();
        Value::dict("s", "a{sv}", items)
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
        assert!(state.snapshot().devices.is_empty());
    }

    #[test]
    fn battery_before_device_is_preserved_and_invalidated_clears_level() {
        let mut state = BluezState::default();
        let path = "/org/bluez/hci0/dev_11_22";

        state.apply_interfaces_added(path, &iface_map(vec![(BATTERY_IFACE, battery_props(77))]));
        assert!(state.snapshot().devices.is_empty());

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

    // ------------------------------------------------------------------
    // FakeBlueZ on a PrivateBus
    // ------------------------------------------------------------------

    #[derive(Default)]
    struct FakeAdapter {
        powered: bool,
    }

    struct FakeDevice {
        address: String,
        alias: String,
        name: String,
        icon: String,
        connected: bool,
        paired: bool,
        battery: Option<u8>,
    }

    #[derive(Default)]
    struct FakeModel {
        adapters: BTreeMap<String, FakeAdapter>,
        devices: BTreeMap<String, FakeDevice>,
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

    struct FakeBlueZ {
        bus: Arc<Connection>,
        model: Arc<Mutex<FakeModel>>,
        _owner: OwnedName,
        served: Vec<Served>,
    }

    impl FakeBlueZ {
        async fn start(address: &str, model: FakeModel) -> Self {
            let bus = Connection::open(address).await.unwrap();
            let model = Arc::new(Mutex::new(model));
            let mut served = Vec::new();

            let om_model = Arc::clone(&model);
            served.push(
                bus.serve("/", OBJECT_MANAGER, "", move |req| match req.ask {
                    Ask::Method("GetManagedObjects", _) => {
                        Ok(vec![lock(&om_model).to_managed_objects()])
                    }
                    _ => Err(Fault::unknown()),
                })
                .unwrap(),
            );

            let paths: Vec<String> = {
                let guard = lock(&model);
                let mut all: Vec<String> =
                    guard.adapters.keys().map(|p| p.as_str().into()).collect();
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

        fn serve_new_device(&mut self, path: &str, dev: FakeDevice) {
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

        fn add_battery(&self, path: &str, pct: u8) {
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

        fn emit_battery_changed(&self, path: &str, pct: u8) {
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

        fn remove_battery(&self, path: &str) {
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

        fn emit_device_changed(&self, path: &str, changed: Value) {
            self.emit_signal(
                path,
                PROPERTIES,
                "PropertiesChanged",
                vec![Value::Str(DEVICE_IFACE.into()), changed, Value::texts([])],
            );
        }

        fn remove_device(&self, path: &str) {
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

    fn sample_model() -> FakeModel {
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
}
