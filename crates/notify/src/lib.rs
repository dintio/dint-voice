//! dint-notify: notification policy, localized messages, in-app history.
//!
//! The app builds a [`Notification`] (usually via [`Notification::localized`]),
//! hands it to a [`Notifier`], which runs it through the [`NotificationPolicy`]
//! (per-kind switches, transcript-text redaction, dedupe, rate limits, quiet
//! hours / Do Not Disturb), records it in an in-app history ring buffer and, if
//! allowed, forwards it to a [`NotifySink`]. The Tauri app implements the sink
//! with `tauri-plugin-notification`; tests use [`MemorySink`].
//!
//! Rule: **never transcript or summary text in a notification** unless the user
//! enabled `notifications.show_text`. Text-bearing notifications are marked
//! [`Privacy::ContainsText`]; the policy replaces their body with metadata.

mod messages;
mod notifier;
mod policy;

use std::fmt;

use serde::{Deserialize, Serialize};

pub use messages::Lang;
pub use notifier::{HistoryEntry, MemorySink, Notifier, NotifyError, NotifySink, Outcome};
pub use policy::{Decision, DropReason, NotificationPolicy, NotificationSettings, QuietHours, QuietState};

/// Maximum body length when text is shown (opt-in) and for plugin notifications.
pub const MAX_TEXT_CHARS: usize = 120;

/// Stable notification id (per process), used to withdraw notifications.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct NotificationId(pub u64);

/// Fixed notification kinds, each with its own switch in Settings → Notifications.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum NotificationKind {
    /// `meeting = false` for dictation (off by default; the overlay already shows it).
    RecordingStarted {
        meeting: bool,
    },
    RecordingStopped {
        meeting: bool,
    },
    /// Transcript or summary ready. `title` is the meeting title (metadata).
    TranscriptReady {
        title: Option<String>,
        minutes: u32,
    },
    /// Autocorrection applied (with an Undo action).
    Corrected {
        count: u32,
    },
    ConsentReminder,
    /// A call app was detected ("Record?").
    CallDetected {
        app: String,
    },
    /// Phone recordings synced.
    SyncDone {
        count: u32,
    },
    /// Stable error code, e.g. `E_MIC_DENIED`.
    Error {
        code: String,
    },
    UpdateAvailable {
        version: String,
    },
}

impl NotificationKind {
    /// Settings key (`notifications.<key>.enabled`), without payload.
    pub fn key(&self) -> &'static str {
        match self {
            Self::RecordingStarted { .. } => "recording_started",
            Self::RecordingStopped { .. } => "recording_stopped",
            Self::TranscriptReady { .. } => "transcript_ready",
            Self::Corrected { .. } => "corrected",
            Self::ConsentReminder => "consent_reminder",
            Self::CallDetected { .. } => "call_detected",
            Self::SyncDone { .. } => "sync_done",
            Self::Error { .. } => "error",
            Self::UpdateAvailable { .. } => "update_available",
        }
    }

    /// All settings keys, in display order.
    pub const KEYS: [&'static str; 9] = [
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
}

/// Whether the body may contain user text (transcript, summary, dictation).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Privacy {
    /// Only metadata (counts, durations, titles, codes). Always safe to show.
    #[default]
    Metadata,
    /// Body contains user text; shown only with `notifications.show_text`.
    ContainsText,
}

/// Who sent the notification.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    #[default]
    Host,
    /// A plugin with the `notify` permission (title gets the plugin name as prefix).
    Plugin { id: String, name: String },
}

/// A clickable action. Clicks come back to the app as the action `id`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct NotificationAction {
    /// Stable id handled by the app, e.g. `correction.undo`.
    pub id: String,
    pub label: String,
}

impl NotificationAction {
    pub fn new(id: impl Into<String>, label: impl Into<String>) -> Self {
        Self { id: id.into(), label: label.into() }
    }
}

