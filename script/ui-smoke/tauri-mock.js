// Browser-side mock of the Tauri IPC for the UI smoke test (script/ui-smoke/run.mjs).
// Injected with page.addInitScript before the app loads. Synthetic data only.
//
// Config comes from window.__DINT_SMOKE__ (set by an earlier init script):
//   { theme: "light"|"dark", onboardingDone: bool, overlay: OverlayView|null, quick: QuickState|null }
// Test hooks: window.__dintMock.emit(event, payload), window.__dintMock.unknown (unmocked commands).
(() => {
  const cfg = Object.assign({ theme: "light", onboardingDone: true, overlay: null, quick: null, aiProvider: null }, window.__DINT_SMOKE__ || {});
  const NOW = Date.parse("2026-12-09T14:05:00Z");
  const iso = (minAgo) => new Date(NOW - minAgo * 60000).toISOString();

  const modes = [
    {
      id: "default",
      name: { en: "Default", nl: "Standaard" },
      language: "auto",
      insert: { mode: "after_release", trailing: "space", press_enter: false },
      processors: [],
      llm: null,
      style: null,
    },
    {
      id: "email",
      name: { en: "Email", nl: "E-mail" },
      language: "nl",
      insert: { mode: "after_release", trailing: "nothing", press_enter: false },
      processors: [{ id: "cleanup", enabled: true }],
      llm: { provider: "ollama", model: "llama3.2", prompt: "Rewrite as a short, polite email." },
      style: "formal",
    },
    {
      id: "notes-with-a-very-long-identifier-to-test-wrapping",
      name: { en: "Meeting notes with a deliberately long display name", nl: "Notities" },
      language: "en",
      insert: { mode: "clipboard", trailing: "newline", press_enter: false },
      processors: [],
      llm: null,
      style: "casual",
    },
  ];

  const longText =
    "This is a synthetic dictation used by the UI smoke test. It is intentionally long so that wrapping, clamping and " +
    "overflow behaviour can be checked in narrow windows: supercalifragilisticexpialidocious-unbroken-token-https://example.invalid/a/very/long/path/that/should/not/overflow";
  const dictations = Array.from({ length: 14 }, (_, i) => ({
    id: `d${i + 1}`,
    createdAt: iso(i * 47 + 3),
    rawText: i === 0 ? longText : `Synthetic dictation number ${i + 1} about the weekly planning.`,
    finalText: i === 0 ? longText : `Synthetic dictation number ${i + 1} about the weekly planning.`,
    language: i % 2 ? "nl" : "en",
    targetApp: ["Mail", "Slack", "Visual Studio Code", null][i % 4],
    insertMethod: "paste",
    durationMs: 4200 + i * 900,
    model: "whisper-small",
    voiceMode: i % 3 ? "default" : "email",
    engine: "local",
    snippet: null,
    versions: i === 1 ? 3 : 1,
  }));

  const meetings = [
    { id: "m1", title: "Weekly product sync", startedAt: iso(90), endedAt: iso(30), status: "ready", source: "desktop" },
    { id: "m2", title: "", startedAt: iso(1500), endedAt: iso(1450), status: "processing", source: "import" },
    { id: "m3", title: "Customer interview with an unusually long meeting title that keeps going", startedAt: iso(4000), endedAt: null, status: "interrupted", source: "phone" },
  ];

  const settingsStore = {
    "dictation.languages": ["nl", "en"],
    "dictation.model": "whisper-small",
    "updates.auto_check": true,
    "recording.mic_device": null,
    "recording.system_audio": true,
    "meetings.live_transcript": true,
    "meetings.diarize": false,
    "retention.audio_days": 30,
    "retention.video_days": 30,
    "recording.min_free_mb_audio": 500,
    "recording.min_free_mb_video": 2000,
    "video.fps": 30,
    "video.codec": "h264",
    "video.max_resolution": "1080p",
  };

  const models = [
    { id: "whisper-small", name: "Whisper Small", sizeBytes: 466e6, languages: ["nl", "en", "de", "fr", "es", "it"], streaming: false, installed: true, default: true, rating: { englishWer: 6.55, dutchWer: null, rank: null, of: null, source: "NVIDIA model card", sourceUrl: "https://huggingface.co/nvidia/nemotron-labs-unified-asr-0.6b", asOf: "2026-12-12", englishSets: "AMI, Earnings22, GigaSpeech, SPGISpeech, VoxPopuli" } },
    { id: "parakeet-v3", name: "Parakeet v3", sizeBytes: 640e6, languages: ["en", "de", "fr", "es"], streaming: true, installed: false, default: false, rating: { englishWer: 5.65, dutchWer: 6.69, rank: 34, of: 80, source: "Open ASR Leaderboard", sourceUrl: "https://huggingface.co/spaces/hf-audio/open_asr_leaderboard", asOf: "2026-12-12", englishSets: "AMI, Earnings22, GigaSpeech, SPGISpeech, VoxPopuli" } },
  ];

  const onboarding = { completedStep: 0, completed: !!cfg.onboardingDone, version: 1, language: "en" };

  const providers = [
    { id: "none", name: "None", defaultBaseUrl: "", needsKey: false, local: true, experimental: false },
    { id: "ollama", name: "Ollama", defaultBaseUrl: "http://localhost:11434", needsKey: false, local: true, experimental: false },
    { id: "lmstudio", name: "LM Studio", defaultBaseUrl: "http://localhost:1234", needsKey: false, local: true, experimental: false },
    { id: "openai", name: "OpenAI", defaultBaseUrl: "https://api.openai.com/v1", needsKey: true, local: false, experimental: false },
    { id: "anthropic", name: "Anthropic", defaultBaseUrl: "https://api.anthropic.com", needsKey: true, local: false, experimental: false },
    { id: "dint-local", name: "Dint local models (free)", defaultBaseUrl: "", needsKey: false, local: true, experimental: false },
  ];
  const aiSettings = {
    provider: cfg.aiProvider || "ollama",
    baseUrl: "",
    model: cfg.aiProvider === "dint-local" ? "qwen3.5-2b" : "llama3.2",
    tasks: {},
    sttEngine: "local",
    sttCloud: "openai",
    sttCloudModel: "whisper-1",
    sttBaseUrl: "",
    sttConsent: false,
    localOnly: false,
    cleanupBudgetMs: 1500,
    maxLengthChange: 0.3,
    cliproxyEnabled: false,
    cliproxyBaseUrl: "",
  };

  const handlers = {
    app_info: () => ({
      name: "Dint Voice", version: "0.9.0-smoke", dataDir: "/Users/demo/Library/Application Support/io.dint.voice",
      database: "/Users/demo/Library/Application Support/io.dint.voice/dint.db", audioDir: "/Users/demo/Library/Application Support/io.dint.voice/audio",
      pluginsDir: "/Users/demo/Library/Application Support/io.dint.voice/plugins", schemaVersion: 12, os: "macos", arch: "aarch64",
      debug: true, updateCheckAllowed: false,
    }),
    shell_settings: () => ({
      theme: cfg.theme, overlayEnabled: true, overlayAnchor: "bottom_center", keepRunningInTray: true, autostart: false,
      autostartSupported: true, quickShortcut: "ctrl+alt+space", quickShortcutDefault: "ctrl+alt+space", quickShortcutError: null,
      meetingShortcut: "ctrl+alt+m", meetingShortcutDefault: "ctrl+alt+m", meetingShortcutError: null,
      systemAudioShortcut: "ctrl+alt+s", systemAudioShortcutDefault: "ctrl+alt+s", systemAudioShortcutError: null,
    }),
    set_shell_setting: () => null,
    validate_shortcut: (a) => a.binding,
    get_autostart: () => false,
    set_autostart: (a) => a.enabled,
    get_settings: (a) => {
      if (!a || !a.keys) return { ...settingsStore };
      return Object.fromEntries(a.keys.map((k) => [k, settingsStore[k] ?? null]));
    },
    set_setting: (a) => { settingsStore[a.key] = a.value; return null; },
    dictation_status: () => ({ state: "idle" }),
    dictation_setup: () => ({
      accessibility: true, modelInstalled: true, model: "whisper-small", shortcut: "alt+space", shortcutMode: "hold",
      shortcutError: null, live: false, models, downloading: false,
    }),
    apply_dictation_settings: () => handlers.dictation_setup(),
    history_page: (a) => {
      const f = (a && a.filter) || {};
      const q = (f.search || "").toLowerCase();
      const items = dictations.filter((d) => !q || d.finalText.toLowerCase().includes(q));
      const off = f.offset || 0;
      const lim = f.limit || 50;
      return { items: items.slice(off, off + lim), total: items.length, nextOffset: off + lim < items.length ? off + lim : null, apps: ["Mail", "Slack", "Visual Studio Code"] };
    },
    dictation_versions: () => [
      { seq: 1, text: "Original synthetic text.", source: "original", createdAt: iso(60) },
      { seq: 2, text: "Edited synthetic text.", source: "edit", createdAt: iso(30) },
    ],
    list_dictations: () => dictations,
    search: () => [],
    list_modes: () => ({ modes, builtinIds: ["default"], defaultMode: "default", autoSelect: true, overrideMode: null }),
    list_rules: () => [{ bundle_id: "com.apple.mail", mode: "email" }, { url_host: "docs.example.invalid", mode: "default" }],
    list_meetings: () => meetings,
    meeting_status: () => ({ state: "idle" }),
    get_meeting: (a) => {
      const m = meetings.find((x) => x.id === a.id) || meetings[0];
      return {
        ...m, notes: "Synthetic notes.", audio: [],
        speakers: [{ id: "s1", label: "S1", name: "Speaker 1", displayName: null }, { id: "s2", label: "S2", name: "Alex", displayName: "Alex" }],
        segments: Array.from({ length: 8 }, (_, i) => ({
          id: `seg${i}`, startMs: i * 7000, endMs: i * 7000 + 6500, track: i % 2 ? "system" : "microphone",
          speaker: null, speakerId: i % 2 ? "s2" : "s1", text: `Synthetic transcript segment ${i + 1}. ${i === 3 ? longText : ""}`,
        })),
      };
    },
    recording_info: () => ({
      micDevices: [{ id: "default", name: "MacBook Pro Microphone", isDefault: true }, { id: "usb", name: "USB Audio Interface With A Long Device Name (2-channel)", isDefault: false }],
      systemAudio: true, ffmpeg: "/opt/homebrew/bin/ffmpeg", screenSupported: true, videoDir: "/Users/demo/Movies/Dint",
      diarize: { model: "pyannote-seg", name: "Speaker detection", sizeBytes: 32e6, installed: false, downloading: false },
    }),
    system_audio_status: () => ({ state: "available", enabled: true }),
    system_audio_start: () => "m-system",
    request_system_audio_permission: () => ({ granted: true, state: "available", message: null }),
    storage_info: () => ({ freeBytes: 182e9, audioDir: "/Users/demo/audio", videoDir: "/Users/demo/Movies/Dint" }),
    list_recordings: () => [
      { id: "r1", startedAt: iso(200), durationMs: 125000, state: "done", recovered: false, mediaPath: null, width: 2560, height: 1600, bytes: 48e6, meetingId: null },
    ],
    screen_targets: () => [
      { id: "display:1", kind: "display", name: "Built-in Retina Display", app: null, width: 3024, height: 1964 },
      { id: "window:42", kind: "window", name: "Quarterly planning – a very long window title that should be truncated", app: "Keynote", width: 1440, height: 900 },
    ],
    screen_status: () => ({ state: "idle", elapsedMs: 0, level: 0, paused: false, droppedFrames: 0 }),
    camera_devices: () => [{ id: "cam0", name: "FaceTime HD Camera" }],
    camera_status: () => ({ state: "idle", elapsedMs: 0, level: 0, bytes: 0 }),
    waveform: () => ({ durationMs: 1000, peaks: Array.from({ length: 100 }, (_, i) => [-Math.abs(Math.sin(i / 5)), Math.abs(Math.sin(i / 5))]) }),
    list_vocabulary: () => ({
      dictionary: [
        { id: "t1", term: "Dint", variants: ["dint", "dinned"], learned: false },
        { id: "t2", term: "Kubernetes", variants: ["cooper netties"], learned: true },
        { id: "t3", term: "Supercalifragilisticexpialidocious-ProductName-2026", variants: ["super cali"], learned: false },
      ],
      snippets: [
        { id: "s1", trigger: "my address", expansion: "Example Street 1, 1234 AB Example City" },
        { id: "s2", trigger: "sig", expansion: "Kind regards,\nDemo User" },
      ],
    }),
    list_plugins: () => ({
      loaded: [
        { id: "core.cleanup", name: "Cleanup", version: "1.0.0", description: "Removes filler words.", authors: ["Dint"], homepage: null, builtin: true, enabled: true, capabilities: ["processor"], permissions: [] },
        { id: "community.jira", name: "Jira linker", version: "0.3.1", description: "Turns ticket keys into links.", authors: ["Someone"], homepage: "https://example.invalid", builtin: false, enabled: false, capabilities: ["processor", "command"], permissions: ["network:example.invalid", "clipboard"] },
      ],
      skipped: [
        { path: "/Users/demo/plugins/broken", id: null, name: "broken", version: null, description: "", permissions: [], reason: "manifest.toml is missing", canEnable: false },
      ],
      pluginsDir: "/Users/demo/Library/Application Support/io.dint.voice/plugins",
    }),
    set_plugin_enabled: () => handlers.list_plugins(),
    local_models: () => ({
      supported: true, runtimeInstalled: true, runtimeVersion: "b13132", runtimeSizeBytes: 17266103, running: false,
      downloading: null, ramGb: 8, suggested: "qwen3.5-2b", modelsDir: "/Users/demo/Library/Application Support/io.dint.voice/local-ai/models",
      list: { source: "online", fetchedAt: Math.floor(Date.now() / 1000) - 7200, refreshing: false, error: null },
      tasks: [
        { task: "cleanup", provider: "dint-local", model: "qwen3.5-2b" },
        { task: "autocorrect", provider: "dint-local", model: "qwen3.5-2b" },
        { task: "summary", provider: "openai", model: "gpt-4o-mini" },
      ],
      ratings: { name: "LMArena text leaderboard", url: "https://lmarena.ai/leaderboard/text", published: "2026-11-22", categories: [["cleanup", "industry_writing_and_literature_and_language"], ["autocorrect", "instruction_following"], ["summary", "longer_query"]] },
      models: [
        { id: "qwen3.5-2b", name: "Qwen3.5 2B", family: "Qwen", description: "Best balance of speed and quality for everyday dictation.", license: "Apache-2.0", sizeBytes: 1280835840, minRamGb: 8, contextTokens: 32768, goodFor: ["cleanup", "autocorrect", "summary"], recommended: true, rank: 1, downloads: 936545, installed: true, partialBytes: null, usedFor: ["cleanup", "autocorrect"], ratings: [{ task: "cleanup", score: 1250, rank: 120, of: 230, votes: 900, name: "Qwen3.5-2B" }, { task: "summary", score: 1260, rank: 118, of: 210, votes: 900, name: "Qwen3.5-2B" }] },
        { id: "qwen3.5-9b", name: "Qwen3.5 9B", family: "Qwen", description: "Highest quality summaries; needs a strong computer.", license: "Apache-2.0", sizeBytes: 5680522464, minRamGb: 16, contextTokens: 32768, goodFor: ["summary"], recommended: false, rank: 2, downloads: 650566, installed: false, partialBytes: 1200000000, usedFor: [], ratings: [{ task: "cleanup", score: 1400, rank: 20, of: 230, votes: 5000, name: "Qwen3.5-9B" }, { task: "autocorrect", score: 1410, rank: 30, of: 231, votes: 5000, name: "Qwen3.5-9B" }, { task: "summary", score: 1420, rank: 18, of: 210, votes: 5000, name: "Qwen3.5-9B" }] },
        { id: "qwen3.5-0.8b", name: "Qwen3.5 0.8B", family: "Qwen", description: "Tiny and very fast; fine for simple cleanup.", license: "Apache-2.0", sizeBytes: 532517120, minRamGb: 4, contextTokens: 32768, goodFor: ["cleanup", "autocorrect"], recommended: false, rank: 3, downloads: 254215, installed: false, partialBytes: null, usedFor: [], ratings: [] },
      ],
    }),
    local_model_download: () => null,
    local_model_cancel: () => null,
    local_model_delete: () => handlers.local_models(),
    local_model_use: () => handlers.local_models(),
    local_models_found: () => ({
      found: [
        { provider: "ollama", model: "llama3.2:latest", name: "llama3.2:latest", sizeBytes: 2019393189, ready: true, fits: true },
        { provider: "lmstudio", model: "lmstudio-community/Qwen2.5-7B-Instruct-GGUF", name: "lmstudio-community/Qwen2.5-7B-Instruct-GGUF", sizeBytes: 4683073536, ready: false, fits: true },
      ],
      best: 0,
    }),
    local_model_use_found: () => null,
    local_models_refresh: () => handlers.local_models(),
    ai_settings_get: () => ({ settings: aiSettings, providers, sttProviders: ["openai", "groq"], keys: { "llm.openai": true }, errors: {}, secretBackend: "keychain" }),
    ai_settings_set: (a) => ({ ...handlers.ai_settings_get(), settings: a.settings }),
    cliproxy_accounts: () => [],
    subscription_accounts: () => [],
    list_models: () => [{ id: "llama3.2", name: "llama3.2" }],
    get_notification_settings: () => ({
      enabled: { recording_started: true, recording_stopped: true, transcript_ready: true, corrected: false, consent_reminder: true, call_detected: true, sync_done: false, error: true, update_available: true },
      showText: false, respectQuiet: true, dictationBanners: false, quietHours: { startMinute: 22 * 60, endMinute: 7 * 60 },
    }),
    notification_history: () => [
      { id: 1, at: iso(5), kind: "transcript_ready", title: "Transcript ready", body: "Weekly product sync", bannered: true, suppressed: null },
      { id: 2, at: iso(65), kind: "error", title: "Upload failed", body: "Synthetic error for the smoke test.", bannered: false, suppressed: "quiet_hours" },
    ],
    get_sync_settings: () => ({ enabled: false, target: "folder", folder: "/Users/demo/Sync/Dint", url: null, items: { dictations: true, meetings: true }, hasToken: false }),
    sync_status: () => ({ enabled: false, configured: true, running: false, lastRun: null, lastReport: null, lastError: null, open: [] }),
    get_diagnostics_settings: () => ({ logLevel: "info", ipcControl: false, ipcContentAccess: false }),
    system_info: () => ({
      profile: { os: "macos", os_name: "macOS", os_version_raw: "15.2", arch: "aarch64", display: "quartz", desktop: null, ram_gb: 16, cpu: { brand: "Apple M2", physical_cores: 8, logical_cores: 8 }, locale: "en-US" },
      features: { system_audio: "screencapturekit", system_audio_per_app: true, live_typing_method: "accessibility", screen_capture: "screencapturekit", global_shortcuts: "native", wayland_portal_shortcuts: false, os_supported: true, notes: [] },
      models: { tier: "medium", live: "whisper-small", accurate: "whisper-large-v3-turbo", alternatives: ["parakeet-v3"] },
      logsDir: "/Users/demo/Library/Logs/io.dint.voice",
    }),
    cli_path: () => ({ path: "/Applications/Dint Voice.app/Contents/MacOS/dint", dataDir: "/Users/demo/Library/Application Support/io.dint.voice" }),
    diagnostics_preview: () => [{ name: "app.log", bytes: 20480 }],
    onboarding_state: () => ({ ...onboarding }),
    onboarding_set_step: (a) => { onboarding.completedStep = Math.max(onboarding.completedStep, a.step); return { ...onboarding }; },
    onboarding_finish: () => { onboarding.completed = true; return { ...onboarding }; },
    onboarding_reset: () => { onboarding.completed = false; onboarding.completedStep = 0; return { ...onboarding }; },
    onboarding_set_language: (a) => { onboarding.language = a.language; return { ...onboarding }; },
    permissions_status: () => [
      { id: "microphone", required: true, state: "granted", settingsUrl: null, needsRestart: false },
      { id: "accessibility", required: true, state: "not_determined", settingsUrl: "x-apple.systempreferences:accessibility", needsRestart: true },
      { id: "screen", required: false, state: "denied", settingsUrl: "x-apple.systempreferences:screen", needsRestart: true },
      { id: "camera", required: false, state: "not_determined", settingsUrl: null, needsRestart: false },
      { id: "notifications", required: false, state: "granted", settingsUrl: null, needsRestart: false },
    ],
    request_permission: (a) => ({ id: a.id, required: false, state: "granted", settingsUrl: null, needsRestart: false }),
    recommended_setup: () => ({ tier: "medium", ramGb: 16, live: "whisper-small", accurate: "parakeet-v3", alternatives: ["whisper-large-v3-turbo"], languages: ["nl", "en"] }),
    overlay_view: () => cfg.overlay || { state: "idle", visible: false, icon: null, text: "", level: null, timer: null, target_app: null, buttons: [], balloon: null, clickable: false, fix_tab: null },
    overlay_action: () => null,
    quick_state: () => cfg.quick || { dictating: false, meeting: false, systemAudio: false, hasLastDictation: true },
    quick_action: () => "ok",
    show_quick: () => null,
    hide_quick: () => null,
    "plugin:updater|check": () => null,
  };

  // ---- minimal Tauri internals (event plugin + callbacks) ----
  const callbacks = new Map();
  const listeners = new Map(); // event -> [{ id, handler }]
  let nextId = 1;
  const unknown = [];
  const calls = [];

  function transformCallback(cb, once) {
    const id = nextId++;
    callbacks.set(id, (data) => {
      if (once) callbacks.delete(id);
      return cb && cb(data);
    });
    return id;
  }

  function emit(event, payload) {
    for (const l of [...(listeners.get(event) || [])]) {
      const cb = callbacks.get(l.handler);
      if (cb) cb({ event, id: l.id, payload });
    }
  }

  async function invoke(cmd, args) {
    calls.push(cmd);
    if (cmd === "plugin:event|listen") {
      const id = nextId++;
      if (!listeners.has(args.event)) listeners.set(args.event, []);
      listeners.get(args.event).push({ id, handler: args.handler });
      return id;
    }
    if (cmd === "plugin:event|unlisten") {
      const arr = listeners.get(args.event) || [];
      const i = arr.findIndex((l) => l.id === args.eventId);
      if (i >= 0) arr.splice(i, 1);
      return null;
    }
    if (cmd === "plugin:event|emit" || cmd === "plugin:event|emit_to") {
      emit(args.event, args.payload);
      return null;
    }
    const h = handlers[cmd];
    if (!h) {
      unknown.push(cmd);
      return null;
    }
    return JSON.parse(JSON.stringify(h(args || {}) ?? null));
  }

  window.__TAURI_INTERNALS__ = {
    invoke,
    transformCallback,
    unregisterCallback: (id) => callbacks.delete(id),
    runCallback: (id, data) => callbacks.get(id)?.(data),
    callbacks,
    convertFileSrc: (path, protocol = "asset") => `data:,${encodeURIComponent(protocol + ":" + path)}`,
    metadata: { currentWindow: { label: "main" }, currentWebview: { windowLabel: "main", label: "main" } },
  };
  window.__TAURI_EVENT_PLUGIN_INTERNALS__ = {
    unregisterListener: (event, id) => {
      const arr = listeners.get(event) || [];
      const i = arr.findIndex((l) => l.id === id);
      if (i >= 0) arr.splice(i, 1);
    },
  };
  window.__dintMock = { emit, unknown, calls, handlers };
})();
