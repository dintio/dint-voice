//! Every settings key used in docs/plan, with its type, default and scope.
//!
//! Keys are grouped by prefix. Keys with a variable part (`window.<label>`,
//! `notifications.<kind>.enabled`, `llm.tasks.<task>`, ...) are functions.
//! [`ALL`] lists the fixed keys; a test guards against duplicates.
//!
//! Secrets (API keys, tokens) are never settings; a provider config only holds
//! a `secret_ref` naming the keychain entry (e.g. `llm/openai/api_key`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::{AnySettingKey, Scope, SettingKey};

// --- value types ---------------------------------------------------------

/// Where the overlay is placed (01-tauri-shell).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverlayAnchor {
    #[default]
    Caret,
    Cursor,
    TopCenter,
    BottomCenter,
    TopRight,
}

/// Push-to-talk behaviour of the dictation shortcut (same variants as
/// `dint_dictation::ShortcutMode`; unknown stored values read as `Hold`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShortcutMode {
    /// Record while the shortcut is held.
    #[default]
    Hold,
    /// Press once to start, again to stop.
    Toggle,
}

/// What to do after the computer wakes during a recording (07-video-reliability).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AfterWake {
    #[default]
    Ask,
    Resume,
    Finalize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArchiveCodec {
    #[default]
    Opus,
    Wav,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

/// Kind of an LLM provider (06-voice).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LlmProviderKind {
    #[default]
    Openai,
    Anthropic,
    Gemini,
    Litellm,
    Cliproxy,
    Server,
    Apple,
}

/// `llm.providers.<id>`: endpoint config. The API key itself is in the keychain.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LlmProviderConfig {
    pub kind: LlmProviderKind,
    pub base_url: Option<String>,
    /// Keychain account, e.g. `llm/openai/api_key`. Never the key itself.
    pub secret_ref: Option<String>,
}

/// `llm.tasks.<task>`: provider + model + fallback chain for one task.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LlmTaskConfig {
    pub provider: String,
    pub model: String,
    /// Further `provider/model` entries tried in order; empty = none.
    #[serde(default)]
    pub fallback: Vec<String>,
}

/// `notifications.quiet_hours`: minutes after midnight (local time), both `< 1440`.
/// Start after end means the window spans midnight.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct QuietHours {
    pub start_minute: u16,
    pub end_minute: u16,
}

/// LLM tasks with their own model choice (C3), as used by apps/desktop.
pub const LLM_TASKS: [&str; 3] = ["cleanup", "autocorrect", "summary"];

/// Notification kinds that can be switched off one by one
/// (`notifications.<kind>.enabled`; same list as `dint_notify::NotificationKind::KEYS`).
pub const NOTIFICATION_KINDS: [&str; 9] = [
    "recording_started",
    "recording_stopped",
    "transcript_ready",
    "corrected",
    "consent_reminder",
    "call_detected",
    "sync_done",
    "error",
    "update_available",
];

/// Default of [`SHORTCUTS_QUICK`]; avoids Spotlight (cmd+space) and the
/// input-source switcher (ctrl+space) on every platform.
pub const QUICK_SHORTCUT_DEFAULT: &str = "ctrl+alt+d";
/// Default of [`LLM_CLIPROXY_BASE_URL`] (a local CLIProxyAPI).
pub const CLIPROXY_DEFAULT_BASE: &str = "http://127.0.0.1:8317";

// --- helpers for defaults ------------------------------------------------

fn none<T>() -> Option<T> {
    None
}
fn empty<T>() -> Vec<T> {
    Vec::new()
}
fn yes() -> bool {
    true
}
fn no() -> bool {
    false
}
fn s(v: &str) -> String {
    v.to_owned()
}

// --- shortcuts (01-tauri-shell) --------------------------------------------
// The dictation shortcut is `dictation.shortcut` (see below).

pub static SHORTCUTS_HOLD_THRESHOLD_MS: SettingKey<u32> =
    SettingKey::device("shortcuts.hold_threshold_ms", || 250);
pub static SHORTCUTS_COMMAND: SettingKey<Option<String>> = SettingKey::device("shortcuts.command", none);
pub static SHORTCUTS_FIX: SettingKey<Option<String>> = SettingKey::device("shortcuts.fix", none);
/// Starts or stops a meeting. Missing or `""` = off (no default, to avoid clashes).
pub static SHORTCUTS_MEETING: SettingKey<Option<String>> = SettingKey::device("shortcuts.meeting", none);
/// Starts or stops a system-audio-only recording (no microphone); during a
/// dictation it discards the dictation and switches to system audio.
/// Missing or `""` = off (no default, to avoid clashes).
pub static SHORTCUTS_SYSTEM_AUDIO: SettingKey<Option<String>> =
    SettingKey::device("shortcuts.system_audio", none);
