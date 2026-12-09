//! Notification policy: per-kind switches, redaction, dedupe, rate limits, quiet hours.
//!
//! Pure and clock-injected: [`NotificationPolicy::evaluate`] takes the current
//! `Instant`, local minute of day and OS quiet state, so it is fully testable.

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::{MAX_TEXT_CHARS, Notification, NotificationKind, Privacy, Source, truncate_chars};

/// OS "Do Not Disturb" / Focus state as reported by the platform sink.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuietState {
    /// Banners are shown normally.
    Normal,
    /// DND / Focus Assist / presentation mode / `Inhibited`.
    Quiet,
    /// Not known (e.g. macOS without Focus permission): treated as `Normal`.
    #[default]
    Unknown,
}

/// Daily quiet hours in local time, minutes since midnight. May wrap midnight
/// (`start = 22:00`, `end = 07:00`). `start == end` means never.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuietHours {
    pub start_minute: u16,
    pub end_minute: u16,
}

impl QuietHours {
    pub fn new(start: (u8, u8), end: (u8, u8)) -> Self {
        Self {
            start_minute: start.0 as u16 * 60 + start.1 as u16,
            end_minute: end.0 as u16 * 60 + end.1 as u16,
        }
    }

    pub fn contains(&self, minute_of_day: u16) -> bool {
        let (s, e, m) = (self.start_minute, self.end_minute, minute_of_day % 1440);
        match s.cmp(&e) {
            std::cmp::Ordering::Equal => false,
            std::cmp::Ordering::Less => m >= s && m < e,
            std::cmp::Ordering::Greater => m >= s || m < e,
        }
    }
}

/// User settings (`notifications.*`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NotificationSettings {
    /// `notifications.<kind>.enabled`, keyed by [`NotificationKind::key`]. Missing = enabled.
    pub enabled: HashMap<String, bool>,
    /// Start/stop banners for *dictation* (default off: the overlay shows it).
    /// Meeting start/stop follow `recording_started` / `recording_stopped`.
    pub dictation_banners: bool,
    /// `notifications.show_text` (default false): host notifications may include text.
    pub show_text: bool,
    /// `notifications.respect_quiet` (default true).
    pub respect_quiet: bool,
    /// Optional daily quiet hours.
    pub quiet_hours: Option<QuietHours>,
    /// Identical notifications within this window are dropped.
    pub dedupe_window: Duration,
    /// Host banners per `rate_window`; more go to the in-app list only.
    pub max_banners_per_window: usize,
    pub rate_window: Duration,
    /// Plugin notifications per minute per plugin; more are dropped.
    pub max_plugin_per_minute: usize,
}

impl Default for NotificationSettings {
    fn default() -> Self {
        Self {
            enabled: HashMap::new(),
            dictation_banners: false,
            show_text: false,
            respect_quiet: true,
            quiet_hours: None,
            dedupe_window: Duration::from_secs(10),
            max_banners_per_window: 5,
            rate_window: Duration::from_secs(60),
            max_plugin_per_minute: 3,
        }
    }
}

impl NotificationSettings {
    pub fn set_enabled(&mut self, key: &str, on: bool) {
        self.enabled.insert(key.to_string(), on);
    }

    pub fn is_enabled(&self, kind: &NotificationKind) -> bool {
        match kind {
            NotificationKind::RecordingStarted { meeting: false }
            | NotificationKind::RecordingStopped { meeting: false } => {
                self.dictation_banners && self.enabled.get(kind.key()).copied().unwrap_or(true)
            }
            _ => self.enabled.get(kind.key()).copied().unwrap_or(true),
        }
    }
}

/// Why a notification was not shown as a banner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DropReason {
    Disabled,
    Duplicate,
    RateLimited,
    PluginRateLimited,
    Quiet,
    QuietHours,
    SinkFailed,
}

/// Policy outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// Show as OS banner (and record in history). Already sanitised.
    Show(Notification),
    /// Record in the in-app list only.
    HistoryOnly(Notification, DropReason),
    /// Discard (logged by the notifier).
    Drop(DropReason),
}

/// Stateful policy (dedupe and rate-limit windows).
#[derive(Debug, Default)]
pub struct NotificationPolicy {
    settings: NotificationSettings,
    recent: VecDeque<(Instant, u64)>,
    banners: VecDeque<Instant>,
    plugin_sent: HashMap<String, VecDeque<Instant>>,
}

