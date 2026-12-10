# Plugins

Everything Dint Voice does goes through **extension points**. Built-in features are plugins too: they register through the same API as third-party plugins, so anything that ships with the app can be turned off, replaced or extended.

Plugin API version: **0.1** (`dint_plugin::API_VERSION`; unstable until 1.0; breaking changes bump the minor version).

## Extension points

These are the extension points that exist in `crates/plugin` (traits in `capability.rs`, registration in `Registrar`, `registry.rs`).

| Extension point | Trait / `Registrar` method | What it does | Rust (built-in) | Process plugin (any language) |
|---|---|---|---|---|
| `speech-engine` | `SpeechEngine` / `speech_engine` | Speech to text, batch and streaming | yes | – |
| `audio-source` | `AudioSource` / `audio_source` | Microphone, system audio, other inputs | yes | – |
| `text-inserter` | `TextInserter` / `text_inserter` | Put text into the focused field | yes | – |
| `shortcut-source` | `ShortcutSource` / `shortcut_source` | Global keyboard shortcuts (press / release) | yes | – |
| `context-provider` | `ContextProvider` / `context_provider` | Focused app, field text, screenshot | yes (no implementation yet; registrations are accepted but not called by the host) | – |
| `text-processor` | `TextProcessor` / `text_processor` | Text pipeline: cleanup, vocabulary, style, correction | yes | **yes** |
| `llm-provider` | `LlmProvider` / `llm_provider` | Chat/completion models | yes | **yes** (registered, not yet used by the host, see below) |
| `voice-command` | `VoiceCommand` / `voice_command` | Spoken commands → actions | yes | **yes** |
| `exporter` | `Exporter` / `exporter` | Send finished meetings somewhere | yes | **yes** |
| `event-subscriber` | `EventSubscriber` / `event_subscriber` | React to app events (webhooks, automations) | yes | **yes** |

The first five extension points are latency-critical and tied to the operating system, so for now they can only be implemented in Rust, inside the app. Everything that works on text or finished data is open to process plugins (manifest `provides` types: `text-processor`, `llm-provider`, `voice-command`, `exporter`, `event-subscriber`).

**`llm-provider` is not used by the host yet.** Third-party `llm-provider` plugins load, register and show up in **Plugins**, but the app does not call them: AI tasks (`cleanup`, `autocorrect`, `summary`) use the providers configured in the AI settings, built directly from `dint-llm`. The `llm.models` / `llm.complete` methods are part of the protocol so plugins written today keep working once the host can pick a registered provider. The same holds for `context-provider`: the trait and registration exist, nothing calls it yet.

### Text pipeline

Every dictation and transcript runs through the `text-processor`s, stage by stage, then by priority (lower first):

```
normalize → vocabulary → style → correction → finalize
```

If a processor fails, times out or panics, it is skipped and its input passes on unchanged. The user always gets text.

Dictations run the pipeline through the **text job** (`dint_ai::TextJob`):

```
normalize → vocabulary → style ─► LLM cleanup (voice mode prompt) ─► correction → finalize
          registry read lock          no lock held                    registry read lock
```

- **Voice mode processors.** A voice mode's `processors` list selects processors. Entries match a plugin id (`io.dint.normalize`) or a full processor id (`io.dint.vocabulary/snippets`).
  - With a non-empty list, a built-in processor runs only when listed with `enabled: true`.
  - Third-party processors run unless listed with `enabled: false`.
  - With no list, every enabled processor runs.
  - Per-processor `params` are **not** passed to processors yet (deferred).
- **Voice mode id.** The mode id is passed to processors in `TextContext.voice_mode` (omitted when unset, so older process plugins are unaffected).
- **Live dictation** types text as it is spoken, so it runs only the `normalize` stage, without the LLM.
- **Meeting transcripts** do not go through the text job or voice modes.

### Text insertion

The host inserts text through one insert-with-fallback (`dint_dictation::Inserter`, also used outside dictations via `Dictator::insert_text`): the `text-inserter`s that report `available` for the focused app are tried in priority order (lower first), the one that last worked for that app goes first, and a failing or panicking inserter falls through to the next.

### Events

