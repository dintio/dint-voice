//! First-run setup wizard (PLAN §9): progress persistence, OS permission
//! status/requests and the language-aware model recommendation.
//!
//! The wizard itself lives in the UI (`ui/src/onboarding`). It replaces the
//! main window's content until [`onboarding_finish`] ran; the step the user
//! reached is stored so the wizard resumes after a restart (macOS applies
//! Accessibility and Screen Recording grants only after relaunching).

use dint_engine::CatalogModel;
use dint_probe::ModelRecommendation;
use dint_store::Store;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};

use crate::commands::{CmdError, CmdResult};
use crate::state::AppState;

module_commands!(
    onboarding_state,
    onboarding_set_step,
    onboarding_finish,
    onboarding_reset,
    onboarding_set_language,
    device_languages,
    permissions_status,
    request_permission,
    open_permission_settings,
    recommended_setup,
);

/// Bump when the wizard gains steps that existing users should see.
pub const WIZARD_VERSION: u32 = 1;
/// Number of wizard steps (welcome … done).
pub const STEP_COUNT: u32 = 8;
pub const COMPLETED_KEY: &str = "onboarding.completed";
pub const LANGUAGE_KEY: &str = "ui.language";
/// Whether `code` is a plain ISO 639 language code (`nl`, `fil`). Any such
/// code can be the UI language; untranslated ones show English text.
pub fn valid_language(code: &str) -> bool {
    (2..=3).contains(&code.len()) && code.bytes().all(|b| b.is_ascii_lowercase())
}
/// Emitted after [`onboarding_reset`] so the main window shows the wizard again.
pub const RESET_EVENT: &str = "onboarding-reset";

pub fn setup(app: &AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    let state = app.state::<AppState>();
    let show = {
        let store = state.store();
        migrate_existing_install(&store)?;
        !read_state(&store)?.completed
    };
    // First run (or an unfinished wizard): show the window even when started at login.
    if show {
        crate::windows::show_main(app);
    }
    Ok(())
}

// ---------- progress ----------

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
pub struct OnboardingState {
    /// Number of finished steps; the wizard resumes at this index.
    pub completed_step: u32,
    pub completed: bool,
    pub version: u32,
    /// `ui.language` when chosen (ISO 639 code), else `None` (UI picks from the OS languages).
    pub language: Option<String>,
}

fn read_state(store: &Store) -> dint_store::Result<OnboardingState> {
    let language = store.setting::<String>(LANGUAGE_KEY)?.filter(|l| valid_language(l));
    Ok(OnboardingState {
        completed_step: store.get(&dint_store::keys::ONBOARDING_COMPLETED_STEP)?.min(STEP_COUNT),
        completed: store.setting::<bool>(COMPLETED_KEY)?.unwrap_or(false),
        version: WIZARD_VERSION,
        language,
    })
}

fn set_step(store: &Store, step: u32) -> dint_store::Result<OnboardingState> {
    store.set(&dint_store::keys::ONBOARDING_COMPLETED_STEP, &step.min(STEP_COUNT))?;
    read_state(store)
}

fn finish(store: &Store) -> dint_store::Result<OnboardingState> {
    store.set(&dint_store::keys::ONBOARDING_COMPLETED_STEP, &STEP_COUNT)?;
    store.set_setting(COMPLETED_KEY, &true)?;
    read_state(store)
}

fn reset(store: &Store) -> dint_store::Result<OnboardingState> {
    store.set(&dint_store::keys::ONBOARDING_COMPLETED_STEP, &0)?;
    store.set_setting(COMPLETED_KEY, &false)?;
    read_state(store)
}

/// Installs from before the wizard existed: skip it when the user already dictated.
fn migrate_existing_install(store: &Store) -> dint_store::Result<()> {
    if store.setting::<bool>(COMPLETED_KEY)?.is_none()
        && store.get(&dint_store::keys::ONBOARDING_COMPLETED_STEP)? == 0
        && !store.recent_dictations(1)?.is_empty()
    {
        store.set_setting(COMPLETED_KEY, &true)?;
    }
    Ok(())
}

#[tauri::command]
async fn onboarding_state(state: State<'_, AppState>) -> CmdResult<OnboardingState> {
    Ok(read_state(&state.store())?)
}

