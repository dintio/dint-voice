//! Per-track transcripts → one final transcript: speaker labels from
//! diarization, merge by time, labels for the summary and exports, and the
//! LLM summary prompt / parser.

use dint_core::{Id, Meeting, Segment, SegmentState, Speaker, Track};
use dint_plugin::{CompletionRequest, Message, Role, TranscribedSegment};
use serde::Deserialize;
use serde_json::Value;

/// Speaker labels come from diarization only: an engine's own labels (cloud
/// STT) would relabel "Me" or collide across tracks.
pub fn clear_speakers(segs: &mut [TranscribedSegment]) {
    for s in segs {
        s.speaker = None;
    }
}

/// Set `speaker` ("S1", "S2", ...) on each segment from diarization turns.
/// With fewer than two speakers nothing is labelled: one voice on the system
/// track is just "Others".
pub fn label_speakers(segs: &mut [TranscribedSegment], turns: &[dint_engine::SpeakerTurn]) {
    let spans: Vec<(u64, u64)> = segs.iter().map(|s| (s.start_ms, s.end_ms)).collect();
    let assigned = dint_engine::assign_speakers(&spans, turns);
    clear_speakers(segs);
    if assigned.iter().flatten().max().copied().unwrap_or(0) < 2 {
        return;
    }
    for (s, a) in segs.iter_mut().zip(assigned) {
        s.speaker = a.map(|n| format!("S{n}"));
    }
}

/// Merge per-track transcripts by time, with one [`Speaker`] per distinct
/// `speaker` label.
/// Labels are per track ("S1" on the system track); a mixed-track import and a
/// system track never occur in the same meeting, so labels do not collide.
pub fn merge_with_speakers(
    meeting: Id<Meeting>,
    per_track: Vec<(Track, Vec<TranscribedSegment>)>,
) -> (Vec<Speaker>, Vec<Segment>) {
    let mut speakers: Vec<Speaker> = Vec::new();
    for label in per_track.iter().flat_map(|(_, segs)| segs.iter().filter_map(|s| s.speaker.as_ref())) {
        if !speakers.iter().any(|s| &s.label == label) {
            speakers.push(Speaker { id: Id::new(), meeting, label: label.clone(), display_name: None });
        }
    }
    speakers.sort_by_key(|s| dint_store::speaker_order(&s.label));
    let segments = merge_labelled(meeting, per_track)
        .into_iter()
        .map(|(seg, label)| Segment {
            speaker: label.and_then(|l| speakers.iter().find(|s| s.label == l)).map(|s| s.id),
            ..seg
        })
        .collect();
    (speakers, segments)
}

/// Per-track transcripts merged into one final transcript ordered by time
/// (ties: earlier end first, then microphone before system), each segment
/// with its engine speaker label.
fn merge_labelled(
    meeting: Id<Meeting>,
    per_track: Vec<(Track, Vec<TranscribedSegment>)>,
) -> Vec<(Segment, Option<String>)> {
    let mut out: Vec<(Segment, Option<String>)> = per_track
        .into_iter()
        .flat_map(|(track, segs)| {
            segs.into_iter().map(move |s| {
                let seg = Segment {
                    id: Id::new(),
                    meeting,
                    track,
                    speaker: None,
                    start_ms: s.start_ms,
                    end_ms: s.end_ms,
                    text: s.text,
                    state: SegmentState::Final,
                };
                (seg, s.speaker)
            })
        })
        .collect();
    let rank = |t: Track| match t {
        Track::Microphone => 0,
        Track::System => 1,
        Track::Mixed => 2,
    };
    out.sort_by_key(|(s, _)| (s.start_ms, s.end_ms, rank(s.track)));
    out
}

