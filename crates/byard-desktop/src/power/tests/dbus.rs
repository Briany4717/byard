use byard_core::bridge::HostValue;
use byard_dbus::testing::PrivateBus;

use crate::dbus::Bus;
use crate::power::Power;
use crate::power::parse::{
    PPD_HADESS, PPD_HADESS_PATH, PPD_UPOWER, PPD_UPOWER_PATH, UPOWER_DISPLAY_DEVICE,
};
use crate::power::tests::fakes::{
    FakeLogin1, FakePpd, FakeUPower, HEADSET_PATH, MOUSE_PATH, battery_level, list_ids,
};
use crate::power::tests::{TempDir, find_backlight_level, write_backlight};
use crate::testing::{call, field, kind, open, text};

#[tokio::test]
async fn upower_battery_devices_and_hotplug() {
    let Some(bus) = PrivateBus::start() else {
        return;
    };
    let temp = TempDir::new("upower");
    let upower = FakeUPower::start(&bus.address()).await;
    let power = Power::with_bus(Bus::at(bus.address()), temp.owned_path());

    let mut status = open(&power, "status", vec![]);
    let mut battery = open(&power, "battery", vec![]);
    let mut devices = open(&power, "devices", vec![]);

    status
        .until(|val| field(val, "state") == &text("ready"))
        .await;

    let bat = battery.until(|val| *val != HostValue::Unit).await;
    let inner = &bat;
    assert_eq!(field(inner, "id"), &text(UPOWER_DISPLAY_DEVICE));
    assert!((battery_level(inner).unwrap() - 0.75).abs() < 1e-6);

    let devs = devices
        .until(|val| list_ids(val) == vec![String::from(MOUSE_PATH)])
        .await;
    assert_eq!(list_ids(&devs), vec![String::from(MOUSE_PATH)]);

    upower.set_percentage(UPOWER_DISPLAY_DEVICE, 42.0);
    battery
        .until(|val| {
            *val != HostValue::Unit
                && battery_level(val).is_some_and(|lvl| (lvl - 0.42).abs() < 1e-6)
        })
        .await;

    let mut upower = upower;
    upower.add_headset();
    devices
        .until(|val| {
            let ids = list_ids(val);
            ids.len() == 2
                && ids.contains(&String::from(MOUSE_PATH))
                && ids.contains(&String::from(HEADSET_PATH))
        })
        .await;

    upower.remove_headset();
    devices
        .until(|val| list_ids(val) == vec![String::from(MOUSE_PATH)])
        .await;
}

#[tokio::test]
async fn power_profiles_upower_and_hadess_fallback() {
    let Some(bus) = PrivateBus::start() else {
        return;
    };
    let temp = TempDir::new("ppd");
    let power = Power::with_bus(Bus::at(bus.address()), temp.owned_path());
    let mut profiles = open(&power, "profiles", vec![]);

    let ppd = FakePpd::start(&bus.address(), PPD_UPOWER, PPD_UPOWER_PATH).await;
    let initial = profiles.until(|val| *val != HostValue::Unit).await;
    assert_eq!(field(&initial, "active"), &text("balanced"));
    assert_eq!(field(&initial, "held_back"), &text("lap-detected"));

    assert!(
        call(&power, "setProfile", vec![text("performance")])
            .await
            .is_ok()
    );
    ppd.emit_active();
    profiles
        .until(|val| *val != HostValue::Unit && field(val, "active") == &text("performance"))
        .await;

    let bogus = call(&power, "setProfile", vec![text("bogus")])
        .await
        .unwrap_err();
    assert_eq!(kind(&bogus), "refused");

    let empty = call(&power, "setProfile", vec![text("")])
        .await
        .unwrap_err();
    assert_eq!(kind(&empty), "refused");

    drop(ppd);
    profiles.until(|val| *val == HostValue::Unit).await;

    let hadess = FakePpd::start(&bus.address(), PPD_HADESS, PPD_HADESS_PATH).await;
    profiles
        .until(|val| *val != HostValue::Unit && field(val, "active") == &text("balanced"))
        .await;

    assert!(
        call(&power, "setProfile", vec![text("power-saver")])
            .await
            .is_ok()
    );
    hadess.emit_active();
    profiles
        .until(|val| *val != HostValue::Unit && field(val, "active") == &text("power-saver"))
        .await;
}

#[tokio::test]
async fn logind_session_actions_and_polkit_denial() {
    let Some(bus) = PrivateBus::start() else {
        return;
    };
    let temp = TempDir::new("logind");
    let login1 = FakeLogin1::start(&bus.address()).await;
    let power = Power::with_bus(Bus::at(bus.address()), temp.owned_path());

    assert!(call(&power, "lock", vec![]).await.is_ok());
    assert!(call(&power, "logOut", vec![]).await.is_ok());
    assert!(call(&power, "suspend", vec![]).await.is_ok());
    assert!(call(&power, "hibernate", vec![]).await.is_ok());
    assert!(call(&power, "restart", vec![]).await.is_ok());
    assert!(call(&power, "powerOff", vec![]).await.is_ok());

    assert_eq!(
        login1.recorded(),
        vec![
            String::from("Lock"),
            String::from("Terminate"),
            String::from("Suspend(Some(false))"),
            String::from("Hibernate(Some(false))"),
            String::from("Reboot(Some(false))"),
            String::from("PowerOff(Some(false))"),
        ]
    );

    login1.set_deny(true);
    let suspend_err = call(&power, "suspend", vec![]).await.unwrap_err();
    assert_eq!(kind(&suspend_err), "denied");
    let lock_err = call(&power, "lock", vec![]).await.unwrap_err();
    assert_eq!(kind(&lock_err), "denied");

    drop(login1);
    let mut status = open(&power, "status", vec![]);
    status
        .until(|val| field(val, "state") == &text("missing"))
        .await;
    let unavail = call(&power, "suspend", vec![]).await.unwrap_err();
    assert_eq!(kind(&unavail), "unavailable");
}