#[tauri::command]
async fn onboarding_set_step(state: State<'_, AppState>, step: u32) -> CmdResult<OnboardingState> {
    Ok(set_step(&state.store(), step)?)
}

#[tauri::command]
async fn onboarding_finish(state: State<'_, AppState>) -> CmdResult<OnboardingState> {
    Ok(finish(&state.store())?)
}

/// Settings → "Run setup again": the main window shows the wizard from the start.
#[tauri::command]
async fn onboarding_reset(app: AppHandle, state: State<'_, AppState>) -> CmdResult<OnboardingState> {
    let s = reset(&state.store())?;
    let _ = app.emit(RESET_EVENT, &s);
    crate::windows::show_main(&app);
    Ok(s)
}

#[tauri::command]
async fn onboarding_set_language(state: State<'_, AppState>, language: String) -> CmdResult<OnboardingState> {
    let language = language.trim().to_ascii_lowercase();
    if !valid_language(&language) {
        return Err(CmdError::from(format!("unsupported language {language:?}")));
    }
    let store = state.store();
    store.set_setting(LANGUAGE_KEY, &language)?;
    Ok(read_state(&store)?)
}

/// The OS's preferred languages (base codes, most preferred first).
#[tauri::command]
async fn device_languages() -> CmdResult<Vec<String>> {
    tauri::async_runtime::spawn_blocking(dint_probe::preferred_languages).await.map_err(CmdError::from)
}

// ---------- permissions ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[derive(ts_rs::TS)]
#[ts(rename = "PermissionState")]
pub enum PermState {
    Granted,
    Denied,
    NotDetermined,
    Unsupported,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[derive(ts_rs::TS)]
#[ts(rename = "PermissionId")]
pub enum PermId {
    Microphone,
    Accessibility,
    Screen,
    Camera,
    Notifications,
}

impl PermId {
    const ALL: [PermId; 5] =
        [Self::Microphone, Self::Accessibility, Self::Screen, Self::Camera, Self::Notifications];

    fn parse(s: &str) -> CmdResult<Self> {
        Ok(match s {
            "microphone" => Self::Microphone,
            "accessibility" => Self::Accessibility,
            "screen" => Self::Screen,
            "camera" => Self::Camera,
            "notifications" => Self::Notifications,
            _ => return Err(CmdError::from(format!("unknown permission {s:?}"))),
        })
    }

    fn required(self) -> bool {
        matches!(self, Self::Microphone | Self::Accessibility)
    }

    /// macOS applies these grants only after the app restarts.
    fn needs_restart(self) -> bool {
        cfg!(target_os = "macos") && matches!(self, Self::Accessibility | Self::Screen)
    }

