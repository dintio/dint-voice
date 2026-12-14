//! Framework-neutral recording-overlay state machine (docs/plan/05-windows.md §1).
//!
//! [`OverlayModel`] is fed with [`OverlayEvent`]s from dictation, capture,
//! context and LLM and produces an [`OverlayView`]: what the pill and the
//! cursor balloon show, which buttons exist, and whether the window must be
//! click-through. The adapter renders the view (HTML in Tauri) and maps
//! button clicks back to app commands via [`OverlayButton`].
//!
//! Time is injected with [`OverlayEvent::Tick`] (milliseconds since any fixed
//! origin), so the model stays pure and testable. Rules encoded here:
//! - `error` stays until it is dismissed or the next dictation starts.
//! - `corrected` disappears after [`CORRECTED_VISIBLE_MS`].
//! - `ghost` and `processing` are fully click-through.
//! - In password fields (`blocked`) there is never ghost text.
//! - Without a caret position, balloon text collapses into the pill.

use serde::{Deserialize, Serialize};

use crate::tray::Locale;

/// How long the "N words corrected · Undo" balloon stays visible.
pub const CORRECTED_VISIBLE_MS: u64 = 4000;

/// How long the `blocked` notice stays visible when not recording.
pub const BLOCKED_VISIBLE_MS: u64 = 3000;

/// Overlay state (table "Toestanden").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub enum OverlayState {
    /// Not dictating; hidden.
    Idle,
    /// Recording a dictation.
    Listening,
    /// Final pass / cleanup / LLM after release.
    Processing,
    /// Listening, with tentative text at the caret (A4).
    Ghost,
    /// A correction is ready but must be confirmed (§6).
    Suggestion,
    /// A correction was applied automatically (§6).
    Corrected,
    /// A meeting recording is running.
    Meeting,
    /// Something failed; shows a "Fix" button.
    Error,
    /// Password field or blocked app.
    Blocked,
}

/// Kinds of errors the overlay knows how to explain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverlayErrorKind {
    /// No microphone available.
    NoMicrophone,
    /// Microphone permission denied.
    MicrophonePermission,
    /// Accessibility permission missing.
    AccessibilityPermission,
    /// Speech model missing or failed to load.
    ModelMissing,
    /// Anything else (uses the message).
    Other,
}

impl OverlayErrorKind {
    /// Settings tab that the "Fix" button should open.
    pub fn settings_tab(self) -> &'static str {
        match self {
            Self::NoMicrophone | Self::MicrophonePermission => "microphones",
            Self::AccessibilityPermission => "shortcuts",
            Self::ModelMissing => "models",
            Self::Other => "general",
        }
    }
}

/// Input for [`OverlayModel::apply`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum OverlayEvent {
    /// Current time in ms (drives timers and auto-hide).
    Tick {
        /// Monotonic milliseconds.
        now_ms: u64,
    },
    /// A dictation started.
    DictationStarted {
        /// Target app display name (icon/label in the pill).
        target_app: Option<String>,
        /// Focused field is a password field.
        secure_field: bool,
        /// Hands-free locked mode.
        locked: bool,
    },
    /// Hands-free lock toggled during a dictation.
    LockChanged {
        /// New lock state.
        locked: bool,
    },
    /// Input level 0.0..=1.0 (meter).
    Level {
        /// Level.
        level: f32,
    },
    /// Streaming update with the tentative tail (A4).
    Tentative {
        /// Tentative text; empty clears the ghost.
        text: String,
        /// Whether a caret rectangle is known (else text goes into the pill).
        caret_known: bool,
    },
    /// Shortcut released: final pass running.
    ProcessingStarted,
    /// Dictation done; text inserted.
    DictationFinished,
    /// Dictation cancelled (Esc).
    DictationCancelled,
    /// A correction is ready for confirmation.
    SuggestionReady {
        /// Original words.
        original: String,
        /// Proposed replacement.
        replacement: String,
    },
    /// The suggestion was applied or ignored.
    SuggestionResolved,
    /// A correction was applied automatically.
    CorrectionApplied {
        /// Number of corrected words.
        words: u32,
    },
    /// Undo of the automatic correction was done (hides the balloon).
    CorrectionUndone,
    /// Meeting recording started.
    MeetingStarted,
    /// Meeting paused or resumed.
    MeetingPaused {
        /// True when paused.
        paused: bool,
    },
    /// Meeting recording stopped.
    MeetingStopped,
    /// An error occurred.
    Error {
        /// Error category.
        kind: OverlayErrorKind,
        /// Optional detail (for [`OverlayErrorKind::Other`]).
        message: Option<String>,
    },
    /// The dictation was recognized but could not be inserted (e.g. no text
    /// field focused). Shown like an error, with the text and Copy / Open.
    /// When the dictation started in a password field the text is never shown
    /// and cannot be copied from the overlay (only Open).
    NotInserted {
        /// The recognized (final) text.
        text: String,
        /// A password field is focused now (the start may have been elsewhere).
        secure_field: bool,
    },
    /// The error was dismissed (click on "Fix" or close).
    ErrorDismissed,
    /// Dictation refused/limited because of a password field or blocked app.
    Blocked,
    /// Back to idle unconditionally (e.g. app shutting down).
    Reset,
}

