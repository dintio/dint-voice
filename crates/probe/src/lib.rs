//! dint-probe: a quick, synchronous system profile plus derived feature support.
//!
//! [`probe`] gathers raw facts (OS, version, architecture, display server, desktop,
//! RAM, CPU, locale). Everything that features decide on is *derived* by pure
//! functions ([`FeatureSupport::derive`], [`recommend_models`]) so it can be
//! tested with synthetic profiles (ARCHITECTURE rule 5). Features ask
//! [`FeatureSupport`] instead of checking OS versions themselves.
//!
//! Privacy: the profile never contains a hostname, user name or serial number.

mod derive;
mod env;
mod models;

use serde::{Deserialize, Serialize};

pub use derive::{
    FeatureSupport, GlobalShortcutMethod, LiveTypingMethod, ScreenCaptureApi, SystemAudioMethod,
};
pub use env::{EnvSource, detect_desktop, detect_display_server};
pub use models::{ModelRecommendation, ModelTier, recommend_models};

/// Operating system family.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub enum OsFamily {
    Macos,
    Windows,
    Linux,
    Other,
}

impl OsFamily {
    /// The family of the running binary (compile-time).
    pub fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::Macos
        } else if cfg!(windows) {
            Self::Windows
        } else if cfg!(target_os = "linux") {
            Self::Linux
        } else {
            Self::Other
        }
    }
}

/// Parsed OS version. `build` is the Windows build number (e.g. 22631) or the
/// third component elsewhere.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct OsVersion {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

impl OsVersion {
    pub const fn new(major: u64, minor: u64, patch: u64) -> Self {
        Self { major, minor, patch }
    }

    /// Parses `"14.2"`, `"14.2.1"`, `"10.0.22631"`, ignoring trailing garbage per component.
    pub fn parse(s: &str) -> Option<Self> {
        let mut parts = s.trim().split('.').map(|p| {
            let digits: String = p.chars().take_while(char::is_ascii_digit).collect();
            digits.parse::<u64>().ok()
        });
        let major = parts.next()??;
        let minor = parts.next().flatten().unwrap_or(0);
        let patch = parts.next().flatten().unwrap_or(0);
        Some(Self::new(major, minor, patch))
    }

    /// Windows build number (`10.0.<build>`).
    pub fn windows_build(&self) -> u64 {
        self.patch
    }
}

impl std::fmt::Display for OsVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// CPU architecture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub enum Arch {
    X86_64,
    Aarch64,
    Other,
}

impl Arch {
    pub fn current() -> Self {
        match std::env::consts::ARCH {
            "x86_64" => Self::X86_64,
            "aarch64" => Self::Aarch64,
            _ => Self::Other,
        }
    }
}

/// Display server / windowing system.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub enum DisplayServer {
    /// Native Wayland session.
    Wayland,
    /// Pure X11 session.
    X11,
    /// Wayland session where the app runs through XWayland (`DISPLAY` set, forced X11 backend).
    Xwayland,
    /// Linux without a graphical session (SSH, server).
    Headless,
    /// macOS / Windows: not applicable.
    #[serde(rename = "n/a")]
    NotApplicable,
}

/// Desktop environment / compositor (Linux); `NotApplicable` elsewhere.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase", tag = "kind", content = "name")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub enum Desktop {
    Gnome,
    Kde,
    Sway,
    Hyprland,
    Cinnamon,
    Xfce,
    Other(String),
    Unknown,
    #[serde(rename = "n/a")]
    NotApplicable,
}

/// CPU summary (no serial or model id beyond the marketing brand).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct CpuInfo {
    pub brand: String,
    pub physical_cores: Option<u32>,
    pub logical_cores: u32,
}

/// Raw system facts. Fast to gather (< 200 ms, no GPU, no permission prompts).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SystemProfile {
    pub os: OsFamily,
    /// Human-readable OS name from `os_info` ("Mac OS", "Ubuntu", "Windows").
    pub os_name: String,
    pub os_version: Option<OsVersion>,
    /// Raw version string as reported (for diagnostics).
    pub os_version_raw: String,
    pub arch: Arch,
    pub display: DisplayServer,
    pub desktop: Desktop,
    /// Total RAM in GiB, rounded to one decimal.
    pub ram_gb: f64,
    pub cpu: CpuInfo,
    /// BCP-47 locale (e.g. `nl-NL`), when known.
    pub locale: Option<String>,
}

impl SystemProfile {
    /// Derived feature support for this profile.
    pub fn features(&self) -> FeatureSupport {
        FeatureSupport::derive(self)
    }

    /// Profile skeleton used in tests and as the base for fakes.
    pub fn synthetic(os: OsFamily, version: &str) -> Self {
        let (display, desktop) = match os {
            OsFamily::Linux => (DisplayServer::X11, Desktop::Unknown),
            _ => (DisplayServer::NotApplicable, Desktop::NotApplicable),
        };
        Self {
            os,
            os_name: format!("{os:?}"),
            os_version: OsVersion::parse(version),
            os_version_raw: version.to_string(),
            arch: Arch::X86_64,
            display,
            desktop,
            ram_gb: 16.0,
            cpu: CpuInfo { brand: "synthetic".into(), physical_cores: Some(8), logical_cores: 8 },
            locale: Some("en-US".into()),
        }
    }
}

