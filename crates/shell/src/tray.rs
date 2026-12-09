//! UI-free tray menu model.
//!
//! [`build_menu`] decides which items the tray menu shows for the current
//! [`TrayState`] and [`TrayContext`]; the Tauri adapter translates the
//! resulting [`TrayMenu`] into `tauri::menu` items and routes clicks back as
//! [`TrayAction`]s. Rules from docs/plan/01-tauri-shell.md:
//! - Recording is always visible (status line + icon); nothing can hide it.
//! - "Copy last dictation" is the only clipboard action and only on click.
//! - Plugin items live in their own section, labelled with the plugin name.

use std::sync::Mutex;

use serde::{Deserialize, Serialize};

/// UI language for labels.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Locale {
    /// Dutch.
    Nl,
    /// English.
    #[default]
    En,
}

impl Locale {
    /// Picks a locale from a BCP-47-ish tag (`nl`, `nl-BE`, `en_US`); unknown → English.
    pub fn from_tag(tag: &str) -> Self {
        let lower = tag.to_ascii_lowercase();
        if lower == "nl" || lower.starts_with("nl-") || lower.starts_with("nl_") {
            Self::Nl
        } else {
            Self::En
        }
    }
}

/// Tray icon state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum TrayState {
    /// Ready.
    Idle,
    /// A dictation or meeting is recording (red icon).
    Recording,
    /// Transcribing / post-processing.
    Processing,
    /// Recording paused.
    Paused,
    /// Something went wrong; `message` is a short, user-facing reason.
    Error {
        /// Short reason shown in the status line.
        message: String,
    },
}

/// Icon variant the adapter should show (template icon on macOS).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrayIcon {
    /// Neutral icon.
    Idle,
    /// Red recording icon.
    Recording,
    /// Busy icon.
    Processing,
    /// Paused icon.
    Paused,
    /// Error badge.
    Error,
}

impl TrayState {
    /// Icon for this state.
    pub fn icon(&self) -> TrayIcon {
        match self {
            Self::Idle => TrayIcon::Idle,
            Self::Recording => TrayIcon::Recording,
            Self::Processing => TrayIcon::Processing,
            Self::Paused => TrayIcon::Paused,
            Self::Error { .. } => TrayIcon::Error,
        }
    }
}

/// A microphone in the "Microphone" submenu.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MicDevice {
    /// Device id as reported by the audio source.
    pub id: String,
    /// Display name.
    pub name: String,
    /// System default device.
    pub is_default: bool,
}

/// An item contributed by a plugin (capability `tray-action`, permission `tray-menu`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginTrayItem {
    /// Plugin id; clicks are routed only to this plugin.
    pub plugin_id: String,
    /// Plugin display name, shown as a prefix.
    pub plugin_name: String,
    /// Item id within the plugin.
    pub item_id: String,
    /// Label.
    pub label: String,
}

/// Everything besides the state that influences the menu.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TrayContext {
    /// Label language.
    pub locale: Locale,
    /// A dictation is running.
    pub dictating: bool,
    /// A meeting is running.
    pub meeting_active: bool,
    /// Meeting duration so far, in seconds (for the status line/tooltip).
    pub meeting_elapsed_secs: Option<u64>,
    /// Human-readable dictation shortcut, shown next to "Start dictation".
    pub dictate_shortcut: Option<String>,
    /// Available microphones.
    pub microphones: Vec<MicDevice>,
    /// Selected microphone id (`None` = system default).
    pub selected_microphone: Option<String>,
    /// A last dictation exists (enables "Copy last dictation").
    pub has_last_dictation: bool,
    /// Number of connected phones in hub mode (D1), if hub mode is on.
    pub hub_connected_phones: Option<u32>,
    /// Recordings queued from phones (D1).
    pub hub_queued: u32,
    /// Plugin-contributed items.
    pub plugin_items: Vec<PluginTrayItem>,
}

