# Glossary

Domain terms used in the code and in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md), one line each.

## Recordings (`dint-recording`, `apps/desktop/src/recording.rs`)

| Term | Meaning |
|---|---|
| Recording kind | Meeting (mic + system audio), screen (video + mic) or camera (ffmpeg webcam + mic); one at a time (`dint_recording::Kind`). |
| Session controller | `dint_recording::RecordingController`: the single active recording slot and its lifecycle (start, pause, stop, abort, shutdown). |
| Starting reservation | The slot is taken (`Phase::Starting`) before devices open, so concurrent starts fail fast without holding a lock across slow work. |
| Kind adapter | `KindAdapter` / `ActiveKind`: per-kind code plugged into the controller (tracks, rows, status payload, post-processing). |
| Status payload | `recording::StatusPayload`: the typed status DTO a kind emits on `meeting-status` / `screen-status` / `camera-status` (the controller's payload type parameter). |
| Post work | The kind's work after the recording stopped (mux, `video_files` row, meeting transcription), run on a background thread. |
| Recording control | `dint_recording::RecordingControl`: one decision point for dictation + recordings behind every entry point (UI, tray, overlay, shortcuts, control socket, deep links). |
| Control snapshot | `ControlSnapshot`: dictation phase plus the active recording kind/phase; subscribers (tray, overlay, keep-awake) get it on change. |
| Start guard | `Dictator::set_start_guard`: refuses a dictation start (`Error::Blocked`) while a recording runs. The other way round, a recording's precheck refuses while the dictation is `Starting` (device opening) or `Recording`. |

## Meetings (`dint-meetings`)

| Term | Meaning |
|---|---|
| Meeting pipeline | `dint_meetings::MeetingPipeline`: audio → per-track transcription → diarization → merged final transcript → summary → `ready`/`failed`; also import and export. No Tauri. |
| Pipeline host | `dint_meetings::PipelineHost`: what the pipeline asks of its host (progress, finished payload, notification, summary completion); the app's `TauriHost`, a fake in tests. |
| Accurate pass | The post-recording transcription of every track in ~30 s VAD chunks; replaces the live drafts. |
| Live draft | Non-final (`Committed`) segment from `dint_meetings::live::LiveWorker` while recording, delivered to a `LiveSink`. |
| Default title | `Meeting <day> <mon> <hh:mm>`; only titles still starting with `Meeting ` are replaced by the summary's title. |

## AI (`dint-ai`)

| Term | Meaning |
|---|---|
| Text job | `dint_ai::TextJob`: one dictation's text run: registry pipeline, then the LLM cleanup outside the registry lock, then correction/finalize; the voice mode travels explicitly in `TextContext.voice_mode`. |
| Provider resolver | `dint_ai::Resolver`: the one place that turns task / voice mode / overrides into provider + model + key, cached per resolved choice. |
| Overrides | `dint_ai::Overrides`: provider/model a caller wants instead of the task's configured choice (empty = not set), e.g. from a voice mode. |
| STT choice | `dint_ai::stt_choice`: the cloud speech engine + model to use instead of the local one (on, consented, registered); shared by dictation and meetings. |
| Cleanup step | `dint_ai::CleanupStep`: `Off`, `Auto` (dictation: only with a mode prompt and the AI cleanup switch on) or `Explicit` (user asked; ignores the switch). |
| Text env | `dint_ai::TextEnv`: where a text job gets its LLM (the host implements it on top of the resolver; tests use a closure). |
| AI cleanup switch | The enabled state of the built-in `io.dint.llm-cleanup` plugin (`CLEANUP_PLUGIN_ID`): the user-visible on/off for `CleanupStep::Auto`. |

## Settings (`dint-store::settings`, `apps/desktop/src/settings_sync.rs`)

| Term | Meaning |
|---|---|
| Setting key | `dint_store::SettingKey<T>`: a typed key with its default and scope; the only way to read/write settings (`get_or_default`, `set`, `get_json`/`set_json`). |
| Key registry | `dint_store::keys::ALL`: every known setting key; `get_settings` returns them with defaults and the generic `set_setting` accepts only these. |
| User/Device scope | `Scope::User` keys sync between devices (language, modes, retention); `Scope::Device` keys never sync (microphone, shortcuts, window bounds). |
| Dedicated setting | A key owned by its own command (`llm.*` → `ai_settings_set`, `sync.*`, `notifications.*`, shell settings, …); the generic `set_setting` refuses it. |
| Settings dispatcher | `settings_sync`: after any settings write (UI, `set_setting`, control API, sync merge) re-applies dictation, tray, theme, overlay, notifications and AI. |

## Dictation and plugins (`dint-dictation`, `dint-engine`, `dint-llm`)

| Term | Meaning |
|---|---|
| Insert-with-fallback | `dint_dictation::Inserter`: tries the available `text-inserter`s (last working, then the app's preference, then priority order; a panic counts as a failure); also used outside dictations via `Dictator::insert_text`. |
| InsertPreferences | `dint_dictation::InsertPreferences`: the remembered inserter that last worked per target app. |
| Local/Cloud engine id | Registry ids of speech engines: `dint_engine::local_engine_id()` (on-device) and `dint_llm::cloud_engine_id(provider)` (`io.dint.stt.<provider>/cloud`, tested with `is_cloud_engine`). |

## IPC (`apps/desktop/src/contract.rs`, `apps/desktop/ui/src/gen/`)

| Term | Meaning |
|---|---|
| IPC contract | Command names, event names and DTO types generated from Rust (`ts-rs`) into `ui/src/gen/{types,commands,events}.ts`; `cargo test -p dint-voice contract` regenerates and fails when stale. |
| FinishedPayload | `dint_meetings::FinishedPayload`, payload of `meeting-finished` / `screen-finished` / `camera-finished`: `{ id, error?, state? }`. |
| Event const | Every emitted event name is a `pub const *_EVENT` in Rust and listed in the contract's `EVENTS` table with its payload type (tests reject bare literals). |
| Live status | UI hook `useLiveStatus`: fetch a status once, then follow its status event (and reload on the finished event). |
