//! "Start at login" registration.
//!
//! The operating system is the source of truth; `app.autostart` is only a
//! mirror. Autostart is **off by default** and only enabled after an explicit
//! user choice. The registered command always passes [`AUTOSTART_ARG`], so the
//! app starts tray-only without loading models.
//!
//! Backends:
//! - macOS: a LaunchAgent plist in `~/Library/LaunchAgents/io.dint.voice.plist`
//!   ([`LaunchAgentAutostart`]).
//! - Linux: an XDG autostart entry `~/.config/autostart/dint-voice.desktop`
//!   ([`XdgAutostart`]).
//! - Windows: `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` via
//!   `reg.exe` ([`WindowsRunKeyAutostart`]).
//!
//! All directories are injectable for tests; [`platform_autostart`] picks the
//! right backend for the current OS.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::{Result, ShellError};

/// Argument passed to the app when started at login.
pub const AUTOSTART_ARG: &str = "--autostart";

/// Bundle identifier / LaunchAgent label.
pub const APP_ID: &str = dint_core::variant::APP_ID;

/// Display name used in the Run key and the `.desktop` entry.
pub const APP_NAME: &str = dint_core::variant::APP_NAME;

/// Start-at-login registration.
pub trait Autostart: Send + Sync {
    /// Reads the real system state.
    fn is_enabled(&self) -> Result<bool>;
    /// Registers the app to start at login.
    fn enable(&self) -> Result<()>;
    /// Removes the registration completely. Succeeds when nothing is registered.
    fn disable(&self) -> Result<()>;
}

/// In-memory [`Autostart`] for tests. Starts disabled.
#[derive(Debug, Default)]
pub struct FakeAutostart {
    enabled: AtomicBool,
}

impl Autostart for FakeAutostart {
    fn is_enabled(&self) -> Result<bool> {
        Ok(self.enabled.load(Ordering::SeqCst))
    }
    fn enable(&self) -> Result<()> {
        self.enabled.store(true, Ordering::SeqCst);
        Ok(())
    }
    fn disable(&self) -> Result<()> {
        self.enabled.store(false, Ordering::SeqCst);
        Ok(())
    }
}

/// Backend that always reports `Unsupported` (e.g. Flatpak without portal).
#[derive(Debug, Default)]
pub struct UnsupportedAutostart;

impl Autostart for UnsupportedAutostart {
    fn is_enabled(&self) -> Result<bool> {
        Ok(false)
    }
    fn enable(&self) -> Result<()> {
        Err(ShellError::Unsupported("autostart"))
    }
    fn disable(&self) -> Result<()> {
        Ok(())
    }
}

fn home_dir() -> Result<PathBuf> {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
        .ok_or(ShellError::MissingEnv("HOME"))
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

fn write_atomic(path: &Path, contents: &str) -> Result<()> {
    let dir =
        path.parent().ok_or_else(|| ShellError::io(path, std::io::Error::other("no parent directory")))?;
    fs::create_dir_all(dir).map_err(|e| ShellError::io(dir, e))?;
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, contents).map_err(|e| ShellError::io(&tmp, e))?;
    fs::rename(&tmp, path).map_err(|e| ShellError::io(path, e))
}

fn remove_if_exists(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(ShellError::io(path, e)),
    }
}

/// macOS LaunchAgent backend.
#[derive(Debug, Clone)]
pub struct LaunchAgentAutostart {
    dir: PathBuf,
    label: String,
    program: PathBuf,
    args: Vec<String>,
}

impl LaunchAgentAutostart {
    /// Uses `~/Library/LaunchAgents` and label [`APP_ID`].
    pub fn new(program: impl Into<PathBuf>) -> Result<Self> {
        Ok(Self::with_dir(home_dir()?.join("Library/LaunchAgents"), program))
    }