/// What a click on a tray item asks the app to do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum TrayAction {
    /// Start a dictation.
    StartDictation,
    /// Stop the running dictation.
    StopDictation,
    /// Start a meeting recording.
    StartMeeting,
    /// Stop the running meeting.
    StopMeeting,
    /// Pause the recording.
    Pause,
    /// Resume a paused recording.
    Resume,
    /// Select a microphone (`None` = system default).
    SelectMicrophone {
        /// Device id.
        device_id: Option<String>,
    },
    /// Copy the last dictation to the clipboard (explicit click only, A3).
    CopyLastDictation,
    /// Open the history in the main window.
    OpenHistory,
    /// Open/focus the main window.
    OpenMain,
    /// Open the settings window.
    OpenSettings,
    /// Quit through the lifecycle coordinator.
    Quit,
    /// Routed to a plugin.
    Plugin {
        /// Target plugin id.
        plugin_id: String,
        /// Item id within the plugin.
        item_id: String,
    },
}

/// One entry in the tray menu.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TrayItem {
    /// Non-clickable text line.
    Label {
        /// Stable id for the adapter.
        id: String,
        /// Text.
        text: String,
    },
    /// Clickable item.
    Action {
        /// Stable id for the adapter (also used to look the action up).
        id: String,
        /// Text.
        label: String,
        /// The action.
        action: TrayAction,
        /// Item is clickable.
        enabled: bool,
        /// Optional accelerator hint (display only).
        accelerator: Option<String>,
    },
    /// Radio/check item.
    Check {
        /// Stable id.
        id: String,
        /// Text.
        label: String,
        /// Checked.
        checked: bool,
        /// The action.
        action: TrayAction,
    },
    /// Submenu.
    Submenu {
        /// Stable id.
        id: String,
        /// Text.
        label: String,
        /// Children.
        items: Vec<TrayItem>,
    },
    /// Separator.
    Separator,
}

impl TrayItem {
    /// Item id (empty for separators).
    pub fn id(&self) -> &str {
        match self {
            Self::Label { id, .. }
            | Self::Action { id, .. }
            | Self::Check { id, .. }
            | Self::Submenu { id, .. } => id,
            Self::Separator => "",
        }
    }
}

/// The full tray model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrayMenu {
    /// Icon to show.
    pub icon: TrayIcon,
    /// Tooltip ("Dint Voice · Meeting · 12:04").
    pub tooltip: String,
    /// Menu items, top to bottom.
    pub items: Vec<TrayItem>,
}

impl TrayMenu {
    /// Finds the action for an item id (searching submenus), for click routing.
    pub fn action_for(&self, id: &str) -> Option<&TrayAction> {
        fn find<'a>(items: &'a [TrayItem], id: &str) -> Option<&'a TrayAction> {
            items.iter().find_map(|it| match it {
                TrayItem::Action { id: i, action, enabled: true, .. }
                | TrayItem::Check { id: i, action, .. }
                    if i == id =>
                {
                    Some(action)
                }
                TrayItem::Submenu { items, .. } => find(items, id),
                _ => None,
            })
        }
        find(&self.items, id)
    }

    /// Finds an item by id (searching submenus).
    pub fn item(&self, id: &str) -> Option<&TrayItem> {
        fn find<'a>(items: &'a [TrayItem], id: &str) -> Option<&'a TrayItem> {
            items.iter().find_map(|it| {
                if it.id() == id {
                    return Some(it);
                }
                match it {
                    TrayItem::Submenu { items, .. } => find(items, id),
                    _ => None,
                }
            })
        }
        find(&self.items, id)
    }
}

/// Translatable strings.
#[derive(Debug, Clone, Copy)]
enum Msg {
    Ready,
    Recording,
    Dictating,
    Processing,
    Paused,
    Error,
    Meeting,
    StartDictation,
    StopDictation,
    StartMeeting,
    StopMeeting,
    Pause,
    Resume,
    Microphone,
    SystemDefault,
    NoMicrophones,
    CopyLast,
    History,
    OpenMain,
    Settings,
    Quit,
    HubPhones,
    HubQueued,
}