/// Transcript text for the summary; speaker-labelled when several tracks
/// ("Me" / "Others") or several diarized speakers contributed.
pub fn summary_transcript(segments: &[Segment], speakers: &[Speaker]) -> String {
    let multi = segments.iter().any(|s| s.track != segments[0].track || s.speaker.is_some());
    segments
        .iter()
        .map(|s| match segment_label(s, speakers).filter(|_| multi) {
            Some(l) => format!("{l}: {}", s.text),
            None => s.text.clone(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// "Me" for the microphone, "Others" for system audio, nothing for a mix.
pub fn track_label(t: Track) -> Option<String> {
    match t {
        Track::Microphone => Some("Me".into()),
        Track::System => Some("Others".into()),
        Track::Mixed => None,
    }
}

/// Label of a segment: its diarized speaker, else the track label.
pub fn segment_label(seg: &Segment, speakers: &[Speaker]) -> Option<String> {
    seg.speaker
        .and_then(|id| speakers.iter().find(|s| s.id == id))
        .map(Speaker::name)
        .or_else(|| track_label(seg.track))
}

#[derive(Debug, Default, Deserialize)]
struct SummaryJson {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    decisions: Vec<Value>,
    #[serde(default)]
    action_items: Vec<Value>,
    #[serde(default)]
    topics: Vec<Value>,
}

fn value_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Object(o) => {
            let task = o.get("task").and_then(Value::as_str).unwrap_or_default();
            let owner = o.get("owner").and_then(Value::as_str).map(|s| format!(" ({s})")).unwrap_or_default();
            let due = o.get("due").and_then(Value::as_str).map(|s| format!(", due {s}")).unwrap_or_default();
            format!("{task}{owner}{due}")
        }
        other => other.to_string(),
    }
}

/// LLM summary → (suggested title, markdown notes).
pub fn summary_markdown(raw: &str) -> (Option<String>, String) {
    let body =
        raw.trim().trim_start_matches("```json").trim_start_matches("```").trim_end_matches("```").trim();
    let Ok(j) = serde_json::from_str::<SummaryJson>(body) else {
        return (None, raw.trim().to_owned());
    };
    let mut out = j.summary.trim().to_owned();
    for (head, list) in
        [("Decisions", &j.decisions), ("Action items", &j.action_items), ("Topics", &j.topics)]
    {
        if !list.is_empty() {
            out.push_str(&format!("\n\n### {head}\n"));
            for v in list {
                out.push_str(&format!("\n- {}", value_text(v)));
            }
        }
    }
    (j.title.map(|t| t.trim().to_owned()).filter(|t| !t.is_empty()), out)
}

/// The summary request for a transcript (model left empty: the host's
/// `summary` task picks it).
pub fn summary_request(transcript: &str, language: Option<&str>) -> CompletionRequest {
    action_request(MeetingAction::Summary, transcript, language)
}

/// What the AI buttons on a meeting page ask for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeetingAction {
    /// Summary, decisions, action items and topics; stored as the meeting notes.
    Summary,
    ActionItems,
    Decisions,
    FollowUp,
}

impl MeetingAction {
    pub const ALL: [Self; 4] = [Self::Summary, Self::ActionItems, Self::Decisions, Self::FollowUp];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Summary => "summary",
            Self::ActionItems => "action_items",
            Self::Decisions => "decisions",
            Self::FollowUp => "follow_up",
        }
    }

    pub fn parse(s: &str) -> Result<Self, String> {
        Self::ALL.into_iter().find(|a| a.as_str() == s).ok_or_else(|| format!("unknown meeting action '{s}'"))
    }

    fn prompt(self) -> &'static str {
        use dint_llm::prompts as p;
        match self {
            Self::Summary => p::MEETING_SUMMARY,
            Self::ActionItems => p::MEETING_ACTION_ITEMS,
            Self::Decisions => p::MEETING_DECISIONS,
            Self::FollowUp => p::MEETING_FOLLOW_UP,
        }
    }
}