/// Opens the quick-action popup; `""` = off.
pub static SHORTCUTS_QUICK: SettingKey<String> =
    SettingKey::device("shortcuts.quick", || s(QUICK_SHORTCUT_DEFAULT));
pub static SHORTCUTS_MODE_CYCLE: SettingKey<Option<String>> =
    SettingKey::device("shortcuts.mode_cycle", none);
pub static SHORTCUTS_LANGUAGE_CYCLE: SettingKey<Option<String>> =
    SettingKey::device("shortcuts.language_cycle", none);
pub static SHORTCUTS_BACKEND: SettingKey<String> = SettingKey::device("shortcuts.backend", || s("auto"));

// --- app shell ------------------------------------------------------------

/// Mirror of the OS login item; the OS is the source of truth.
pub static AUTOSTART_ENABLED: SettingKey<bool> = SettingKey::device("autostart.enabled", no);
pub static APP_START_HIDDEN: SettingKey<bool> = SettingKey::device("app.start_hidden", yes);
pub static APP_KEEP_RUNNING_IN_TRAY: SettingKey<bool> = SettingKey::user("app.keep_running_in_tray", yes);
/// Total budget for a clean quit: recordings (stop + mux, up to 10 s), then
/// the dictation engine and plugins (about 2 s each).
pub static LIFECYCLE_SHUTDOWN_TIMEOUT_MS: SettingKey<u32> =
    SettingKey::device("lifecycle.shutdown_timeout_ms", || 15_000);
pub static LIFECYCLE_CONFIRM_QUIT_DURING_MEETING: SettingKey<bool> =
    SettingKey::user("lifecycle.confirm_quit_during_meeting", yes);
pub static UPDATES_AUTO_CHECK: SettingKey<bool> = SettingKey::device("updates.auto_check", yes);
pub static UI_THEME: SettingKey<Theme> = SettingKey::user("ui.theme", Theme::default);
pub static ONBOARDING_COMPLETED_STEP: SettingKey<u32> = SettingKey::device("onboarding.completed_step", || 0);
pub static ONBOARDING_COMPLETED: SettingKey<bool> = SettingKey::device("onboarding.completed", no);
/// UI language (ISO 639 code); `None` = pick from the OS languages.
pub static UI_LANGUAGE: SettingKey<Option<String>> = SettingKey::user("ui.language", none);

// --- overlay and windows (01-tauri-shell, 05-windows) ---------------------

pub static OVERLAY_ANCHOR: SettingKey<OverlayAnchor> =
    SettingKey::device("overlay.anchor", OverlayAnchor::default);
pub static OVERLAY_OFFSET: SettingKey<serde_json::Value> =
    SettingKey::device("overlay.offset", || serde_json::json!({ "x": 0, "y": 8 }));
pub static OVERLAY_HIDE_FROM_CAPTURE: SettingKey<bool> = SettingKey::device("overlay.hide_from_capture", yes);
/// Show the recording overlay at all.
pub static OVERLAY_ENABLED: SettingKey<bool> = SettingKey::user("overlay.enabled", yes);

/// Per-display overlay offset, `overlay.offset.<display-uuid>`.
pub fn overlay_offset(display: &str) -> SettingKey<Option<serde_json::Value>> {
    SettingKey::dynamic(format!("overlay.offset.{display}"), none, Scope::Device)
}

/// Saved window state (bounds, display, scale), `window.<label>`. The value is
/// `dint_shell::WindowState` as JSON.
pub fn window(label: &str) -> SettingKey<Option<serde_json::Value>> {
    SettingKey::dynamic(format!("window.{label}"), none, Scope::Device)
}
pub static WINDOW_MAIN: SettingKey<Option<serde_json::Value>> = SettingKey::device("window.main", none);
pub static WINDOW_MEETING: SettingKey<Option<serde_json::Value>> = SettingKey::device("window.meeting", none);
pub static WINDOW_TRANSCRIPT: SettingKey<Option<serde_json::Value>> =
    SettingKey::device("window.transcript", none);
pub static WINDOW_SETTINGS: SettingKey<Option<serde_json::Value>> =
    SettingKey::device("window.settings", none);

// --- retention, history, storage (02-tauri-data, 06-voice, 07) ------------

/// Meeting audio retention in days; `None` = never delete automatically.
pub static RETENTION_AUDIO_DAYS: SettingKey<Option<u32>> = SettingKey::user("retention.audio_days", none);
/// Video retention in days (default 30).
pub static RETENTION_VIDEO_DAYS: SettingKey<Option<u32>> =
    SettingKey::user("retention.video_days", || Some(30));
pub static HISTORY_KEEP_AUDIO: SettingKey<bool> = SettingKey::user("history.keep_audio", yes);
pub static HISTORY_AUDIO_RETENTION_DAYS: SettingKey<u32> =
    SettingKey::user("history.audio_retention_days", || 14);