fn t(locale: Locale, msg: Msg) -> &'static str {
    use Locale::{En, Nl};
    match (locale, msg) {
        (Nl, Msg::Ready) => "Klaar",
        (En, Msg::Ready) => "Ready",
        (Nl, Msg::Recording) => "Opnemen",
        (En, Msg::Recording) => "Recording",
        (Nl, Msg::Dictating) => "Dicteren",
        (En, Msg::Dictating) => "Dictating",
        (Nl, Msg::Processing) => "Transcriberen…",
        (En, Msg::Processing) => "Transcribing…",
        (Nl, Msg::Paused) => "Gepauzeerd",
        (En, Msg::Paused) => "Paused",
        (Nl, Msg::Error) => "Fout",
        (En, Msg::Error) => "Error",
        (_, Msg::Meeting) => "Meeting",
        (Nl, Msg::StartDictation) => "Dicteren starten",
        (En, Msg::StartDictation) => "Start dictation",
        (Nl, Msg::StopDictation) => "Dicteren stoppen",
        (En, Msg::StopDictation) => "Stop dictation",
        (Nl, Msg::StartMeeting) => "Meeting starten",
        (En, Msg::StartMeeting) => "Start meeting",
        (Nl, Msg::StopMeeting) => "Meeting stoppen",
        (En, Msg::StopMeeting) => "Stop meeting",
        (Nl, Msg::Pause) => "Pauzeren",
        (En, Msg::Pause) => "Pause",
        (Nl, Msg::Resume) => "Hervatten",
        (En, Msg::Resume) => "Resume",
        (Nl, Msg::Microphone) => "Microfoon",
        (En, Msg::Microphone) => "Microphone",
        (Nl, Msg::SystemDefault) => "Systeemstandaard",
        (En, Msg::SystemDefault) => "System default",
        (Nl, Msg::NoMicrophones) => "Geen microfoons gevonden",
        (En, Msg::NoMicrophones) => "No microphones found",
        (Nl, Msg::CopyLast) => "Laatste dictaat kopiëren",
        (En, Msg::CopyLast) => "Copy last dictation",
        (Nl, Msg::History) => "Historie",
        (En, Msg::History) => "History",
        (Nl, Msg::OpenMain) => "Dint Voice openen",
        (En, Msg::OpenMain) => "Open Dint Voice",
        (Nl, Msg::Settings) => "Instellingen…",
        (En, Msg::Settings) => "Settings…",
        (Nl, Msg::Quit) => "Afsluiten",
        (En, Msg::Quit) => "Quit",
        (Nl, Msg::HubPhones) => "telefoon(s) verbonden",
        (En, Msg::HubPhones) => "phone(s) connected",
        (Nl, Msg::HubQueued) => "opname(s) in de wachtrij",
        (En, Msg::HubQueued) => "recording(s) queued",
    }
}