    fn settings_url(self) -> Option<&'static str> {
        if cfg!(target_os = "macos") {
            Some(match self {
                Self::Microphone => {
                    "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone"
                }
                Self::Accessibility => {
                    "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
                }
                Self::Screen => {
                    "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture"
                }
                Self::Camera => "x-apple.systempreferences:com.apple.preference.security?Privacy_Camera",
                Self::Notifications => "x-apple.systempreferences:com.apple.preference.notifications",
            })
        } else if cfg!(target_os = "windows") {
            match self {
                Self::Microphone => Some("ms-settings:privacy-microphone"),
                Self::Camera => Some("ms-settings:privacy-webcam"),
                Self::Notifications => Some("ms-settings:notifications"),
                _ => None,
            }
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
pub struct PermissionStatus {
    pub id: PermId,
    pub required: bool,
    pub state: PermState,
    pub settings_url: Option<&'static str>,
    pub needs_restart: bool,
}

/// `AVAuthorizationStatus` → state (0 not determined, 1 restricted, 2 denied, 3 authorized).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))] // pure, tested everywhere
pub fn av_state(status: isize) -> PermState {
    match status {
        0 => PermState::NotDetermined,
        1 | 2 => PermState::Denied,
        3 => PermState::Granted,
        _ => PermState::Unsupported,
    }
}

/// Screen & System Audio Recording from the capture crate's status.
pub fn screen_state(status: &dint_capture::SystemAudioStatus) -> PermState {
    match status {
        dint_capture::SystemAudioStatus::Available => PermState::Granted,
        // macOS cannot tell "denied" from "not asked" without prompting.
        dint_capture::SystemAudioStatus::NeedsPermission { .. } => PermState::NotDetermined,
        dint_capture::SystemAudioStatus::Unsupported { .. } => PermState::Unsupported,
    }
}

pub fn notification_state(state: tauri::plugin::PermissionState) -> PermState {
    use tauri::plugin::PermissionState as P;
    match state {
        P::Granted => PermState::Granted,
        P::Denied => PermState::Denied,
        P::Prompt | P::PromptWithRationale => PermState::NotDetermined,
    }
}

fn bool_state(granted: bool) -> PermState {
    if granted { PermState::Granted } else { PermState::Denied }
}

fn status_of(app: &AppHandle, id: PermId) -> PermissionStatus {
    use tauri_plugin_notification::NotificationExt as _;
    let state = match id {
        PermId::Microphone => av::status(av::Media::Audio),
        PermId::Camera => av::status(av::Media::Video),
        PermId::Accessibility => {
            if cfg!(target_os = "macos") {
                bool_state(dint_insertion::accessibility_trusted(false))
            } else {
                bool_state(dint_shortcuts::has_permission())
            }
        }
        PermId::Screen => screen_state(&dint_capture::system_audio_status()),
        PermId::Notifications => {
            app.notification().permission_state().map(notification_state).unwrap_or(PermState::Unsupported)
        }
    };
    PermissionStatus {
        id,
        required: id.required(),
        state,
        settings_url: id.settings_url(),
        needs_restart: id.needs_restart(),
    }
}

#[tauri::command]
async fn permissions_status(app: AppHandle) -> CmdResult<Vec<PermissionStatus>> {
    tauri::async_runtime::spawn_blocking(move || {
        PermId::ALL.into_iter().map(|id| status_of(&app, id)).collect()
    })
    .await
    .map_err(CmdError::from)
}

/// Show the OS prompt for one permission (call from a user action).
#[tauri::command]
async fn request_permission(app: AppHandle, id: String) -> CmdResult<PermissionStatus> {
    use tauri_plugin_notification::NotificationExt as _;
    let id = PermId::parse(&id)?;
    match id {
        PermId::Microphone | PermId::Camera => {
            let media = if id == PermId::Microphone { av::Media::Audio } else { av::Media::Video };
            tauri::async_runtime::spawn_blocking(move || av::request(media)).await.map_err(CmdError::from)?;
        }
        PermId::Accessibility => {
            crate::dictation::request_accessibility().await?;
        }
        PermId::Screen => {
            tauri::async_runtime::spawn_blocking(dint_capture::request_system_audio_permission)
                .await
                .map_err(CmdError::from)?;
        }
        PermId::Notifications => {
            app.notification().request_permission()?;
        }
    }
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || status_of(&handle, id)).await.map_err(CmdError::from)
}

#[tauri::command]
async fn open_permission_settings(app: AppHandle, id: String) -> CmdResult<()> {
    use tauri_plugin_opener::OpenerExt as _;
    let id = PermId::parse(&id)?;
    let url = id.settings_url().ok_or_else(|| CmdError::from("No settings page on this platform"))?;
    app.opener().open_url(url, None::<&str>).map_err(CmdError::from)
}

/// AVFoundation capture authorization (macOS); granted elsewhere.
mod av {
    use super::PermState;

    #[derive(Debug, Clone, Copy)]
    pub enum Media {
        Audio,
        Video,
    }

    #[cfg(target_os = "macos")]
    mod mac {
        use std::time::Duration;

        use block2::RcBlock;
        use objc2::msg_send;
        use objc2::runtime::{AnyClass, AnyObject, Bool};

        use super::Media;

        #[link(name = "AVFoundation", kind = "framework")]
        unsafe extern "C" {
            static AVMediaTypeAudio: &'static AnyObject;
            static AVMediaTypeVideo: &'static AnyObject;
        }

        fn media_type(m: Media) -> &'static AnyObject {
            // SAFETY: immutable NSString constants exported by AVFoundation.
            unsafe {
                match m {
                    Media::Audio => AVMediaTypeAudio,
                    Media::Video => AVMediaTypeVideo,
                }
            }
        }

