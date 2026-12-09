//! Environment-variable based detection (Linux display server and desktop).

use std::collections::HashMap;

use crate::{Desktop, DisplayServer};

/// Source of environment variables; the process env in production, a map in tests.
pub trait EnvSource {
    fn var(&self, key: &str) -> Option<String>;
}

/// Reads the real process environment.
pub struct ProcessEnv;

impl EnvSource for ProcessEnv {
    fn var(&self, key: &str) -> Option<String> {
        std::env::var(key).ok().filter(|v| !v.is_empty())
    }
}

impl EnvSource for HashMap<String, String> {
    fn var(&self, key: &str) -> Option<String> {
        self.get(key).filter(|v| !v.is_empty()).cloned()
    }
}

impl EnvSource for HashMap<&str, &str> {
    fn var(&self, key: &str) -> Option<String> {
        self.get(key).filter(|v| !v.is_empty()).map(|v| v.to_string())
    }
}

/// `XDG_SESSION_TYPE`, `WAYLAND_DISPLAY`, `DISPLAY`, `GDK_BACKEND` → display server.
pub fn detect_display_server(env: &dyn EnvSource) -> DisplayServer {
    let session = env.var("XDG_SESSION_TYPE").map(|s| s.to_ascii_lowercase());
    let wayland = env.var("WAYLAND_DISPLAY").is_some();
    let x_display = env.var("DISPLAY").is_some();
    let forced_x11 = env.var("GDK_BACKEND").is_some_and(|b| b.eq_ignore_ascii_case("x11"));

    let is_wayland_session = session.as_deref() == Some("wayland") || wayland;
    if is_wayland_session {
        if forced_x11 && x_display { DisplayServer::Xwayland } else { DisplayServer::Wayland }
    } else if session.as_deref() == Some("x11") || x_display {
        DisplayServer::X11
    } else {
        DisplayServer::Headless
    }
}

/// `XDG_CURRENT_DESKTOP` (colon-separated) and `DESKTOP_SESSION` → desktop environment.
pub fn detect_desktop(env: &dyn EnvSource) -> Desktop {
    let mut names: Vec<String> = env
        .var("XDG_CURRENT_DESKTOP")
        .map(|v| v.split(':').map(|s| s.trim().to_ascii_lowercase()).collect())
        .unwrap_or_default();
    if let Some(session) = env.var("DESKTOP_SESSION") {
        names.push(session.to_ascii_lowercase());
    }
    if env.var("HYPRLAND_INSTANCE_SIGNATURE").is_some() {
        names.push("hyprland".into());
    }
    if env.var("SWAYSOCK").is_some() {
        names.push("sway".into());
    }
    let first = names.iter().find(|n| !n.is_empty());
    for name in &names {
        let d = match name.as_str() {
            "gnome" | "ubuntu" | "gnome-classic" | "pop" | "unity" => Desktop::Gnome,
            "kde" | "plasma" | "plasmawayland" | "plasmax11" => Desktop::Kde,
            "sway" => Desktop::Sway,
            "hyprland" => Desktop::Hyprland,
            "x-cinnamon" | "cinnamon" => Desktop::Cinnamon,
            "xfce" => Desktop::Xfce,
            _ => continue,
        };
        return d;
    }
    match first {
        Some(name) => Desktop::Other(name.clone()),
        None => Desktop::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&'static str, &'static str)]) -> HashMap<&'static str, &'static str> {
        pairs.iter().copied().collect()
    }

    #[test]
    fn display_server_detection() {
        assert_eq!(
            detect_display_server(&env(&[("XDG_SESSION_TYPE", "wayland"), ("WAYLAND_DISPLAY", "wayland-0")])),
            DisplayServer::Wayland
        );
        assert_eq!(
            detect_display_server(&env(&[
                ("XDG_SESSION_TYPE", "wayland"),
                ("DISPLAY", ":0"),
                ("GDK_BACKEND", "x11")
            ])),
            DisplayServer::Xwayland
        );
        assert_eq!(detect_display_server(&env(&[("DISPLAY", ":0")])), DisplayServer::X11);
        assert_eq!(detect_display_server(&env(&[("XDG_SESSION_TYPE", "x11")])), DisplayServer::X11);
        assert_eq!(detect_display_server(&env(&[("XDG_SESSION_TYPE", "tty")])), DisplayServer::Headless);
        assert_eq!(detect_display_server(&env(&[])), DisplayServer::Headless);
    }

    #[test]
    fn desktop_detection() {
        assert_eq!(detect_desktop(&env(&[("XDG_CURRENT_DESKTOP", "ubuntu:GNOME")])), Desktop::Gnome);
        assert_eq!(detect_desktop(&env(&[("XDG_CURRENT_DESKTOP", "KDE")])), Desktop::Kde);
        assert_eq!(detect_desktop(&env(&[("XDG_CURRENT_DESKTOP", "sway")])), Desktop::Sway);
        assert_eq!(detect_desktop(&env(&[("HYPRLAND_INSTANCE_SIGNATURE", "abc")])), Desktop::Hyprland);
        assert_eq!(detect_desktop(&env(&[("DESKTOP_SESSION", "plasma")])), Desktop::Kde);
        assert_eq!(detect_desktop(&env(&[("XDG_CURRENT_DESKTOP", "LXQt")])), Desktop::Other("lxqt".into()));
        assert_eq!(detect_desktop(&env(&[])), Desktop::Unknown);
    }
}