pub static HISTORY_KEEP_CANCELLED: SettingKey<bool> = SettingKey::user("history.keep_cancelled", no);
pub static STORAGE_MEDIA_ROOT: SettingKey<Option<String>> = SettingKey::device("storage.media_root", none);
pub static EXPORT_MARKDOWN_FOLDER: SettingKey<Option<String>> =
    SettingKey::device("export.markdown.folder", none);
pub static CLIPBOARD_PASTE_SHORTCUT: SettingKey<String> =
    SettingKey::device("clipboard.paste_shortcut", || {
        s(if cfg!(target_os = "macos") { "cmd+v" } else { "ctrl+v" })
    });

// --- notifications (04-tauri-ops) -----------------------------------------

pub static NOTIFICATIONS_SHOW_TEXT: SettingKey<bool> = SettingKey::user("notifications.show_text", no);
pub static NOTIFICATIONS_RESPECT_QUIET: SettingKey<bool> =
    SettingKey::user("notifications.respect_quiet", yes);
/// Banners for dictation start/stop (off: dictation has the overlay).
pub static NOTIFICATIONS_DICTATION_BANNERS: SettingKey<bool> =
    SettingKey::user("notifications.dictation_banners", no);
/// `None` = no quiet hours.
pub static NOTIFICATIONS_QUIET_HOURS: SettingKey<Option<QuietHours>> =
    SettingKey::user("notifications.quiet_hours", none);

/// `notifications.<kind>.enabled` (default on).
pub fn notification_enabled(kind: &str) -> SettingKey<bool> {
    SettingKey::dynamic(format!("notifications.{kind}.enabled"), yes, Scope::User)
}

// --- dictation, language, audio, insertion (06-voice) ---------------------

pub static DICTATION_MODE: SettingKey<String> = SettingKey::user("dictation.mode", || s("live"));
pub static DICTATION_AUTO_STOP_MS: SettingKey<u32> = SettingKey::user("dictation.auto_stop_ms", || 2000);
pub static DICTATION_TRIM_SILENCE: SettingKey<bool> = SettingKey::user("dictation.trim_silence", yes);
/// Local speech model id; `None` = the engine's default model (`dint_engine::default_model_id`).
pub static DICTATION_MODEL: SettingKey<Option<String>> = SettingKey::device("dictation.model", none);
pub static DICTATION_LIVE: SettingKey<bool> = SettingKey::user("dictation.live", yes);
pub static DICTATION_LANGUAGES: SettingKey<Vec<String>> = SettingKey::user("dictation.languages", empty);
/// Push-to-talk binding (`dint_shortcuts` syntax).
pub static DICTATION_SHORTCUT: SettingKey<String> =
    SettingKey::device("dictation.shortcut", || s(dint_core::DEFAULT_DICTATION_SHORTCUT));
pub static DICTATION_SHORTCUT_MODE: SettingKey<ShortcutMode> =
    SettingKey::device("dictation.shortcut_mode", ShortcutMode::default);

pub static LANGUAGE_ENABLED: SettingKey<Vec<String>> =
    SettingKey::user("language.enabled", || vec![s("nl"), s("en")]);
pub static LANGUAGE_MIN_CONFIDENCE: SettingKey<f64> = SettingKey::user("language.min_confidence", || 0.6);
/// App id or url host → language code.
pub static LANGUAGE_APP_LOCKS: SettingKey<BTreeMap<String, String>> =
    SettingKey::user("language.app_locks", BTreeMap::new);

pub static AUDIO_NOISE_SUPPRESSION: SettingKey<bool> = SettingKey::user("audio.noise_suppression", no);
pub static AUDIO_ARCHIVE_CODEC: SettingKey<ArchiveCodec> =
    SettingKey::user("audio.archive_codec", ArchiveCodec::default);
pub static AUDIO_OPUS_BITRATE_DICTATION: SettingKey<u32> =
    SettingKey::user("audio.opus_bitrate_dictation", || 24_000);
pub static AUDIO_OPUS_BITRATE_MEETING: SettingKey<u32> =
    SettingKey::user("audio.opus_bitrate_meeting", || 32_000);
pub static AUDIO_KEEP_LOSSLESS: SettingKey<bool> = SettingKey::user("audio.keep_lossless", no);

pub static INSERTION_ALLOW_PASTE: SettingKey<bool> = SettingKey::user("insertion.allow_paste", yes);

pub static MODES_DEFAULT: SettingKey<String> = SettingKey::user("modes.default", || s("default"));
pub static MODES_AUTO_SELECT: SettingKey<bool> = SettingKey::user("modes.auto_select", yes);

pub static TTS_ENGINE: SettingKey<Option<String>> = SettingKey::user("tts.engine", none);
pub static TTS_VOICE: SettingKey<Option<String>> = SettingKey::device("tts.voice", none);
pub static TTS_RATE: SettingKey<f64> = SettingKey::user("tts.rate", || 1.0);

// --- agent voice (09-agents): coding agents speak, you answer by voice ----

