//! D-Bus constants and property parsers for the `Power` service (RFC-0083 §7, §13).

use std::path::Path;
use std::time::Duration;

use byard_dbus::Value;

use crate::power::{Backlight, Battery, Charge, Profiles};
use crate::text::{MAX_TITLE, clean_line};

/// `UPower` bus name.
pub(super) const UPOWER: &str = "org.freedesktop.UPower";
/// `UPower` manager object path.
pub(super) const UPOWER_PATH: &str = "/org/freedesktop/UPower";
/// `UPower` device D-Bus interface.
pub(super) const UPOWER_DEVICE_IFACE: &str = "org.freedesktop.UPower.Device";
/// Prefix shared by `UPower` device object paths.
pub(super) const UPOWER_DEVICES_PREFIX: &str = "/org/freedesktop/UPower/devices";
/// Object path of `UPower`'s aggregate display battery.
pub(super) const UPOWER_DISPLAY_DEVICE: &str = "/org/freedesktop/UPower/devices/DisplayDevice";

/// Current `power-profiles-daemon` bus name and interface.
pub(super) const PPD_UPOWER: &str = "org.freedesktop.UPower.PowerProfiles";
/// Current `power-profiles-daemon` object path.
pub(super) const PPD_UPOWER_PATH: &str = "/org/freedesktop/UPower/PowerProfiles";
/// Legacy `power-profiles-daemon` bus name and interface.
pub(super) const PPD_HADESS: &str = "net.hadess.PowerProfiles";
/// Legacy `power-profiles-daemon` object path.
pub(super) const PPD_HADESS_PATH: &str = "/net/hadess/PowerProfiles";

/// `systemd-logind` bus name.
pub(super) const LOGIN1: &str = "org.freedesktop.login1";
/// `systemd-logind` manager object path.
pub(super) const LOGIN1_PATH: &str = "/org/freedesktop/login1";
/// `systemd-logind` manager interface.
pub(super) const LOGIN1_MANAGER: &str = "org.freedesktop.login1.Manager";
/// `systemd-logind` session interface.
pub(super) const LOGIN1_SESSION: &str = "org.freedesktop.login1.Session";

/// Maximum number of peripheral battery devices tracked.
pub(super) const MAX_DEVICES: usize = 64;
/// Maximum number of power profiles returned.
pub(super) const MAX_PROFILES: usize = 32;
/// Maximum length in Unicode scalar values for a backlight directory name.
pub(super) const MAX_BACKLIGHT_ID: usize = 256;

/// Maps a `UPower` `Type` code to its Byld `kind` string.
#[must_use]
pub(super) const fn device_kind_name(kind: u32) -> &'static str {
    match kind {
        1 => "line_power",
        2 => "battery",
        3 => "ups",
        4 => "monitor",
        5 => "mouse",
        6 => "keyboard",
        7 => "pda",
        8 => "phone",
        9 => "media_player",
        10 => "tablet",
        11 => "computer",
        12 => "gaming_input",
        13 => "pen",
        14 => "touchpad",
        15 => "modem",
        16 => "network",
        17 => "headset",
        18 => "speakers",
        19 => "headphones",
        20 => "video",
        21 => "other_audio",
        22 => "remote_control",
        23 => "printer",
        24 => "scanner",
        25 => "camera",
        26 => "wearable",
        27 => "toy",
        28 => "bluetooth_generic",
        _ => "unknown",
    }
}

/// Maps a `UPower` `State` code to a [`Charge`] variant.
#[must_use]
pub(super) const fn charge_state(state: u32) -> Charge {
    match state {
        1 => Charge::Charging,
        2 => Charge::Discharging,
        4 => Charge::Full,
        5 | 6 => Charge::Holding,
        _ => Charge::Unknown,
    }
}

/// Parses a [`Battery`] from a `UPower` device's `a{sv}` properties.
///
/// When `is_display` is `true`, only the aggregate computer battery is accepted
/// (`Type` neither `0` nor `1`). When `is_display` is `false`, line-power and
/// system power-supply devices are skipped so only peripherals remain.
#[must_use]
pub(super) fn parse_battery(path: &str, props: &Value, is_display: bool) -> Option<Battery> {
    let is_present = props
        .get("IsPresent")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !is_present {
        return None;
    }

    let kind_code = props
        .get("Type")
        .and_then(Value::as_int)
        .and_then(|v| u32::try_from(v).ok())
        .unwrap_or(0);

    if is_display {
        if kind_code == 0 || kind_code == 1 {
            return None;
        }
    } else if kind_code == 1
        || props
            .get("PowerSupply")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    {
        return None;
    }

    let level = props
        .get("Percentage")
        .and_then(Value::as_double)
        .filter(|v| v.is_finite())
        .unwrap_or(0.0)
        .clamp(0.0, 100.0)
        / 100.0;

    let state_code = props
        .get("State")
        .and_then(Value::as_int)
        .and_then(|v| u32::try_from(v).ok())
        .unwrap_or(0);
    let charge = charge_state(state_code);

    let left_secs = match charge {
        Charge::Charging => props.get("TimeToFull").and_then(Value::as_int),
        Charge::Discharging => props.get("TimeToEmpty").and_then(Value::as_int),
        Charge::Full | Charge::Holding | Charge::Unknown => None,
    };
    let left = left_secs
        .and_then(|secs| u64::try_from(secs).ok())
        .filter(|&secs| secs > 0)
        .map(Duration::from_secs);

    let kind = String::from(device_kind_name(kind_code));
    let model = props
        .get("Model")
        .and_then(Value::as_str)
        .map(|s| clean_line(s, MAX_TITLE))
        .unwrap_or_default();
    let name = if !model.is_empty() {
        model
    } else if is_display {
        String::from("Battery")
    } else {
        let vendor = props
            .get("Vendor")
            .and_then(Value::as_str)
            .map(|s| clean_line(s, MAX_TITLE))
            .unwrap_or_default();
        if vendor.is_empty() {
            String::from(kind.as_str())
        } else {
            vendor
        }
    };

    Some(Battery {
        id: String::from(path),
        name,
        kind,
        level,
        charge,
        left,
    })
}

