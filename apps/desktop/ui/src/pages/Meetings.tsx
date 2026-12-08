import { useEffect, useState } from "react";
import { api, errorText, shortTime, type Meeting } from "../api";

export function MeetingsPage() {
  const [meetings, setMeetings] = useState<Meeting[] | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    api
      .listMeetings()
      .then(setMeetings)
      .catch((e) => setError(errorText(e)));
  }, []);

  return (
    <section className="page">
      <header className="page-header">
        <h1>Meetings</h1>
      </header>
      {error && <div className="error">{error}</div>}
      <div className="list">
        {meetings === null ? null : meetings.length === 0 ? (
          <div className="empty">
            <h2>No meetings yet</h2>
            <p className="muted">Meeting recording (microphone + system audio) arrives in phase 4.</p>
          </div>
        ) : (
          meetings.map((m) => (
            <div className="row" key={m.id}>
              <div className="row-main">
                <div className="row-text">{m.title || "Untitled meeting"}</div>
                <div className="row-meta">
                  {shortTime(m.startedAt)} · {m.source}
                </div>
              </div>
              <span className={`tag status-${m.status}`}>{m.status}</span>
            </div>
          ))
        )}
      </div>
    </section>
  );
}