impl NotificationPolicy {
    pub fn new(settings: NotificationSettings) -> Self {
        Self { settings, ..Self::default() }
    }

    pub fn settings(&self) -> &NotificationSettings {
        &self.settings
    }

    pub fn set_settings(&mut self, settings: NotificationSettings) {
        self.settings = settings;
    }

    /// Redacts, prefixes and trims a notification according to the settings.
    /// Text-bearing host bodies are replaced by their metadata-only body unless
    /// `show_text` is on; plugin bodies are cut to [`MAX_TEXT_CHARS`].
    pub fn sanitize(&self, mut n: Notification) -> Notification {
        match &n.source {
            Source::Host => {
                if n.privacy == Privacy::ContainsText {
                    if self.settings.show_text {
                        let text = match n.text.take() {
                            Some(t) => t,
                            None => std::mem::take(&mut n.body),
                        };
                        let text = truncate_chars(&text, MAX_TEXT_CHARS);
                        n.body = if n.body.is_empty() { text } else { format!("{}\n{text}", n.body) };
                    } else {
                        if n.text.take().is_none() {
                            // The whole body is user text.
                            n.body.clear();
                        }
                        n.privacy = Privacy::Metadata;
                    }
                }
            }
            Source::Plugin { name, .. } => {
                if !n.title.starts_with(&format!("{name}: ")) {
                    n.title = format!("{name}: {}", n.title);
                }
                n.title = truncate_chars(&n.title, 80);
                // Plugins send one body; an attached `text` is folded in and cut.
                if let Some(t) = n.text.take() {
                    n.body = if n.body.is_empty() { t } else { format!("{}\n{t}", n.body) };
                }
                n.body = truncate_chars(&n.body, MAX_TEXT_CHARS);
                n.actions.clear();
            }
        }
        n
    }

    /// Decides what happens with `n`. `local_minute` is minutes since local midnight.
    pub fn evaluate(
        &mut self,
        n: Notification,
        now: Instant,
        local_minute: u16,
        quiet: QuietState,
    ) -> Decision {
        if !self.settings.is_enabled(&n.kind) {
            return Decision::Drop(DropReason::Disabled);
        }

        // Per-plugin limit: excess is dropped (and logged by the caller).
        if let Source::Plugin { id, .. } = &n.source {
            let max = self.settings.max_plugin_per_minute;
            let window = self.plugin_sent.entry(id.clone()).or_default();
            prune(window, now, Duration::from_secs(60));
            if window.len() >= max {
                return Decision::Drop(DropReason::PluginRateLimited);
            }
            window.push_back(now);
        }

        let n = self.sanitize(n);

        // Dedupe on the sanitised content.
        let fp = fingerprint(&n);
        let dedupe = self.settings.dedupe_window;
        while self.recent.front().is_some_and(|(t, _)| now.saturating_duration_since(*t) >= dedupe) {
            self.recent.pop_front();
        }
        if self.recent.iter().any(|(_, f)| *f == fp) {
            return Decision::Drop(DropReason::Duplicate);
        }
        self.recent.push_back((now, fp));

        if self.settings.respect_quiet {
            if quiet == QuietState::Quiet {
                return Decision::HistoryOnly(n, DropReason::Quiet);
            }
            if self.settings.quiet_hours.is_some_and(|q| q.contains(local_minute)) {
                return Decision::HistoryOnly(n, DropReason::QuietHours);
            }
        }

        prune(&mut self.banners, now, self.settings.rate_window);
        if self.banners.len() >= self.settings.max_banners_per_window {
            return Decision::HistoryOnly(n, DropReason::RateLimited);
        }
        self.banners.push_back(now);
        Decision::Show(n)
    }
}

fn prune(q: &mut VecDeque<Instant>, now: Instant, window: Duration) {
    while q.front().is_some_and(|t| now.saturating_duration_since(*t) >= window) {
        q.pop_front();
    }
}

