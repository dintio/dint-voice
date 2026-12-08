# Plugins

Everything Dint Voice does goes through **extension points**. Built-in features are plugins too: they register through the same API as third-party plugins, so anything that ships with the app can be turned off, replaced or extended.

Plugin API version: **0.1** (unstable until 1.0; breaking changes bump the minor version).

## Extension points

| Extension point | What it does | Built-in implementations | Rust (built-in) | Process plugin (any language) |
|---|---|---|---|---|
| `speech-engine` | Speech to text, batch and streaming | transcribe-cpp (planned) | yes | planned |
| `audio-source` | Microphone, system audio, other inputs | per platform (planned) | yes | – |
| `text-inserter` | Put text into the focused field | AX / UI Automation / IBus / paste (planned) | yes | – |
| `context-provider` | Focused app, field text, screenshot | per platform (planned) | yes | – |
| `text-processor` | Text pipeline: cleanup, vocabulary, style, correction | `io.dint.normalize`, `io.dint.vocabulary` | yes | **yes** |
| `llm-provider` | Chat/completion models | OpenAI-compatible, Anthropic, CLIProxyAPI (planned) | yes | **yes** |
| `voice-command` | Spoken commands → actions | `io.dint.commands` | yes | **yes** |
| `exporter` | Send finished meetings somewhere | `io.dint.markdown-export` | yes | **yes** |
| `event-subscriber` | React to app events (webhooks, automations) | – | yes | **yes** |

The first four extension points are latency-critical and tied to the operating system, so for now they can only be implemented in Rust, inside the app. Everything that works on text or finished data is open to process plugins.

### Text pipeline

Every dictation and transcript runs through the `text-processor`s, stage by stage, then by priority (lower first):

```
normalize → vocabulary → style → correction → finalize
```

If a processor fails, times out or panics, it is skipped and its input passes on unchanged. The user always gets text.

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

A plugin declares permissions in its manifest. The app shows them before the user enables the plugin, and refuses to register a capability whose permission is missing.

| Permission | Allows | Required for |
|---|---|---|
| `read-transcripts` | Dictations, transcripts, summaries | `text-processor`, `voice-command`, `exporter`, transcript events |
| `read-screen` | Field text, active-window screenshot | `context-provider` |
| `microphone` / `system-audio` | Audio capture | `audio-source` |
| `insert-text` | Typing into other apps | `text-inserter` |
| `shortcuts` | Listening to global keyboard shortcuts | `shortcut-source` |
| `network` | Network access | `llm-provider` |
| `write-files` | Writing outside its own data folder | exporters that write files |

Permissions describe intent and are enforced on what a plugin can register. A process plugin is still a normal program running as your user, so **only install plugins you trust**. Sandboxed WASM plugins are planned (see Roadmap below).

## Installing a plugin

1. Put the plugin folder (containing `plugin.toml`) in the plugins folder:
   - macOS: `~/Library/Application Support/io.dint.voice/plugins/`
   - Windows: `%APPDATA%\Dint\Voice\plugins\`
   - Linux: `~/.local/share/dint-voice/plugins/`
2. Open **Plugins** in the app, review the permissions, and enable it.

Third-party plugins are never loaded until the user enables them.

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

[[settings]]                          # shown in the app (settings UI is planned)
key = "project"
label = "Project key"
kind = "text"                         # text | secret | bool | choice
default = "DINT"
```

Other `provides` types: `{ type = "llm-provider", name = "My LLM" }`, `{ type = "voice-command" }`, `{ type = "exporter", name = "My CRM" }`.

### Protocol

Newline-delimited **JSON-RPC 2.0** over stdin/stdout. One request at a time. Write logs to **stderr** (they appear in the app log), never to stdout.

| Method | Params | Result |
|---|---|---|
| `initialize` | `{ api_version, plugin_id, settings, data_dir }` | `{}` |
| `text.process` | `{ text, context }` | `{ text }` |
| `command.match` | `{ text, context }` | `{ action }` or `{ action: null }` |
| `llm.models` | `{}` | `{ models: [{ id, name, vision, languages, streaming }] }` |
| `llm.complete` | `{ model, messages, max_tokens, temperature, json_schema }` | `{ text, model }` |
| `export.meeting` | `{ meeting, segments, summary }` | `{}` |
| `event` | event object, e.g. `{ "type": "dictation.finished", ... }` | `{}` |
| `shutdown` | `{}` | `{}`, then exit |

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

Add it to `apps/desktop/src/plugins.rs`. Platform features (audio, insertion, context, speech) are built this way, one plugin per platform backend.

## Guarantees

- A failing, hanging or panicking plugin never breaks dictation: its step is skipped, the error is logged and shown.
- A plugin that fails to register leaves nothing behind (registration is atomic).
- Plugins can be enabled and disabled without restarting the app.
- Plugin processes are stopped when the app quits; they are killed if they do not exit.

## Roadmap

- **WASM plugins** (Wasmtime component model / WIT) for sandboxed plugins with fine-grained, enforced permissions, and for `speech-engine` plugins.
- Plugin settings UI with secrets stored in the OS keychain.
- Plugin UI contributions: settings panels, meeting-view panels, tray menu items.
- Host API for plugins: call the configured LLM, search meetings, show notifications.
- Plugin catalogue and one-click install from a URL or Git repository, with signature checks.