/// Buttons the overlay can show.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub enum OverlayButton {
    /// Stop the dictation.
    Stop,
    /// Lock hands-free.
    Lock,
    /// Apply the suggestion.
    Apply,
    /// Ignore the suggestion.
    Ignore,
    /// Undo the automatic correction.
    Undo,
    /// Pause the meeting.
    PauseMeeting,
    /// Resume the meeting.
    ResumeMeeting,
    /// Stop the meeting.
    StopMeeting,
    /// Open settings on the right tab.
    Fix,
    /// Copy the text that could not be inserted.
    Copy,
    /// Open the dictation history.
    OpenHistory,
    /// Discard the dictation and record the system audio instead.
    SystemAudio,
}

/// Icon in the pill.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub enum PillIcon {
    /// Red recording dot.
    Recording,
    /// Spinner.
    Spinner,
    /// Check mark.
    Check,
    /// Correction ready.
    Suggestion,
    /// Error.
    Error,
    /// Lock / blocked.
    Blocked,
    /// Paused.
    Paused,
}

/// Style of the balloon text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub enum BalloonStyle {
    /// Grey italic tentative text.
    Ghost,
    /// Old → new diff.
    Diff,
    /// Plain notice.
    Notice,
}

/// The cursor balloon.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct BalloonView {
    /// Main text.
    pub text: String,
    /// For diffs: the original text.
    pub original: Option<String>,
    /// Style.
    pub style: BalloonStyle,
    /// Buttons inside the balloon.
    pub buttons: Vec<OverlayButton>,
}

/// What the overlay should render.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct OverlayView {
    /// Current state.
    pub state: OverlayState,
    /// Pill visible.
    pub visible: bool,
    /// Icon in the pill.
    pub icon: Option<PillIcon>,
    /// Pill text (status, timer, collapsed ghost text).
    pub text: String,
    /// Meter level 0..=1, when the meter is shown.
    pub level: Option<f32>,
    /// Timer text (`m:ss`).
    pub timer: Option<String>,
    /// Target app shown in the pill.
    pub target_app: Option<String>,
    /// Buttons in the pill.
    pub buttons: Vec<OverlayButton>,
    /// Balloon at the caret, if shown.
    pub balloon: Option<BalloonView>,
    /// Some region is clickable (buttons). When false the whole window is click-through.
    pub clickable: bool,
    /// For `error`: settings tab that "Fix" opens.
    pub fix_tab: Option<String>,
}

/// Overlay state machine.
#[derive(Debug, Clone)]
pub struct OverlayModel {
    locale: Locale,
    state: OverlayState,
    now_ms: u64,
    started_ms: Option<u64>,
    level: f32,
    target_app: Option<String>,
    locked: bool,
    tentative: String,
    caret_known: bool,
    suggestion: Option<(String, String)>,
    corrected_words: u32,
    expires_ms: Option<u64>,
    meeting_active: bool,
    meeting_paused: bool,
    meeting_started_ms: u64,
    meeting_paused_total_ms: u64,
    meeting_paused_at: Option<u64>,
    dictating: bool,
    error: Option<(OverlayErrorKind, Option<String>)>,
    /// Text of a dictation that could not be inserted (shown in `error`).
    kept_text: Option<String>,
    /// The current/last dictation started in a password field.
    secure_field: bool,
}

impl Default for OverlayModel {
    fn default() -> Self {
        Self::new(Locale::default())
    }
}

