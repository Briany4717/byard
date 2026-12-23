#![no_main]

// There is no D-Bus elsewhere, so nothing to run: the target compiles and
// does nothing.
#[cfg(target_os = "linux")]
libfuzzer_sys::fuzz_target!(|data: &[u8]| byld_fuzz::dbus::dbus(data));

#[cfg(not(target_os = "linux"))]
libfuzzer_sys::fuzz_target!(|_data: &[u8]| {});
