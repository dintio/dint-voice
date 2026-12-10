//! Pure derivation of [`FeatureSupport`] from a [`SystemProfile`].

use serde::{Deserialize, Serialize};

use crate::{Desktop, DisplayServer, OsFamily, OsVersion, SystemProfile};

/// macOS Core Audio process taps (`AudioHardwareCreateProcessTap`).
pub const MACOS_PROCESS_TAP_MIN: OsVersion = OsVersion::new(14, 2, 0);
/// macOS ScreenCaptureKit.
pub const MACOS_SCREENCAPTUREKIT_MIN: OsVersion = OsVersion::new(12, 3, 0);
/// Windows `AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK` (Server 2022 / Windows 11).
pub const WINDOWS_PROCESS_LOOPBACK_MIN_BUILD: u64 = 20348;
/// Minimum supported macOS.
pub const MACOS_MIN: OsVersion = OsVersion::new(13, 0, 0);
/// Windows 10 2004, minimum supported Windows.
pub const WINDOWS_MIN_BUILD: u64 = 19041;
/// `Windows.Graphics.Capture` (1903).
pub const WINDOWS_GRAPHICS_CAPTURE_MIN_BUILD: u64 = 18362;

/// How system audio (meetings) can be captured.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub enum SystemAudioMethod {
    /// macOS 14.2+ Core Audio process tap (per app).
    ProcessTap,
    /// Windows build ≥ 20348 process loopback (per app).
    ProcessLoopback,
    /// Windows 10: loopback of the whole default render device.
    DeviceLoopback,
    /// Linux: PipeWire / PulseAudio monitor source.
    PipewireMonitor,
    /// Not available (explain in the UI).
    Unsupported,
}

/// How live typing into the focused field works (best available method).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub enum LiveTypingMethod {
    /// macOS Accessibility API (`AXUIElement`).
    Accessibility,
    /// Windows UI Automation / `SendInput`.
    UiAutomation,
    /// Linux X11: XTest (xdotool-like).
    Xtest,
    /// Linux Wayland with IBus (GNOME): our IBus engine.
    IbusEngine,
    /// Linux Wayland compositors with `zwp_virtual_keyboard_v1` (wlroots: Sway, Hyprland): wtype-like.
    VirtualKeyboard,
    /// KDE Wayland: input-method / fake-input via ydotool-like uinput.
    Uinput,
    /// Fallback: write to clipboard and paste.
    Paste,
}

/// Screenshot / screen capture API.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub enum ScreenCaptureApi {
    ScreenCaptureKit,
    CgWindowList,
    WindowsGraphicsCapture,
    Gdi,
    /// xdg-desktop-portal `Screenshot` / `ScreenCast`.
    Portal,
    X11,
    Unsupported,
}

/// How global shortcuts are registered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub enum GlobalShortcutMethod {
    /// macOS event tap / Windows low-level hook (supports hold-to-talk).
    NativeHook,
    /// X11 key grab.
    X11Grab,
    /// xdg-desktop-portal `GlobalShortcuts` (GNOME 48+, KDE 6, Hyprland).
    WaylandPortal,
    /// No portal: the user binds `dint-voice toggle` in the compositor config.
    CompositorBinding,
    Unsupported,
}

/// Feature support derived from a profile. Features query this instead of OS versions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct FeatureSupport {
    pub system_audio: SystemAudioMethod,
    /// Per-application system audio capture (process tap / process loopback).
    pub system_audio_per_app: bool,
    pub live_typing_method: LiveTypingMethod,
    pub screen_capture: ScreenCaptureApi,
    pub global_shortcuts: GlobalShortcutMethod,
    /// Shortcuts go through the Wayland `GlobalShortcuts` portal.
    pub wayland_portal_shortcuts: bool,
    /// The OS version meets the minimum (macOS 13, Windows 10 2004). `true` when unknown.
    pub os_supported: bool,
    /// Human-readable reasons for degraded features (English, for logs/diagnostics).
    pub notes: Vec<String>,
}