/// One notification.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notification {
    pub kind: NotificationKind,
    pub title: String,
    /// Metadata body (counts, durations, titles). Safe unless `privacy` is
    /// `ContainsText` and `text` is `None` (then the body itself is user text,
    /// e.g. from a plugin).
    pub body: String,
    /// Optional user text (transcript excerpt). Merged into the body only with
    /// `notifications.show_text`; removed by the policy otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    pub actions: Vec<NotificationAction>,
    pub privacy: Privacy,
    #[serde(default)]
    pub source: Source,
}

impl Notification {
    /// Metadata-only notification with custom title and body.
    pub fn new(kind: NotificationKind, title: impl Into<String>, body: impl Into<String>) -> Self {
        Self {
            kind,
            title: title.into(),
            body: body.into(),
            text: None,
            actions: Vec::new(),
            privacy: Privacy::Metadata,
            source: Source::Host,
        }
    }

    /// Standard localized title, body and actions for `kind`.
    pub fn localized(kind: NotificationKind, lang: Lang) -> Self {
        let (title, body) = messages::text(&kind, lang);
        let actions = messages::actions(&kind, lang);
        Self { actions, ..Self::new(kind, title, body) }
    }

    /// Attaches user text (e.g. a transcript excerpt, cut to [`MAX_TEXT_CHARS`])
    /// and marks the notification [`Privacy::ContainsText`]. The policy drops it
    /// unless the user opted in to `notifications.show_text`.
    pub fn with_text(mut self, text: &str) -> Self {
        self.text = Some(truncate_chars(text.trim(), MAX_TEXT_CHARS));
        self.privacy = Privacy::ContainsText;
        self
    }

    /// True when the body itself (not just `text`) is user text.
    pub fn body_is_text(&self) -> bool {
        self.privacy == Privacy::ContainsText && self.text.is_none()
    }

    pub fn with_action(mut self, action: NotificationAction) -> Self {
        self.actions.push(action);
        self
    }

    /// Plugin notification (`host.notify`). Body is treated as possibly
    /// containing text; actions are not allowed in v1.
    pub fn from_plugin(
        plugin_id: impl Into<String>,
        plugin_name: impl Into<String>,
        kind: NotificationKind,
        title: impl Into<String>,
        body: impl Into<String>,
    ) -> Self {
        Self {
            kind,
            title: title.into(),
            body: body.into(),
            text: None,
            actions: Vec::new(),
            privacy: Privacy::ContainsText,
            source: Source::Plugin { id: plugin_id.into(), name: plugin_name.into() },
        }
    }
}

/// Debug never prints a text-bearing body (logs must not contain transcripts).
impl fmt::Debug for Notification {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut d = f.debug_struct("Notification");
        d.field("kind", &self.kind).field("title", &self.title);
        if self.body_is_text() {
            d.field("body", &format_args!("‹redacted len={}›", self.body.len()));
        } else {
            d.field("body", &self.body);
        }
        if let Some(t) = &self.text {
            d.field("text", &format_args!("‹redacted len={}›", t.len()));
        }
        d.field("actions", &self.actions)
            .field("privacy", &self.privacy)
            .field("source", &self.source)
            .finish()
    }
}

pub(crate) fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const CANARY: &str = "KANARIE-7f3a";

    #[test]
    fn debug_hides_text_body() {
        let n =
            Notification::localized(NotificationKind::TranscriptReady { title: None, minutes: 3 }, Lang::En)
                .with_text(CANARY);
        assert!(n.text.as_deref().unwrap().contains(CANARY));
        assert!(!format!("{n:?}").contains(CANARY));
        let plugin =
            Notification::from_plugin("p", "P", NotificationKind::SyncDone { count: 1 }, "t", CANARY);
        assert!(!format!("{plugin:?}").contains(CANARY));
    }

    #[test]
    fn truncation_is_char_based() {
        assert_eq!(truncate_chars("abc", 5), "abc");
        assert_eq!(truncate_chars("ééééé", 3), "éé…");
    }

    #[test]
    fn keys_are_complete_and_unique() {
        let mut keys = NotificationKind::KEYS.to_vec();
        keys.sort();
        keys.dedup();
        assert_eq!(keys.len(), 9);
    }
}