/// The request for a meeting AI action (model left empty: the host's
/// `summary` task picks it). `language` `None`, empty or `auto` = the
/// language of the transcript.
pub fn action_request(action: MeetingAction, transcript: &str, language: Option<&str>) -> CompletionRequest {
    let mut vars = std::collections::HashMap::new();
    let language = language.filter(|l| !l.is_empty() && *l != "auto");
    vars.insert("language", language.unwrap_or("the language of the transcript").to_owned());
    let prompt = dint_llm::prompts::render(action.prompt(), &vars);
    let text: String = transcript.chars().take(120_000).collect();
    CompletionRequest {
        model: String::new(),
        messages: vec![
            Message::text(Role::System, prompt),
            Message::text(Role::User, dint_llm::prompts::transcript_block(&text)),
        ],
        max_tokens: Some(1500),
        temperature: Some(0.2),
        json_schema: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seg(a: u64, b: u64, t: &str) -> TranscribedSegment {
        TranscribedSegment { start_ms: a, end_ms: b, text: t.into(), speaker: None }
    }

    #[test]
    fn merge_segments_by_time_with_speakers() {
        let mid: Id<Meeting> = Id::new();
        let (_, merged) = merge_with_speakers(
            mid,
            vec![
                (Track::Microphone, vec![seg(0, 2_000, "hi"), seg(5_000, 6_000, "fine")]),
                (Track::System, vec![seg(2_500, 4_000, "how are you"), seg(5_000, 5_500, "ok")]),
            ],
        );
        let order: Vec<_> = merged.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(order, ["hi", "how are you", "ok", "fine"]);
        assert!(merged.iter().all(|s| s.state == SegmentState::Final && s.meeting == mid));
        let labels: Vec<_> = merged.iter().map(|s| track_label(s.track)).collect();
        assert_eq!(labels[0].as_deref(), Some("Me"));
        assert_eq!(labels[1].as_deref(), Some("Others"));
        assert_eq!(summary_transcript(&merged, &[]), "Me: hi\nOthers: how are you\nOthers: ok\nMe: fine");
        let (_, mic_only) =
            merge_with_speakers(mid, vec![(Track::Microphone, vec![seg(0, 1, "a"), seg(1, 2, "b")])]);
        assert_eq!(summary_transcript(&mic_only, &[]), "a\nb");
        assert_eq!(summary_transcript(&[], &[]), "");
    }

    #[test]
    fn diarized_system_track_gets_speakers() {
        let turn = |start_ms, end_ms, speaker| dint_engine::SpeakerTurn { start_ms, end_ms, speaker };
        let mut system =
            vec![seg(1_000, 3_000, "hello"), seg(4_000, 6_000, "hi there"), seg(7_000, 8_000, "bye")];
        // The model's speaker 2 talks first; labels follow order of appearance.
        label_speakers(&mut system, &[turn(900, 3_100, 2), turn(3_900, 6_200, 1), turn(6_900, 8_000, 2)]);
        let labels: Vec<_> = system.iter().map(|s| s.speaker.as_deref()).collect();
        assert_eq!(labels, [Some("S1"), Some("S2"), Some("S1")]);

        let mid: Id<Meeting> = Id::new();
        let (speakers, merged) = merge_with_speakers(
            mid,
            vec![(Track::Microphone, vec![seg(3_200, 3_800, "me too")]), (Track::System, system)],
        );
        assert_eq!(speakers.iter().map(|s| s.label.as_str()).collect::<Vec<_>>(), ["S1", "S2"]);
        assert!(speakers.iter().all(|s| s.meeting == mid));
        assert_eq!(
            summary_transcript(&merged, &speakers),
            "Speaker 1: hello\nMe: me too\nSpeaker 2: hi there\nSpeaker 1: bye"
        );
        let named: Vec<Speaker> = speakers
            .iter()
            .map(|s| Speaker { display_name: (s.label == "S2").then(|| "Bob".into()), ..s.clone() })
            .collect();
        assert_eq!(segment_label(&merged[2], &named).as_deref(), Some("Bob"));
        assert_eq!(segment_label(&merged[1], &named).as_deref(), Some("Me"));
    }

    #[test]
    fn single_voice_is_not_split() {
        // An engine label ("A") never survives: one voice is just "Others".
        let mut segs = vec![TranscribedSegment { speaker: Some("A".into()), ..seg(0, 1_000, "solo") }];
        clear_speakers(&mut segs);
        assert_eq!(segs[0].speaker, None);
        segs[0].speaker = Some("A".into());
        label_speakers(&mut segs, &[dint_engine::SpeakerTurn { start_ms: 0, end_ms: 1_000, speaker: 3 }]);
        assert_eq!(segs[0].speaker, None);
        label_speakers(&mut segs, &[]);
        assert_eq!(segs[0].speaker, None);
        let (speakers, merged) = merge_with_speakers(Id::new(), vec![(Track::System, segs)]);
        assert!(speakers.is_empty());
        assert_eq!(segment_label(&merged[0], &speakers).as_deref(), Some("Others"));
    }

    #[test]
    fn speaker_labels_sort_naturally() {
        let mut v = vec!["S10", "S2", "S1"];
        v.sort_by_key(|l| dint_store::speaker_order(l));
        assert_eq!(v, ["S1", "S2", "S10"]);
    }

    #[test]
    fn summary_json_to_markdown() {
        let raw = r#"```json
{"title":"Budget","summary":"We set the budget.","decisions":["Go"],"action_items":[{"owner":"Ann","task":"Send mail","due":null}],"topics":[]}
```"#;
        let (title, md) = summary_markdown(raw);
        assert_eq!(title.as_deref(), Some("Budget"));
        assert!(md.starts_with("We set the budget."));
        assert!(md.contains("### Decisions\n\n- Go"));
        assert!(md.contains("- Send mail (Ann)"));
        assert!(!md.contains("Topics"));
        assert_eq!(summary_markdown("plain words"), (None, "plain words".into()));
    }

    #[test]
    fn summary_request_shape() {
        let r = summary_request("Me: hi", Some("nl"));
        assert!(r.model.is_empty(), "the host's summary task picks the model");
        assert_eq!(r.messages.len(), 2);
        assert_eq!(r.max_tokens, Some(1500));
    }

    #[test]
    fn meeting_actions_parse_and_use_their_prompt() {
        for a in MeetingAction::ALL {
            assert_eq!(MeetingAction::parse(a.as_str()), Ok(a));
        }
        assert!(MeetingAction::parse("rm -rf").is_err());
        let sys = |a, lang| format!("{:?}", action_request(a, "Me: hi", lang).messages[0]);
        assert!(sys(MeetingAction::ActionItems, Some("nl")).contains("action points of this meeting in nl"));
        assert!(sys(MeetingAction::Decisions, None).contains("decisions made in this meeting"));
        assert!(sys(MeetingAction::FollowUp, Some("auto")).contains("in the language of the transcript"));
        let user = format!("{:?}", action_request(MeetingAction::FollowUp, "Me: hi", None).messages[1]);
        assert!(user.contains("<transcript>") && user.contains("Me: hi"), "{user}");
    }
}