    /// Uses a custom LaunchAgents directory (tests).
    pub fn with_dir(dir: impl Into<PathBuf>, program: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            label: APP_ID.to_string(),
            program: program.into(),
            args: vec![AUTOSTART_ARG.to_string()],
        }
    }

    /// Path of the plist file.
    pub fn plist_path(&self) -> PathBuf {
        self.dir.join(format!("{}.plist", self.label))
    }

    /// The plist document that [`Autostart::enable`] writes.
    pub fn plist(&self) -> String {
        let mut args = format!("\t\t<string>{}</string>\n", xml_escape(&self.program.to_string_lossy()));
        for a in &self.args {
            args.push_str(&format!("\t\t<string>{}</string>\n", xml_escape(a)));
        }
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
<plist version=\"1.0\">\n\
<dict>\n\
\t<key>Label</key>\n\
\t<string>{label}</string>\n\
\t<key>ProgramArguments</key>\n\
\t<array>\n\
{args}\t</array>\n\
\t<key>RunAtLoad</key>\n\
\t<true/>\n\
\t<key>ProcessType</key>\n\
\t<string>Interactive</string>\n\
\t<key>LimitLoadToSessionType</key>\n\
\t<string>Aqua</string>\n\
</dict>\n\
</plist>\n",
            label = xml_escape(&self.label),
        )
    }
}

impl Autostart for LaunchAgentAutostart {
    fn is_enabled(&self) -> Result<bool> {
        let path = self.plist_path();
        match fs::read_to_string(&path) {
            Ok(s) => {
                // A plist the user disabled by hand (`<key>Disabled</key><true/>`) counts as off.
                let compact: String = s.split_whitespace().collect();
                Ok(!compact.contains("<key>Disabled</key><true/>"))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(ShellError::io(path, e)),
        }
    }

    fn enable(&self) -> Result<()> {
        write_atomic(&self.plist_path(), &self.plist())
    }

    fn disable(&self) -> Result<()> {
        remove_if_exists(&self.plist_path())
    }
}

/// Linux XDG autostart backend (`$XDG_CONFIG_HOME/autostart`).
#[derive(Debug, Clone)]
pub struct XdgAutostart {
    dir: PathBuf,
    file_name: String,
    program: PathBuf,
    args: Vec<String>,
}

impl XdgAutostart {
    /// Uses `$XDG_CONFIG_HOME/autostart` (default `~/.config/autostart`).
    pub fn new(program: impl Into<PathBuf>) -> Result<Self> {
        let config = match std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
            Some(v) => PathBuf::from(v),
            None => home_dir()?.join(".config"),
        };
        Ok(Self::with_dir(config.join("autostart"), program))
    }

    /// Uses a custom autostart directory (tests).
    pub fn with_dir(dir: impl Into<PathBuf>, program: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            file_name: format!("{}.desktop", dint_core::variant::SLUG),
            program: program.into(),
            args: vec![AUTOSTART_ARG.to_string()],
        }
    }

    /// Path of the `.desktop` file.
    pub fn desktop_path(&self) -> PathBuf {
        self.dir.join(&self.file_name)
    }

    /// The desktop entry that [`Autostart::enable`] writes.
    pub fn desktop_entry(&self) -> String {
        let mut exec = desktop_quote(&self.program.to_string_lossy());
        for a in &self.args {
            exec.push(' ');
            exec.push_str(&desktop_quote(a));
        }
        format!(
            "[Desktop Entry]\n\
Type=Application\n\
Version=1.0\n\
Name={APP_NAME}\n\
Comment=Start {APP_NAME} in the tray at login\n\
Exec={exec}\n\
Icon=dint-voice\n\
Terminal=false\n\
NoDisplay=false\n\
X-GNOME-Autostart-enabled=true\n"
        )
    }
}