impl FeatureSupport {
    pub fn derive(p: &SystemProfile) -> Self {
        let mut notes = Vec::new();
        let system_audio = system_audio(p, &mut notes);
        let global_shortcuts = global_shortcuts(p);
        let os_supported = os_supported(p);
        if !os_supported {
            notes.push("this OS version is older than the supported minimum".into());
        }
        Self {
            os_supported,
            system_audio,
            system_audio_per_app: matches!(
                system_audio,
                SystemAudioMethod::ProcessTap | SystemAudioMethod::ProcessLoopback
            ),
            live_typing_method: live_typing(p),
            screen_capture: screen_capture(p),
            global_shortcuts,
            wayland_portal_shortcuts: global_shortcuts == GlobalShortcutMethod::WaylandPortal,
            notes,
        }
    }
}

fn version_at_least(p: &SystemProfile, min: OsVersion) -> bool {
    p.os_version.is_some_and(|v| v >= min)
}

fn windows_build(p: &SystemProfile) -> Option<u64> {
    p.os_version.map(|v| v.windows_build())
}

fn system_audio(p: &SystemProfile, notes: &mut Vec<String>) -> SystemAudioMethod {
    match p.os {
        OsFamily::Macos if version_at_least(p, MACOS_PROCESS_TAP_MIN) => SystemAudioMethod::ProcessTap,
        OsFamily::Macos => {
            notes.push("system audio requires macOS 14.2 or later (Core Audio process tap)".into());
            SystemAudioMethod::Unsupported
        }
        OsFamily::Windows => match windows_build(p) {
            Some(b) if b >= WINDOWS_PROCESS_LOOPBACK_MIN_BUILD => SystemAudioMethod::ProcessLoopback,
            _ => {
                notes
                    .push("per-app system audio requires Windows build 20348+; using device loopback".into());
                SystemAudioMethod::DeviceLoopback
            }
        },
        OsFamily::Linux => SystemAudioMethod::PipewireMonitor,
        OsFamily::Other => SystemAudioMethod::Unsupported,
    }
}

fn os_supported(p: &SystemProfile) -> bool {
    match (p.os, p.os_version) {
        (OsFamily::Macos, Some(v)) => v >= MACOS_MIN,
        (OsFamily::Windows, Some(v)) => v.major > 10 || v.windows_build() >= WINDOWS_MIN_BUILD,
        _ => true,
    }
}

fn live_typing(p: &SystemProfile) -> LiveTypingMethod {
    match p.os {
        OsFamily::Macos => LiveTypingMethod::Accessibility,
        OsFamily::Windows => LiveTypingMethod::UiAutomation,
        OsFamily::Linux => match p.display {
            DisplayServer::X11 | DisplayServer::Xwayland => LiveTypingMethod::Xtest,
            DisplayServer::Wayland => match p.desktop {
                Desktop::Gnome => LiveTypingMethod::IbusEngine,
                Desktop::Sway | Desktop::Hyprland => LiveTypingMethod::VirtualKeyboard,
                Desktop::Kde => LiveTypingMethod::Uinput,
                _ => LiveTypingMethod::Paste,
            },
            _ => LiveTypingMethod::Paste,
        },
        OsFamily::Other => LiveTypingMethod::Paste,
    }
}

fn screen_capture(p: &SystemProfile) -> ScreenCaptureApi {
    match p.os {
        OsFamily::Macos if version_at_least(p, MACOS_SCREENCAPTUREKIT_MIN) => {
            ScreenCaptureApi::ScreenCaptureKit
        }
        OsFamily::Macos => ScreenCaptureApi::CgWindowList,
        OsFamily::Windows => match windows_build(p) {
            Some(b) if b >= WINDOWS_GRAPHICS_CAPTURE_MIN_BUILD => ScreenCaptureApi::WindowsGraphicsCapture,
            _ => ScreenCaptureApi::Gdi,
        },
        OsFamily::Linux => match p.display {
            DisplayServer::Wayland => ScreenCaptureApi::Portal,
            DisplayServer::X11 | DisplayServer::Xwayland => ScreenCaptureApi::X11,
            _ => ScreenCaptureApi::Unsupported,
        },
        OsFamily::Other => ScreenCaptureApi::Unsupported,
    }
}

