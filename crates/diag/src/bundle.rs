//! Diagnostic bundle: a zip of redacted logs, system profile, settings without
//! secrets, plugin list, DB counts and crash reports. Built in memory first so
//! the app can show a preview; written only to a path the user chose.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::Serialize;
use serde_json::Value;
use zip::write::SimpleFileOptions;

use crate::{CRASH_DIR, Result, redact_home, redact_settings, redact_text};

/// Directories the bundle reads from.
#[derive(Debug, Clone)]
pub struct BundleDirs {
    /// `<data>/logs`
    pub logs: PathBuf,
    /// Home directory, replaced by `~` everywhere. `None` = detect from env.
    pub home: Option<PathBuf>,
}

impl BundleDirs {
    pub fn new(logs: impl Into<PathBuf>) -> Self {
        let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from);
        Self { logs: logs.into(), home }
    }
}

/// What to include. Everything is redacted regardless.
#[derive(Debug, Clone)]
pub struct BundleOptions {
    pub app_version: String,
    pub build: Option<String>,
    /// Only log files modified within this window (default 7 days).
    pub max_log_age: Duration,
    /// Include plugin stderr lines (`source="plugin-stderr"` / `dint_plugin::process`).
    /// Off by default: plugins can print anything.
    pub include_plugin_output: bool,
    /// App settings JSON; secrets are stripped.
    pub settings: Option<Value>,
    /// Plugin list (id, version, permissions, enabled, last error).
    pub plugins: Option<Value>,
    /// Schema version and row counts from `voice.db` (no content).
    pub database: Option<Value>,
    /// Include the system profile from `dint_probe::probe()` (default true).
    pub system_profile: bool,
    /// Override the system profile (tests).
    pub system_profile_override: Option<Value>,
}

impl Default for BundleOptions {
    fn default() -> Self {
        Self {
            app_version: String::new(),
            build: None,
            max_log_age: Duration::from_secs(7 * 24 * 3600),
            include_plugin_output: false,
            settings: None,
            plugins: None,
            database: None,
            system_profile: true,
            system_profile_override: None,
        }
    }
}

/// One file in the bundle (already redacted).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleEntry {
    pub name: String,
    pub contents: Vec<u8>,
}

/// In-memory bundle; preview with [`entries`](Self::entries), then [`write_zip`](Self::write_zip).
#[derive(Debug, Clone)]
pub struct DiagnosticBundle {
    entries: Vec<BundleEntry>,
}

#[derive(Serialize)]
struct Manifest<'a> {
    format: u32,
    app_version: &'a str,
    build: Option<&'a str>,
    created: String,
    os: &'static str,
    arch: &'static str,
    include_plugin_output: bool,
    files: Vec<String>,
}

const PLUGIN_STDERR_MARKERS: &[&str] =
    &["dint_plugin::process", "source=\"plugin-stderr\"", "source=plugin-stderr"];

