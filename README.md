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

Stack: Rust, [GPUI](https://github.com/zed-industries/zed/tree/main/crates/gpui) + [gpui-component](https://github.com/longbridge/gpui-kit) (desktop), Expo/React Native + Rust core (mobile), axum (server), [`transcribe-cpp`](https://github.com/handy-computer/transcribe.cpp), iroh.

**Status:** early development, nothing to install yet. Plan: [docs/PLAN.md](docs/PLAN.md) (Dutch). Code layout: [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## Build from source

Requires Rust (stable). On Linux, first run `script/install-linux-deps.sh`.

```sh
cargo run -p dint-voice
cargo test --workspace
```

## License

[MIT](LICENSE)
