//! OS permission needed to observe the keyboard globally.
//!
//! - macOS: the event tap used by `handy-keys` is an active (non listen-only)
//!   `CGEventTap`, which requires **Accessibility** (a listen-only tap would
//!   need Input Monitoring instead). The same grant is needed for text
//!   insertion, so the user is asked once.
//! - Windows: nothing needed.
//! - Linux: read access to `/dev/input/event*` (`input` group or a udev
//!   `uaccess` rule). Cannot be requested at runtime.

/// Whether global keyboard events can be observed right now.
#[cfg(target_os = "macos")]
pub fn has_permission() -> bool {
    // SAFETY: plain query without options.
    unsafe { objc2_application_services::AXIsProcessTrustedWithOptions(None) }
}

/// Ask the OS for the permission. On macOS this shows the system
/// Accessibility prompt (asynchronously) if not yet granted; the app usually
/// has to be restarted after the user enables it. No-op elsewhere.
#[cfg(target_os = "macos")]
pub fn request_permission() {
    use objc2_application_services::kAXTrustedCheckOptionPrompt;
    use objc2_core_foundation::{CFBoolean, CFDictionary, CFString};

    // SAFETY: kAXTrustedCheckOptionPrompt is a CFString constant provided by
    // ApplicationServices; the dictionary maps CFString -> CFBoolean as the
    // API documents.
    unsafe {
        let key: &CFString = kAXTrustedCheckOptionPrompt;
        let options = CFDictionary::<CFString, CFBoolean>::from_slices(&[key], &[CFBoolean::new(true)]);
        let trusted = objc2_application_services::AXIsProcessTrustedWithOptions(Some(options.as_opaque()));
        tracing::debug!(trusted, "requested accessibility permission");
    }
}

/// Whether global keyboard events can be observed right now. True when at
/// least one input event device is readable.
#[cfg(target_os = "linux")]
pub fn has_permission() -> bool {
    let Ok(dir) = std::fs::read_dir("/dev/input") else {
        return false;
    };
    dir.flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("event"))
        .any(|e| std::fs::File::open(e.path()).is_ok())
}

/// Linux permission cannot be requested at runtime; the user (or the
/// package's udev rule) must grant read access to `/dev/input/event*`.
#[cfg(target_os = "linux")]
pub fn request_permission() {
    if !has_permission() {
        tracing::warn!(
            "global shortcuts need read access to /dev/input/event* (add the user to the `input` group or install a udev uaccess rule)"
        );
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub fn has_permission() -> bool {
    true
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub fn request_permission() {}
