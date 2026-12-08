# Architecture

This document describes how the code is organised. The product plan (Dutch) is in [PLAN.md](PLAN.md).

## Workspace

```
dint-voice/
├── apps/
│   └── desktop/        GPUI app (binary `dint-voice`): windows, views, wiring
├── crates/
│   ├── core/           Domain model: ids, dictations, meetings, segments, live transcript buffer. No I/O.
│   ├── plugin/         Plugin API (extension points), registry, built-in plugins, process-plugin host
│   └── store/          SQLite storage: schema, migrations, FTS search, data directories
├── script/             Developer and CI scripts
└── docs/
```

Crates that will follow, each added when its first real code lands. Each one is a built-in plugin:

| Crate | Responsibility | Platform code |
|---|---|---|
| `engine` | Speech recognition worker (transcribe-cpp) in a separate process, model downloads | GPU backend per platform |
| `capture` | Microphone + system audio, written continuously to disk | `macos/` process tap, `windows/` WASAPI loopback, `linux/` PipeWire |
| `insertion` | Live typing into the focused field | `macos/` AX, `windows/` UI Automation, `linux/` IBus/AT-SPI |
| `context` | Focused app, field text, selection, active-window screenshot | per platform |
| `llm` | Providers, prompt templates, CLIProxyAPI sidecar | none |

## Plugins first

Every feature is reached through an extension point in `crates/plugin` (speech engine, audio source, text inserter, context provider, text processor, LLM provider, voice command, exporter, event subscriber). Built-in features are plugins that register through the same `Registrar` as third-party plugins. The app only talks to the `Registry`, never to a concrete implementation.

```
apps/desktop ──► Registry ──► built-in plugins (Rust, in-process)
                     └──────► process plugins (any language, JSON-RPC over stdio)
                     └──────► WASM plugins (planned, sandboxed)
```

Details, permissions and the protocol: [PLUGINS.md](PLUGINS.md).

## Rules

1. **`core` has no I/O and no platform code.** It must compile for the desktop, the future server and the mobile core.
2. **GPUI only in `apps/desktop`.** Library crates never depend on GPUI, so the Tauri fallback or a server can reuse them.
3. **Platform code behind extension points.** Each platform crate implements a `dint-plugin` trait (e.g. `TextInserter`) with `#[cfg(target_os = ...)]` modules and registers as a built-in plugin, plus a fake for tests.
4. **No secrets in SQLite.** API keys and OAuth tokens go to the OS keychain.
5. **Tests without hardware.** Store and core are tested in-memory; platform crates get fakes.
6. **New feature = new plugin.** If a feature cannot be built as a plugin, extend the plugin API first.

## Local database

One SQLite file per user (`voice.db`), opened with WAL, `synchronous=NORMAL`, foreign keys on.

| Location | Path |
|---|---|
| macOS | `~/Library/Application Support/io.dint.voice/` |
| Windows | `%APPDATA%\Dint\Voice` |
| Linux | `$XDG_DATA_HOME/dint-voice/` (usually `~/.local/share/dint-voice/`) |
| Override | `DINT_VOICE_DATA_DIR` environment variable |

Layout inside the data directory:

```
voice.db            SQLite database (+ -wal / -shm)
audio/YYYY/MM/      <uuid>-<track>.wav, referenced by audio_files.relative_path
models/             speech models
plugins/<name>/     installed third-party plugins (plugin.toml + executable)
plugin-data/<id>/   private data folder per plugin
logs/
```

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

```sh
cargo run -p dint-voice                       # run the app
cargo test --workspace                        # all tests
DINT_VOICE_DATA_DIR=/tmp/dv cargo run -p dint-store --example seed   # sample data
DINT_VOICE_DATA_DIR=/tmp/dv cargo run -p dint-voice                  # app on sample data
```

Linux needs the packages in `script/install-linux-deps.sh`.
