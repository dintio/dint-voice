//! Live (draft) transcript while a meeting records: the worker and its pure
//! planners live in [`dint_meetings::live`]; this module is the app's sink
//! (store the drafts as non-final segments, emit [`TRANSCRIPT_EVENT`]).

use dint_core::{Id, Meeting, Segment};
pub use dint_meetings::live::{LiveConfig, LiveEngine, LiveTrack, LiveWorker, event_payload};
use tauri::{AppHandle, Emitter as _, Manager as _};

use crate::state::AppState;

/// Event with new draft segments.
pub const TRANSCRIPT_EVENT: &str = "meeting-transcript";

/// [`dint_meetings::live::LiveSink`] that stores draft segments and emits them to the UI.
pub struct AppLiveSink(pub AppHandle);

impl dint_meetings::live::LiveSink for AppLiveSink {
    fn publish(&self, meeting: Id<Meeting>, segments: Vec<Segment>) {
        {
            let state = self.0.state::<AppState>();
            let store = state.store();
            for s in &segments {
                if let Err(e) = store.upsert_segment(s) {
                    tracing::debug!("storing live segment: {e}");
                }
            }
        }
        let _ = self.0.emit(TRANSCRIPT_EVENT, event_payload(meeting, &segments));
    }
}
