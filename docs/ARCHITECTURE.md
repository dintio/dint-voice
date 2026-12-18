# Architecture

This document describes how the code is organised. The product plan (Dutch) is in [PLAN.md](PLAN.md); the detailed design per area is in [plan/](plan/) (see PLAN.md §14).

## Workspace

```
dint-voice/
├── package.json        pnpm workspace root (@tauri-apps/cli): `pnpm tauri dev` / `pnpm tauri build`
├── apps/
│   └── desktop/        Tauri 2 app (crate + binary `dint-voice`): windows, tray, commands, wiring
│       ├── tauri.conf.json   app id `io.dint.voice`, bundling, updater endpoint + public key, `dint` deep-link scheme
│       ├── src/        Rust side: thin adapter over the host-service crates (module map below)
│       └── ui/         Frontend (pnpm package `dint-voice-ui`): Vite + React + TypeScript, built to ui/dist
├── crates/             Framework-neutral library crates (`dint-*`), see the crate map
├── script/             Developer, CI and release scripts
└── docs/
```

Workspace members: `apps/desktop` and `crates/*` (root `Cargo.toml`).

## Crate map

| Crate | Responsibility | Kind |
|---|---|---|
| `core` | Domain model: ids (UUIDv7), dictations, meetings, segments, recording state, live transcript buffer. No I/O. | domain |
| `store` | SQLite storage (WAL, FTS5), migrations, data directories (`DataDirs`), media bookkeeping | host service |
| `plugin` | Plugin API (extension points), `Registry`/`Registrar`, text pipeline, events, built-ins (`normalize`, `vocabulary`, `commands`, `markdown-export`), process-plugin host | plugin API |
| `capture` | Microphone capture (cpal), downmix + resampling, reliable recording (lock, `session.json` sidecar, WAV writer) | built-in plugin (`audio-source`) |
| `engine` | On-device speech recognition with transcribe-cpp (GGUF), model catalogue and downloads | built-in plugin (`speech-engine`) |
| `dictation` | Dictation session: shortcut → audio → speech → text pipeline → insertion → history event; insert-with-fallback over the `text-inserter`s (`Inserter`). No platform code. | orchestration |
| `insertion` | Live typing into the focused field without activating any app (macOS Accessibility; enigo elsewhere), paste fallback | built-in plugin (`text-inserter`) |
| `shortcuts` | Global shortcuts incl. modifier-only push-to-talk and key-up (handy-keys) | built-in plugin (`shortcut-source`) |
| `shell` | Desktop shell logic: geometry, overlay placement, window state, tray menu model, ordered shutdown, autostart, overlay state machine, power/keep-awake | host service |
| `ipc` | Single-instance lock, control socket (JSON-RPC), strict `dint://` parser, and the `dint` CLI binary | host service + binary |
| `clipboard` | Deliberate copy and the paste fallback (snapshot → paste → restore) | host service |
| `secrets` | API keys, tokens, device keys: OS keychain, encrypted file vault as fallback | host service |
| `net` | Shared HTTP client (profiles, retries, backoff) for all host network traffic | host service |
| `llm` | AI providers: OpenAI-compatible (OpenAI, OpenRouter, Groq, Ollama, LM Studio, LiteLLM, custom), Anthropic, CLIProxyAPI (+ management/OAuth), cloud STT (`/v1/audio/transcriptions`) | built-in plugins (`llm-provider`, `speech-engine`) |
| `notify` | Notification policy (per-kind switches, redaction, dedupe, rate limits, quiet hours), localized messages, in-app history | host service |
| `diag` | Logging (rolling files, redaction), `Sensitive<T>`, diagnostic bundle, crash reports | host service |
| `exec` | The only place that starts external programs: allowlist, SHA-256 check, no shell, clean env | host service |
| `probe` | System profile (OS, display server, RAM, CPU, locale) and derived feature support / model advice | host service |
| `media` | Waveform peaks, level meter/silence, VAD, RNNoise filter, subtitles (SRT/WebVTT) | host service |
| `ai` | Provider resolution (`Resolver`: task / voice-mode / explicit overrides → provider + model + kind, cached; `stt_choice` for cloud STT) and the text job (`TextJob`: pipeline → LLM cleanup with budget + accept guard); `AiSettings` snapshot; the `io.dint.llm-cleanup` switch plugin | host service + built-in plugin |
| `modes` | Voice modes (language, STT choice, processors, LLM prompt, insert behaviour) and app/site rules; TOML import/export | host service |
| `sync` | Persistent, content-addressed, resumable upload queue; targets: HTTP (tus-like) and folder | host service |
| `video` | Screen recording: `VideoSource` (synthetic; macOS ScreenCaptureKit behind feature `sck`), frame pacer, ffmpeg encoder sidecar, fMP4 repair | host service |
| `meetings` | The meeting pipeline (`MeetingPipeline`): accurate transcription per track (VAD chunks), diarization, merge by time, LLM summary, import (ffmpeg via `exec` for non-WAV), export (md/txt/srt/vtt/json) and the live draft worker; the host plugs in through `PipelineHost`; see [Meeting pipeline](#meeting-pipeline) | orchestration |
| `recording` | One recording session controller for meeting / screen / camera (`RecordingController`) and the `RecordingControl` behind every start/stop entry point; see [Recordings](#recordings) | orchestration |
| `agents` | Agent Bridge: drives Claude Code, Codex, Gemini (ACP) and Sevi Desktop on this machine through their headless protocols (sans-I/O codecs), approvals, voice lines and spoken commands, token-guarded API + web client for the phone, agent hooks; `dint-agents` binary. See [plan/09-agents.md](plan/09-agents.md) | host service + binary |

Dependency rules:

```
apps/desktop (Tauri) ──► all dint-* crates
dictation ──► ai, plugin, modes, core  capture / engine / insertion ──► plugin, core
ai ──► plugin, llm, modes, net, secrets, store
shortcuts ──► plugin                  llm ──► plugin, net
video ──► capture, core               sync ──► store, core      modes ──► store
recording ──► capture, store, core
meetings ──► ai, capture, engine, exec, llm, media, notify, plugin, store, core
store / media ──► core                diag ──► probe            plugin ──► core
core ──► (nothing of ours)
```

- **`ai` is the only place that picks an LLM / cloud STT provider.** `dictation`, the desktop commands and meetings ask `dint_ai::Resolver` / `stt_choice`; `ai` never depends on `dictation`, `recording` or the app. The cloud engine id is `dint_llm::cloud_engine_id` (one definition).
- **`recording` owns the recording lifecycle, not the devices' details.** It depends on `capture`, `store` and `core` only; kind-specific work (ScreenCaptureKit, ffmpeg, transcription) and dictation reach it through the `KindAdapter`, `DictationPort` and `SessionPort` traits implemented in `apps/desktop`. Nothing below `apps/desktop` depends on `recording`.
- **`meetings` owns what happens to meeting audio, not how it was recorded.** It never depends on `recording` or the app; the host supplies progress/finished events, notifications and the summary completion through `PipelineHost`, and live drafts go to a `LiveSink`. The speech engine choice is the same `dint_ai::stt_choice` rule dictation uses.
- **Host-service crates are framework-neutral.** No crate under `crates/` depends on Tauri or any UI framework; only `apps/desktop` does. The same crates serve the future server, the `dint` CLI and the mobile core.
- **Platform code lives behind traits** (`dint-plugin` extension points, or a crate's own trait such as `SecretStore`, `Autostart`, `VideoSource`, `SyncTarget`), each with a fake for tests.

## Plugins first

Every feature is reached through an extension point in `crates/plugin` (speech engine, audio source, text inserter, shortcut source, context provider, text processor, LLM provider, voice command, exporter, event subscriber). Built-in features are plugins that register through the same `Registrar` as third-party plugins. The app only talks to the `Registry`, never to a concrete implementation.

```
apps/desktop ──► Registry ──► built-in plugins (Rust, in-process)
                     └──────► process plugins (any language, JSON-RPC over stdio)
                     └──────► WASM plugins (planned, sandboxed)
```

Details, permissions, the built-in plugin list and the protocol: [PLUGINS.md](PLUGINS.md).

## Desktop app (`apps/desktop`)

The Tauri layer is a thin adapter. Each module owns one area and declares its commands with `module_commands!` (`macros.rs`); `main.rs` routes every `invoke` to the module that lists the command (`HANDLERS`, with a test that command names are unique).

| Module | Area | Commands | Events (Rust → UI) |
|---|---|---|---|
| `commands` | History, search, plugins, settings, app info, vocabulary | `app_info`, `list_dictations`, `search`, `delete_dictation`, `list_meetings`, `list_plugins`, `set_plugin_enabled`, `get_settings`, `set_setting`, `history_page`, `dictation_versions`, `update_dictation_text`, `copy_dictation`, `paste_dictation`, `improve_dictation`, `export_dictations`, `list_vocabulary`, `save_dictionary_entry`, `delete_dictionary_entry`, `save_snippet`, `delete_snippet`, `import_vocabulary_csv`, `export_vocabulary_csv` | – |
| `dictation` | Dictation runtime, shortcut, models | `dictation_status`, `start_dictation`, `stop_dictation`, `cancel_dictation`, `apply_dictation_settings`, `dictation_setup`, `request_accessibility`, `download_model`, `cancel_download` | `dictation-status`, `model-download`, `dictations-changed` |
| `windows` | Main, settings, overlay, quick-action windows; placement; theme; file drop | `shell_settings`, `set_shell_setting`, `overlay_view`, `overlay_action`, `show_quick`, `hide_quick`, `quick_state`, `quick_action`, `open_settings_window` | `overlay-view`, `theme-changed`, `import-status` |
| `tray` | Tray icon and menu | – | – |
| `control` | Single instance, CLI control socket, deep links | `cli_path` | `pair-request`, `oauth-callback` |
| `lifecycle` | Autostart, ordered shutdown, keep-awake | `get_autostart`, `set_autostart`, `quit_app` | – |
| `recording` | Host side of `dint-recording`: managed `Recordings` (controller) and `Control` (`RecordingControl`), store adapter, event sink, dictation/session ports, error mapping | – | (forwards `meeting-status`, `screen-status`, `camera-status`) |
| `ai/` (`config`, `modes`) | AI settings persistence, `AiShared` (resolver, keys, vocabulary; the dictator's `TextEnv`), voice mode selection, commands. Logic lives in `dint-ai` | `ai_settings_get`, `ai_settings_set`, `set_api_key`, `has_api_key`, `delete_api_key`, `list_models`, `test_provider`, `ai_complete`, `cliproxy_login_start`, `cliproxy_login_status`, `cliproxy_accounts`, `cliproxy_remove`, `list_modes`, `save_mode`, `delete_mode`, `list_rules`, `save_rules`, `import_modes`, `import_modes_text`, `export_modes`, `set_default_mode`, `set_mode_override`, `test_mode` | `ai-changed` |
| `ops` | Notifications, diagnostics, system probe, logging setup | `get_notification_settings`, `set_notification_settings`, `notification_history`, `clear_notification_history`, `diagnostics_preview`, `diagnostics_bundle`, `open_logs_folder`, `system_info`, `get_diagnostics_settings`, `set_diagnostics_settings`, `notify_update_available` | `notifications-changed` |
| `media` | `dint-media://` playback, waveform, storage, retention, camera commands | `waveform`, `storage_info`, `run_retention_now`, `camera_devices`, `camera_start`, `camera_stop`, … | `camera-status`, `camera-finished` |
| `meetings` (+ `meetings/live`, `screen`, `camera`) | Meeting, screen and camera recording kinds (adapters for `dint-recording`), crash recovery, the meeting commands, `TauriHost` (the `PipelineHost` over `AppHandle`) and the live-draft sink; transcription, summaries, import and export run in `dint-meetings` | `meeting_start`, `meeting_stop`, `meeting_pause`, `meeting_status`, `get_meeting`, `update_meeting`, `delete_meeting`, `import_audio`, `recover_meeting`, `meeting_ai_action`, `export_meeting`, `recording_info`, `screen_targets`, `screen_start`, `screen_stop`, `screen_pause`, `screen_status`, `list_recordings`, `transcribe_recording`, `delete_recording_files`, `open_screen_permission` | `meeting-status`, `meeting-finished`, `screen-status`, `screen-finished` |
| `sync` | Upload queue / folder sync | `get_sync_settings`, `set_sync_settings`, `pick_sync_folder`, `set_sync_token`, `sync_status`, `sync_now`, `test_connection` | `sync-status` |
| `settings_sync` | Settings-changed dispatcher: re-applies dictation, tray, theme, overlay, notifications and AI after any settings write (UI, `set_setting`, control API, sync merge) | – | `theme-changed`, `ai-changed` |
| `plugins` | Builds the registry at startup (no commands) | – | – |
| `state` | `AppState`: data dirs, store, registry, shared AI config | – | – |

## IPC rules

The webview has no `fs:`, `sql:`, `http:`, `shell:`, `store:` or similar capabilities; it only calls our own commands (plan 08).

- **Commands** (`#[tauri::command]`) for actions and queries: request → response.
- **Events** (`emit` / `listen`) for status: few messages, small JSON (table above).
- **Channels** (`tauri::ipc::Channel<T>`) for streams with many messages (transcript deltas, levels, peaks, progress); the frontend creates the channel and passes it to a `subscribe_*` command. No module uses channels yet; model-download progress is still an event.
- **Raw audio or video never crosses IPC.** Recording, encoding and processing happen in Rust.
- **Playback** goes through the custom URI scheme `dint-media://` (`media::SCHEME`) with HTTP `Range` support (206 / 416, at most 4 MiB per open-ended range). Paths are relative to the data directory, limited to `audio/` and `video/`, and resolved without leaving the root (no `..`, absolute paths or escaping symlinks). The CSP allows `dint-media:` only for `img-src`, `media-src` and `connect-src`.
- **AI provider resolution** has one entry point, `dint_ai::Resolver`, used by:
  - `AiConfig::build`
  - `ai::complete` (meeting summaries, through `TauriHost::summarise`)
  - the voice-mode cleanup
  - `list_models`/`test_provider`
  - the CLIProxyAPI management client
  - cloud STT (`resolve_stt` and `stt_choice`, so dictation and the meeting accurate pass pick the same engine and `stt.cloud_model`)

  Rules:
  - **Provider:** the override (voice mode or explicit), else the `llm.tasks.<task>` provider, else `llm.provider`.
  - **Model:** the override, else the task model, else `llm.model` when the provider is the global one; no model is an error.
  - **Base URL:**
    - `cliproxy` → `llm.cliproxy.base_url` + `/v1`.
    - The global provider and the self-hosted kinds `custom` and `litellm` (also when used as a task or mode override) → `llm.base_url`.
    - Any other kind → its built-in default.
  - **Cache:** providers are cached per (kind, base URL, key hash, local-only) and cleared on every settings or key change.
- **Text job** (`dint_ai::TextJob`): "apply a voice mode to text".
  - **Inputs:** text, `TextContext`, an explicit `Option<VoiceMode>`, pipeline selection (all / stages / skip), cleanup step (off / auto / explicit), budget, max length change.
  - **Output:** text, `changed_by`, `errors` and a `CleanupOutcome`.
  - The LLM call never runs while the registry lock is held.
  - **Callers:**
    - `Dictator::finish_batch`: everything, auto cleanup, `llm.cleanup.*` limits.
    - The live commit: normalize only.
    - `improve_text` (`ai_complete`, `improve_dictation`) and `test_mode`: no pipeline, explicit cleanup, 30 s budget.
  - **No global "active mode":** the session hook puts the mode in `DictationConfig.voice_mode`. Its id is stored with the dictation (`Dictation.voice_mode` / `engine`, in the existing `dictations` columns) and read back by id (`Store::dictation_voice_mode`).
- **The webview never talks to providers.** All network traffic goes through `dint-net` in Rust.

## Windows

| Label | What | Notes |
|---|---|---|
| `main` | Main window (history, meetings, settings pages) | From `tauri.conf.json`, hidden at start; geometry restored from `window.main` and clamped to the monitors; closing hides it (the app stays in the tray); files dropped on it are imported as meetings |
| `settings` | Standalone settings window | Created lazily (`index.html#/settings`), geometry in `window.settings` |
| `overlay` | Recording overlay | Transparent, undecorated, always on top, never focusable; driven by `dint_shell::overlay::OverlayModel`, placed by `dint_shell::placement::place` (caret → cursor → edge → tray) |
| `quick` | Quick-action popup | Small frameless popup at the mouse cursor (`show_quick`), hidden on blur / Escape |

Our own windows must never take focus while dictating (live insertion goes to the focused app).

## Startup and shutdown

Startup (`main.rs`):

1. Locate and create the data directories (`DataDirs::from_env_or_platform`).
2. Logging + crash hook (`ops::init_logging` → `dint-diag`).
3. Single-instance lock (`control::acquire`): a second launch forwards its argv (CLI flags, deep links) to the primary and exits.
4. Open the store (migrations) and crash recovery (`recover_interrupted`).
5. Load plugins (`plugins::load`), emit `app.started`.
6. Build Tauri: plugins (updater, process, notification, dialog, opener, deep-link), state, `invoke` router, `dint-media` protocol.
7. `setup`, in order: `ops` → `ai` → dictation `Runtime` → `windows` → `tray` → `recording` (controller, `RecordingControl`, dictation start guard) → `media` (retention thread) → `meetings` → `sync` → `lifecycle` (recording watch) → `control` (serves the control socket).

Shutdown (`lifecycle.rs`):

- Closing the last window never quits; only an explicit quit (tray, `dint quit`, `quit_app`) does. `on_exit_requested` prevents other exits.
- On `RunEvent::Exit`: save all window geometry, drop the keep-awake assertion, then the `dint_shell::lifecycle::ShutdownCoordinator` runs its participants in order: **recordings** (`order::RECORDING`: the controller stops whatever records with `StopReason::Shutdown` and waits for mux / video rows until the participant deadline minus a 4 s reserve for the later participants, at most 10 s; the `video_files` row is written before the mux, so an interrupted mux still leaves a playable fMP4 row, and `*.mux.mp4` leftovers are swept at start-up; meeting transcription is not waited for, an unfinished meeting is recovered) → **dictation runtime** (`order::ENGINE`) → **plugins** (`order::PLUGINS`, stops plugin processes). The total budget is `lifecycle.shutdown_timeout_ms` (default 15 s). If setup did not run, a minimal fallback stops the runtime and the plugins.
- While any recording (meeting, screen, camera) runs, a keep-awake assertion (`dint_shell::power`) is held. Keep-awake, the meeting overlay and the tray follow `RecordingControl::subscribe` (no polling).

## Recordings

`crates/recording` (framework neutral, no Tauri) owns the recording lifecycle once:

- **`RecordingController`**: one active slot for meeting / screen / camera. `start` reserves the slot (`Starting`) under a short lock, then runs the slow work (devices, ffmpeg, files) without holding it; a second start gets `Busy`. It writes the `recordings` row (`start_recording`, `set_recording_state` on Recording/Paused, `finish_recording` with Done/Failed and the `StopReason`), runs the ticker and the status loop (aborts, notices, kind polls), stops with a reason, pauses/resumes, and runs the kind's post-processing on a background thread. `shutdown(deadline)` refuses new starts, stops with `StopReason::Shutdown` and waits for post-processing. Events go to a callback (`SessionEvent::Status` / `Changed` / `PostDone`), which the app forwards to the existing Tauri events.
- **Kinds are adapters** (`KindAdapter` + `ActiveKind`) in `apps/desktop/src/meetings*`: they supply tracks and writers (`prepare`), extra rows (`persist_before/after`), status payloads (the controller is generic over the payload type; the app uses `recording::StatusPayload`, its typed `MeetingStatusDto` / `ScreenStatusDto` / `CameraStatusDto` from the IPC contract) and post-finish work (meeting: transcription; screen/camera: mux + `video_files` row). Video writers start at the session t0 through `TrackWriter::begin`.
- **`RecordingControl`**: the one place that decides what start / stop / toggle / pause / cancel do, for every entry point (UI commands, tray, overlay, quick panel, global shortcuts, control socket, deep links). It sits over a `DictationPort` and a `SessionPort`, keeps dictation and recordings mutually exclusive (also for shortcut dictation through the `Dictator` start guard; the recording-side check runs after the slot reservation), and notifies subscribers when the combined `ControlSnapshot` changes. Errors are one `RecordingError` whose `ErrorKind` maps to the control socket's kinds (Busy → `busy`, NotActive/Unsupported → `unsupported`, Unavailable/Failed → `internal`).

## Meeting pipeline

`crates/meetings` (framework neutral, no Tauri) turns a meeting's audio into a transcript and summary:

- **`MeetingPipeline::new(&Mutex<Store>, &DataDirs, &RwLock<Registry>)`** borrows the host's shared state.
  - `process(meeting, host)`: transcribe the saved audio files; `process_audio(meeting, audio, opts, host)` for an explicit track list (post-recording). Each track is cut into ~30 s VAD chunks (16 kHz mono), transcribed with the engine from `pick_engine` (cloud STT per `dint_ai::stt_choice`, else the local engine + installed `dictation.model`), the system / mixed track diarized when `meetings.diarize` is on and its model installed, then merged by time ("Me" / "Others" / "Speaker N"). Final segments replace the drafts in one transaction; a summary is requested; the meeting ends `ready` (or `failed` when no track could be transcribed); then `MeetingReady` and the registered exporters run.
  - `import(file, opts, host)` = `create_import` (meeting row `import`/`processing`, title from the file name) + `import_into` (16 kHz WAV copy under `audio/`, ffmpeg through `dint-exec` for non-WAV, then `process_audio`).
  - `export(id, format)` and the free `dint_meetings::export(&Store, id, format)` / `export_doc` for meetings and dictations (used by sync and the control socket without an `AppHandle`).
- **`PipelineHost`**: `progress(meeting, done, total)` (→ `meeting-status` with `progress`), `finished(FinishedPayload)` (→ `meeting-finished`), `notify(Notification)` (→ `ops::notify`), `summarise(CompletionRequest) -> Result<String>` (→ `ai::complete(app, "summary", …)`). The summary title replaces the meeting title only while it still starts with `Meeting ` (the default title).
- **Live drafts** (`dint_meetings::live`): `LiveWorker` taps the growing WAV files, plans windows (`plan_round`, `complete_speech`) and hands `Committed` segments to a `LiveSink`; the app's `AppLiveSink` stores them and emits `meeting-transcript`.
- The `dint transcribe` CLI still runs through the app (the CLI binary has no engines, models or AI keys), so `--headless` is not honoured yet.

## Single instance, `dint` CLI and deep links

- **Single instance** (`dint-ipc`): the first process for a data directory takes `run/instance.lock` and serves the control API on `run/instance.sock` (Unix socket, 0600) or a named pipe `\\.\pipe\io.dint.voice-<key>` (Windows, owner-only ACL). The protocol is newline-delimited JSON-RPC 2.0.
- **`dint` CLI** (binary `dint` in `crates/ipc`, `cargo build -p dint-ipc --bin dint`) talks to the running app: `toggle`, `start [--meeting]`, `stop`, `cancel`, `status [--json]`, `show`, `quit`, `open <url>`, `transcribe <file> [--language] [--headless]`, `export <id> [--format md|txt|srt|vtt|json] [--out]`, `search <query> [--limit] [--json]`. Global `--data-dir` (or `DINT_VOICE_DATA_DIR`). Exit codes: 0 ok, 1 error, 2 usage, 3 not running, 4 permission, 5 busy, 6 disabled. The app looks for `dint` next to its own executable (`cli_path`).
- **Deep links** (`dint://`, registered via `tauri-plugin-deep-link`, also accepted as forwarded argv) are parsed strictly by `dint_ipc::links`: `dint://pair?…`, `dint://open/meeting/<uuid>`, `dint://open/dictation/<uuid>`, `dint://record/start?mode=dictation|meeting` (needs "control from scripts" enabled, like the CLI, and asks for confirmation), `dint://record/stop`, `dint://oauth/callback?state=…&code=…`. Anything else is rejected; secrets in links are redacted in logs.

## Secrets

Settings are typed: every key is a `SettingKey<T>` in `dint_store::keys` (default + scope `User`/`Device`; only `User` keys sync). Code reads with `Store::get` (default when unset) and writes with `Store::set`; the generic `get_settings`/`set_setting` commands go through the same registry (unknown keys, wrong types, secrets and keys owned by a dedicated command are refused).

API keys, OAuth tokens and device keys live in `dint-secrets`, never in SQLite, settings, logs, exports or the webview. SQLite/settings store at most a reference.

- Primary backend: the OS keychain (macOS Keychain, Windows Credential Manager, Secret Service on Linux).
- Fallback when no keychain answers: `secrets.vault` in the data directory (XChaCha20-Poly1305, key from `DINT_VOICE_VAULT_PASSPHRASE_FILE` or a random 0600 key file `secrets.key`). Force a backend with `DINT_VOICE_SECRETS_BACKEND=keychain|file`.
- The UI only sets, checks or deletes keys (`set_api_key`, `has_api_key`, `delete_api_key`, `set_sync_token`); it never reads them back.

## Rules

1. **`core` has no I/O and no platform code.** It must compile for the desktop, the future server and the mobile core.
2. **Tauri only in `apps/desktop`.** Library crates never depend on Tauri (or any UI framework), so the server, the CLI and the mobile core can reuse them. The app exposes them to the webview through thin `#[tauri::command]` wrappers; the logic stays in the crates.
3. **Platform code behind extension points.** Each platform crate implements a `dint-plugin` trait (e.g. `TextInserter`) with `#[cfg(target_os = ...)]` modules and registers as a built-in plugin, plus a fake for tests.
4. **No secrets in SQLite.** API keys and OAuth tokens go to the OS keychain via `dint-secrets`.
5. **Tests without hardware.** Store and core are tested in-memory; platform crates get fakes; feature decisions use `dint-probe` with synthetic profiles.
6. **New feature = new plugin.** If a feature cannot be built as a plugin, extend the plugin API first.
7. **External programs only via `dint-exec`; network only via `dint-net`.**

## Data locations

| Location | Path |
|---|---|
| macOS | `~/Library/Application Support/io.dint.voice/` |
| Windows | `%APPDATA%\Dint\Voice` |
| Linux | `$XDG_DATA_HOME/dint-voice/` (usually `~/.local/share/dint-voice/`) |
| Override | `DINT_VOICE_DATA_DIR` environment variable (also `dint --data-dir`) |

Layout inside the data directory:

```
voice.db            SQLite database (+ -wal / -shm)
audio/YYYY/MM/      <uuid>-<track>.wav, referenced by audio_files.relative_path
video/              screen recordings (fragmented MP4)
models/             speech models
plugins/<name>/     installed third-party plugins (plugin.toml + executable)
plugin-data/<id>/   private data folder per plugin
logs/               rolling logs; logs/crashes/panic-*.json crash reports
run/                instance.lock, instance.sock, recording.lock
secrets.vault       only when the keychain is unavailable (+ secrets.key)
```

Audio and video retention is applied daily by `media` (or on demand with `run_retention_now`).

## Local database

One SQLite file per user (`voice.db`), opened with WAL, `synchronous=NORMAL`, foreign keys on.

Conventions (see `crates/store/migrations/`):

- Public ids are **UUIDv7** stored as 16-byte BLOBs: time-ordered and generated on any device, ready for sync with a hub or Dint Server later.
- Timestamps are INTEGER unix milliseconds (UTC).
- Tables are `STRICT`; enums are TEXT with `CHECK` constraints.
- `dictations` and `segments` have an `INTEGER PRIMARY KEY seq` used as the FTS rowid, so the full-text index survives `VACUUM`.
- Full-text search: FTS5 external-content tables with `unicode61 remove_diacritics 2` ("cafe" finds "café"). Tentative (not yet committed) segments are not indexed.
- Live transcription writes committed segments as they arrive; the accurate post-recording pass replaces them in one transaction.
- On startup, meetings still marked `recording` become `interrupted` (crash recovery).
- Migrations are plain SQL files run by `rusqlite_migration`; never edit a released migration, add a new one.

## Development

Requirements: Rust (stable, via `rust-toolchain.toml`; MSRV 1.90), Node 22+, pnpm, and cmake + a C/C++ compiler (for transcribe-cpp; Xcode Command Line Tools on macOS, Visual Studio Build Tools on Windows). On Linux, run `script/install-linux-deps.sh` (WebKitGTK, GTK, ALSA, libxdo, cmake, clang). Screen recording and video export need `ffmpeg` on `PATH`.

```sh
pnpm install                                  # JS deps for the workspace (Tauri CLI + ui/)
pnpm tauri dev                                # run the app with hot-reloading UI
pnpm tauri build                              # release bundles in target/release/bundle/
pnpm --dir apps/desktop/ui build              # build ui/dist only (needed before plain cargo builds)
cargo build -p dint-ipc --bin dint            # the `dint` CLI
cargo test --workspace                        # all Rust tests
DINT_VOICE_DATA_DIR=/tmp/dv cargo run -p dint-store --example seed   # sample data
DINT_VOICE_DATA_DIR=/tmp/dv pnpm tauri dev                           # app on sample data
```

`tauri::generate_context!()` embeds `apps/desktop/ui/dist` at compile time, so `cargo build`, `cargo clippy` and `cargo test` on the workspace need a UI build first (`pnpm tauri dev` / `build` do this themselves via `beforeDevCommand` / `beforeBuildCommand`).

Logging: `DINT_LOG` (or `RUST_LOG`), default `info,dint=debug`.

CI (`.github/workflows/ci.yml`) runs the UI build and typecheck, `cargo fmt` (macOS), `clippy -D warnings` and tests on macOS, Windows and Linux. Releases and auto-update: [RELEASING.md](RELEASING.md).

## Glossary

Domain terms (recording kinds, session controller, text job, setting keys, IPC contract, …) are defined in [GLOSSARY.md](../GLOSSARY.md).
