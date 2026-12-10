//! Fill a data directory with sample data for UI development:
//! `DINT_VOICE_DATA_DIR=/tmp/dv cargo run -p dint-store --example seed`
use dint_core::*;
use dint_store::{DataDirs, Store};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Never seed the real user database by accident.
    let Some(dir) = std::env::var_os("DINT_VOICE_DATA_DIR").filter(|d| !d.is_empty()) else {
        return Err("set DINT_VOICE_DATA_DIR to a scratch directory".into());
    };
    let dirs = DataDirs::at(dir);
    dirs.create_all()?;
    let store = Store::open(&dirs.database())?;
    let now = now();
    for (i, (text, app)) in [
        ("Hoi Bart, ik stuur je de offerte morgen voor tien uur.", "com.tinyspeck.slackmacgap"),
        ("Can we move the sync with the Nairobi team to Thursday?", "com.microsoft.teams2"),
        ("Actiepunten: contract nalopen, factuur sturen, demo plannen.", "com.apple.Notes"),
    ]
    .into_iter()
    .enumerate()
    {
        store.insert_dictation(&Dictation {
            id: Id::new(),
            created_at: now - time::Duration::minutes(10 * i as i64),
            raw_text: text.into(),
            final_text: text.into(),
            language: Some(if i == 1 { "en" } else { "nl" }.into()),
            target_app: Some(app.into()),
            insert_method: Some(InsertMethod::Accessibility),
            duration_ms: 3000,
            model: None,
            audio: None,
            voice_mode: None,
            engine: None,
        })?;
    }
    let m = Meeting {
        id: Id::new(),
        title: "Weekstart".into(),
        started_at: now - time::Duration::hours(2),
        ended_at: Some(now - time::Duration::hours(1)),
        status: MeetingStatus::Ready,
        source: MeetingSource::Desktop,
        notes: String::new(),
        updated_at: now,
    };
    store.insert_meeting(&m)?;
    store.upsert_segment(&Segment {
        id: Id::new(),
        meeting: m.id,
        track: Track::System,
        speaker: None,
        start_ms: 65_000,
        end_ms: 70_000,
        text: "De offerte voor het café gaat vrijdag de deur uit.".into(),
        state: SegmentState::Final,
    })?;
    println!("seeded {}", dirs.root().display());
    Ok(())
}