        fn device_class() -> Option<&'static AnyClass> {
            AnyClass::get(c"AVCaptureDevice")
        }

        pub fn status(m: Media) -> Option<isize> {
            let cls = device_class()?;
            // SAFETY: `+authorizationStatusForMediaType:` takes an AVMediaType
            // (NSString) and returns AVAuthorizationStatus (NSInteger).
            Some(unsafe { msg_send![cls, authorizationStatusForMediaType: media_type(m)] })
        }

        /// Shows the prompt when not determined yet; waits (bounded) for the answer.
        pub fn request(m: Media) {
            let Some(cls) = device_class() else { return };
            let (tx, rx) = std::sync::mpsc::channel::<bool>();
            let block = RcBlock::new(move |granted: Bool| {
                let _ = tx.send(granted.as_bool());
            });
            // SAFETY: `+requestAccessForMediaType:completionHandler:` takes an
            // AVMediaType and a `void (^)(BOOL)` block, which AVFoundation copies.
            unsafe {
                let _: () =
                    msg_send![cls, requestAccessForMediaType: media_type(m), completionHandler: &*block];
            }
            let _ = rx.recv_timeout(Duration::from_secs(120));
        }
    }

    #[cfg(target_os = "macos")]
    pub fn status(m: Media) -> PermState {
        mac::status(m).map(super::av_state).unwrap_or(PermState::Unsupported)
    }

    #[cfg(target_os = "macos")]
    pub fn request(m: Media) {
        mac::request(m)
    }

    #[cfg(not(target_os = "macos"))]
    pub fn status(_m: Media) -> PermState {
        PermState::Granted
    }

    #[cfg(not(target_os = "macos"))]
    pub fn request(_m: Media) {}
}

// ---------- model recommendation ----------

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
pub struct RecommendedSetup {
    /// Hardware tier (`low`/`medium`/`high`).
    pub tier: dint_probe::ModelTier,
    pub ram_gb: f64,
    /// Model to install and use for dictation (streams live text).
    pub live: String,
    /// Model for the accurate pass (may equal `live`).
    pub accurate: String,
    /// Other models that cover the languages, best first.
    pub alternatives: Vec<String>,
    /// Chosen languages (normalized; empty = auto-detect).
    pub languages: Vec<String>,
}

/// Normalize the chosen languages: lower-case ISO codes, `auto` and duplicates dropped.
pub fn normalize_languages(languages: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for l in languages {
        let l = l.trim().to_ascii_lowercase();
        let l = l.split(['-', '_']).next().unwrap_or_default().to_owned();
        if !l.is_empty() && l != "auto" && !out.contains(&l) {
            out.push(l);
        }
    }
    out
}

/// Whether `model` fits the chosen languages. English-only models only fit
/// when English is the only language; with auto-detect only multilingual ones do.
fn fits(model: &CatalogModel, languages: &[String]) -> bool {
    let english_only_model = model.languages == ["en"];
    let english_only_user = languages.len() == 1 && languages[0] == "en";
    if english_only_model && !english_only_user {
        return false;
    }
    languages.iter().all(|l| model.languages.contains(&l.as_str()))
}