/// Parses [`Profiles`] from a `power-profiles-daemon` `a{sv}` property map.
#[must_use]
pub(super) fn parse_profiles(props: &Value) -> Option<Profiles> {
    let active = props
        .get("ActiveProfile")
        .and_then(Value::as_str)
        .map(|s| clean_line(s, MAX_TITLE))?;
    if active.is_empty() {
        return None;
    }

    let mut all = Vec::new();
    if let Some(items) = props.get("Profiles").and_then(Value::items) {
        for entry in items {
            if all.len() >= MAX_PROFILES {
                break;
            }
            let Some(name) = entry
                .get("Profile")
                .and_then(Value::as_str)
                .map(|s| clean_line(s, MAX_TITLE))
            else {
                continue;
            };
            if name.is_empty() || all.iter().any(|existing| existing == &name) {
                continue;
            }
            all.push(name);
        }
    }
    if all.is_empty() {
        all.push(String::from(active.as_str()));
    }

    let held_back = props
        .get("PerformanceDegraded")
        .and_then(Value::as_str)
        .map(|s| clean_line(s, MAX_TITLE))
        .filter(|s| !s.is_empty() && s != "none");

    Some(Profiles {
        active,
        all,
        held_back,
    })
}

/// Returns whether `id` is a safe single-component backlight directory name.
#[must_use]
pub(super) fn is_valid_backlight_id(id: &str) -> bool {
    !id.is_empty()
        && id.chars().count() <= MAX_BACKLIGHT_ID
        && id != "."
        && id != ".."
        && !id.contains(['/', '\\', '\0'])
}

/// Extracts a DRM connector name (for example `eDP-1`) from a backlight
/// `device` symlink target such as `../../drm/card0-eDP-1`.
#[must_use]
pub(super) fn extract_screen_name(target: &Path) -> Option<String> {
    let name = target.file_name()?.to_str()?;
    let rest = name.strip_prefix("card")?;
    let (digits, connector) = rest.split_once('-')?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) || connector.is_empty() {
        return None;
    }
    Some(String::from(connector))
}

/// Copies a [`Battery`] value field by field.
#[must_use]
pub(super) fn copy_battery(b: &Battery) -> Battery {
    Battery {
        id: String::from(b.id.as_str()),
        name: String::from(b.name.as_str()),
        kind: String::from(b.kind.as_str()),
        level: b.level,
        charge: b.charge,
        left: b.left,
    }
}

/// Copies a [`Profiles`] value field by field.
#[must_use]
pub(super) fn copy_profiles(p: &Profiles) -> Profiles {
    Profiles {
        active: String::from(p.active.as_str()),
        all: p.all.iter().map(|s| String::from(s.as_str())).collect(),
        held_back: p.held_back.as_deref().map(String::from),
    }
}