/// Speak what coding agents (Claude Code, Codex, pi) say when they finish (`dint speak`, hooks).
pub static AGENTS_VOICE_ENABLED: SettingKey<bool> = SettingKey::device("agents.voice.enabled", yes);
/// After speaking, listen for a spoken reply and type it into the agent's window.
/// Off by default: the microphone opens without a key press.
pub static AGENTS_VOICE_LISTEN: SettingKey<bool> = SettingKey::device("agents.voice.listen", no);
/// Press Return after typing the reply, so the agent gets it right away (off by default:
/// a reply that went to the wrong window would be run there).
pub static AGENTS_VOICE_SUBMIT: SettingKey<bool> = SettingKey::device("agents.voice.submit", no);
/// Silence (ms) after which a spoken reply is complete.
pub static AGENTS_VOICE_REPLY_SILENCE_MS: SettingKey<u32> =
    SettingKey::device("agents.voice.reply_silence_ms", || 1500);
/// Give up listening when nothing is said within this time (ms).
pub static AGENTS_VOICE_REPLY_WAIT_MS: SettingKey<u32> =
    SettingKey::device("agents.voice.reply_wait_ms", || 8000);

// --- speech-to-text (06-voice) -------------------------------------------

/// `"local"` (built-in engine) or `"cloud"` (`stt.cloud` provider, needs consent).
pub static STT_ENGINE: SettingKey<String> = SettingKey::user("stt.engine", || s("local"));
/// Cloud speech provider (`openai`, `groq`, ...).
pub static STT_CLOUD: SettingKey<String> = SettingKey::user("stt.cloud", || s("openai"));
pub static STT_CLOUD_MODEL: SettingKey<String> = SettingKey::user("stt.cloud_model", || s("whisper-1"));
/// Custom endpoint for the cloud speech provider; `""` = provider default.
pub static STT_BASE_URL: SettingKey<String> = SettingKey::user("stt.base_url", String::new);
/// Consent to send audio to the cloud. Device-scoped on purpose: sync never
/// turns on cloud transcription on another computer.
pub static STT_CLOUD_CONSENT: SettingKey<bool> = SettingKey::device("stt.cloud_consent", no);
pub static STT_MODEL: SettingKey<Option<String>> = SettingKey::device("stt.model", none);
pub static STT_LIVE_MODEL: SettingKey<Option<String>> = SettingKey::device("stt.live_model", none);
pub static STT_FALLBACK: SettingKey<Vec<String>> = SettingKey::user("stt.fallback", empty);
/// Never fall back from local to cloud STT unless the user enables it.
pub static STT_FALLBACK_ALLOW_CLOUD: SettingKey<bool> = SettingKey::user("stt.fallback_allow_cloud", no);

/// `stt.providers.<id>.base_url`.
pub fn stt_provider_base_url(id: &str) -> SettingKey<Option<String>> {
    SettingKey::dynamic(format!("stt.providers.{id}.base_url"), none, Scope::User)
}

// --- LLM (06-voice) -------------------------------------------------------

/// Default LLM provider (`none` = no AI cleanup).
pub static LLM_PROVIDER: SettingKey<String> = SettingKey::user("llm.provider", || s("none"));
/// Custom endpoint; `""` = provider default.
pub static LLM_BASE_URL: SettingKey<String> = SettingKey::user("llm.base_url", String::new);
pub static LLM_MODEL: SettingKey<String> = SettingKey::user("llm.model", String::new);
/// A CLIProxyAPI runs on this computer (device-scoped).
pub static LLM_CLIPROXY_ENABLED: SettingKey<bool> = SettingKey::device("llm.cliproxy.enabled", no);
pub static LLM_CLIPROXY_BASE_URL: SettingKey<String> =
    SettingKey::device("llm.cliproxy.base_url", || s(CLIPROXY_DEFAULT_BASE));
/// Never send text or audio to a cloud service. Device-scoped (like
/// `stt.cloud_consent`): a privacy choice made on one computer must not
/// switch cloud use on or off on another.
pub static PRIVACY_LOCAL_ONLY: SettingKey<bool> = SettingKey::device("privacy.local_only", no);

pub static LLM_CLEANUP_BUDGET_MS: SettingKey<u32> = SettingKey::user("llm.cleanup.budget_ms", || 2500);
pub static LLM_CLEANUP_MAX_LENGTH_CHANGE: SettingKey<f64> =
    SettingKey::user("llm.cleanup.max_length_change", || 0.4);

/// `llm.tasks.<task>` with task one of [`LLM_TASKS`]; `None` = use the default provider.
pub fn llm_task(task: &str) -> SettingKey<Option<LlmTaskConfig>> {
    SettingKey::dynamic(format!("llm.tasks.{task}"), none, Scope::User)
}

/// `llm.providers.<id>`: `{ kind, base_url, secret_ref }`.
pub fn llm_provider(id: &str) -> SettingKey<Option<LlmProviderConfig>> {
    SettingKey::dynamic(format!("llm.providers.{id}"), none, Scope::User)
}

