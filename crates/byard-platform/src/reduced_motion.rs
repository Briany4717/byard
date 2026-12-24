//! Whether the person asked the system for less motion, on the systems that
//! answer a program directly. On Linux another program has it, and
//! `system_settings` follows it.

use byard_core::platform::PlatformHost;

/// Tells `host` what the system says now, if it can say.
#[cfg(target_os = "macos")]
pub(crate) fn tell<H: PlatformHost + ?Sized>(host: &mut H) {
    // "Reduce motion" of the accessibility settings.
    let workspace = objc2_app_kit::NSWorkspace::sharedWorkspace();
    host.on_reduced_motion(workspace.accessibilityDisplayShouldReduceMotion());
}

/// Tells `host` what the system says now, if it can say.
#[cfg(target_os = "windows")]
pub(crate) fn tell<H: PlatformHost + ?Sized>(host: &mut H) {
    if let Some(reduced) = asked() {
        host.on_reduced_motion(reduced);
    }
}

/// Tells nothing: `system_settings` does.
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub(crate) fn tell<H: PlatformHost + ?Sized>(_host: &mut H) {}

/// "Animation effects" of the accessibility settings, which is the other way
/// round.
#[cfg(target_os = "windows")]
#[allow(unsafe_code, reason = "the only way to ask Windows for the setting")]
fn asked() -> Option<bool> {
    use windows::Win32::UI::WindowsAndMessaging::{
        SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
    };

    let mut moves = windows::core::BOOL::from(true);
    // SAFETY: this question writes one BOOL, and `moves` is one that outlives
    // the call.
    let answered = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some(std::ptr::from_mut(&mut moves).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS::default(),
        )
    };
    answered.is_ok().then(|| !moves.as_bool())
}