impl OverlayModel {
    /// New model in `idle`.
    pub fn new(locale: Locale) -> Self {
        Self {
            locale,
            state: OverlayState::Idle,
            now_ms: 0,
            started_ms: None,
            level: 0.0,
            target_app: None,
            locked: false,
            tentative: String::new(),
            caret_known: true,
            suggestion: None,
            corrected_words: 0,
            expires_ms: None,
            meeting_active: false,
            meeting_paused: false,
            meeting_started_ms: 0,
            meeting_paused_total_ms: 0,
            meeting_paused_at: None,
            dictating: false,
            error: None,
            kept_text: None,
            secure_field: false,
        }
    }

    /// Current state.
    pub fn state(&self) -> OverlayState {
        self.state
    }

    /// Text of the dictation that could not be inserted, while shown.
    /// Never returned for a dictation into a password field.
    pub fn kept_text(&self) -> Option<&str> {
        if self.state == OverlayState::Error && !self.secure_field { self.kept_text.as_deref() } else { None }
    }

    /// Changes the label language.
    pub fn set_locale(&mut self, locale: Locale) {
        self.locale = locale;
    }

    /// State to fall back to when a transient state ends.
    fn rest_state(&self) -> OverlayState {
        if self.meeting_active { OverlayState::Meeting } else { OverlayState::Idle }
    }

    fn clear_dictation(&mut self) {
        self.dictating = false;
        self.started_ms = None;
        self.tentative.clear();
        self.level = 0.0;
        self.locked = false;
    }

    /// Applies an event and returns the new view.
    pub fn apply(&mut self, event: OverlayEvent) -> OverlayView {
        use OverlayState as S;
        match event {
            OverlayEvent::Tick { now_ms } => {
                self.now_ms = self.now_ms.max(now_ms);
                if let Some(exp) = self.expires_ms
                    && self.now_ms >= exp
                {
                    self.expires_ms = None;
                    if matches!(self.state, S::Corrected | S::Blocked) && !self.dictating {
                        self.state = self.rest_state();
                    }
                }
            }
            OverlayEvent::DictationStarted { target_app, secure_field, locked } => {
                self.error = None;
                self.kept_text = None;
                self.secure_field = secure_field;
                self.suggestion = None;
                self.expires_ms = None;
                self.dictating = true;
                self.started_ms = Some(self.now_ms);
                self.target_app = target_app;
                self.locked = locked;
                self.tentative.clear();
                self.level = 0.0;
                self.state = if secure_field { S::Blocked } else { S::Listening };
            }
            OverlayEvent::LockChanged { locked } => self.locked = locked,
            OverlayEvent::Level { level } => {
                self.level = if level.is_finite() { level.clamp(0.0, 1.0) } else { 0.0 };
            }
            OverlayEvent::Tentative { text, caret_known } => {
                if self.dictating && matches!(self.state, S::Listening | S::Ghost) {
                    self.caret_known = caret_known;
                    self.tentative = text;
                    self.state = if self.tentative.trim().is_empty() { S::Listening } else { S::Ghost };
                }
            }
            OverlayEvent::ProcessingStarted => {
                if self.dictating && self.state != S::Error {
                    self.tentative.clear();
                    self.state = S::Processing;
                }
            }
            OverlayEvent::DictationFinished | OverlayEvent::DictationCancelled => {
                let was = self.state;
                self.clear_dictation();
                if !matches!(was, S::Error | S::Suggestion | S::Corrected) {
                    self.state = self.rest_state();
                }
            }
            OverlayEvent::SuggestionReady { original, replacement } => {
                if self.state != S::Error && !self.dictating {
                    self.suggestion = Some((original, replacement));
                    self.state = S::Suggestion;
                }
            }
            OverlayEvent::SuggestionResolved => {
                self.suggestion = None;
                if self.state == S::Suggestion {
                    self.state = self.rest_state();
                }
            }
            OverlayEvent::CorrectionApplied { words } => {
                if self.state != S::Error && !self.dictating {
                    self.corrected_words = words;
                    self.expires_ms = Some(self.now_ms + CORRECTED_VISIBLE_MS);
                    self.state = S::Corrected;
                }
            }
            OverlayEvent::CorrectionUndone => {
                if self.state == S::Corrected {
                    self.expires_ms = None;
                    self.state = self.rest_state();
                }
            }
            OverlayEvent::MeetingStarted => {
                self.meeting_active = true;
                self.meeting_paused = false;
                self.meeting_started_ms = self.now_ms;
                self.meeting_paused_total_ms = 0;
                self.meeting_paused_at = None;
                if matches!(self.state, S::Idle | S::Corrected | S::Blocked) {
                    self.state = S::Meeting;
                }
            }
            OverlayEvent::MeetingPaused { paused } => {
                if self.meeting_active && paused != self.meeting_paused {
                    self.meeting_paused = paused;
                    if paused {
                        self.meeting_paused_at = Some(self.now_ms);
                    } else if let Some(at) = self.meeting_paused_at.take() {
                        self.meeting_paused_total_ms += self.now_ms.saturating_sub(at);
                    }
                }
            }
            OverlayEvent::MeetingStopped => {
                self.meeting_active = false;
                self.meeting_paused = false;
                self.meeting_paused_at = None;
                if self.state == S::Meeting {
                    self.state = S::Idle;
                }
            }
            OverlayEvent::Error { kind, message } => {
                self.clear_dictation();
                self.suggestion = None;
                self.expires_ms = None;
                self.error = Some((kind, message));
                self.kept_text = None;
                self.state = S::Error;
            }
            OverlayEvent::NotInserted { text, secure_field } => {
                self.secure_field |= secure_field;
                self.clear_dictation();
                self.suggestion = None;
                self.expires_ms = None;
                self.error = None;
                // Password field: remember only that something was kept.
                self.kept_text = Some(if self.secure_field { String::new() } else { text });
                self.state = S::Error;
            }
            OverlayEvent::ErrorDismissed => {
                if self.state == S::Error {
                    self.error = None;
                    self.kept_text = None;
                    self.state = self.rest_state();
                }
            }
            OverlayEvent::Blocked => {
                if !matches!(self.state, S::Error) {
                    self.tentative.clear();
                    self.state = S::Blocked;
                    if !self.dictating {
                        self.expires_ms = Some(self.now_ms + BLOCKED_VISIBLE_MS);
                    }
                }
            }
            OverlayEvent::Reset => {
                *self = Self::new(self.locale);
            }
        }
        self.view()
    }