#[tokio::test]
async fn resolve_session_path_falls_back_to_get_session_by_pid() {
    let Some(bus) = PrivateBus::start() else {
        return;
    };
    let temp = TempDir::new("session-fallback");
    let login1 = FakeLogin1::start(&bus.address()).await;
    login1.set_no_such_session(true);
    let power = Power::with_bus(Bus::at(bus.address()), temp.owned_path());

    assert!(call(&power, "lock", vec![]).await.is_ok());
    assert_eq!(
        login1.recorded(),
        vec![
            String::from("GetSession(NoSuchSession)"),
            String::from("GetSessionByPID"),
            String::from("Lock"),
        ]
    );
}

#[tokio::test]
async fn set_backlight_writes_logind_and_reverts_on_denial() {
    let Some(bus) = PrivateBus::start() else {
        return;
    };
    let temp = TempDir::new("set-backlight");
    write_backlight(
        temp.path(),
        "amdgpu_bl0",
        255,
        128,
        Some("../../drm/card0-eDP-1"),
    );
    let login1 = FakeLogin1::start(&bus.address()).await;
    let power = Power::with_bus(Bus::at(bus.address()), temp.owned_path());
    let mut backlights = open(&power, "backlights", vec![]);

    let initial = backlights
        .until(|val| find_backlight_level(val, "amdgpu_bl0").is_some())
        .await;
    let initial_level = find_backlight_level(&initial, "amdgpu_bl0").unwrap();
    assert!((initial_level - (128.0 / 255.0)).abs() < 1e-6);

    assert!(
        call(
            &power,
            "setBacklight",
            vec![text("amdgpu_bl0"), HostValue::Float(0.5)]
        )
        .await
        .is_ok()
    );
    assert_eq!(
        login1.recorded(),
        vec![String::from("SetBrightness(backlight,amdgpu_bl0,128)")]
    );

    login1.set_deny(true);
    let err = call(
        &power,
        "setBacklight",
        vec![text("amdgpu_bl0"), HostValue::Float(1.0)],
    )
    .await
    .unwrap_err();
    assert_eq!(kind(&err), "denied");

    backlights
        .until(|val| {
            find_backlight_level(val, "amdgpu_bl0")
                .is_some_and(|lvl| (lvl - initial_level).abs() < 1e-6)
        })
        .await;

    let missing = call(
        &power,
        "setBacklight",
        vec![text("missing"), HostValue::Float(0.5)],
    )
    .await
    .unwrap_err();
    assert_eq!(kind(&missing), "gone");

    let traversal = call(
        &power,
        "setBacklight",
        vec![text("../evil"), HostValue::Float(0.5)],
    )
    .await
    .unwrap_err();
    assert_eq!(kind(&traversal), "gone");
}

#[tokio::test]
async fn daemon_stop_restart_and_bus_recovery() {
    let Some(mut bus) = PrivateBus::start() else {
        return;
    };
    let temp = TempDir::new("recovery");
    let power = Power::with_bus(Bus::at(bus.address()), temp.owned_path());

    let mut status = open(&power, "status", vec![]);
    let mut battery = open(&power, "battery", vec![]);
    let mut devices = open(&power, "devices", vec![]);
    let mut profiles = open(&power, "profiles", vec![]);

    let upower = FakeUPower::start(&bus.address()).await;
    let ppd = FakePpd::start(&bus.address(), PPD_UPOWER, PPD_UPOWER_PATH).await;
    let login1 = FakeLogin1::start(&bus.address()).await;

    status
        .until(|val| field(val, "state") == &text("ready"))
        .await;

    drop(upower);
    drop(ppd);
    drop(login1);

    status
        .until(|val| field(val, "state") == &text("missing"))
        .await;
    battery.until(|val| *val == HostValue::Unit).await;
    devices.until(|val| list_ids(val).is_empty()).await;
    profiles.until(|val| *val == HostValue::Unit).await;

    let upower = FakeUPower::start(&bus.address()).await;
    status
        .until(|val| field(val, "state") == &text("ready"))
        .await;
    battery.until(|val| *val != HostValue::Unit).await;

    drop(upower);
    bus.stop();
    status
        .until(|val| field(val, "state") == &text("missing"))
        .await;

    bus.restart();
    let _upower = FakeUPower::start(&bus.address()).await;
    status
        .until(|val| field(val, "state") == &text("ready"))
        .await;
    battery.until(|val| *val != HostValue::Unit).await;
}

#[tokio::test]
async fn one_source_shared_across_ten_readers() {
    let Some(bus) = PrivateBus::start() else {
        return;
    };
    let temp = TempDir::new("shared-readers");
    write_backlight(
        temp.path(),
        "intel_backlight",
        1000,
        500,
        Some("../../drm/card0-eDP-1"),
    );
    let _upower = FakeUPower::start(&bus.address()).await;
    let power = Power::with_bus(Bus::at(bus.address()), temp.owned_path());

    let mut battery_streams = Vec::with_capacity(10);
    for _ in 0..10 {
        let mut s = open(&power, "battery", vec![]);
        s.until(|val| *val != HostValue::Unit).await;
        battery_streams.push(s);
    }
    assert_eq!(power.snapshot_sources_running(), 1);

    let mut backlight_streams = Vec::with_capacity(10);
    for _ in 0..10 {
        let mut s = open(&power, "backlights", vec![]);
        s.until(|val| find_backlight_level(val, "intel_backlight").is_some())
            .await;
        backlight_streams.push(s);
    }
    assert_eq!(power.backlight_sources_running(), 1);
}