/// The user's preferred languages from the OS (most preferred first), as
/// lower-case base codes (`nl-NL`, `nl_BE` → `nl`), without duplicates.
pub fn preferred_languages() -> Vec<String> {
    base_languages(sys_locale::get_locales())
}

/// Base language codes of BCP-47-ish locales, order kept, duplicates and junk dropped. Pure.
pub fn base_languages(locales: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for l in locales {
        let base = l.trim().split(['-', '_', '.', '@']).next().unwrap_or_default().to_ascii_lowercase();
        let valid = (2..=3).contains(&base.len()) && base.bytes().all(|b| b.is_ascii_lowercase());
        if valid && base != "c" && !out.contains(&base) {
            out.push(base);
        }
    }
    out
}

/// Probes the running system. Never prompts, never blocks on GPU or D-Bus.
pub fn probe() -> SystemProfile {
    let info = os_info::get();
    let os_version_raw = info.version().to_string();
    let os_version = match info.version() {
        os_info::Version::Semantic(a, b, c) => Some(OsVersion::new(*a, *b, *c)),
        other => OsVersion::parse(&other.to_string()),
    };
    let os = OsFamily::current();
    let env = env::ProcessEnv;
    let (display, desktop) = if os == OsFamily::Linux {
        (detect_display_server(&env), detect_desktop(&env))
    } else {
        (DisplayServer::NotApplicable, Desktop::NotApplicable)
    };

    let (ram_gb, brand) = match sysinfo::System::new() {
        Ok(mut sys) => {
            sys.refresh_memory();
            sys.refresh_cpu_list(sysinfo::CpuRefreshKind::nothing());
            let brand = sys.cpus().first().map(|c| c.brand().trim().to_string()).unwrap_or_default();
            (bytes_to_gb(sys.total_memory()), brand)
        }
        Err(_) => (0.0, String::new()),
    };
    let physical_cores = sysinfo::System::physical_core_count().ok().map(|n| n as u32);
    let logical_cores = std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(1);

    SystemProfile {
        os,
        os_name: info.os_type().to_string(),
        os_version,
        os_version_raw,
        arch: Arch::current(),
        display,
        desktop,
        ram_gb,
        cpu: CpuInfo { brand, physical_cores, logical_cores },
        locale: sys_locale::get_locale(),
    }
}

fn bytes_to_gb(bytes: u64) -> f64 {
    let gb = bytes as f64 / (1024.0 * 1024.0 * 1024.0);
    (gb * 10.0).round() / 10.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_versions() {
        assert_eq!(OsVersion::parse("14.2"), Some(OsVersion::new(14, 2, 0)));
        assert_eq!(OsVersion::parse("10.0.22631"), Some(OsVersion::new(10, 0, 22631)));
        assert_eq!(OsVersion::parse("24.04 LTS"), Some(OsVersion::new(24, 4, 0)));
        assert_eq!(OsVersion::parse("rolling"), None);
        assert!(OsVersion::new(14, 2, 0) > OsVersion::new(14, 1, 9));
    }

    #[test]
    fn base_languages_normalizes() {
        let l = |v: &[&str]| base_languages(v.iter().map(|s| s.to_string()));
        assert_eq!(l(&["nl-NL", "en_US.UTF-8", "nl-BE", "de"]), ["nl", "en", "de"]);
        assert_eq!(l(&["C", "", "POSIX", "zh-Hant-TW", "fil-PH"]), ["zh", "fil"]);
    }

    #[test]
    fn gb_rounding() {
        assert_eq!(bytes_to_gb(16 * 1024 * 1024 * 1024), 16.0);
        assert_eq!(bytes_to_gb(0), 0.0);
    }

    #[test]
    fn real_probe_runs_fast_and_is_plausible() {
        let start = std::time::Instant::now();
        let p = probe();
        let elapsed = start.elapsed();
        assert_eq!(p.os, OsFamily::current());
        assert!(p.ram_gb > 0.5, "ram {}", p.ram_gb);
        assert!(p.cpu.logical_cores >= 1);
        assert!(elapsed < std::time::Duration::from_secs(2), "probe took {elapsed:?}");
        if p.os != OsFamily::Linux {
            assert_eq!(p.display, DisplayServer::NotApplicable);
        }
        // Serialises for the diagnostic bundle and `status --json`.
        let json = serde_json::to_string(&p).unwrap();
        assert!(json.contains("\"ram_gb\""));
        let _ = p.features();
        let _ = recommend_models(&p);
    }

    #[test]
    fn profile_has_no_identifying_fields() {
        let json = serde_json::to_string(&SystemProfile::synthetic(OsFamily::Macos, "15.1")).unwrap();
        for key in ["hostname", "user", "serial"] {
            assert!(!json.contains(key), "{key} in {json}");
        }
    }
}