impl DiagnosticBundle {
    /// Collects and redacts everything. Missing directories are skipped.
    pub fn build(dirs: &BundleDirs, opts: &BundleOptions) -> Result<Self> {
        let home = dirs.home.as_deref();
        let clean = |s: &str| redact_home(&redact_text(s), home);
        let mut entries = Vec::new();

        // Logs (text, redacted line by line, optional plugin-stderr filter).
        let cutoff = SystemTime::now().checked_sub(opts.max_log_age).unwrap_or(SystemTime::UNIX_EPOCH);
        for path in files_in(&dirs.logs)? {
            let name = file_name(&path);
            if !(name.ends_with(".log") || name.ends_with(".jsonl")) {
                continue;
            }
            let modified = std::fs::metadata(&path)?.modified().unwrap_or(SystemTime::now());
            if modified < cutoff {
                continue;
            }
            let raw = std::fs::read(&path)?;
            let text = String::from_utf8_lossy(&raw);
            let mut out = String::with_capacity(text.len());
            for line in text.lines() {
                if !opts.include_plugin_output && PLUGIN_STDERR_MARKERS.iter().any(|m| line.contains(m)) {
                    continue;
                }
                out.push_str(&clean(line));
                out.push('\n');
            }
            entries.push(BundleEntry { name: format!("logs/{name}"), contents: out.into_bytes() });
        }

        // Crash reports.
        for path in files_in(&dirs.logs.join(CRASH_DIR))? {
            let raw = std::fs::read(&path)?;
            let text = clean(&String::from_utf8_lossy(&raw));
            entries.push(BundleEntry {
                name: format!("crashes/{}", file_name(&path)),
                contents: text.into_bytes(),
            });
        }

        // System profile.
        let profile = match &opts.system_profile_override {
            Some(v) => Some(v.clone()),
            None if opts.system_profile => {
                let p = dint_probe::probe();
                let features = p.features();
                let models = dint_probe::recommend_models(&p);
                Some(
                    serde_json::json!({ "profile": p, "features": features, "model_recommendation": models }),
                )
            }
            None => None,
        };
        let json =
            |v: &Value| -> Result<Vec<u8>> { Ok(clean(&serde_json::to_string_pretty(v)?).into_bytes()) };
        if let Some(v) = &profile {
            entries.push(BundleEntry { name: "system-profile.json".into(), contents: json(v)? });
        }
        if let Some(v) = &opts.settings {
            entries.push(BundleEntry {
                name: "settings.json".into(),
                contents: json(&redact_settings(v, home))?,
            });
        }
        if let Some(v) = &opts.plugins {
            entries.push(BundleEntry {
                name: "plugins.json".into(),
                contents: json(&redact_settings(v, home))?,
            });
        }
        if let Some(v) = &opts.database {
            entries.push(BundleEntry { name: "database.json".into(), contents: json(v)? });
        }

        let created = time::OffsetDateTime::now_utc()
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap_or_default();
        let manifest = Manifest {
            format: 1,
            app_version: &opts.app_version,
            build: opts.build.as_deref(),
            created,
            os: std::env::consts::OS,
            arch: std::env::consts::ARCH,
            include_plugin_output: opts.include_plugin_output,
            files: entries.iter().map(|e| e.name.clone()).collect(),
        };
        entries.insert(
            0,
            BundleEntry { name: "manifest.json".into(), contents: serde_json::to_vec_pretty(&manifest)? },
        );
        Ok(Self { entries })
    }

    /// Preview: file names and contents exactly as they will be written.
    pub fn entries(&self) -> &[BundleEntry] {
        &self.entries
    }

    pub fn total_bytes(&self) -> usize {
        self.entries.iter().map(|e| e.contents.len()).sum()
    }

    /// Writes the zip to `dest` (a path the user picked) and returns it.
    pub fn write_zip(&self, dest: &Path) -> Result<PathBuf> {
        if let Some(parent) = dest.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = dest.with_extension("zip.part");
        {
            let file = std::fs::File::create(&tmp)?;
            let mut zip = zip::ZipWriter::new(file);
            let opts = SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated)
                .unix_permissions(0o600);
            for e in &self.entries {
                zip.start_file(e.name.as_str(), opts)?;
                zip.write_all(&e.contents)?;
            }
            zip.finish()?.sync_all()?;
        }
        std::fs::rename(&tmp, dest)?;
        Ok(dest.to_path_buf())
    }

    /// Default file name: `dint-voice-diagnostics-YYYYMMDD-HHMMSS.zip`.
    pub fn default_file_name() -> String {
        let n = time::OffsetDateTime::now_utc();
        format!(
            "dint-voice-diagnostics-{:04}{:02}{:02}-{:02}{:02}{:02}.zip",
            n.year(),
            u8::from(n.month()),
            n.day(),
            n.hour(),
            n.minute(),
            n.second()
        )
    }
}