// --- sync (06-voice sync table, 03-tauri-network) -------------------------

pub static SYNC_ENABLED: SettingKey<bool> = SettingKey::device("sync.enabled", no);
/// Configured target (e.g. `dir:/Users/me/Nextcloud/Dint`, `https://server/files/`). `None` = no uploads at all.
pub static SYNC_TARGET: SettingKey<Option<String>> = SettingKey::device("sync.target", none);
/// Absolute folder for `sync.target = "folder"`.
pub static SYNC_FOLDER: SettingKey<Option<String>> = SettingKey::device("sync.folder", none);
/// Server URL for `sync.target = "http"` (https, or http on loopback/LAN).
pub static SYNC_URL: SettingKey<Option<String>> = SettingKey::device("sync.url", none);
pub static SYNC_ITEMS_VOCABULARY: SettingKey<bool> = SettingKey::user("sync.items.vocabulary", yes);
pub static SYNC_ITEMS_MODES: SettingKey<bool> = SettingKey::user("sync.items.modes", yes);
pub static SYNC_ITEMS_PREFERENCES: SettingKey<bool> = SettingKey::user("sync.items.preferences", yes);
pub static SYNC_ITEMS_DICTATIONS: SettingKey<bool> = SettingKey::user("sync.items.dictations", yes);
pub static SYNC_ITEMS_MEETINGS: SettingKey<bool> = SettingKey::user("sync.items.meetings", yes);
pub static SYNC_ITEMS_MEETING_AUDIO: SettingKey<bool> = SettingKey::user("sync.items.meeting_audio", no);
pub static SYNC_ITEMS_DICTATION_AUDIO: SettingKey<bool> = SettingKey::user("sync.items.dictation_audio", no);
pub static SYNC_ITEMS_SPEAKER_PROFILES: SettingKey<bool> =
    SettingKey::user("sync.items.speaker_profiles", no);
/// Upload chunk size in bytes (tus PATCH size; 8 MiB).
pub static SYNC_CHUNK_BYTES: SettingKey<u64> = SettingKey::device("sync.chunk_bytes", || 8 * 1024 * 1024);

// --- video (07-video-reliability) -----------------------------------------

pub static VIDEO_MAX_RESOLUTION: SettingKey<String> = SettingKey::user("video.max_resolution", || s("1080p"));
pub static VIDEO_FPS: SettingKey<u32> = SettingKey::user("video.fps", || 30);
/// `"h264"` or `"hevc"`.
pub static VIDEO_CODEC: SettingKey<String> = SettingKey::user("video.codec", || s("h264"));
/// Screen bitrate; `None` (or 0) = quality-based (CRF).
pub static VIDEO_BITRATE_KBPS: SettingKey<Option<u32>> = SettingKey::user("video.bitrate_kbps", none);
pub static VIDEO_CAMERA_BITRATE_KBPS: SettingKey<u32> =
    SettingKey::user("video.camera_bitrate_kbps", || 2500);
pub static VIDEO_ENCODER: SettingKey<String> = SettingKey::device("video.encoder", || s("auto"));
pub static VIDEO_SHOW_CURSOR: SettingKey<bool> = SettingKey::user("video.show_cursor", yes);
pub static VIDEO_WEBCAM_DEVICE: SettingKey<Option<String>> = SettingKey::device("video.webcam.device", none);
pub static VIDEO_WEBCAM_RESOLUTION: SettingKey<String> =
    SettingKey::user("video.webcam.resolution", || s("720p"));
pub static VIDEO_REGION_LAST: SettingKey<Option<serde_json::Value>> =
    SettingKey::device("video.region.last", none);
/// Portal restore tokens per source (Linux).
pub static VIDEO_LINUX_RESTORE_TOKENS: SettingKey<BTreeMap<String, String>> =
    SettingKey::device("video.linux.restore_tokens", BTreeMap::new);
pub static VIDEO_MACOS_USE_SYSTEM_PICKER: SettingKey<bool> =
    SettingKey::device("video.macos.use_system_picker", yes);
pub static VIDEO_MACOS_SYSTEM_AUDIO_VIA_SCK: SettingKey<bool> =
    SettingKey::device("video.macos.system_audio_via_sck", no);

// --- recording reliability (07-video-reliability) -------------------------

pub static RECORDING_AFTER_WAKE: SettingKey<AfterWake> =
    SettingKey::user("recording.after_wake", AfterWake::default);
pub static RECORDING_PAUSE_KEEP_SOURCES_S: SettingKey<u32> =
    SettingKey::user("recording.pause_keep_sources_s", || 300);
/// Microphone id for dictation and meetings; `None` = system default.
pub static RECORDING_MIC_DEVICE: SettingKey<Option<String>> =
    SettingKey::device("recording.mic_device", none);