    fn elapsed_text(&self, since: u64, paused_ms: u64) -> String {
        crate::tray::format_duration(self.now_ms.saturating_sub(since).saturating_sub(paused_ms) / 1000)
    }

    fn meeting_timer(&self) -> String {
        let paused_now = self.meeting_paused_at.map_or(0, |at| self.now_ms.saturating_sub(at));
        self.elapsed_text(self.meeting_started_ms, self.meeting_paused_total_ms + paused_now)
    }

    /// The view for the current state.
    pub fn view(&self) -> OverlayView {
        use OverlayState as S;
        let l = self.locale;
        let nl = l == Locale::Nl;
        let mut v = OverlayView {
            state: self.state,
            visible: true,
            icon: None,
            text: String::new(),
            level: None,
            timer: None,
            target_app: None,
            buttons: Vec::new(),
            balloon: None,
            clickable: false,
            fix_tab: None,
        };
        let dictation_timer = self.started_ms.map(|s| self.elapsed_text(s, 0));
        match self.state {
            S::Idle => v.visible = false,
            S::Listening | S::Ghost => {
                v.icon = Some(PillIcon::Recording);
                v.level = Some(self.level);
                v.timer = dictation_timer;
                v.target_app = self.target_app.clone();
                if self.state == S::Ghost {
                    if self.caret_known {
                        v.balloon = Some(BalloonView {
                            text: self.tentative.clone(),
                            original: None,
                            style: BalloonStyle::Ghost,
                            buttons: Vec::new(),
                        });
                    } else {
                        v.text = self.tentative.clone();
                    }
                    // Ghost text must never intercept clicks.
                } else {
                    v.buttons = if self.locked {
                        vec![OverlayButton::SystemAudio, OverlayButton::Stop]
                    } else {
                        vec![OverlayButton::SystemAudio, OverlayButton::Stop, OverlayButton::Lock]
                    };
                }
            }
            S::Processing => {
                v.icon = Some(PillIcon::Spinner);
                v.text = if nl { "Verwerken…" } else { "Processing…" }.into();
            }
            S::Suggestion => {
                v.icon = Some(PillIcon::Suggestion);
                v.text = if nl { "Correctie klaar" } else { "Correction ready" }.into();
                let (original, replacement) = self.suggestion.clone().unwrap_or_default();
                v.balloon = Some(BalloonView {
                    text: replacement,
                    original: Some(original),
                    style: BalloonStyle::Diff,
                    buttons: vec![OverlayButton::Apply, OverlayButton::Ignore],
                });
            }
            S::Corrected => {
                v.icon = Some(PillIcon::Check);
                let n = self.corrected_words;
                let text = match (nl, n) {
                    (true, 1) => "1 woord gecorrigeerd".to_string(),
                    (true, n) => format!("{n} woorden gecorrigeerd"),
                    (false, 1) => "1 word corrected".to_string(),
                    (false, n) => format!("{n} words corrected"),
                };
                v.balloon = Some(BalloonView {
                    text,
                    original: None,
                    style: BalloonStyle::Notice,
                    buttons: vec![OverlayButton::Undo],
                });
            }
            S::Meeting => {
                v.icon = Some(if self.meeting_paused { PillIcon::Paused } else { PillIcon::Recording });
                let timer = self.meeting_timer();
                v.text = format!("Meeting {timer}");
                v.timer = Some(timer);
                v.buttons = vec![
                    if self.meeting_paused {
                        OverlayButton::ResumeMeeting
                    } else {
                        OverlayButton::PauseMeeting
                    },
                    OverlayButton::StopMeeting,
                ];
            }
            S::Error if self.kept_text.is_some() => {
                v.icon = Some(PillIcon::Error);
                v.text = if nl { "Niet ingevoegd · bewaard" } else { "Not inserted · saved" }.into();
                match self.kept_text() {
                    Some(text) => {
                        v.buttons = vec![OverlayButton::Copy, OverlayButton::OpenHistory];
                        v.balloon = Some(BalloonView {
                            text: text.to_owned(),
                            original: None,
                            style: BalloonStyle::Notice,
                            buttons: Vec::new(),
                        });
                    }
                    // Password field: never show the text.
                    None => v.buttons = vec![OverlayButton::OpenHistory],
                }
            }
            S::Error => {
                v.icon = Some(PillIcon::Error);
                let (kind, msg) = self.error.clone().unwrap_or((OverlayErrorKind::Other, None));
                v.text = error_text(l, kind, msg.as_deref());
                v.buttons = vec![OverlayButton::Fix];
                v.fix_tab = Some(kind.settings_tab().into());
            }
            S::Blocked => {
                v.icon = Some(PillIcon::Blocked);
                v.text = if nl { "Niet in wachtwoordvelden" } else { "Not in password fields" }.into();
            }
        }
        v.clickable = !v.buttons.is_empty() || v.balloon.as_ref().is_some_and(|b| !b.buttons.is_empty());
        v
    }
}

