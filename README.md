# Dint Voice

Free, open-source dictation and meeting transcription for **macOS, Windows and Linux**, local-first, with a phone app and an optional self-hosted server planned.

**Status:** early development. Installers for macOS, Windows and Linux are on the [releases page](https://github.com/dintio/dint-voice/releases). Plan: [docs/PLAN.md](docs/PLAN.md) (Dutch). Code layout: [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## Features

Working in the desktop app today:

- **Live dictation** in any text field: push-to-talk or toggle shortcut (including modifier-only keys such as `fn`), words appear while you speak, recording overlay, quick-action popup
- **On-device speech recognition** with [`transcribe-cpp`](https://github.com/handy-computer/transcribe.cpp) (GGUF models, downloaded in the app); optional cloud speech-to-text (OpenAI, Groq or any `/v1/audio/transcriptions` server) with your own key
- **Text pipeline**: filler-word cleanup, personal dictionary and snippets (CSV import/export), simple voice commands ("send it", "press enter")
- **Voice modes**: per app or website, pick language, speech engine, processors and an optional AI prompt (email, code, chat, meeting notes...); TOML import/export
- **Any LLM** for cleanup, auto-correction and summaries: OpenAI, OpenRouter, Groq, Anthropic, LiteLLM, any OpenAI-compatible server, local models (Ollama, LM Studio), your **Claude or ChatGPT subscription** signed in directly (experimental), or [CLIProxyAPI](https://github.com/router-for-me/CLIProxyAPI) (experimental, see the warning below)
- **Meetings**: record the microphone and system audio (the other participants, no bot joins) as separate tracks, import audio files (drag and drop), transcribe, summarise, export as Markdown, text, SRT, WebVTT or JSON; crash-safe recording with recovery
- **Speaker detection** (on-device, opt-out): the other participants are split into Speaker 1, Speaker 2, … (up to 8) with [Nemotron 3 Diarization](https://huggingface.co/handy-computer/Nemotron-3-Diarization-gguf); rename them per meeting. Labels are per meeting; voices are not remembered across meetings.
- **Screen recording** (macOS, ScreenCaptureKit; needs `ffmpeg`) with playback in the app
- **History and search**: full-text search over dictations and meetings (diacritics-insensitive), versions of edited dictations
- **Sync** (opt-in): resumable upload queue to your own server or a synced folder
- **`dint` CLI** and **`dint://` links** to control the running app
- **Agent Bridge** (`dint-agents`, early): work with Claude Code, Codex, Gemini and Sevi Desktop on this computer from your phone, by voice in both directions, with approvals; see [docs/plan/09-agents.md](docs/plan/09-agents.md)
- **Extensible**: every feature is a plugin; write your own in any language ([docs/PLUGINS.md](docs/PLUGINS.md))
- Tray app, autostart (off by default), notifications with quiet hours, redacted diagnostics bundle, signed auto-updates

Planned: recognising voices across meetings (opt-in), per-app audio capture, screen-aware auto-correction, phone app with QR pairing over [iroh](https://github.com/n0-computer/iroh), self-hosted Dint Server for teams, text-to-speech.

Stack: Rust, [Tauri 2](https://tauri.app) + React/TypeScript (desktop), Expo/React Native + Rust core (mobile, planned), axum (server, planned).

## Build from source

Requirements:

- **Rust** stable (pinned by `rust-toolchain.toml`, with rustfmt and clippy; minimum 1.90)
- **cmake** and a C/C++ compiler, needed to build transcribe-cpp (Xcode Command Line Tools on macOS, Visual Studio Build Tools on Windows)
- **Node 22+** with **[pnpm](https://pnpm.io)** for the UI and the Tauri CLI
- On Linux (Debian/Ubuntu), first run `script/install-linux-deps.sh` (WebKitGTK, GTK, ALSA, libxdo, cmake, clang)
- Optional: `ffmpeg` on `PATH` for screen recording and video export

```sh
pnpm install                         # JS dependencies (Tauri CLI + desktop UI)
pnpm tauri dev                       # run the desktop app (starts the Vite dev server itself)
pnpm tauri build                     # installers in target/release/bundle/
cargo build -p dint-ipc --bin dint   # the `dint` command-line tool
cargo test --workspace               # Rust tests (run `pnpm --dir apps/desktop/ui build` once first)
```

Or use the start scripts (bash: macOS, Linux, Git Bash on Windows), which check the requirements and install the JS deps first:

```sh
script/dev.sh                    # Dint Voice Dev with hot reload (--prod, --data-dir DIR, --seed for sample data in /tmp/dv)
script/build.sh                  # production build: installers in target/release/bundle/ (--run, --install, --debug)
script/build.sh --dev --install  # macOS: install "Dint Voice Dev.app" next to "Dint Voice.app"
script/build.sh --install        # macOS: install "Dint Voice.app"
script/install-dev-launcher.sh   # macOS: "Dint Voice Dev.app" that opens Terminal and runs script/dev.sh (--seed, --remove)
```

`pnpm start:dev` / `pnpm start:prod` / `pnpm install:dev` / `pnpm install:prod` do the same.

`script/dev.sh` uses Vite port 1420, or the next free pair (1422/1423, …) when another Tauri dev server holds it (needs `lsof`, i.e. macOS/Linux). Install the launcher from the main checkout (not a worktree): it runs `script/dev.sh` from where it was installed, and it replaces a `script/build.sh --dev --install` build, the one to use for testing macOS permissions.

**Dev variant.** `DINT_VOICE_VARIANT=dev` (set by `script/dev.sh` and `script/build.sh --dev`) builds **Dint Voice Dev**: bundle id `io.dint.voice.dev`, its own data directory (`~/Library/Application Support/io.dint.voice.dev`), keychain service, login item and single-instance lock, and no auto-update. It builds into `target-dev/` and can run next to the normal app without sharing any state. macOS asks for permissions separately for each app.

`script/build.sh` signs the updater bundles with `~/.tauri/dint-voice.key` (or `$TAURI_SIGNING_PRIVATE_KEY`) and skips the updater artifacts when there is no key. On macOS, `script/build.sh --install` quits the running app, copies the new build to `/Applications` and starts it. It signs with `$APPLE_SIGNING_IDENTITY` or the first *Developer ID Application* identity in your keychain, so Accessibility and Microphone permissions stay granted across rebuilds. Without one it falls back to ad-hoc signing, and the permissions reset on every rebuild.

The Tauri CLI comes from the pnpm workspace (`@tauri-apps/cli`), so use `pnpm tauri dev` / `pnpm tauri build` (or `pnpm dev` / `pnpm build`); `cargo tauri` works too if you installed `tauri-cli` with cargo. Plain `cargo build` of the app needs `apps/desktop/ui/dist`, so build the UI first.

More in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md#development). Releases and auto-update: [docs/RELEASING.md](docs/RELEASING.md).

## The `dint` CLI

`dint` talks to the running app over a local socket (only one app instance runs per data directory). Put it next to the app executable so the app can find it.

```sh
dint toggle                          # start dictation, or stop the running session
dint start [--meeting]               # start a dictation (or a meeting recording)
dint stop | dint cancel              # stop, or discard, the running session
dint status [--json]                 # current state
dint show | dint quit                # bring the main window forward / quit the app
dint open 'dint://record/stop'       # open a dint:// link
dint transcribe file.wav [--language nl] [--headless]
dint export <id> [--format md|txt|srt|vtt|json] [--out file]
dint search "query" [--limit 20] [--json]
```

`--data-dir DIR` (or `DINT_VOICE_DATA_DIR`) selects which instance to talk to. Exit codes: `0` ok, `1` error, `2` usage, `3` app not running, `4` permission missing, `5` busy, `6` disabled.

Supported links: `dint://open/meeting/<id>`, `dint://open/dictation/<id>`, `dint://record/start?mode=dictation|meeting` (asks for confirmation), `dint://record/stop`, `dint://pair?…`, `dint://oauth/callback?…`.

## Privacy

- **Local-first.** Recordings, transcripts, history and settings stay in a local SQLite database and files on your computer. Speech recognition runs on your own device by default.
- **No Dint cloud.** There is no Dint account and no Dint service that receives your audio or text. Sync only goes to a server or folder you configure.
- **Cloud AI and cloud speech-to-text are opt-in**, with your own API keys (or your own local server). Cloud STT needs explicit consent in the settings before audio is sent.
- **Keys stay in the OS keychain** (via `dint-secrets`), never in the database, settings, logs or exports.
- **Diagnostics are redacted** and only leave your computer when you share a bundle yourself. Notifications never show transcript text.

### Subscription login warning

Under Settings → AI → *Sign in with a subscription* you can sign in to a **Claude (Pro/Max)** or **ChatGPT (Plus/Pro)** subscription directly, the same OAuth flow CLIProxyAPI and the official CLIs use: the login page opens in your browser, and after approving you paste back the `http://localhost:…?code=…` address the browser lands on. Tokens are kept in the OS keychain and refreshed automatically. Like the proxy below, this is **experimental**, may **violate the provider's terms of service** and can get your account limited or banned.


Dint Voice can use the optional [CLIProxyAPI](https://github.com/router-for-me/CLIProxyAPI) sidecar to sign in with an existing consumer subscription (e.g. ChatGPT or Claude) instead of an API key. This is **experimental** and **off by default**. Using consumer subscriptions through such a proxy **may violate the provider's terms of service** and can get your account limited or banned. Use it at your own risk; API keys or local models are the supported way.

## License

[MIT](LICENSE)
