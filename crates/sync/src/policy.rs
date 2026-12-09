use dint_store::{SettingKey, Store, keys};
use serde::{Deserialize, Serialize};

/// Kinds of data that can sync (06-voice sync table). Secrets are not a kind:
/// they never sync.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncItem {
    Vocabulary,
    Modes,
    /// Settings with `scope = user` only.
    Preferences,
    Dictations,
    Meetings,
    MeetingAudio,
    DictationAudio,
    /// Biometric: explicit opt-in only.
    SpeakerProfiles,
    /// Video recordings (follow the meeting audio choice by default: off).
    Video,
}

impl SyncItem {
    pub const ALL: [Self; 9] = [
        Self::Vocabulary,
        Self::Modes,
        Self::Preferences,
        Self::Dictations,
        Self::Meetings,
        Self::MeetingAudio,
        Self::DictationAudio,
        Self::SpeakerProfiles,
        Self::Video,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Vocabulary => "vocabulary",
            Self::Modes => "modes",
            Self::Preferences => "preferences",
            Self::Dictations => "dictations",
            Self::Meetings => "meetings",
            Self::MeetingAudio => "meeting_audio",
            Self::DictationAudio => "dictation_audio",
            Self::SpeakerProfiles => "speaker_profiles",
            Self::Video => "video",
        }
    }

    /// Media (audio/video) as opposed to text rows.
    pub fn is_media(self) -> bool {
        matches!(self, Self::MeetingAudio | Self::DictationAudio | Self::Video)
    }

    /// The `sync.items.<item>` setting (`None` for video, which follows meeting audio).
    pub fn key(self) -> Option<&'static SettingKey<bool>> {
        Some(match self {
            Self::Vocabulary => &keys::SYNC_ITEMS_VOCABULARY,
            Self::Modes => &keys::SYNC_ITEMS_MODES,
            Self::Preferences => &keys::SYNC_ITEMS_PREFERENCES,
            Self::Dictations => &keys::SYNC_ITEMS_DICTATIONS,
            Self::Meetings => &keys::SYNC_ITEMS_MEETINGS,
            Self::MeetingAudio => &keys::SYNC_ITEMS_MEETING_AUDIO,
            Self::DictationAudio => &keys::SYNC_ITEMS_DICTATION_AUDIO,
            Self::SpeakerProfiles => &keys::SYNC_ITEMS_SPEAKER_PROFILES,
            Self::Video => return None,
        })
    }
}

/// What syncs. Default: transcripts, vocabulary, modes and user settings yes;
/// audio, video and speaker profiles opt-in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncPolicy {
    pub vocabulary: bool,
    pub modes: bool,
    pub preferences: bool,
    pub dictations: bool,
    pub meetings: bool,
    pub meeting_audio: bool,
    pub dictation_audio: bool,
    pub speaker_profiles: bool,
    pub video: bool,
}

impl Default for SyncPolicy {
    fn default() -> Self {
        Self {
            vocabulary: true,
            modes: true,
            preferences: true,
            dictations: true,
            meetings: true,
            meeting_audio: false,
            dictation_audio: false,
            speaker_profiles: false,
            video: false,
        }
    }
}

impl SyncPolicy {
    /// Nothing syncs (sync disabled or no target).
    pub fn none() -> Self {
        Self {
            vocabulary: false,
            modes: false,
            preferences: false,
            dictations: false,
            meetings: false,
            meeting_audio: false,
            dictation_audio: false,
            speaker_profiles: false,
            video: false,
        }
    }

    /// Read `sync.items.*` (defaults per the sync table). Video follows meeting audio.
    pub fn from_store(store: &Store) -> dint_store::Result<Self> {
        let mut p = Self::none();
        for item in SyncItem::ALL {
            if let Some(k) = item.key() {
                p.set(item, store.get(k)?);
            }
        }
        p.video = p.meeting_audio;
        Ok(p)
    }

    pub fn allows(&self, item: SyncItem) -> bool {
        match item {
            SyncItem::Vocabulary => self.vocabulary,
            SyncItem::Modes => self.modes,
            SyncItem::Preferences => self.preferences,
            SyncItem::Dictations => self.dictations,
            SyncItem::Meetings => self.meetings,
            SyncItem::MeetingAudio => self.meeting_audio,
            SyncItem::DictationAudio => self.dictation_audio,
            SyncItem::SpeakerProfiles => self.speaker_profiles,
            SyncItem::Video => self.video,
        }
    }

    pub fn set(&mut self, item: SyncItem, on: bool) {
        let f = match item {
            SyncItem::Vocabulary => &mut self.vocabulary,
            SyncItem::Modes => &mut self.modes,
            SyncItem::Preferences => &mut self.preferences,
            SyncItem::Dictations => &mut self.dictations,
            SyncItem::Meetings => &mut self.meetings,
            SyncItem::MeetingAudio => &mut self.meeting_audio,
            SyncItem::DictationAudio => &mut self.dictation_audio,
            SyncItem::SpeakerProfiles => &mut self.speaker_profiles,
            SyncItem::Video => &mut self.video,
        };
        *f = on;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_text_on_audio_opt_in() {
        let p = SyncPolicy::default();
        for item in [SyncItem::Vocabulary, SyncItem::Modes, SyncItem::Preferences, SyncItem::Dictations] {
            assert!(p.allows(item), "{item:?}");
        }
        for item in
            [SyncItem::MeetingAudio, SyncItem::DictationAudio, SyncItem::SpeakerProfiles, SyncItem::Video]
        {
            assert!(!p.allows(item), "{item:?}");
        }
        assert!(SyncItem::ALL.iter().all(|i| !SyncPolicy::none().allows(*i)));
    }

    #[test]
    fn from_store_reads_settings() {
        let s = Store::open_in_memory().unwrap();
        assert_eq!(SyncPolicy::from_store(&s).unwrap(), SyncPolicy::default());
        s.set(&keys::SYNC_ITEMS_MEETING_AUDIO, &true).unwrap();
        s.set(&keys::SYNC_ITEMS_DICTATIONS, &false).unwrap();
        let p = SyncPolicy::from_store(&s).unwrap();
        assert!(p.allows(SyncItem::MeetingAudio) && p.allows(SyncItem::Video));
        assert!(!p.allows(SyncItem::Dictations));
    }
}