/// Record the system-audio track ("Others") in meetings when available.
pub static RECORDING_SYSTEM_AUDIO: SettingKey<bool> = SettingKey::device("recording.system_audio", yes);
/// Draft transcript while a meeting records.
pub static MEETINGS_LIVE_TRANSCRIPT: SettingKey<bool> = SettingKey::device("meetings.live_transcript", yes);
/// Split the other participants into speakers after a meeting (needs the
/// diarization model; nothing happens until it is downloaded).
pub static MEETINGS_DIARIZE: SettingKey<bool> = SettingKey::device("meetings.diarize", yes);
pub static RECORDING_MIN_FREE_MB_AUDIO: SettingKey<u64> =
    SettingKey::device("recording.min_free_mb_audio", || 200);
pub static RECORDING_MIN_FREE_MB_VIDEO: SettingKey<u64> =
    SettingKey::device("recording.min_free_mb_video", || 500);
pub static RECORDING_SILENCE_WARNING_S: SettingKey<u32> =
    SettingKey::user("recording.silence_warning_s", || 5);
pub static RECORDING_ALL_SOURCES_LOST_S: SettingKey<u32> =
    SettingKey::user("recording.all_sources_lost_s", || 30);

// --- diagnostics and IPC (04-tauri-ops) -----------------------------------

pub static DIAGNOSTICS_LOG_LEVEL: SettingKey<String> =
    SettingKey::device("diagnostics.log_level", || s("info"));
pub static DIAGNOSTICS_CRASH_REPORTS_ENABLED: SettingKey<bool> =
    SettingKey::device("diagnostics.crash_reports.enabled", no);
pub static IPC_CONTROL_ENABLED: SettingKey<bool> = SettingKey::device("ipc.control.enabled", yes);
pub static IPC_CONTENT_ACCESS_ENABLED: SettingKey<bool> =
    SettingKey::device("ipc.content_access.enabled", no);

// --- plugins (apps/desktop) -----------------------------------------------

pub static PLUGINS_ENABLED: SettingKey<Vec<String>> = SettingKey::device("plugins.enabled", empty);
pub static PLUGINS_DISABLED_BUILTIN: SettingKey<Vec<String>> =
    SettingKey::device("plugins.disabled_builtin", empty);

/// `plugin.<id>.<field>` (validated against the plugin's `[[settings]]` by the host).
pub fn plugin_setting(plugin_id: &str, field: &str) -> SettingKey<Option<serde_json::Value>> {
    SettingKey::dynamic(format!("plugin.{plugin_id}.{field}"), none, Scope::Device)
}