/// Formats seconds as `m:ss` or `h:mm:ss`.
pub fn format_duration(secs: u64) -> String {
    let (h, m, s) = (secs / 3600, (secs / 60) % 60, secs % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

fn status_text(state: &TrayState, ctx: &TrayContext) -> String {
    let l = ctx.locale;
    let meeting = || match ctx.meeting_elapsed_secs {
        Some(s) => format!("{} · {}", t(l, Msg::Meeting), format_duration(s)),
        None => t(l, Msg::Meeting).to_string(),
    };
    match state {
        TrayState::Idle => t(l, Msg::Ready).to_string(),
        TrayState::Recording if ctx.meeting_active => format!("● {}", meeting()),
        TrayState::Recording if ctx.dictating => format!("● {}", t(l, Msg::Dictating)),
        TrayState::Recording => format!("● {}", t(l, Msg::Recording)),
        TrayState::Processing => t(l, Msg::Processing).to_string(),
        TrayState::Paused if ctx.meeting_active => {
            format!("{} · {}", meeting(), t(l, Msg::Paused))
        }
        TrayState::Paused => t(l, Msg::Paused).to_string(),
        TrayState::Error { message } => format!("{}: {message}", t(l, Msg::Error)),
    }
}

fn action(id: &str, label: impl Into<String>, action: TrayAction, enabled: bool) -> TrayItem {
    TrayItem::Action { id: id.into(), label: label.into(), action, enabled, accelerator: None }
}

/// Builds the tray menu for `state` and `ctx`.
pub fn build_menu(state: &TrayState, ctx: &TrayContext) -> TrayMenu {
    let l = ctx.locale;
    let mut items = Vec::new();
    let status = status_text(state, ctx);
    items.push(TrayItem::Label { id: "status".into(), text: status.clone() });
    if let Some(phones) = ctx.hub_connected_phones {
        let mut text = format!("Hub: {phones} {}", t(l, Msg::HubPhones));
        if ctx.hub_queued > 0 {
            text.push_str(&format!(" · {} {}", ctx.hub_queued, t(l, Msg::HubQueued)));
        }
        items.push(TrayItem::Label { id: "hub".into(), text });
    }
    items.push(TrayItem::Separator);

    let processing = matches!(state, TrayState::Processing);

    // Dictation: stop while dictating; start disabled during a meeting or processing.
    if ctx.dictating {
        items.push(action("dictation", t(l, Msg::StopDictation), TrayAction::StopDictation, true));
    } else {
        items.push(TrayItem::Action {
            id: "dictation".into(),
            label: t(l, Msg::StartDictation).into(),
            action: TrayAction::StartDictation,
            enabled: !ctx.meeting_active && !processing,
            accelerator: ctx.dictate_shortcut.clone(),
        });
    }

    if ctx.meeting_active {
        items.push(action("meeting", t(l, Msg::StopMeeting), TrayAction::StopMeeting, true));
    } else {
        items.push(action("meeting", t(l, Msg::StartMeeting), TrayAction::StartMeeting, !ctx.dictating));
    }

    match state {
        TrayState::Paused => items.push(action("pause", t(l, Msg::Resume), TrayAction::Resume, true)),
        _ => items.push(action(
            "pause",
            t(l, Msg::Pause),
            TrayAction::Pause,
            matches!(state, TrayState::Recording),
        )),
    }

    items.push(mic_submenu(ctx));
    items.push(TrayItem::Separator);
    items.push(action(
        "copy_last",
        t(l, Msg::CopyLast),
        TrayAction::CopyLastDictation,
        ctx.has_last_dictation,
    ));
    items.push(action("history", t(l, Msg::History), TrayAction::OpenHistory, true));
    items.push(action("open_main", t(l, Msg::OpenMain), TrayAction::OpenMain, true));
    items.push(action("settings", t(l, Msg::Settings), TrayAction::OpenSettings, true));

    if !ctx.plugin_items.is_empty() {
        items.push(TrayItem::Separator);
        for p in &ctx.plugin_items {
            items.push(action(
                &format!("plugin:{}:{}", p.plugin_id, p.item_id),
                format!("{} · {}", p.plugin_name, p.label),
                TrayAction::Plugin { plugin_id: p.plugin_id.clone(), item_id: p.item_id.clone() },
                true,
            ));
        }
    }

    items.push(TrayItem::Separator);
    items.push(action("quit", t(l, Msg::Quit), TrayAction::Quit, true));

    TrayMenu { icon: state.icon(), tooltip: format!("Dint Voice · {status}"), items }
}

fn mic_submenu(ctx: &TrayContext) -> TrayItem {
    let l = ctx.locale;
    let mut items = vec![TrayItem::Check {
        id: "mic:default".into(),
        label: t(l, Msg::SystemDefault).into(),
        checked: ctx.selected_microphone.is_none(),
        action: TrayAction::SelectMicrophone { device_id: None },
    }];
    if ctx.microphones.is_empty() {
        items.push(TrayItem::Label { id: "mic:none".into(), text: t(l, Msg::NoMicrophones).into() });
    } else {
        items.push(TrayItem::Separator);
        for d in &ctx.microphones {
            items.push(TrayItem::Check {
                id: format!("mic:{}", d.id),
                label: d.name.clone(),
                checked: ctx.selected_microphone.as_deref() == Some(d.id.as_str()),
                action: TrayAction::SelectMicrophone { device_id: Some(d.id.clone()) },
            });
        }
    }
    TrayItem::Submenu { id: "microphone".into(), label: t(l, Msg::Microphone).into(), items }
}

/// Drives the platform tray. Implemented by the desktop adapter.
pub trait TrayHost: Send + Sync {
    /// Replaces the whole menu (icon, tooltip, items).
    fn set_menu(&self, menu: &TrayMenu) -> crate::Result<()>;
}

/// [`TrayHost`] for tests: keeps the last menu.
#[derive(Debug, Default)]
pub struct FakeTrayHost {
    menu: Mutex<Option<TrayMenu>>,
}

impl FakeTrayHost {
    /// Last menu set.
    pub fn menu(&self) -> Option<TrayMenu> {
        self.menu.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

impl TrayHost for FakeTrayHost {
    fn set_menu(&self, menu: &TrayMenu) -> crate::Result<()> {
        *self.menu.lock().unwrap_or_else(|e| e.into_inner()) = Some(menu.clone());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> TrayContext {
        TrayContext {
            microphones: vec![
                MicDevice { id: "builtin".into(), name: "MacBook Microphone".into(), is_default: true },
                MicDevice { id: "usb".into(), name: "USB Mic".into(), is_default: false },
            ],
            ..Default::default()
        }
    }

    fn enabled(menu: &TrayMenu, id: &str) -> bool {
        matches!(menu.item(id), Some(TrayItem::Action { enabled: true, .. }))
    }

    fn label(menu: &TrayMenu, id: &str) -> String {
        match menu.item(id).unwrap() {
            TrayItem::Action { label, .. } | TrayItem::Check { label, .. } => label.clone(),
            TrayItem::Label { text, .. } => text.clone(),
            TrayItem::Submenu { label, .. } => label.clone(),
            TrayItem::Separator => String::new(),
        }
    }

    #[test]
    fn idle_menu() {
        let mut c = ctx();
        c.dictate_shortcut = Some("⌥ Right".into());
        let m = build_menu(&TrayState::Idle, &c);
        assert_eq!(m.icon, TrayIcon::Idle);
        assert_eq!(label(&m, "status"), "Ready");
        assert_eq!(m.action_for("dictation"), Some(&TrayAction::StartDictation));
        assert_eq!(m.action_for("meeting"), Some(&TrayAction::StartMeeting));
        assert!(!enabled(&m, "pause"));
        assert!(!enabled(&m, "copy_last"));
        assert_eq!(m.action_for("copy_last"), None, "disabled items are not routed");
        assert_eq!(m.action_for("quit"), Some(&TrayAction::Quit));
        assert_eq!(m.action_for("open_main"), Some(&TrayAction::OpenMain));
        assert_eq!(m.action_for("settings"), Some(&TrayAction::OpenSettings));
        match m.item("dictation").unwrap() {
            TrayItem::Action { accelerator, .. } => {
                assert_eq!(accelerator.as_deref(), Some("⌥ Right"))
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(m.items.last().unwrap().id(), "quit");
    }

    #[test]
    fn dictating_menu() {
        let mut c = ctx();
        c.dictating = true;
        let m = build_menu(&TrayState::Recording, &c);
        assert_eq!(m.icon, TrayIcon::Recording);
        assert_eq!(label(&m, "status"), "● Dictating");
        assert_eq!(m.action_for("dictation"), Some(&TrayAction::StopDictation));
        assert!(!enabled(&m, "meeting"), "no meeting during dictation");
        assert_eq!(m.action_for("pause"), Some(&TrayAction::Pause));
    }

    #[test]
    fn meeting_menu_dutch_with_timer() {
        let mut c = ctx();
        c.locale = Locale::Nl;
        c.meeting_active = true;
        c.meeting_elapsed_secs = Some(724);
        let m = build_menu(&TrayState::Recording, &c);
        assert_eq!(label(&m, "status"), "● Meeting · 12:04");
        assert_eq!(m.tooltip, "Dint Voice · ● Meeting · 12:04");
        assert_eq!(m.action_for("meeting"), Some(&TrayAction::StopMeeting));
        assert_eq!(label(&m, "meeting"), "Meeting stoppen");
        assert!(!enabled(&m, "dictation"));
        assert_eq!(label(&m, "quit"), "Afsluiten");
    }

    #[test]
    fn paused_offers_resume() {
        let mut c = ctx();
        c.meeting_active = true;
        let m = build_menu(&TrayState::Paused, &c);
        assert_eq!(m.icon, TrayIcon::Paused);
        assert_eq!(m.action_for("pause"), Some(&TrayAction::Resume));
        assert_eq!(label(&m, "status"), "Meeting · Paused");
    }

    #[test]
    fn processing_and_error() {
        let m = build_menu(&TrayState::Processing, &ctx());
        assert_eq!(m.icon, TrayIcon::Processing);
        assert!(!enabled(&m, "dictation"));
        let m = build_menu(
            &TrayState::Error { message: "Geen microfoon".into() },
            &TrayContext { locale: Locale::Nl, ..ctx() },
        );
        assert_eq!(m.icon, TrayIcon::Error);
        assert_eq!(label(&m, "status"), "Fout: Geen microfoon");
    }

    #[test]
    fn microphone_submenu() {
        let mut c = ctx();
        c.selected_microphone = Some("usb".into());
        let m = build_menu(&TrayState::Idle, &c);
        match m.item("mic:usb").unwrap() {
            TrayItem::Check { checked, .. } => assert!(*checked),
            other => panic!("{other:?}"),
        }
        match m.item("mic:default").unwrap() {
            TrayItem::Check { checked, .. } => assert!(!*checked),
            other => panic!("{other:?}"),
        }
        assert_eq!(
            m.action_for("mic:builtin"),
            Some(&TrayAction::SelectMicrophone { device_id: Some("builtin".into()) })
        );

        let m = build_menu(&TrayState::Idle, &TrayContext::default());
        assert!(m.item("mic:none").is_some());
        match m.item("mic:default").unwrap() {
            TrayItem::Check { checked, .. } => assert!(*checked),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn hub_status_line_and_plugins() {
        let mut c = ctx();
        c.hub_connected_phones = Some(1);
        c.hub_queued = 2;
        c.has_last_dictation = true;
        c.plugin_items.push(PluginTrayItem {
            plugin_id: "com.example.p".into(),
            plugin_name: "Example".into(),
            item_id: "sync".into(),
            label: "Sync now".into(),
        });
        let m = build_menu(&TrayState::Idle, &c);
        assert_eq!(label(&m, "hub"), "Hub: 1 phone(s) connected · 2 recording(s) queued");
        assert!(enabled(&m, "copy_last"));
        assert_eq!(label(&m, "plugin:com.example.p:sync"), "Example · Sync now");
        assert_eq!(
            m.action_for("plugin:com.example.p:sync"),
            Some(&TrayAction::Plugin { plugin_id: "com.example.p".into(), item_id: "sync".into() })
        );
    }

    #[test]
    fn locale_from_tag_and_durations() {
        assert_eq!(Locale::from_tag("nl-BE"), Locale::Nl);
        assert_eq!(Locale::from_tag("NL"), Locale::Nl);
        assert_eq!(Locale::from_tag("en_US"), Locale::En);
        assert_eq!(Locale::from_tag("fr"), Locale::En);
        assert_eq!(format_duration(5), "0:05");
        assert_eq!(format_duration(3725), "1:02:05");
    }

    #[test]
    fn serde_shape_for_frontend() {
        let m = build_menu(&TrayState::Idle, &ctx());
        let v = serde_json::to_value(&m).unwrap();
        assert_eq!(v["icon"], "idle");
        assert_eq!(v["items"][0]["kind"], "label");
        let a = serde_json::to_value(TrayAction::SelectMicrophone { device_id: Some("x".into()) }).unwrap();
        assert_eq!(a["action"], "select_microphone");
        let back: TrayMenu = serde_json::from_value(v).unwrap();
        assert_eq!(back, m);
    }

    #[test]
    fn fake_host() {
        let h = FakeTrayHost::default();
        let m = build_menu(&TrayState::Idle, &ctx());
        h.set_menu(&m).unwrap();
        assert_eq!(h.menu(), Some(m));
    }
}
