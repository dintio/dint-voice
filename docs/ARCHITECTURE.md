# Architecture

This document describes how the code is organised. The product plan (Dutch) is in [PLAN.md](PLAN.md).

## Workspace

```
dint-voice/
├── package.json        pnpm workspace root (@tauri-apps/cli): `pnpm tauri dev` / `pnpm tauri build`
├── apps/
│   └── desktop/        Tauri 2 app (crate + binary `dint-voice`): windows, tray, commands, wiring
│       ├── tauri.conf.json   app id, bundling, updater endpoint + public key
│       ├── src/        Rust side: builds the plugin registry, exposes it via #[tauri::command]
│       └── ui/         Frontend (pnpm package `dint-voice-ui`): Vite + React + TypeScript, built to ui/dist
├── crates/
│   ├── core/           Domain model: ids, dictations, meetings, segments, live transcript buffer. No I/O.
│   ├── plugin/         Plugin API (extension points), registry, built-in plugins, process-plugin host
│   ├── store/          SQLite storage: schema, migrations, FTS search, data directories
│   ├── capture/        Microphone capture (cpal), resampling, WAV writer        (audio-source plugin)
│   ├── engine/         Speech recognition (transcribe-cpp) + model downloads     (speech-engine plugin)
│   ├── shortcuts/      Global shortcuts: hold, toggle, bindings, permissions      (shortcut-source plugin)
│   ├── insertion/      Live typing into the focused field                         (text-inserter plugin)
│   └── dictation/      Dictation session: shortcut → audio → speech → text → insertion → history
├── script/             Developer, CI and release scripts
└── docs/
```

Each platform crate is a built-in plugin:

| Crate | Responsibility | Platform code |
|---|---|---|
| `capture` | Microphone now; system audio later, written continuously to disk | cpal (CoreAudio / WASAPI / ALSA); later `macos/` process tap, `windows/` WASAPI loopback, `linux/` PipeWire |
| `engine` | Speech recognition with transcribe-cpp, model catalogue and downloads | C++ build via cmake; Metal on macOS, CPU/Vulkan elsewhere |
| `shortcuts` | Global shortcuts (hold / toggle / modifier taps) and their OS permissions | per platform |
| `insertion` | Live typing into the focused field | `macos/` Accessibility (objc2), Windows/Linux via enigo for now; later UI Automation and IBus/AT-SPI |
| `dictation` | Orchestrates one dictation session over the registry (no platform code) | none |

Planned crates, added when their first real code lands: `context` (focused app, field text, active-window screenshot) and `llm` (providers, prompt templates, CLIProxyAPI sidecar).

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
2. **Tauri only in `apps/desktop`.** Library crates never depend on Tauri (or any UI framework), so the server, the CLI and the mobile core can reuse them. The app exposes them to the webview through thin `#[tauri::command]` wrappers; the logic stays in the crates.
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

Requirements: Rust (stable, via `rust-toolchain.toml`), Node 22+, pnpm, and cmake + a C/C++ compiler (for transcribe-cpp; Xcode Command Line Tools on macOS, Visual Studio Build Tools on Windows). On Linux, run `script/install-linux-deps.sh` (WebKitGTK, GTK, ALSA, libxdo, cmake, clang).

```sh
pnpm install                                  # JS deps for the workspace (Tauri CLI + ui/)
pnpm tauri dev                                # run the app with hot-reloading UI
pnpm tauri build                              # release bundles in target/release/bundle/
pnpm --dir apps/desktop/ui build              # build ui/dist only (needed before plain cargo builds)
cargo test --workspace                        # all Rust tests
DINT_VOICE_DATA_DIR=/tmp/dv cargo run -p dint-store --example seed   # sample data
DINT_VOICE_DATA_DIR=/tmp/dv pnpm tauri dev                           # app on sample data
```

`tauri::generate_context!()` embeds `apps/desktop/ui/dist` at compile time, so `cargo build`, `cargo clippy` and `cargo test` on the workspace need a UI build first (`pnpm tauri dev` / `build` do this themselves).

CI (`.github/workflows/ci.yml`) runs the UI build and typecheck, `cargo fmt` (macOS), `clippy -D warnings` and tests on macOS, Windows and Linux. Releases and auto-update: [RELEASING.md](RELEASING.md).