fn fingerprint(n: &Notification) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    n.kind.hash(&mut h);
    n.title.hash(&mut h);
    n.body.hash(&mut h);
    n.source.hash(&mut h);
    h.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Lang, NotificationKind as K};

    const CANARY: &str = "KANARIE-7f3a";

    fn eval(p: &mut NotificationPolicy, n: Notification, t: Instant) -> Decision {
        p.evaluate(n, t, 12 * 60, QuietState::Normal)
    }

    fn all_kinds() -> Vec<K> {
        vec![
            K::RecordingStarted { meeting: true },
            K::RecordingStarted { meeting: false },
            K::RecordingStopped { meeting: true },
            K::RecordingStopped { meeting: false },
            K::TranscriptReady { title: Some("Weekstart".into()), minutes: 42 },
            K::Corrected { count: 3 },
            K::ConsentReminder,
            K::CallDetected { app: "Teams".into() },
            K::SyncDone { count: 2 },
            K::Error { code: "E_MIC_DENIED".into() },
            K::UpdateAvailable { version: "1.0.1".into() },
        ]
    }

    #[test]
    fn canary_never_in_body_by_default() {
        let mut settings = NotificationSettings { dictation_banners: true, ..Default::default() };
        settings.dedupe_window = Duration::ZERO;
        settings.max_banners_per_window = usize::MAX;
        let mut p = NotificationPolicy::new(settings);
        let t = Instant::now();
        for lang in [Lang::Nl, Lang::En] {
            for kind in all_kinds() {
                let n = Notification::localized(kind, lang).with_text(&format!("dit is {CANARY} tekst"));
                match eval(&mut p, n, t) {
                    Decision::Show(n) | Decision::HistoryOnly(n, _) => {
                        assert!(!n.body.contains(CANARY), "{n:?}");
                        assert!(!n.title.contains(CANARY));
                        assert_eq!(n.privacy, Privacy::Metadata);
                        let json = serde_json::to_string(&n).unwrap();
                        assert!(!json.contains(CANARY));
                    }
                    Decision::Drop(r) => panic!("unexpected drop {r:?}"),
                }
            }
        }
        // Body without metadata part becomes empty, not the text.
        let bare = Notification::new(K::Error { code: "E_X".into() }, "t", "").with_text(CANARY);
        let Decision::Show(n) = eval(&mut p, bare, t) else { panic!() };
        assert_eq!(n.body, "");
        // A host notification whose body is text is cleared.
        let mut raw = Notification::new(K::Error { code: "E_Y".into() }, "t", CANARY);
        raw.privacy = Privacy::ContainsText;
        let Decision::Show(n) = eval(&mut p, raw, t) else { panic!() };
        assert!(!n.body.contains(CANARY));
    }

    #[test]
    fn show_text_opt_in_includes_truncated_text() {
        let mut p = NotificationPolicy::new(NotificationSettings { show_text: true, ..Default::default() });
        let long = "x".repeat(500);
        let n = Notification::localized(K::TranscriptReady { title: None, minutes: 1 }, Lang::En)
            .with_text(&format!("{CANARY} {long}"));
        let Decision::Show(n) = eval(&mut p, n, Instant::now()) else { panic!() };
        assert!(n.body.contains(CANARY));
        assert!(n.body.chars().count() < 200);
    }

    #[test]
    fn per_kind_switches_and_dictation_default_off() {
        let mut p = NotificationPolicy::new(NotificationSettings::default());
        let t = Instant::now();
        assert_eq!(
            eval(&mut p, Notification::localized(K::RecordingStarted { meeting: false }, Lang::En), t),
            Decision::Drop(DropReason::Disabled)
        );
        assert!(matches!(
            eval(&mut p, Notification::localized(K::RecordingStarted { meeting: true }, Lang::En), t),
            Decision::Show(_)
        ));
        let mut s = NotificationSettings::default();
        s.set_enabled("sync_done", false);
        p.set_settings(s);
        assert_eq!(
            eval(&mut p, Notification::localized(K::SyncDone { count: 1 }, Lang::En), t),
            Decision::Drop(DropReason::Disabled)
        );
    }

    #[test]
    fn dedupes_identical_within_window() {
        let mut p = NotificationPolicy::new(NotificationSettings::default());
        let t = Instant::now();
        let n = || Notification::localized(K::Error { code: "E_MIC_DENIED".into() }, Lang::En);
        assert!(matches!(eval(&mut p, n(), t), Decision::Show(_)));
        assert_eq!(eval(&mut p, n(), t + Duration::from_secs(5)), Decision::Drop(DropReason::Duplicate));
        assert!(matches!(eval(&mut p, n(), t + Duration::from_secs(16)), Decision::Show(_)));
        // Different payload is not a duplicate.
        let other = Notification::localized(K::Error { code: "E_OTHER".into() }, Lang::En);
        assert!(matches!(eval(&mut p, other, t + Duration::from_secs(17)), Decision::Show(_)));
    }

    #[test]
    fn host_rate_limit_moves_excess_to_history() {
        let mut p = NotificationPolicy::new(NotificationSettings::default());
        let t = Instant::now();
        for i in 0..5 {
            let n = Notification::localized(K::Corrected { count: i + 1 }, Lang::En);
            assert!(matches!(eval(&mut p, n, t), Decision::Show(_)), "{i}");
        }
        let n = Notification::localized(K::Corrected { count: 99 }, Lang::En);
        assert!(matches!(eval(&mut p, n, t), Decision::HistoryOnly(_, DropReason::RateLimited)));
        let n = Notification::localized(K::Corrected { count: 100 }, Lang::En);
        assert!(matches!(eval(&mut p, n, t + Duration::from_secs(61)), Decision::Show(_)));
    }

    #[test]
    fn plugin_limit_three_per_minute_prefix_and_no_actions() {
        let mut p = NotificationPolicy::new(NotificationSettings::default());
        let t = Instant::now();
        let mk = |i: u32| {
            Notification::from_plugin(
                "io.x.p",
                "Pluggy",
                K::SyncDone { count: i },
                format!("hi {i}"),
                "x".repeat(300),
            )
            .with_action(crate::NotificationAction::new("a", "b"))
        };
        for i in 0..3 {
            let Decision::Show(n) = eval(&mut p, mk(i), t) else { panic!("{i}") };
            assert!(n.title.starts_with("Pluggy: "));
            assert!(n.actions.is_empty());
            assert_eq!(n.body.chars().count(), MAX_TEXT_CHARS);
        }
        assert_eq!(eval(&mut p, mk(3), t), Decision::Drop(DropReason::PluginRateLimited));
        // Another plugin has its own budget.
        let other = Notification::from_plugin("io.y", "Y", K::SyncDone { count: 1 }, "t", "b");
        assert!(matches!(eval(&mut p, other, t), Decision::Show(_)));
        assert!(matches!(eval(&mut p, mk(4), t + Duration::from_secs(60)), Decision::Show(_)));
    }

    #[test]
    fn quiet_state_and_hours() {
        let mut p = NotificationPolicy::new(NotificationSettings {
            quiet_hours: Some(QuietHours::new((22, 0), (7, 0))),
            ..Default::default()
        });
        let t = Instant::now();
        let n = || Notification::localized(K::SyncDone { count: 1 }, Lang::Nl);
        assert!(matches!(
            p.evaluate(n(), t, 12 * 60, QuietState::Quiet),
            Decision::HistoryOnly(_, DropReason::Quiet)
        ));
        let n2 = Notification::localized(K::SyncDone { count: 2 }, Lang::Nl);
        assert!(matches!(
            p.evaluate(n2, t, 23 * 60, QuietState::Normal),
            Decision::HistoryOnly(_, DropReason::QuietHours)
        ));
        let n3 = Notification::localized(K::SyncDone { count: 3 }, Lang::Nl);
        assert!(matches!(p.evaluate(n3, t, 8 * 60, QuietState::Unknown), Decision::Show(_)));

        // respect_quiet = false ignores DND.
        p.set_settings(NotificationSettings { respect_quiet: false, ..Default::default() });
        let n4 = Notification::localized(K::SyncDone { count: 4 }, Lang::Nl);
        assert!(matches!(p.evaluate(n4, t, 0, QuietState::Quiet), Decision::Show(_)));
    }

    #[test]
    fn quiet_hours_wrap() {
        let q = QuietHours::new((22, 0), (7, 0));
        assert!(q.contains(23 * 60));
        assert!(q.contains(60));
        assert!(!q.contains(7 * 60));
        assert!(!q.contains(12 * 60));
        let day = QuietHours::new((9, 0), (17, 0));
        assert!(day.contains(9 * 60));
        assert!(!day.contains(17 * 60));
        assert!(!QuietHours::new((1, 0), (1, 0)).contains(60));
    }
}
