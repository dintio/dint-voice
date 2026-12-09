//! Dutch and English message texts. Bodies contain metadata only.

use serde::{Deserialize, Serialize};

use crate::{NotificationAction, NotificationKind};

/// UI language for notification texts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Lang {
    Nl,
    #[default]
    En,
}

impl Lang {
    /// From a BCP-47 locale (`nl-NL`, `nl_BE`, `en-US`); anything non-Dutch is English.
    pub fn from_locale(locale: &str) -> Self {
        if locale.to_ascii_lowercase().starts_with("nl") { Self::Nl } else { Self::En }
    }
}

fn plural(n: u32, one: &str, many: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {many}") }
}

/// `(title, body)` for a kind.
pub(crate) fn text(kind: &NotificationKind, lang: Lang) -> (String, String) {
    use Lang::*;
    use NotificationKind as K;
    let s = |nl: &str, en: &str| match lang {
        Nl => nl.to_string(),
        En => en.to_string(),
    };
    match kind {
        K::RecordingStarted { meeting: true } => (
            s("Meetingopname gestart", "Meeting recording started"),
            s("Dint Voice neemt op.", "Dint Voice is recording."),
        ),
        K::RecordingStarted { meeting: false } => (
            s("Dicteren gestart", "Dictation started"),
            s("Dint Voice luistert.", "Dint Voice is listening."),
        ),
        K::RecordingStopped { meeting: true } => (
            s("Meetingopname gestopt", "Meeting recording stopped"),
            s("De opname wordt verwerkt.", "The recording is being processed."),
        ),
        K::RecordingStopped { meeting: false } => (s("Dicteren gestopt", "Dictation stopped"), String::new()),
        K::TranscriptReady { title, minutes } => {
            let what = match lang {
                Nl => "transcript klaar",
                En => "transcript ready",
            };
            let body = match title {
                Some(t) => format!("'{t}' · {minutes} min · {what}"),
                None => format!("{minutes} min · {what}"),
            };
            (s("Transcript klaar", "Transcript ready"), body)
        }
        K::Corrected { count } => {
            let title = match lang {
                Nl => format!("{} gecorrigeerd", plural(*count, "woord", "woorden")),
                En => format!("{} corrected", plural(*count, "word", "words")),
            };
            (title, s("Klik om ongedaan te maken.", "Click to undo."))
        }
        K::ConsentReminder => (
            s("Vraag toestemming", "Ask for consent"),
            s(
                "Laat deelnemers weten dat deze meeting wordt opgenomen.",
                "Let participants know this meeting is being recorded.",
            ),
        ),
        K::CallDetected { app } => {
            let title = match lang {
                Nl => format!("{app}-gesprek gedetecteerd"),
                En => format!("{app} call detected"),
            };
            (title, s("Opnemen?", "Record it?"))
        }
        K::SyncDone { count } => {
            let body = match lang {
                Nl => format!("{} van je telefoon gesynchroniseerd", plural(*count, "opname", "opnames")),
                En => format!("{} synced from your phone", plural(*count, "recording", "recordings")),
            };
            (s("Synchronisatie klaar", "Sync complete"), body)
        }
        K::Error { code } => {
            let body = match lang {
                Nl => format!("Er ging iets mis ({code})."),
                En => format!("Something went wrong ({code})."),
            };
            (s("Dint Voice-fout", "Dint Voice error"), body)
        }
        K::UpdateAvailable { version } => {
            let body = match lang {
                Nl => format!("Versie {version} staat klaar."),
                En => format!("Version {version} is ready to install."),
            };
            (s("Update beschikbaar", "Update available"), body)
        }
    }
}

pub(crate) fn actions(kind: &NotificationKind, lang: Lang) -> Vec<NotificationAction> {
    use NotificationKind as K;
    let a =
        |id: &str, nl: &str, en: &str| NotificationAction::new(id, if lang == Lang::Nl { nl } else { en });
    match kind {
        K::Corrected { .. } => vec![a("correction.undo", "Ongedaan maken", "Undo")],
        K::ConsentReminder => vec![a("consent.copy", "Tekst kopiëren", "Copy text")],
        K::CallDetected { .. } => {
            vec![a("call.record", "Opnemen", "Record"), a("call.ignore", "Negeren", "Ignore")]
        }
        K::UpdateAvailable { .. } => vec![a("update.install", "Installeren", "Install")],
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Notification;

    #[test]
    fn dutch_and_english() {
        let nl = Notification::localized(NotificationKind::Corrected { count: 3 }, Lang::Nl);
        assert_eq!(nl.title, "3 woorden gecorrigeerd");
        assert_eq!(nl.actions[0].id, "correction.undo");
        assert_eq!(nl.actions[0].label, "Ongedaan maken");
        let en = Notification::localized(NotificationKind::Corrected { count: 1 }, Lang::En);
        assert_eq!(en.title, "1 word corrected");
        assert_eq!(en.actions[0].label, "Undo");

        let call = Notification::localized(NotificationKind::CallDetected { app: "Teams".into() }, Lang::Nl);
        assert_eq!(call.title, "Teams-gesprek gedetecteerd");
        assert_eq!(call.actions.len(), 2);

        let ready = Notification::localized(
            NotificationKind::TranscriptReady { title: Some("Weekstart".into()), minutes: 42 },
            Lang::Nl,
        );
        assert_eq!(ready.body, "'Weekstart' · 42 min · transcript klaar");
    }

    #[test]
    fn every_kind_has_text_in_both_languages() {
        let kinds = [
            NotificationKind::RecordingStarted { meeting: true },
            NotificationKind::RecordingStarted { meeting: false },
            NotificationKind::RecordingStopped { meeting: true },
            NotificationKind::RecordingStopped { meeting: false },
            NotificationKind::TranscriptReady { title: None, minutes: 1 },
            NotificationKind::Corrected { count: 2 },
            NotificationKind::ConsentReminder,
            NotificationKind::CallDetected { app: "Zoom".into() },
            NotificationKind::SyncDone { count: 2 },
            NotificationKind::Error { code: "E_MIC_DENIED".into() },
            NotificationKind::UpdateAvailable { version: "1.2.0".into() },
        ];
        for k in kinds {
            let (nl, _) = text(&k, Lang::Nl);
            let (en, _) = text(&k, Lang::En);
            assert!(!nl.is_empty() && !en.is_empty());
            assert_ne!(nl, en, "{k:?}");
        }
    }

    #[test]
    fn lang_from_locale() {
        assert_eq!(Lang::from_locale("nl-BE"), Lang::Nl);
        assert_eq!(Lang::from_locale("en_GB"), Lang::En);
        assert_eq!(Lang::from_locale("de-DE"), Lang::En);
    }
}