/// Combine the hardware recommendation with the catalog's language coverage. Pure.
pub fn recommend<'a>(
    hw: &ModelRecommendation,
    ram_gb: f64,
    catalog: &'a [CatalogModel],
    languages: &[String],
) -> RecommendedSetup {
    let languages = normalize_languages(languages);
    let find = |id: &str| catalog.iter().find(|m| m.id == id);
    let english_only = languages == ["en"];
    // Hardware order first, then the rest of the catalog.
    let mut order: Vec<&'a CatalogModel> = Vec::new();
    let mut push = |m: Option<&'a CatalogModel>| {
        if let Some(m) = m
            && !order.iter().any(|o| o.id == m.id)
        {
            order.push(m);
        }
    };
    if english_only && hw.tier == dint_probe::ModelTier::High {
        push(find("nemotron-en-streaming-0.6b-q8"));
    }
    push(find(hw.live));
    push(find(hw.accurate));
    for id in &hw.alternatives {
        push(find(id));
    }
    for m in catalog {
        push(Some(m));
    }
    let fitting: Vec<&CatalogModel> = order.iter().copied().filter(|m| fits(m, &languages)).collect();
    // Nothing covers every language: take the model covering most of them.
    let best_effort = || {
        order.iter().copied().filter(|m| m.languages != ["en"] || english_only).max_by_key(|m| {
            (languages.iter().filter(|l| m.languages.contains(&l.as_str())).count(), m.streaming)
        })
    };
    let live = fitting
        .iter()
        .copied()
        .find(|m| m.streaming)
        .or_else(|| fitting.first().copied())
        .or_else(best_effort)
        .map(|m| m.id)
        .unwrap_or(hw.live);
    let accurate = find(hw.accurate)
        .filter(|m| fits(m, &languages) && hw.accurate != hw.live)
        .map(|m| m.id)
        .unwrap_or(live);
    let alternatives =
        fitting.iter().map(|m| m.id).filter(|id| *id != live && *id != accurate).map(str::to_owned).collect();
    RecommendedSetup {
        tier: hw.tier,
        ram_gb,
        live: live.to_owned(),
        accurate: accurate.to_owned(),
        alternatives,
        languages,
    }
}

#[tauri::command]
async fn recommended_setup(languages: Vec<String>) -> CmdResult<RecommendedSetup> {
    let profile = tauri::async_runtime::spawn_blocking(dint_probe::probe).await.map_err(CmdError::from)?;
    let hw = dint_probe::recommend_models(&profile);
    Ok(recommend(&hw, profile.ram_gb, &dint_engine::catalog(), &languages))
}

#[cfg(test)]
mod tests {
    use super::*;
    use dint_probe::{Arch, OsFamily, SystemProfile};

    fn hw(os: OsFamily, arch: Arch, ram: f64) -> ModelRecommendation {
        let mut p = SystemProfile::synthetic(os, "15.0");
        p.arch = arch;
        p.ram_gb = ram;
        dint_probe::recommend_models(&p)
    }

    fn langs(l: &[&str]) -> Vec<String> {
        l.iter().map(|s| s.to_string()).collect()
    }

    fn rec(h: &ModelRecommendation, l: &[&str]) -> RecommendedSetup {
        recommend(h, 16.0, &dint_engine::catalog(), &langs(l))
    }

    #[test]
    fn dutch_on_big_mac_gets_streaming_live_and_accurate_pass() {
        let r = rec(&hw(OsFamily::Macos, Arch::Aarch64, 32.0), &["nl", "en"]);
        assert_eq!(r.live, "nemotron-3.5-streaming-0.6b-q8");
        assert_eq!(r.accurate, "parakeet-ultra-q8");
        assert!(!r.alternatives.iter().any(|a| a.contains("110m") || a.contains("-en-")));
    }

    #[test]
    fn small_machine_gets_compact_model() {
        let r = rec(&hw(OsFamily::Windows, Arch::X86_64, 6.0), &["nl"]);
        assert_eq!(r.live, "nemotron-unified-0.6b-q4");
        assert_eq!(r.accurate, r.live);
    }

    #[test]
    fn english_only_models_only_for_english_only() {
        let big = hw(OsFamily::Macos, Arch::Aarch64, 32.0);
        assert_eq!(rec(&big, &["en"]).live, "nemotron-en-streaming-0.6b-q8");
        let low = rec(&hw(OsFamily::Linux, Arch::X86_64, 4.0), &["en"]);
        assert!(low.alternatives.contains(&"parakeet-110m-q8".to_owned()));
        for l in [&["auto"][..], &[], &["en", "nl"]] {
            let r = rec(&big, l);
            let all: Vec<&str> = [r.live.as_str(), r.accurate.as_str()]
                .into_iter()
                .chain(r.alternatives.iter().map(|s| s.as_str()))
                .collect();
            assert!(
                !all.contains(&"parakeet-110m-q8") && !all.contains(&"nemotron-en-streaming-0.6b-q8"),
                "{l:?}"
            );
        }
    }