/// All fixed keys (dynamic keys are not listed).
pub static ALL: &[&dyn AnySettingKey] = &[
    &SHORTCUTS_HOLD_THRESHOLD_MS,
    &SHORTCUTS_COMMAND,
    &SHORTCUTS_FIX,
    &SHORTCUTS_MEETING,
    &SHORTCUTS_SYSTEM_AUDIO,
    &SHORTCUTS_QUICK,
    &SHORTCUTS_MODE_CYCLE,
    &SHORTCUTS_LANGUAGE_CYCLE,
    &SHORTCUTS_BACKEND,
    &AUTOSTART_ENABLED,
    &APP_START_HIDDEN,
    &APP_KEEP_RUNNING_IN_TRAY,
    &LIFECYCLE_SHUTDOWN_TIMEOUT_MS,
    &LIFECYCLE_CONFIRM_QUIT_DURING_MEETING,
    &UPDATES_AUTO_CHECK,
    &UI_THEME,
    &ONBOARDING_COMPLETED_STEP,
    &ONBOARDING_COMPLETED,
    &UI_LANGUAGE,
    &OVERLAY_ANCHOR,
    &OVERLAY_OFFSET,
    &OVERLAY_HIDE_FROM_CAPTURE,
    &OVERLAY_ENABLED,
    &WINDOW_MAIN,
    &WINDOW_MEETING,
    &WINDOW_TRANSCRIPT,
    &WINDOW_SETTINGS,
    &RETENTION_AUDIO_DAYS,
    &RETENTION_VIDEO_DAYS,
    &HISTORY_KEEP_AUDIO,
    &HISTORY_AUDIO_RETENTION_DAYS,
    &HISTORY_KEEP_CANCELLED,
    &STORAGE_MEDIA_ROOT,
    &EXPORT_MARKDOWN_FOLDER,
    &CLIPBOARD_PASTE_SHORTCUT,
    &NOTIFICATIONS_SHOW_TEXT,
    &NOTIFICATIONS_RESPECT_QUIET,
    &NOTIFICATIONS_DICTATION_BANNERS,
    &NOTIFICATIONS_QUIET_HOURS,
    &DICTATION_MODE,
    &DICTATION_AUTO_STOP_MS,
    &DICTATION_TRIM_SILENCE,
    &DICTATION_MODEL,
    &DICTATION_LIVE,
    &DICTATION_LANGUAGES,
    &DICTATION_SHORTCUT,
    &DICTATION_SHORTCUT_MODE,
    &LANGUAGE_ENABLED,
    &LANGUAGE_MIN_CONFIDENCE,
    &LANGUAGE_APP_LOCKS,
    &AUDIO_NOISE_SUPPRESSION,
    &AUDIO_ARCHIVE_CODEC,
    &AUDIO_OPUS_BITRATE_DICTATION,
    &AUDIO_OPUS_BITRATE_MEETING,
    &AUDIO_KEEP_LOSSLESS,
    &INSERTION_ALLOW_PASTE,
    &MODES_DEFAULT,
    &MODES_AUTO_SELECT,
    &TTS_ENGINE,
    &TTS_VOICE,
    &TTS_RATE,
    &AGENTS_VOICE_ENABLED,
    &AGENTS_VOICE_LISTEN,
    &AGENTS_VOICE_SUBMIT,
    &AGENTS_VOICE_REPLY_SILENCE_MS,
    &AGENTS_VOICE_REPLY_WAIT_MS,
    &STT_ENGINE,
    &STT_CLOUD,
    &STT_CLOUD_MODEL,
    &STT_BASE_URL,
    &STT_CLOUD_CONSENT,
    &STT_MODEL,
    &STT_LIVE_MODEL,
    &STT_FALLBACK,
    &STT_FALLBACK_ALLOW_CLOUD,
    &LLM_PROVIDER,
    &LLM_BASE_URL,
    &LLM_MODEL,
    &LLM_CLIPROXY_ENABLED,
    &LLM_CLIPROXY_BASE_URL,
    &PRIVACY_LOCAL_ONLY,
    &LLM_CLEANUP_BUDGET_MS,
    &LLM_CLEANUP_MAX_LENGTH_CHANGE,
    &SYNC_ENABLED,
    &SYNC_TARGET,
    &SYNC_FOLDER,
    &SYNC_URL,
    &SYNC_ITEMS_VOCABULARY,
    &SYNC_ITEMS_MODES,
    &SYNC_ITEMS_PREFERENCES,
    &SYNC_ITEMS_DICTATIONS,
    &SYNC_ITEMS_MEETINGS,
    &SYNC_ITEMS_MEETING_AUDIO,
    &SYNC_ITEMS_DICTATION_AUDIO,
    &SYNC_ITEMS_SPEAKER_PROFILES,
    &SYNC_CHUNK_BYTES,
    &VIDEO_MAX_RESOLUTION,
    &VIDEO_FPS,
    &VIDEO_CODEC,
    &VIDEO_BITRATE_KBPS,
    &VIDEO_CAMERA_BITRATE_KBPS,
    &VIDEO_ENCODER,
    &VIDEO_SHOW_CURSOR,
    &VIDEO_WEBCAM_DEVICE,
    &VIDEO_WEBCAM_RESOLUTION,
    &VIDEO_REGION_LAST,
    &VIDEO_LINUX_RESTORE_TOKENS,
    &VIDEO_MACOS_USE_SYSTEM_PICKER,
    &VIDEO_MACOS_SYSTEM_AUDIO_VIA_SCK,
    &RECORDING_AFTER_WAKE,
    &RECORDING_PAUSE_KEEP_SOURCES_S,
    &RECORDING_MIC_DEVICE,
    &RECORDING_SYSTEM_AUDIO,
    &MEETINGS_LIVE_TRANSCRIPT,
    &MEETINGS_DIARIZE,
    &RECORDING_MIN_FREE_MB_AUDIO,
    &RECORDING_MIN_FREE_MB_VIDEO,
    &RECORDING_SILENCE_WARNING_S,
    &RECORDING_ALL_SOURCES_LOST_S,
    &DIAGNOSTICS_LOG_LEVEL,
    &DIAGNOSTICS_CRASH_REPORTS_ENABLED,
    &IPC_CONTROL_ENABLED,
    &IPC_CONTENT_ACCESS_ENABLED,
    &PLUGINS_ENABLED,
    &PLUGINS_DISABLED_BUILTIN,
];

/// Look up a fixed key by name.
pub fn find(key: &str) -> Option<&'static dyn AnySettingKey> {
    ALL.iter().copied().find(|k| k.key() == key)
}