fn error_text(l: Locale, kind: OverlayErrorKind, msg: Option<&str>) -> String {
    let nl = l == Locale::Nl;
    match kind {
        OverlayErrorKind::NoMicrophone => if nl { "Geen microfoon" } else { "No microphone" }.into(),
        OverlayErrorKind::MicrophonePermission => {
            if nl { "Geen toegang tot de microfoon" } else { "No microphone access" }.into()
        }
        OverlayErrorKind::AccessibilityPermission => {
            if nl { "Geen toegang tot toegankelijkheid" } else { "No accessibility access" }.into()
        }
        OverlayErrorKind::ModelMissing => {
            if nl { "Spraakmodel ontbreekt" } else { "Speech model missing" }.into()
        }
        OverlayErrorKind::Other => msg
            .map(str::to_string)
            .unwrap_or_else(|| if nl { "Er ging iets mis" } else { "Something went wrong" }.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use OverlayEvent as E;

    fn start(m: &mut OverlayModel) -> OverlayView {
        m.apply(E::DictationStarted {
            target_app: Some("TextEdit".into()),
            secure_field: false,
            locked: false,
        })
    }

    #[test]
    fn idle_is_hidden_and_not_clickable() {
        let m = OverlayModel::default();
        let v = m.view();
        assert_eq!(v.state, OverlayState::Idle);
        assert!(!v.visible && !v.clickable);
    }

    #[test]
    fn full_dictation_cycle() {
        let mut m = OverlayModel::default();
        m.apply(E::Tick { now_ms: 1_000 });
        let v = start(&mut m);
        assert_eq!(v.state, OverlayState::Listening);
        assert_eq!(v.buttons, [OverlayButton::SystemAudio, OverlayButton::Stop, OverlayButton::Lock]);
        assert!(v.clickable);
        assert_eq!(v.target_app.as_deref(), Some("TextEdit"));

        let v = m.apply(E::Level { level: 1.7 });
        assert_eq!(v.level, Some(1.0));
        let v = m.apply(E::Tick { now_ms: 66_000 });
        assert_eq!(v.timer.as_deref(), Some("1:05"));

        let v = m.apply(E::Tentative { text: "hallo we".into(), caret_known: true });
        assert_eq!(v.state, OverlayState::Ghost);
        assert_eq!(v.balloon.as_ref().unwrap().style, BalloonStyle::Ghost);
        assert!(!v.clickable, "ghost is fully click-through");
        assert_eq!(v.icon, Some(PillIcon::Recording));

        let v = m.apply(E::Tentative { text: "  ".into(), caret_known: true });
        assert_eq!(v.state, OverlayState::Listening);

        let v = m.apply(E::ProcessingStarted);
        assert_eq!(v.state, OverlayState::Processing);
        assert!(!v.clickable);
        assert_eq!(v.text, "Processing…");

        let v = m.apply(E::DictationFinished);
        assert_eq!(v.state, OverlayState::Idle);
        assert!(!v.visible);
    }

    #[test]
    fn ghost_without_caret_collapses_into_pill() {
        let mut m = OverlayModel::default();
        start(&mut m);
        let v = m.apply(E::Tentative { text: "terminal text".into(), caret_known: false });
        assert!(v.balloon.is_none());
        assert_eq!(v.text, "terminal text");
    }

    #[test]
    fn locked_hides_lock_button() {
        let mut m = OverlayModel::default();
        start(&mut m);
        let v = m.apply(E::LockChanged { locked: true });
        assert_eq!(v.buttons, [OverlayButton::SystemAudio, OverlayButton::Stop]);
    }

    #[test]
    fn tentative_ignored_when_not_listening() {
        let mut m = OverlayModel::default();
        let v = m.apply(E::Tentative { text: "x".into(), caret_known: true });
        assert_eq!(v.state, OverlayState::Idle);
        start(&mut m);
        m.apply(E::ProcessingStarted);
        let v = m.apply(E::Tentative { text: "x".into(), caret_known: true });
        assert_eq!(v.state, OverlayState::Processing);
    }

    #[test]
    fn suggestion_flow_dutch() {
        let mut m = OverlayModel::new(Locale::Nl);
        let v = m.apply(E::SuggestionReady { original: "kat".into(), replacement: "Kaat".into() });
        assert_eq!(v.state, OverlayState::Suggestion);
        assert_eq!(v.text, "Correctie klaar");
        let b = v.balloon.unwrap();
        assert_eq!(b.style, BalloonStyle::Diff);
        assert_eq!(b.original.as_deref(), Some("kat"));
        assert_eq!(b.buttons, [OverlayButton::Apply, OverlayButton::Ignore]);
        assert!(v.clickable);
        let v = m.apply(E::SuggestionResolved);
        assert_eq!(v.state, OverlayState::Idle);
    }

    #[test]
    fn suggestion_not_shown_during_dictation() {
        let mut m = OverlayModel::default();
        start(&mut m);
        let v = m.apply(E::SuggestionReady { original: "a".into(), replacement: "b".into() });
        assert_eq!(v.state, OverlayState::Listening);
    }

    #[test]
    fn corrected_auto_hides_after_four_seconds() {
        let mut m = OverlayModel::default();
        m.apply(E::Tick { now_ms: 10_000 });
        let v = m.apply(E::CorrectionApplied { words: 3 });
        assert_eq!(v.state, OverlayState::Corrected);
        let b = v.balloon.unwrap();
        assert_eq!(b.text, "3 words corrected");
        assert_eq!(b.buttons, [OverlayButton::Undo]);
        assert!(v.clickable);
        let v = m.apply(E::Tick { now_ms: 13_999 });
        assert_eq!(v.state, OverlayState::Corrected);
        let v = m.apply(E::Tick { now_ms: 14_000 });
        assert_eq!(v.state, OverlayState::Idle);
    }

    #[test]
    fn corrected_undo_and_singular() {
        let mut m = OverlayModel::new(Locale::Nl);
        let v = m.apply(E::CorrectionApplied { words: 1 });
        assert_eq!(v.balloon.unwrap().text, "1 woord gecorrigeerd");
        let v = m.apply(E::CorrectionUndone);
        assert_eq!(v.state, OverlayState::Idle);
    }

    #[test]
    fn corrected_replaced_by_new_dictation() {
        let mut m = OverlayModel::default();
        m.apply(E::CorrectionApplied { words: 2 });
        let v = start(&mut m);
        assert_eq!(v.state, OverlayState::Listening);
        // Old expiry must not end the new dictation.
        let v = m.apply(E::Tick { now_ms: 100_000 });
        assert_eq!(v.state, OverlayState::Listening);
    }

    #[test]
    fn meeting_timer_pause_and_stop() {
        let mut m = OverlayModel::default();
        m.apply(E::Tick { now_ms: 0 });
        let v = m.apply(E::MeetingStarted);
        assert_eq!(v.state, OverlayState::Meeting);
        assert_eq!(v.buttons, [OverlayButton::PauseMeeting, OverlayButton::StopMeeting]);
        assert!(v.clickable);
        m.apply(E::Tick { now_ms: 60_000 });
        m.apply(E::MeetingPaused { paused: true });
        let v = m.apply(E::Tick { now_ms: 90_000 });
        assert_eq!(v.timer.as_deref(), Some("1:00"), "paused time not counted");
        assert_eq!(v.icon, Some(PillIcon::Paused));
        assert_eq!(v.buttons[0], OverlayButton::ResumeMeeting);
        m.apply(E::MeetingPaused { paused: false });
        let v = m.apply(E::Tick { now_ms: 754_000 });
        assert_eq!(v.text, "Meeting 12:04");
        let v = m.apply(E::MeetingStopped);
        assert_eq!(v.state, OverlayState::Idle);
    }

    #[test]
    fn transient_states_return_to_meeting() {
        let mut m = OverlayModel::default();
        m.apply(E::MeetingStarted);
        m.apply(E::CorrectionApplied { words: 1 });
        let v = m.apply(E::CorrectionUndone);
        assert_eq!(v.state, OverlayState::Meeting);
        m.apply(E::Error { kind: OverlayErrorKind::NoMicrophone, message: None });
        let v = m.apply(E::ErrorDismissed);
        assert_eq!(v.state, OverlayState::Meeting);
    }

    #[test]
    fn error_sticks_until_dismissed_or_next_dictation() {
        let mut m = OverlayModel::new(Locale::Nl);
        start(&mut m);
        let v = m.apply(E::Error { kind: OverlayErrorKind::AccessibilityPermission, message: None });
        assert_eq!(v.state, OverlayState::Error);
        assert_eq!(v.text, "Geen toegang tot toegankelijkheid");
        assert_eq!(v.buttons, [OverlayButton::Fix]);
        assert_eq!(v.fix_tab.as_deref(), Some("shortcuts"));
        assert!(v.clickable);
        // Late events do not clear it.
        for e in [
            E::DictationFinished,
            E::Tick { now_ms: 999_999 },
            E::ProcessingStarted,
            E::CorrectionApplied { words: 1 },
            E::Blocked,
        ] {
            assert_eq!(m.apply(e).state, OverlayState::Error);
        }
        let v = start(&mut m);
        assert_eq!(v.state, OverlayState::Listening);
        m.apply(E::Error { kind: OverlayErrorKind::Other, message: Some("Kapot".into()) });
        assert_eq!(m.view().text, "Kapot");
        assert_eq!(m.apply(E::ErrorDismissed).state, OverlayState::Idle);
    }

    #[test]
    fn not_inserted_keeps_the_text_until_dismissed() {
        let mut m = OverlayModel::default();
        start(&mut m);
        m.apply(E::ProcessingStarted);
        let v = m.apply(E::NotInserted { text: "hallo wereld".into(), secure_field: false });
        assert_eq!(v.state, OverlayState::Error);
        assert_eq!(v.text, "Not inserted · saved");
        assert_eq!(v.buttons, [OverlayButton::Copy, OverlayButton::OpenHistory]);
        assert_eq!(v.balloon.as_ref().map(|b| b.text.as_str()), Some("hallo wereld"));
        assert!(v.clickable);
        assert_eq!(m.kept_text(), Some("hallo wereld"));
        // The late "finished" event does not hide it.
        assert_eq!(m.apply(E::DictationFinished).state, OverlayState::Error);
        assert_eq!(m.apply(E::ErrorDismissed).state, OverlayState::Idle);
        assert_eq!(m.kept_text(), None);
        // A plain error afterwards has no text.
        m.apply(E::NotInserted { text: "x".into(), secure_field: false });
        let v = m.apply(E::Error { kind: OverlayErrorKind::Other, message: Some("Kapot".into()) });
        assert_eq!(v.buttons, [OverlayButton::Fix]);
        assert!(v.balloon.is_none());
        // A new dictation clears it.
        m.apply(E::NotInserted { text: "y".into(), secure_field: false });
        start(&mut m);
        assert_eq!(m.kept_text(), None);
    }

    #[test]
    fn not_inserted_never_shows_password_field_text() {
        let mut m = OverlayModel::default();
        m.apply(E::DictationStarted { target_app: None, secure_field: true, locked: false });
        let v = m.apply(E::NotInserted { text: "geheim".into(), secure_field: false });
        assert_eq!(v.state, OverlayState::Error);
        assert_eq!(v.buttons, [OverlayButton::OpenHistory]);
        assert!(v.balloon.is_none());
        assert!(!serde_json::to_string(&v).unwrap().contains("geheim"));
        assert_eq!(m.kept_text(), None, "Copy has nothing to copy");
        // The next, normal dictation shows its text again.
        start(&mut m);
        let v = m.apply(E::NotInserted { text: "hallo".into(), secure_field: false });
        assert_eq!(v.balloon.map(|b| b.text), Some("hallo".into()));
        // Started in a normal field, password field focused at the end: hidden too.
        start(&mut m);
        let v = m.apply(E::NotInserted { text: "geheim".into(), secure_field: true });
        assert!(v.balloon.is_none());
        assert_eq!(m.kept_text(), None);
    }

    #[test]
    fn secure_field_is_blocked_without_ghost() {
        let mut m = OverlayModel::default();
        let v = m.apply(E::DictationStarted { target_app: None, secure_field: true, locked: false });
        assert_eq!(v.state, OverlayState::Blocked);
        assert_eq!(v.text, "Not in password fields");
        assert!(!v.clickable);
        let v = m.apply(E::Tentative { text: "secret".into(), caret_known: true });
        assert_eq!(v.state, OverlayState::Blocked);
        assert!(v.balloon.is_none());
        let v = m.apply(E::DictationFinished);
        assert_eq!(v.state, OverlayState::Idle);
    }

    #[test]
    fn blocked_notice_expires_when_not_recording() {
        let mut m = OverlayModel::default();
        m.apply(E::Tick { now_ms: 0 });
        assert_eq!(m.apply(E::Blocked).state, OverlayState::Blocked);
        assert_eq!(m.apply(E::Tick { now_ms: BLOCKED_VISIBLE_MS }).state, OverlayState::Idle);
    }

    #[test]
    fn cancel_and_reset() {
        let mut m = OverlayModel::default();
        start(&mut m);
        assert_eq!(m.apply(E::DictationCancelled).state, OverlayState::Idle);
        m.apply(E::MeetingStarted);
        assert_eq!(m.apply(E::Reset).state, OverlayState::Idle);
        // Reset also forgets the meeting.
        start(&mut m);
        assert_eq!(m.apply(E::DictationFinished).state, OverlayState::Idle);
    }

    #[test]
    fn nan_level_is_zero_and_time_is_monotonic() {
        let mut m = OverlayModel::default();
        start(&mut m);
        assert_eq!(m.apply(E::Level { level: f32::NAN }).level, Some(0.0));
        m.apply(E::Tick { now_ms: 5000 });
        let v = m.apply(E::Tick { now_ms: 10 });
        assert_eq!(v.timer.as_deref(), Some("0:05"));
    }

    #[test]
    fn events_and_views_serialize() {
        let e: OverlayEvent = serde_json::from_str(r#"{"type":"correction_applied","words":2}"#).unwrap();
        assert_eq!(e, E::CorrectionApplied { words: 2 });
        let mut m = OverlayModel::default();
        let v = m.apply(e);
        let j = serde_json::to_value(&v).unwrap();
        assert_eq!(j["state"], "corrected");
        assert_eq!(j["balloon"]["buttons"][0], "undo");
    }
}
