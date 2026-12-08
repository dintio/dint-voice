# Dint Voice

Free, open-source dictation and meeting transcription for **macOS, Windows and Linux**, with a phone app and an optional self-hosted server.

- **Live dictation** in any text field: words appear while you speak (Dutch, English and 20+ other languages)
- **Screen-aware auto-correction** (opt-in): looks at the active window to fix names and terms in what you dictated
- **Meeting recording**: microphone + system audio from any call (Zoom, Teams, Meet, ...), no bot joins
- **Phone on the table**: record in-person meetings with the mobile app; recordings sync to your own computer or server
- **Pair by QR code**: end-to-end encrypted, peer-to-peer ([iroh](https://github.com/n0-computer/iroh)), no open ports, optional self-hosted relay
- **Dint Server** (optional, self-hosted): central storage, transcription and summaries for a team
- **Any LLM**: API keys, local models (Ollama, LM Studio), or sign in with an existing subscription via [CLIProxyAPI](https://github.com/router-for-me/CLIProxyAPI) (experimental)
- **Extensible**: every feature is a plugin; write your own in any language ([docs/PLUGINS.md](docs/PLUGINS.md))
- **Local first**: speech recognition runs on your own devices; audio never goes to us

Stack: Rust, [Tauri 2](https://tauri.app) + React/TypeScript (desktop), Expo/React Native + Rust core (mobile), axum (server), [`transcribe-cpp`](https://github.com/handy-computer/transcribe.cpp), iroh.

**Status:** early development, nothing to install yet. Plan: [docs/PLAN.md](docs/PLAN.md) (Dutch). Code layout: [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## Build from source

Requires Rust (stable), Node 22+ with [pnpm](https://pnpm.io), and cmake + a C/C++ compiler (Xcode Command Line Tools on macOS, Visual Studio Build Tools on Windows). On Linux (Debian/Ubuntu), first run `script/install-linux-deps.sh`.

```sh
pnpm install          # JS dependencies (Tauri CLI + desktop UI)
pnpm tauri dev        # run the desktop app
pnpm tauri build      # installers in target/release/bundle/
cargo test --workspace   # Rust tests (run `pnpm --dir apps/desktop/ui build` once first)
```

More in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md#development). Releases and auto-update: [docs/RELEASING.md](docs/RELEASING.md).

## License

[MIT](LICENSE)