/// Copies a [`Backlight`] value field by field.
#[must_use]
pub(super) fn copy_backlight(b: &Backlight) -> Backlight {
    Backlight {
        id: String::from(b.id.as_str()),
        screen: b.screen.as_deref().map(String::from),
        level: b.level,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_kind_and_charge_mappings() {
        assert_eq!(device_kind_name(1), "line_power");
        assert_eq!(device_kind_name(2), "battery");
        assert_eq!(device_kind_name(5), "mouse");
        assert_eq!(device_kind_name(17), "headset");
        assert_eq!(device_kind_name(28), "bluetooth_generic");
        assert_eq!(device_kind_name(0), "unknown");
        assert_eq!(device_kind_name(999), "unknown");

        assert_eq!(charge_state(1), Charge::Charging);
        assert_eq!(charge_state(2), Charge::Discharging);
        assert_eq!(charge_state(4), Charge::Full);
        assert_eq!(charge_state(5), Charge::Holding);
        assert_eq!(charge_state(6), Charge::Holding);
        assert_eq!(charge_state(0), Charge::Unknown);
        assert_eq!(charge_state(3), Charge::Unknown);
    }

    #[test]
    fn parse_display_battery_clamps_percentage_and_computes_left() {
        let props = Value::record([
            ("IsPresent", Value::Bool(true)),
            ("Type", Value::Uint32(2)),
            ("Percentage", Value::Double(125.0)),
            ("State", Value::Uint32(2)),
            ("TimeToEmpty", Value::Int64(3600)),
            ("TimeToFull", Value::Int64(900)),
            (
                "Model",
                Value::Str(String::from("  \x07Internal\u{202E}  ")),
            ),
        ]);
        let battery = parse_battery(UPOWER_DISPLAY_DEVICE, &props, true).unwrap();
        assert_eq!(battery.id, UPOWER_DISPLAY_DEVICE);
        assert_eq!(battery.name, "Internal");
        assert_eq!(battery.kind, "battery");
        assert!((battery.level - 1.0).abs() < f64::EPSILON);
        assert_eq!(battery.charge, Charge::Discharging);
        assert_eq!(battery.left, Some(Duration::from_secs(3600)));
    }

    #[test]
    fn parse_battery_filters_display_and_peripherals() {
        let line_power = Value::record([
            ("IsPresent", Value::Bool(true)),
            ("Type", Value::Uint32(1)),
            ("PowerSupply", Value::Bool(true)),
        ]);
        assert!(parse_battery(UPOWER_DISPLAY_DEVICE, &line_power, true).is_none());
        assert!(
            parse_battery(
                "/org/freedesktop/UPower/devices/line_AC",
                &line_power,
                false
            )
            .is_none()
        );

        let system_bat = Value::record([
            ("IsPresent", Value::Bool(true)),
            ("Type", Value::Uint32(2)),
            ("PowerSupply", Value::Bool(true)),
            ("Percentage", Value::Double(50.0)),
        ]);
        assert!(
            parse_battery(
                "/org/freedesktop/UPower/devices/battery_BAT0",
                &system_bat,
                false
            )
            .is_none()
        );

        let mouse = Value::record([
            ("IsPresent", Value::Bool(true)),
            ("Type", Value::Uint32(5)),
            ("PowerSupply", Value::Bool(false)),
            ("Percentage", Value::Double(42.5)),
            ("State", Value::Uint32(1)),
            ("TimeToFull", Value::Int64(0)),
        ]);
        let parsed =
            parse_battery("/org/freedesktop/UPower/devices/mouse_dev", &mouse, false).unwrap();
        assert_eq!(parsed.name, "mouse");
        assert_eq!(parsed.kind, "mouse");
        assert!((parsed.level - 0.425).abs() < f64::EPSILON);
        assert_eq!(parsed.charge, Charge::Charging);
        assert_eq!(parsed.left, None);
    }

    #[test]
    fn parse_profiles_deduplicates_and_handles_degraded() {
        let props = Value::record([
            ("ActiveProfile", Value::Str(String::from("balanced"))),
            (
                "Profiles",
                Value::array(
                    "a{sv}",
                    vec![
                        Value::record([("Profile", Value::Str(String::from("power-saver")))]),
                        Value::record([("Profile", Value::Str(String::from("balanced")))]),
                        Value::record([("Profile", Value::Str(String::from("balanced")))]),
                        Value::record([("Profile", Value::Str(String::from("  ")))]),
                    ],
                ),
            ),
            ("PerformanceDegraded", Value::Str(String::from("none"))),
        ]);
        let profiles = parse_profiles(&props).unwrap();
        assert_eq!(profiles.active, "balanced");
        assert_eq!(profiles.all, vec!["power-saver", "balanced"]);
        assert_eq!(profiles.held_back, None);

        let degraded = Value::record([
            ("ActiveProfile", Value::Str(String::from("performance"))),
            (
                "PerformanceDegraded",
                Value::Str(String::from("lap-detected")),
            ),
        ]);
        let parsed = parse_profiles(&degraded).unwrap();
        assert_eq!(parsed.all, vec!["performance"]);
        assert_eq!(parsed.held_back.as_deref(), Some("lap-detected"));
    }

    #[test]
    fn backlight_id_and_screen_name_validation() {
        assert!(is_valid_backlight_id("intel_backlight"));
        assert!(!is_valid_backlight_id(""));
        assert!(!is_valid_backlight_id("."));
        assert!(!is_valid_backlight_id(".."));
        assert!(!is_valid_backlight_id("a/b"));
        assert!(!is_valid_backlight_id("a\\b"));
        assert!(!is_valid_backlight_id("a\0b"));
        assert!(!is_valid_backlight_id(&"a".repeat(MAX_BACKLIGHT_ID + 1)));

        assert_eq!(
            extract_screen_name(Path::new("../../drm/card0-eDP-1")),
            Some(String::from("eDP-1"))
        );
        assert_eq!(
            extract_screen_name(Path::new("../../drm/card12-HDMI-A-1")),
            Some(String::from("HDMI-A-1"))
        );
        assert_eq!(extract_screen_name(Path::new("../../pci0000:00")), None);
        assert_eq!(extract_screen_name(Path::new("card-eDP-1")), None);
        assert_eq!(extract_screen_name(Path::new("card0-")), None);
    }
}
