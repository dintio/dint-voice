# Dint Voice

Free, open-source dictation and meeting transcription for macOS.

- **Live dictation** in any text field: words appear while you speak (Dutch, English and 20+ other languages)
- **Meeting recording**: microphone + system audio from any call (Zoom, Teams, Meet, ...), no bot joins
- **Transcripts, speakers, summaries and action items**
- **Any LLM**: OpenAI-compatible endpoints (OpenAI, OpenRouter, Groq, Ollama, LM Studio), Anthropic, Apple Intelligence, or none
- **Local first**: speech recognition runs on your Mac (Metal); audio never leaves your machine

Stack: Rust, [GPUI](https://github.com/zed-industries/zed/tree/main/crates/gpui) + [gpui-component](https://github.com/longbridge/gpui-kit) (native, no webview), [`transcribe-cpp`](https://github.com/handy-computer/transcribe.cpp).

**Status:** planning, nothing to install yet. See the plan in [docs/PLAN.md](docs/PLAN.md) (Dutch).

## License

[MIT](LICENSE)