fn files_in(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let rd = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut v = Vec::new();
    for e in rd {
        let p = e?.path();
        if p.is_file() {
            v.push(p);
        }
    }
    v.sort();
    Ok(v)
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    const KEY: &str = "sk-proj-KANARIEabcdefghijklmnopq";

    fn setup() -> (tempfile::TempDir, BundleDirs) {
        let dir = tempfile::tempdir().unwrap();
        let logs = dir.path().join("logs");
        std::fs::create_dir_all(logs.join(CRASH_DIR)).unwrap();
        std::fs::write(
            logs.join("dint-voice.2026-12-09.log"),
            format!(
                "INFO dint_dictation: finished len=42\n\
                 WARN dint_llm: provider failed Authorization: Bearer {KEY}\n\
                 INFO dint_plugin::process: plugin=io.x said private stuff\n\
                 INFO dint_store: opened /home/alice/.local/share/dint-voice/voice.db\n"
            ),
        )
        .unwrap();
        std::fs::write(logs.join("notes.txt"), "ignored").unwrap();
        std::fs::write(
            logs.join(CRASH_DIR).join("panic-1.json"),
            format!("{{\"message\":\"api_key={KEY}\"}}"),
        )
        .unwrap();
        let dirs = BundleDirs { logs, home: Some(PathBuf::from("/home/alice")) };
        (dir, dirs)
    }

    fn opts() -> BundleOptions {
        BundleOptions {
            app_version: "0.1.0".into(),
            settings: Some(serde_json::json!({
                "llm": {"api_key": KEY, "model": "gpt"},
                "notifications": {"show_text": false},
            })),
            plugins: Some(serde_json::json!([{"id": "io.x", "version": "1.0", "enabled": true}])),
            database: Some(serde_json::json!({"schema_version": 3, "dictations": 10})),
            system_profile: false,
            system_profile_override: Some(serde_json::json!({"os": "linux", "ram_gb": 16.0})),
            ..Default::default()
        }
    }

    fn read_zip(path: &Path) -> Vec<(String, String)> {
        let mut z = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
        (0..z.len())
            .map(|i| {
                let mut f = z.by_index(i).unwrap();
                let mut s = String::new();
                f.read_to_string(&mut s).unwrap();
                (f.name().unwrap().to_string(), s)
            })
            .collect()
    }

    #[test]
    fn bundle_contents_are_redacted() {
        let (dir, dirs) = setup();
        let bundle = DiagnosticBundle::build(&dirs, &opts()).unwrap();
        let names: Vec<_> = bundle.entries().iter().map(|e| e.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "manifest.json",
                "logs/dint-voice.2026-12-09.log",
                "crashes/panic-1.json",
                "system-profile.json",
                "settings.json",
                "plugins.json",
                "database.json"
            ]
        );

        let dest = dir.path().join("out").join(DiagnosticBundle::default_file_name());
        bundle.write_zip(&dest).unwrap();
        let files = read_zip(&dest);
        assert_eq!(files.len(), names.len());
        let all: String = files.iter().map(|(n, c)| format!("{n}\n{c}\n")).collect();
        assert!(!all.contains("KANARIE"), "{all}");
        assert!(!all.contains("/home/alice"));
        assert!(!all.contains("private stuff"), "plugin output excluded by default");
        assert!(all.contains("finished len=42"));
        assert!(all.contains("~/.local/share/dint-voice/voice.db"));
        assert!(all.contains("\"model\": \"gpt\""));
        assert!(all.contains("\"ram_gb\": 16.0"));
        let manifest = &files[0].1;
        assert!(manifest.contains("\"app_version\": \"0.1.0\""));
    }

    #[test]
    fn plugin_output_opt_in() {
        let (_dir, dirs) = setup();
        let opts = BundleOptions { include_plugin_output: true, ..opts() };
        let b = DiagnosticBundle::build(&dirs, &opts).unwrap();
        let log = String::from_utf8(b.entries()[1].contents.clone()).unwrap();
        assert!(log.contains("private stuff"));
    }

    #[test]
    fn real_system_profile_and_missing_logs() {
        let dir = tempfile::tempdir().unwrap();
        let dirs = BundleDirs { logs: dir.path().join("nope"), home: None };
        let b = DiagnosticBundle::build(&dirs, &BundleOptions::default()).unwrap();
        let profile = b.entries().iter().find(|e| e.name == "system-profile.json").unwrap();
        let v: Value = serde_json::from_slice(&profile.contents).unwrap();
        assert!(v["profile"]["ram_gb"].as_f64().unwrap() > 0.0);
        assert!(v["features"].is_object());
        assert!(b.total_bytes() > 0);
    }
}