    #[test]
    fn languages_outside_european_set_pick_covering_model() {
        let r = rec(&hw(OsFamily::Linux, Arch::X86_64, 12.0), &["ja"]);
        assert_eq!(r.live, "nemotron-3.5-streaming-0.6b-q8");
        assert_eq!(r.accurate, r.live);
        // Nothing covers Maltese + Japanese: best effort still returns a multilingual model.
        let r = rec(&hw(OsFamily::Linux, Arch::X86_64, 12.0), &["mt", "ja"]);
        assert!(!r.live.is_empty() && r.live != "parakeet-110m-q8");
    }

    #[test]
    fn languages_are_normalized() {
        assert_eq!(normalize_languages(&langs(&["NL-be", "auto", "nl", " en "])), langs(&["nl", "en"]));
    }

    #[test]
    fn av_and_screen_states_map() {
        assert_eq!(av_state(0), PermState::NotDetermined);
        assert_eq!(av_state(1), PermState::Denied);
        assert_eq!(av_state(2), PermState::Denied);
        assert_eq!(av_state(3), PermState::Granted);
        assert_eq!(av_state(9), PermState::Unsupported);
        assert_eq!(screen_state(&dint_capture::SystemAudioStatus::Available), PermState::Granted);
        assert_eq!(
            screen_state(&dint_capture::SystemAudioStatus::NeedsPermission { message: String::new() }),
            PermState::NotDetermined
        );
        assert_eq!(
            screen_state(&dint_capture::SystemAudioStatus::Unsupported { message: String::new() }),
            PermState::Unsupported
        );
        use tauri::plugin::PermissionState as P;
        assert_eq!(notification_state(P::Granted), PermState::Granted);
        assert_eq!(notification_state(P::Denied), PermState::Denied);
        assert_eq!(notification_state(P::Prompt), PermState::NotDetermined);
    }

    #[test]
    fn permission_metadata() {
        assert!(PermId::parse("microphone").unwrap().required());
        assert!(PermId::parse("accessibility").unwrap().required());
        assert!(!PermId::parse("screen").unwrap().required());
        assert!(PermId::parse("bogus").is_err());
        let json = serde_json::to_value(PermissionStatus {
            id: PermId::Notifications,
            required: false,
            state: PermState::NotDetermined,
            settings_url: None,
            needs_restart: false,
        })
        .unwrap();
        assert_eq!(json["id"], "notifications");
        assert_eq!(json["state"], "not_determined");
        assert!(json.get("settingsUrl").is_some());
        if cfg!(target_os = "macos") {
            assert!(PermId::Microphone.settings_url().unwrap().ends_with("Privacy_Microphone"));
            assert!(PermId::Accessibility.needs_restart());
        }
    }

    #[test]
    fn language_codes() {
        for ok in ["en", "nl", "fil", "zh"] {
            assert!(valid_language(ok), "{ok}");
        }
        for bad in ["", "e", "EN", "nl-NL", "engl", "1a", "../x"] {
            assert!(!valid_language(bad), "{bad}");
        }
    }

    #[test]
    fn step_persistence_survives_reopen() {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("dint.db");
        {
            let store = Store::open(&db).unwrap();
            let s = read_state(&store).unwrap();
            assert_eq!((s.completed_step, s.completed, s.language), (0, false, None));
            assert_eq!(set_step(&store, 3).unwrap().completed_step, 3);
            assert_eq!(set_step(&store, 99).unwrap().completed_step, STEP_COUNT);
            set_step(&store, 2).unwrap();
            store.set_setting(LANGUAGE_KEY, "nl").unwrap();
        }
        let store = Store::open(&db).unwrap();
        let s = read_state(&store).unwrap();
        assert_eq!((s.completed_step, s.completed, s.language.as_deref()), (2, false, Some("nl")));
        let s = finish(&store).unwrap();
        assert!(s.completed);
        assert_eq!(s.completed_step, STEP_COUNT);
        let s = reset(&store).unwrap();
        assert_eq!((s.completed_step, s.completed), (0, false));
        // An explicit reset is not undone by the existing-install migration.
        migrate_existing_install(&store).unwrap();
        assert!(!read_state(&store).unwrap().completed);
    }

    #[test]
    fn fresh_install_is_not_migrated() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::open(&tmp.path().join("dint.db")).unwrap();
        migrate_existing_install(&store).unwrap();
        assert!(!read_state(&store).unwrap().completed);
    }
}