| Event | Payload | Needs permission |
|---|---|---|
| `app.started` | `version` | – |
| `dictation.started` | `target_app` | – |
| `dictation.finished` | `dictation` | `read-transcripts` |
| `meeting.started` | `meeting`, `title` | – |
| `meeting.ended` | `meeting` | – |
| `meeting.ready` | `meeting`, `summary` | `read-transcripts` |
| `command.custom` | `name`, `args` (from a voice command's `custom` action) | – |

## Permissions

A plugin declares permissions in its manifest. The app shows them before the user enables the plugin, and the `Registrar` refuses to register a capability whose permission is missing.

| Permission | Allows | Required for |
|---|---|---|
| `read-transcripts` | Dictations, transcripts, summaries | `text-processor`, `voice-command`, `exporter`, `event-subscriber` for `dictation.finished` / `meeting.ready` |
| `read-screen` | Field text, active-window screenshot | `context-provider` |
| `microphone` | Microphone capture | `audio-source` with a microphone or mixed track |
| `system-audio` | System audio capture | `audio-source` with the system track |
| `insert-text` | Typing or pasting into other apps | `text-inserter` |
| `shortcuts` | Listening to global keyboard shortcuts | `shortcut-source` |
| `network` | Network access (LLM APIs, webhooks) | `llm-provider` |
| `write-files` | Writing outside its own data folder | exporters that write files (declared, not enforced by a capability) |

`speech-engine` needs no permission (it only receives audio the host passes in).

Permissions describe intent and are enforced on what a plugin can register. A process plugin is still a normal program running as your user, so **only install plugins you trust**. Sandboxed WASM plugins are planned (see below).

## Built-in plugins

Registered by `apps/desktop/src/plugins.rs` at startup (built-ins first, then enabled third-party plugins). Built-ins can be switched off in **Plugins**; the ids are stored in the setting `plugins.disabled_builtin`.

| Plugin id | Crate | Registers | Permissions |
|---|---|---|---|
| `io.dint.microphone` | `dint-capture` | `audio-source` `default` (microphone, cpal) | `microphone` |
| `io.dint.transcribe-cpp` | `dint-engine` | `speech-engine` `local` (on-device, GGUF models) | – |
| `io.dint.shortcuts` | `dint-shortcuts` | `shortcut-source` `global` | `shortcuts` |
| `io.dint.insertion` | `dint-insertion` | `text-inserter`s (accessibility / typing, paste fallback) | `insert-text` |
| `io.dint.normalize` | `dint-plugin` | `text-processor` (normalize: whitespace, fillers, spoken punctuation) | `read-transcripts` |
| `io.dint.vocabulary` | `dint-plugin` | `text-processor` (vocabulary: dictionary terms and snippets) | `read-transcripts` |
| `io.dint.commands` | `dint-plugin` | `voice-command` `basic` ("verstuur", "send it", "press enter" → Enter) | `read-transcripts` |
| `io.dint.llm-cleanup` | `dint-ai` (`CleanupPlugin`) | No extension point: it is the **on/off switch** for the automatic AI cleanup. The cleanup itself runs in the text job (outside the registry lock, with the `llm.cleanup.budget_ms` budget and the length guard), only for voice modes with an AI prompt, and is skipped while this plugin is disabled. User-requested rewrites ("Improve with AI", mode test) ignore the switch. Making the cleanup a real `text-processor` (or an `llm`-stage extension point) is deferred | `read-transcripts`, `network` |
| `io.dint.stt.<provider>` | `dint-llm` (`OpenAiStt`) | `speech-engine` `cloud` (OpenAI, Groq or a custom `/v1/audio/transcriptions` server). Loaded only when cloud STT is configured, and reloaded when AI settings change | `network` |

Other implementations that exist in the code but are **not** registered in the plugin registry:

- `io.dint.markdown-export` (`dint_plugin::builtin::MarkdownExport`, `exporter`): available in the crate, not loaded by the desktop app, because it needs a target folder and there is no setting for one yet. Registered exporters (`Registry::export`) are called after a meeting is ready, so loading it in `builtins()` with a user-chosen folder is all that is missing. Manual meeting export (md/txt/srt/vtt/json) is done by `dint_meetings::export` (`crates/meetings/src/export.rs`).
- LLM providers in `dint-llm` (`io.dint.llm.<preset>` for OpenAI-compatible presets `openai`, `openrouter`, `groq`, `ollama`, `lmstudio`, `litellm`, `custom`; `io.dint.llm.anthropic`; `io.dint.llm.cliproxy`) implement `Plugin` + `LlmProvider`, but the desktop app does not register them: it builds them through the provider resolver (`dint_ai::Resolver`, see ARCHITECTURE.md) from the AI settings per task (`cleanup`, `autocorrect`, `summary`) and voice mode. LLM providers from process plugins are registered but not used by the AI cleanup yet (deferred).
- Video: `io.dint.screen-macos` (ScreenCaptureKit), `io.dint.screen-synthetic` and `io.dint.ffmpeg-encoder` are ids of `dint-video`'s own `VideoSource` / `Encoder` traits, not `dint-plugin` extension points (see Planned).

## Installing a plugin

1. Put the plugin folder (containing `plugin.toml`) in the plugins folder:
   - macOS: `~/Library/Application Support/io.dint.voice/plugins/`
   - Windows: `%APPDATA%\Dint\Voice\plugins\`
   - Linux: `~/.local/share/dint-voice/plugins/`
2. Open **Plugins** in the app, review the permissions, and enable it.

Third-party plugins are never loaded until the user enables them (ids stored in the setting `plugins.enabled`). Each plugin gets a private data folder `plugin-data/<id>/` in the data directory.

## Writing a process plugin

A process plugin is a folder with a `plugin.toml` and an executable, in any language.

### `plugin.toml`

```toml
id = "com.example.jira-keys"          # reverse-DNS, lowercase
name = "Jira issue keys"
version = "0.1.0"
api = "^0.1"                          # plugin API requirement
description = "Turns 'dint one two three' into DINT-123."
authors = ["Jane <jane@example.com>"]
license = "MIT"
permissions = ["read-transcripts"]

[runtime]
type = "process"
command = "./jira-keys"               # relative to the plugin folder, or a program on PATH
args = []
timeout_ms = 2000                     # per call; the process is restarted after a timeout

[[provides]]
type = "text-processor"
stage = "vocabulary"                  # normalize | vocabulary | style | correction | finalize
priority = 0

[[provides]]
type = "event-subscriber"
events = ["dictation.finished"]

[[settings]]                          # declared now; the settings UI is planned
key = "project"
label = "Project key"
kind = "text"                         # text | secret | bool | choice
default = "DINT"
```

Other `provides` types: `{ type = "llm-provider", name = "My LLM" }`, `{ type = "voice-command" }`, `{ type = "exporter", name = "My CRM" }`.

Plugin settings are not editable yet: process plugins currently start with default settings.

### Protocol

Newline-delimited **JSON-RPC 2.0** over stdin/stdout. One request at a time. Write logs to **stderr** (they appear in the app log), never to stdout.

| Method | Params | Result |
|---|---|---|
| `initialize` | `{ api_version, plugin_id, settings, data_dir }` | `{}` |
| `text.process` | `{ text, context }` | `{ text }` |
| `command.match` | `{ text, context }` | `{ action }` or `{ action: null }` |
| `llm.models` | `{}` | `{ models: [{ id, name, vision, languages, streaming }] }` |
| `llm.complete` | `{ model, messages, max_tokens, temperature, json_schema }` | `{ text, model }` |
| `export.meeting` | `{ meeting, segments, summary, speakers }` | `{}` |
| `event` | event object, e.g. `{ "type": "dictation.finished", ... }` | `{}` |
| `shutdown` | `{}` | `{}`, then exit |

In `export.meeting`, `speakers` lists the meeting's detected speakers (`{ id, meeting, label, display_name }`, label `S1`, `S2`, …); a segment's `speaker` is one of their ids. `display_name` is what the user typed, so exporter plugins receive those names. Older plugins can ignore the field.

`context` is `{ mode: "dictation" | "meeting" | "command", language, target: { id, name, window_title, url_host }, text_before }`.

Voice command actions:

```json
{ "type": "insert_text", "text": "\n" }
{ "type": "press_keys", "keys": "cmd+enter" }
{ "type": "transform_selection", "prompt": "Make this more formal" }
{ "type": "custom", "name": "create-ticket", "args": { "title": "..." } }
```

Errors: reply with `{ "jsonrpc": "2.0", "id": 1, "error": { "code": -32000, "message": "..." } }`.

### Minimal example (Python)

```python
#!/usr/bin/env python3
import json, re, sys

project = "DINT"
for line in sys.stdin:
    req = json.loads(line)
    method, params = req["method"], req.get("params", {})
    if method == "initialize":
        project = params["settings"].get("project", project)
        result = {}
    elif method == "text.process":
        text = re.sub(rf"\b{project}[ -](\d+)\b", rf"{project}-\1", params["text"], flags=re.I)
        result = {"text": text}
    elif method == "event":
        print(f"event: {params['type']}", file=sys.stderr)
        result = {}
    elif method == "shutdown":
        print(json.dumps({"jsonrpc": "2.0", "id": req["id"], "result": {}}), flush=True)
        break
    else:
        print(json.dumps({"jsonrpc": "2.0", "id": req["id"], "error": {"code": -32601, "message": method}}), flush=True)
        continue
    print(json.dumps({"jsonrpc": "2.0", "id": req["id"], "result": result}), flush=True)
```

The Rust reference plugin used by the tests is in [`crates/plugin/src/bin/example.rs`](../crates/plugin/src/bin/example.rs).

## Writing a built-in (Rust) plugin

Implement `dint_plugin::Plugin` and register capabilities:

```rust
use std::sync::Arc;
use dint_plugin::*;

pub struct Shout { manifest: PluginManifest }

impl Plugin for Shout {
    fn manifest(&self) -> &PluginManifest { &self.manifest }
    fn register(&self, r: &mut Registrar<'_>) -> Result<()> {
        r.text_processor("shout", 0, Arc::new(ShoutProcessor))
    }
}

struct ShoutProcessor;
impl TextProcessor for ShoutProcessor {
    fn stage(&self) -> Stage { Stage::Style }
    fn process(&self, text: &str, _: &TextContext) -> Result<String> { Ok(text.to_uppercase()) }
}
```

Create the manifest with `PluginManifest::builtin(id, name, &[permissions])` and add the plugin to `builtins()` in `apps/desktop/src/plugins.rs`. Platform features (audio, insertion, shortcuts, speech) are built this way, one plugin per platform backend.

## Guarantees

- A failing, hanging or panicking plugin never breaks dictation: its step is skipped, the error is logged and shown.
- A plugin that fails to register leaves nothing behind (registration is atomic).
- Plugins can be enabled and disabled without restarting the app.
- Plugin processes are stopped when the app quits (shutdown step `plugins`, after recording and dictation); they are killed if they do not exit.

## Planned (not implemented yet)

These are designed in [plan/](plan/) but do **not** exist in `crates/plugin` today. Manifests using them are rejected.

| Planned | What | Source |
|---|---|---|
| `speech-synth` extension point + `speak` permission | Text-to-speech (native backends `io.dint.tts-native`, Piper as external process plugin `io.dint.piper`); process methods `tts.voices`, `tts.synthesize` | plan/06-voice.md |
| `voice-mode` data capability | Plugins ship voice modes as TOML: `provides = [{ type = "voice-mode", file = "modes/jira.toml" }]`. `dint-modes` already supports TOML import/export; the manifest type does not exist yet | plan/06-voice.md |
| `video-source` extension point (Rust only) + `screen-record` / `camera` permissions | Screen, window, region and webcam capture. Today `dint-video` has its own `VideoSource` trait (`io.dint.screen-macos`, `io.dint.screen-synthetic`), not a registry extension point | plan/07-video-reliability.md |
| `encoder` extension point (Rust only) | Video encoding; today `dint-video`'s own `Encoder` trait (`io.dint.ffmpeg-encoder`, ffmpeg sidecar via `dint-exec`) | plan/07-video-reliability.md |
| `link-handler` capability | Plugins handle `dint://` sub-paths (process method `link.open`) | plan/03-tauri-network.md |
| `context-provider` implementations | Focused app, field text, active-window screenshot per platform (the trait and registration exist; the host has no lookup or caller yet) | PLAN.md |
| Host use of `llm-provider` plugins | Let AI tasks pick a registered `llm-provider` (built-in `dint-llm` providers or process plugins) instead of only the AI settings | – |
| Process `speech-engine` | Speech engines outside the app (WASM or sidecar) | PLAN.md |

Further roadmap:

- **WASM plugins** (Wasmtime component model / WIT) for sandboxed plugins with fine-grained, enforced permissions, and for `speech-engine` plugins.
- Plugin settings UI with secrets stored in the OS keychain (`dint-secrets`).
- Plugin UI contributions: settings panels, meeting-view panels, tray menu items.
- Host API for plugins: call the configured LLM, search meetings, show notifications.
- Plugin catalogue and one-click install from a URL or Git repository, with signature checks.