fn global_shortcuts(p: &SystemProfile) -> GlobalShortcutMethod {
    match p.os {
        OsFamily::Macos | OsFamily::Windows => GlobalShortcutMethod::NativeHook,
        OsFamily::Linux => match p.display {
            DisplayServer::X11 => GlobalShortcutMethod::X11Grab,
            DisplayServer::Wayland | DisplayServer::Xwayland => match p.desktop {
                Desktop::Gnome | Desktop::Kde | Desktop::Hyprland => GlobalShortcutMethod::WaylandPortal,
                _ => GlobalShortcutMethod::CompositorBinding,
            },
            _ => GlobalShortcutMethod::Unsupported,
        },
        OsFamily::Other => GlobalShortcutMethod::Unsupported,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn linux(display: DisplayServer, desktop: Desktop) -> SystemProfile {
        let mut p = SystemProfile::synthetic(OsFamily::Linux, "24.04");
        p.display = display;
        p.desktop = desktop;
        p
    }

    #[test]
    fn macos_process_tap_needs_14_2() {
        let old = SystemProfile::synthetic(OsFamily::Macos, "14.1").features();
        assert!(!old.system_audio_per_app);
        assert_eq!(old.system_audio, SystemAudioMethod::Unsupported);
        assert!(!old.notes.is_empty());

        let new = SystemProfile::synthetic(OsFamily::Macos, "14.2").features();
        assert!(new.system_audio_per_app);
        assert_eq!(new.system_audio, SystemAudioMethod::ProcessTap);
        assert!(SystemProfile::synthetic(OsFamily::Macos, "15.0.1").features().system_audio_per_app);

        let unknown = SystemProfile::synthetic(OsFamily::Macos, "garbage").features();
        assert!(!unknown.system_audio_per_app);
    }

    #[test]
    fn windows_process_loopback_needs_build_20348() {
        assert!(!SystemProfile::synthetic(OsFamily::Windows, "10.0.18363").features().os_supported);
        let win10 = SystemProfile::synthetic(OsFamily::Windows, "10.0.19045").features();
        assert!(win10.os_supported);
        assert_eq!(win10.system_audio, SystemAudioMethod::DeviceLoopback);
        assert!(!win10.system_audio_per_app);

        let server = SystemProfile::synthetic(OsFamily::Windows, "10.0.20348").features();
        assert!(server.system_audio_per_app);
        let win11 = SystemProfile::synthetic(OsFamily::Windows, "10.0.22631").features();
        assert_eq!(win11.system_audio, SystemAudioMethod::ProcessLoopback);
        assert_eq!(win11.screen_capture, ScreenCaptureApi::WindowsGraphicsCapture);
        assert_eq!(win11.global_shortcuts, GlobalShortcutMethod::NativeHook);
    }

    #[test]
    fn wayland_portal_shortcuts() {
        let gnome = linux(DisplayServer::Wayland, Desktop::Gnome).features();
        assert!(gnome.wayland_portal_shortcuts);
        assert_eq!(gnome.live_typing_method, LiveTypingMethod::IbusEngine);
        assert_eq!(gnome.screen_capture, ScreenCaptureApi::Portal);

        let sway = linux(DisplayServer::Wayland, Desktop::Sway).features();
        assert!(!sway.wayland_portal_shortcuts);
        assert_eq!(sway.global_shortcuts, GlobalShortcutMethod::CompositorBinding);
        assert_eq!(sway.live_typing_method, LiveTypingMethod::VirtualKeyboard);

        let x11 = linux(DisplayServer::X11, Desktop::Xfce).features();
        assert_eq!(x11.global_shortcuts, GlobalShortcutMethod::X11Grab);
        assert_eq!(x11.live_typing_method, LiveTypingMethod::Xtest);
        assert!(!x11.wayland_portal_shortcuts);
    }

    #[test]
    fn headless_linux_degrades() {
        let h = linux(DisplayServer::Headless, Desktop::Unknown).features();
        assert_eq!(h.live_typing_method, LiveTypingMethod::Paste);
        assert_eq!(h.screen_capture, ScreenCaptureApi::Unsupported);
        assert_eq!(h.global_shortcuts, GlobalShortcutMethod::Unsupported);
    }

    #[test]
    fn macos_typing_and_capture() {
        let f = SystemProfile::synthetic(OsFamily::Macos, "12.0").features();
        assert_eq!(f.live_typing_method, LiveTypingMethod::Accessibility);
        assert_eq!(f.screen_capture, ScreenCaptureApi::CgWindowList);
        let f = SystemProfile::synthetic(OsFamily::Macos, "13.0").features();
        assert_eq!(f.screen_capture, ScreenCaptureApi::ScreenCaptureKit);
    }
}