/// Quotes an argument for the `Exec` key (Desktop Entry spec).
fn desktop_quote(arg: &str) -> String {
    let needs = arg.is_empty() || arg.chars().any(|c| c.is_whitespace() || "\"'\\><~|&;$*?#()`%".contains(c));
    let escaped = arg.replace('%', "%%");
    if !needs {
        return escaped;
    }
    let mut out = String::from("\"");
    for c in escaped.chars() {
        if matches!(c, '"' | '`' | '$' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

impl Autostart for XdgAutostart {
    fn is_enabled(&self) -> Result<bool> {
        let path = self.desktop_path();
        match fs::read_to_string(&path) {
            Ok(s) => Ok(!s.lines().any(|l| {
                let l = l.trim();
                l.eq_ignore_ascii_case("Hidden=true")
                    || l.eq_ignore_ascii_case("X-GNOME-Autostart-enabled=false")
            })),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(ShellError::io(path, e)),
        }
    }

    fn enable(&self) -> Result<()> {
        write_atomic(&self.desktop_path(), &self.desktop_entry())
    }

    fn disable(&self) -> Result<()> {
        remove_if_exists(&self.desktop_path())
    }
}

/// Windows `HKCU\...\Run` backend using `reg.exe` (no extra crates).
/// On other platforms `enable` returns [`ShellError::Unsupported`].
#[derive(Debug, Clone)]
pub struct WindowsRunKeyAutostart {
    value_name: String,
    program: PathBuf,
}

/// Registry key used by [`WindowsRunKeyAutostart`].
pub const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

impl WindowsRunKeyAutostart {
    /// Creates the backend for `program`.
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self { value_name: APP_NAME.into(), program: program.into() }
    }

    /// Command line stored in the Run value.
    pub fn command_line(&self) -> String {
        format!("\"{}\" {AUTOSTART_ARG}", self.program.display())
    }

    /// Arguments for `reg.exe` to add the value.
    pub fn add_args(&self) -> Vec<String> {
        vec![
            "add".into(),
            RUN_KEY.into(),
            "/v".into(),
            self.value_name.clone(),
            "/t".into(),
            "REG_SZ".into(),
            "/d".into(),
            self.command_line(),
            "/f".into(),
        ]
    }

    /// Arguments for `reg.exe` to query the value.
    pub fn query_args(&self) -> Vec<String> {
        vec!["query".into(), RUN_KEY.into(), "/v".into(), self.value_name.clone()]
    }

    /// Arguments for `reg.exe` to delete the value.
    pub fn delete_args(&self) -> Vec<String> {
        vec!["delete".into(), RUN_KEY.into(), "/v".into(), self.value_name.clone(), "/f".into()]
    }

    #[cfg(windows)]
    fn reg(args: &[String]) -> Result<std::process::Output> {
        std::process::Command::new("reg")
            .args(args)
            .output()
            .map_err(|e| ShellError::Command { program: "reg".into(), message: e.to_string() })
    }
}

impl Autostart for WindowsRunKeyAutostart {
    #[cfg(windows)]
    fn is_enabled(&self) -> Result<bool> {
        Ok(Self::reg(&self.query_args())?.status.success())
    }
    #[cfg(not(windows))]
    fn is_enabled(&self) -> Result<bool> {
        Ok(false)
    }

    #[cfg(windows)]
    fn enable(&self) -> Result<()> {
        let out = Self::reg(&self.add_args())?;
        if out.status.success() {
            Ok(())
        } else {
            Err(ShellError::Command {
                program: "reg".into(),
                message: String::from_utf8_lossy(&out.stderr).trim().to_string(),
            })
        }
    }
    #[cfg(not(windows))]
    fn enable(&self) -> Result<()> {
        Err(ShellError::Unsupported("windows run key"))
    }

    #[cfg(windows)]
    fn disable(&self) -> Result<()> {
        if !self.is_enabled()? {
            return Ok(());
        }
        let out = Self::reg(&self.delete_args())?;
        if out.status.success() {
            Ok(())
        } else {
            Err(ShellError::Command {
                program: "reg".into(),
                message: String::from_utf8_lossy(&out.stderr).trim().to_string(),
            })
        }
    }
    #[cfg(not(windows))]
    fn disable(&self) -> Result<()> {
        Ok(())
    }
}

/// The autostart backend for the current OS, registering `program`
/// (usually `std::env::current_exe()`; on macOS the executable inside the `.app`).
pub fn platform_autostart(program: impl Into<PathBuf>) -> Result<Box<dyn Autostart>> {
    let program = program.into();
    if cfg!(target_os = "macos") {
        Ok(Box::new(LaunchAgentAutostart::new(program)?))
    } else if cfg!(windows) {
        Ok(Box::new(WindowsRunKeyAutostart::new(program)))
    } else if cfg!(any(
        target_os = "linux",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly"
    )) {
        if std::env::var_os("FLATPAK_ID").is_some() {
            // Flatpak needs the Background portal; not implemented here.
            return Ok(Box::new(UnsupportedAutostart));
        }
        Ok(Box::new(XdgAutostart::new(program)?))
    } else {
        Ok(Box::new(UnsupportedAutostart))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fake_defaults_off_and_toggles() {
        let a = FakeAutostart::default();
        assert!(!a.is_enabled().unwrap());
        a.enable().unwrap();
        assert!(a.is_enabled().unwrap());
        a.disable().unwrap();
        assert!(!a.is_enabled().unwrap());
    }

    #[test]
    fn launch_agent_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let la = LaunchAgentAutostart::with_dir(
            dir.path().join("LaunchAgents"),
            "/Applications/Dint Voice.app/Contents/MacOS/dint-voice",
        );
        assert!(!la.is_enabled().unwrap(), "off by default");
        la.disable().unwrap(); // no-op when absent
        la.enable().unwrap();
        assert!(la.is_enabled().unwrap());
        let path = dir.path().join("LaunchAgents/io.dint.voice.plist");
        assert_eq!(la.plist_path(), path);
        let s = fs::read_to_string(&path).unwrap();
        assert!(s.contains("<string>io.dint.voice</string>"));
        assert!(s.contains("<string>/Applications/Dint Voice.app/Contents/MacOS/dint-voice</string>"));
        assert!(s.contains("<string>--autostart</string>"));
        assert!(s.contains("<key>RunAtLoad</key>\n\t<true/>"));
        la.disable().unwrap();
        assert!(!path.exists(), "disable removes the registration completely");
        assert!(!la.is_enabled().unwrap());
    }

    #[test]
    fn launch_agent_escapes_and_respects_disabled_key() {
        let dir = tempfile::tempdir().unwrap();
        let la = LaunchAgentAutostart::with_dir(dir.path(), "/tmp/a&b<c>");
        assert!(la.plist().contains("/tmp/a&amp;b&lt;c&gt;"));
        fs::write(la.plist_path(), "<plist><dict><key>Disabled</key>\n  <true/></dict></plist>").unwrap();
        assert!(!la.is_enabled().unwrap());
    }

    #[test]
    fn xdg_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let x = XdgAutostart::with_dir(dir.path().join("autostart"), "/opt/Dint Voice/dint-voice");
        assert!(!x.is_enabled().unwrap());
        x.enable().unwrap();
        assert!(x.is_enabled().unwrap());
        let s = fs::read_to_string(x.desktop_path()).unwrap();
        assert!(s.starts_with("[Desktop Entry]\n"));
        assert!(s.contains("Exec=\"/opt/Dint Voice/dint-voice\" --autostart\n"));
        assert!(s.contains("Name=Dint Voice\n"));
        assert!(x.desktop_path().ends_with("autostart/dint-voice.desktop"));
        x.disable().unwrap();
        assert!(!x.desktop_path().exists());
        x.disable().unwrap();
    }

    #[test]
    fn xdg_hidden_counts_as_disabled() {
        let dir = tempfile::tempdir().unwrap();
        let x = XdgAutostart::with_dir(dir.path(), "/usr/bin/dint-voice");
        fs::write(x.desktop_path(), "[Desktop Entry]\nHidden=true\n").unwrap();
        assert!(!x.is_enabled().unwrap());
        fs::write(x.desktop_path(), "[Desktop Entry]\nX-GNOME-Autostart-enabled=false\n").unwrap();
        assert!(!x.is_enabled().unwrap());
    }

    #[test]
    fn desktop_quoting() {
        assert_eq!(desktop_quote("/usr/bin/dv"), "/usr/bin/dv");
        assert_eq!(desktop_quote("a b"), "\"a b\"");
        assert_eq!(desktop_quote("50%"), "\"50%%\"");
        assert_eq!(desktop_quote("$x\"y"), "\"\\$x\\\"y\"");
        assert_eq!(desktop_quote(""), "\"\"");
    }

    #[test]
    fn windows_reg_args() {
        let w = WindowsRunKeyAutostart::new(r"C:\Program Files\Dint Voice\dint-voice.exe");
        assert_eq!(w.command_line(), r#""C:\Program Files\Dint Voice\dint-voice.exe" --autostart"#);
        let add = w.add_args();
        assert_eq!(add[0], "add");
        assert_eq!(add[1], RUN_KEY);
        assert_eq!(add[3], "Dint Voice");
        assert_eq!(add.last().unwrap(), "/f");
        assert_eq!(w.query_args()[0], "query");
        assert_eq!(w.delete_args()[0], "delete");
    }

    #[cfg(not(windows))]
    #[test]
    fn windows_backend_unsupported_elsewhere() {
        let w = WindowsRunKeyAutostart::new("x");
        assert!(!w.is_enabled().unwrap());
        assert!(matches!(w.enable(), Err(ShellError::Unsupported(_))));
        w.disable().unwrap();
    }

    #[test]
    fn unsupported_backend() {
        let u = UnsupportedAutostart;
        assert!(!u.is_enabled().unwrap());
        assert!(u.enable().is_err());
        u.disable().unwrap();
    }
}