/// Scope of any key, including dynamic ones. Unknown keys are device-scoped
/// (never synced) to be safe.
pub fn scope_of(key: &str) -> Scope {
    if let Some(k) = find(key) {
        return k.scope();
    }
    let user_prefixes = ["notifications.", "llm.tasks.", "llm.providers.", "stt.providers."];
    if user_prefixes.iter().any(|p| key.starts_with(p)) { Scope::User } else { Scope::Device }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn keys_are_unique_and_defaults_serialize() {
        let mut seen = HashSet::new();
        for k in ALL {
            assert!(seen.insert(k.key().to_owned()), "duplicate key {}", k.key());
            assert!(k.key().contains('.'), "{} has no namespace", k.key());
            let _ = k.default_json();
        }
        assert!(seen.len() > 90);
    }

    #[test]
    fn documented_defaults() {
        assert_eq!(RETENTION_VIDEO_DAYS.default_value(), Some(30));
        assert_eq!(RETENTION_AUDIO_DAYS.default_value(), None);
        assert_eq!(OVERLAY_ANCHOR.default_json(), serde_json::json!("caret"));
        assert!(!STT_FALLBACK_ALLOW_CLOUD.default_value());
        assert!(SYNC_ITEMS_VOCABULARY.default_value());
        assert!(!SYNC_ITEMS_DICTATION_AUDIO.default_value());
        assert_eq!(RECORDING_AFTER_WAKE.default_json(), serde_json::json!("ask"));
        assert_eq!(notification_enabled("update").key(), "notifications.update.enabled");
        assert_eq!(llm_task("cleanup").key(), "llm.tasks.cleanup");
    }

    #[test]
    fn device_keys_never_sync() {
        assert_eq!(scope_of("window.main"), Scope::Device);
        assert_eq!(scope_of("window.unknown"), Scope::Device);
        assert_eq!(scope_of("recording.mic_device"), Scope::Device);
        assert_eq!(scope_of("dictation.shortcut"), Scope::Device);
        assert_eq!(scope_of("shortcuts.quick"), Scope::Device);
        assert_eq!(scope_of("sync.folder"), Scope::Device);
        assert_eq!(scope_of("sync.url"), Scope::Device);
        assert_eq!(scope_of("stt.cloud_consent"), Scope::Device);
        assert_eq!(scope_of("privacy.local_only"), Scope::Device);
        assert_eq!(scope_of("llm.cliproxy.base_url"), Scope::Device);
        assert_eq!(scope_of("onboarding.completed"), Scope::Device);
        assert_eq!(scope_of("language.enabled"), Scope::User);
        assert_eq!(scope_of("llm.tasks.summary"), Scope::User);
        assert_eq!(scope_of("something.else"), Scope::Device);
    }

    #[test]
    fn user_preferences_sync() {
        for k in [
            "ui.language",
            "llm.provider",
            "llm.model",
            "llm.base_url",
            "stt.engine",
            "stt.cloud",
            "stt.cloud_model",
            "overlay.enabled",
            "notifications.dictation_banners",
            "notifications.quiet_hours",
            "notifications.error.enabled",
            "video.codec",
        ] {
            assert_eq!(scope_of(k), Scope::User, "{k}");
        }
    }

    #[test]
    fn app_defaults() {
        assert_eq!(STT_ENGINE.default_value(), "local");
        assert_eq!(LLM_PROVIDER.default_value(), "none");
        assert_eq!(SHORTCUTS_QUICK.default_value(), QUICK_SHORTCUT_DEFAULT);
        assert_eq!(SHORTCUTS_MEETING.default_value(), None);
        assert_eq!(SHORTCUTS_SYSTEM_AUDIO.default_value(), None);
        assert_eq!(DICTATION_SHORTCUT.default_value(), dint_core::DEFAULT_DICTATION_SHORTCUT);
        assert_eq!(DICTATION_SHORTCUT_MODE.default_json(), serde_json::json!("hold"));
        assert_eq!(VIDEO_CODEC.default_value(), "h264");
        assert_eq!(VIDEO_MAX_RESOLUTION.default_value(), "1080p");
        assert_eq!(VIDEO_FPS.default_value(), 30);
        assert_eq!(VIDEO_BITRATE_KBPS.default_value(), None);
        assert_eq!(RECORDING_MIN_FREE_MB_AUDIO.default_value(), 200);
        assert_eq!(RECORDING_MIN_FREE_MB_VIDEO.default_value(), 500);
        assert_eq!(LLM_CLIPROXY_BASE_URL.default_value(), CLIPROXY_DEFAULT_BASE);
        assert_eq!(
            NOTIFICATIONS_QUIET_HOURS.default_json(),
            serde_json::Value::Null,
            "no quiet hours by default"
        );
        let q: QuietHours =
            serde_json::from_value(serde_json::json!({"startMinute": 1320, "endMinute": 420})).unwrap();
        assert_eq!(q, QuietHours { start_minute: 1320, end_minute: 420 });
        // Unknown modes (e.g. from a newer version) fall back to hold.
        assert!(serde_json::from_value::<ShortcutMode>(serde_json::json!("double_tap")).is_err());
    }

    #[test]
    fn llm_tasks_have_user_scoped_keys() {
        for t in LLM_TASKS {
            assert_eq!(scope_of(llm_task(t).key()), Scope::User);
        }
        for k in NOTIFICATION_KINDS {
            assert_eq!(scope_of(notification_enabled(k).key()), Scope::User);
        }
    }
}
