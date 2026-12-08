### Feedback, diagnose en integratie

> **Context (bijgewerkt):** besluit #6 is genomen: **Tauri 2 + React/TypeScript** is de desktop-schil (PLAN §0, `apps/desktop`). Waar hieronder "GPUI-pad" staat, lees: *eigen crate zonder Tauri-plugin*. De framework-neutrale host-services blijven, zodat CLI, server en tests dezelfde code gebruiken.

Vijf ondersteunende functies die elke desktop-app nodig heeft: meldingen, logging, externe programma's starten, systeeminformatie en een commandoregel. In Tauri 2 zijn dit officiële plugins; onder GPUI (besluit #6) bestaan ze niet. Daarom krijgt elke functie een **framework-neutrale host-service**: een eigen Rust-crate met een trait, zonder afhankelijkheid van GPUI of Tauri (ARCHITECTURE-regel 2). De GPUI-app roept die crates rechtstreeks aan. Een eventuele Tauri-shell doet hetzelfde vanuit `tauri::Builder::setup` en zet ze via `#[tauri::command]` door naar de webview. De Tauri-plugin is dan hooguit een dun laagje, nooit de plek waar de logica zit.

Versies gecontroleerd op crates.io (december 2026). Als een Tauri-plugin dezelfde onderliggende crate gebruikt (bijv. `notify-rust`), gebruiken we die crate rechtstreeks, zodat beide shells hetzelfde gedrag hebben.

---

#### Meldingen (Hoog)

| Onderdeel | Keuze |
|---|---|
| Tauri 2-plugin | `tauri-plugin-notification` 2.8.1 (onder de motorkap `notify-rust` / `mac-notification-sys` / `tauri-winrt-notification`; actieknoppen alleen op mobiel) |
| GPUI-pad (Rust-crates) | `user-notify` 0.4.2 (macOS `UNUserNotificationCenter` met acties, Windows WinRT-toasts, Linux via D-Bus); terugval per platform: `mac-notification-sys` 0.6.16, `tauri-winrt-notification` 0.8.1 (hangt níet van Tauri af), `notify-rust` 4.19.0 (freedesktop, acties en `Inhibited`); Flatpak: `ashpd` 0.14.3 (portal `Notification`). Niet-storen opvragen: `windows` 0.101 (`SHQueryUserNotificationState`), `zbus` 6.6.0 (Linux), `objc2-intents` 0.3.2 (`INFocusStatusCenter`, macOS) |
| Host-service | **Nieuw: `crates/notify` (`dint-notify`)**. Trait `Notifier { fn notify(&self, n: Notification) -> Result<NotificationId>; fn withdraw(&self, id); fn quiet(&self) -> QuietState }`. `Notification { kind, title, body, actions: Vec<NotificationAction>, urgency, source: Host \| Plugin(id) }`. Klik op een actie komt terug als `NotificationAction { id }` op een kanaal dat de app afhandelt (bijv. `correction.undo`) |
| Extensiepunt of vaste service | **Vaste host-service** (één backend per platform, gekozen bij het opstarten). Plugins mogen meldingen *versturen* via de host-API, maar leveren geen eigen backend |
| Permissie | **NIEUW: `notify`**: een plugin mag via de host meldingen tonen. Ingebouwde plugins krijgen hem in hun `PluginManifest::builtin` |
| PLAN-functies en fase | A1/A2 opname gestart/gestopt (fase 1, fouten), A7 "n woorden gecorrigeerd · Ongedaan maken" (fase 2), B3/B4/B7 transcript of samenvatting klaar (fase 4–5), B9 toestemmingsherinnering (fase 4), B8 call-detectie "Opnemen?" (fase 9), B11/D1 telefoonopname gesynchroniseerd (fase 7). Host-API voor plugins: fase 2 (samen met de bidirectionele JSON-RPC, zie **Nieuw**) |

- **Gebruik**
  - Vaste soorten (`NotificationKind`), elk met een eigen schakelaar in Instellingen → Meldingen: `RecordingStarted`, `RecordingStopped`, `TranscriptReady`, `SummaryReady`, `CorrectionApplied { count }`, `ConsentReminder`, `CallDetected { app }`, `PhoneSyncDone { device, count }`, `Error { code }`, `Plugin`.
  - Dicteren: de overlay laat al zien dat je opneemt, dus voor dicteren staan start- en stopmeldingen standaard **uit**. Bij meetings staan ze **aan**: een meeting kan uren duren terwijl het venster verborgen is.
  - Autocorrectie (§6 stap 5): "3 woorden gecorrigeerd" met actie **Ongedaan maken** → `insertion.replace_last` met de oude tekst. Zichtbaar zolang de correctie nog terug te draaien is; daarna wordt de melding ingetrokken (`withdraw`).
  - Toestemmingsherinnering (B9): bij `meeting.started`, met actie **Tekst kopiëren** (de standaardtekst voor de chat gaat naar het klembord).
  - Call-detectie (B8): "Teams-gesprek gedetecteerd · Opnemen? · Negeren".
  - Plugins (manifest `permissions = ["notify"]`) sturen `host.notify { title, body, kind }` naar de host. Ingebouwde Rust-plugins doen dat via `HostApi::notify` (zie **Nieuw**).
- **Regels**
  - **Nooit transcripttekst of samenvattingstekst in een melding.** Meldingen staan op het vergrendelscherm, in het meldingscentrum en in screenshots. Standaard alleen metadata ("Meeting 'Weekstart' · 42 min · samenvatting klaar"). De opt-in "Tekst tonen in meldingen" geldt alleen voor host-meldingen. Plugin-meldingen gaan door dezelfde filter: een plugin met `notify` zonder `read-transcripts` kan sowieso niets lekken, en mét `read-transcripts` wordt de body ingekort tot 120 tekens.
  - **Niet storen respecteren.** macOS en Windows onderdrukken banners zelf. `quiet()` meldt daarnaast `Quiet` op Windows (`QUNS_QUIET_TIME`, `QUNS_PRESENTATION_MODE`, `QUNS_RUNNING_D3D_FULL_SCREEN`), op Linux (freedesktop `Inhibited`, GNOME `show-banners=false`) en op macOS (`INFocusStatusCenter`, als we daar toestemming voor hebben; anders `Unknown`). In stille modus komt de melding in de lijst "Meldingen" in de app terecht en wordt hij niet als banner getoond. Uitzondering: **opname mislukt tijdens een meeting**. Die verschijnt altijd in de overlay of het tray-icoon (rood), niet als OS-banner.
  - Tijdens dicteren geen banners die focus kunnen pakken. Alle meldingen zijn passief; een klik opent hooguit het hoofdvenster.
  - Plugin-meldingen: titel krijgt de pluginnaam als voorvoegsel, maximaal 3 per minuut per plugin (de rest wordt gelogd en weggegooid), geen acties in v1 en geen geluid.
  - De app zelf vraagt toestemming voor meldingen (macOS/Windows) in onboarding stap 3, pas bij de eerste melding die ertoe doet. Zonder toestemming werkt alles en vallen meldingen terug op de in-app-lijst.
  - Onder `cargo run` (macOS, zonder bundle-ID) werkt `UNUserNotificationCenter` niet. `dint-notify` valt dan terug op `mac-notification-sys` of alleen een logregel, zonder te crashen.
- **Acceptatie**
  - Een plugin zonder `notify` die `host.notify` aanroept, krijgt JSON-RPC-fout `-32001 permission denied`; mét `notify` verschijnt de melding met de pluginnaam als voorvoegsel, en de vierde binnen een minuut niet.
  - Met Niet storen aan (Windows Focus Assist, GNOME "Niet storen") verschijnt geen banner; de melding staat wel in de in-app-lijst.
  - Een geautomatiseerde test met een kanarie-transcript (`KANARIE-7f3a`) laat zien dat die tekenreeks in geen enkele `Notification.body` voorkomt bij de standaardinstellingen.
  - "Ongedaan maken" bij een autocorrectie zet de oorspronkelijke tekst in het veld terug op macOS, Windows en Linux (X11 + GNOME Wayland).

---

#### Logging en diagnose (Hoog)

| Onderdeel | Keuze |
|---|---|
| Tauri 2-plugin | `tauri-plugin-log` 2.10.2 (gebaseerd op `log` + `fern`, targets: stdout/webview/logmap). Wordt bij Tauri **niet** gebruikt: onze `tracing`-subscriber wordt geïnstalleerd vóór `tauri::Builder`, en webview-logs komen binnen via één command `log_from_ui`. Crashrapporten onder Tauri: `tauri-plugin-sentry` 0.9.0 is niet nodig, het gebeurt in dezelfde crate |
| GPUI-pad (Rust-crates) | `tracing` 0.1.44, `tracing-subscriber` 0.3.23 (`env-filter`, `json`, `tracing-log`), `tracing-appender` 0.2.5 (dagelijks roteren, `max_log_files`), `zip` 9.9.0 (diagnosebundel), opt-in: `sentry` 0.49.6 + `sentry-tracing` 0.49.6, native crashes: `crash-handler` 0.8.1 + `minidumper` 0.11.0 (of `sentry-rust-minidump` 0.18.1) |
| Host-service | **Nieuw: `crates/diag` (`dint-diag`)**: `diag::init(&DataDirs, LogConfig) -> DiagGuard` (vervangt de `tracing_subscriber::fmt()` in `apps/desktop/src/main.rs`); `Sensitive<T>` en `redact`-hulpmiddelen; `DiagnosticBundle::build(&BundleOptions) -> PathBuf`; `CrashReporter` (lokale minidumps, plus optioneel verzenden). Gebruikt door de desktop-app, de engine-worker, de CLI en later door Dint Server |
| Extensiepunt of vaste service | **Vaste host-service.** Logging moet bestaan vóórdat plugins geladen worden en mag niet uit te schakelen zijn door een plugin. Plugins loggen naar stderr (process) of via `tracing` (built-in) |
| Permissie | Geen. Plugins krijgen nooit leestoegang tot logbestanden |
| PLAN-functies en fase | Fase 1 (basis: bestandslogs, plugin-stderr, apparaat- en toestemmingsfouten, diagnosebundel voor de publieke alpha). Fase 6 (backends voor Windows/Linux met dezelfde velden). Fase 10 (opt-in crashrapportage, beveiligingsreview). Ondersteunt §11 "testmatrix door de community aan te vullen" |

- **Gebruik**
  - Bestanden: `<datamap>/logs/dint-voice.YYYY-MM-DD.log` (tekst, voor mensen) en optioneel `.jsonl` (gestructureerd, voor de bundel). Dagelijks roteren, maximaal 7 bestanden en 50 MB in totaal. Daarnaast stderr in ontwikkelmodus. Filter: `DINT_LOG` / `RUST_LOG`, standaard `info,dint=debug` (zoals nu).
  - Aparte bestanden per proces: `engine-worker.*.log` en `cliproxy.*.log`. De stdout/stderr van de sidecar gaat door een regelfilter dat tokens maskeert.
  - Plugin-stderr wordt al gelogd (`target: dint_plugin::process`, veld `plugin`). Nieuw: regels afkappen op 4 KB, maximaal 100 regels per seconde per plugin, en het veld `source = "plugin-stderr"` zodat de bundel deze regels apart kan behandelen.
  - Apparaat- en toestemmingsfouten krijgen vaste velden: `device.id`, `device.backend` (`coreaudio`/`wasapi`/`pipewire`/`pulse`), `device.sample_rate`, `permission` (`microphone`/`accessibility`/`screen-recording`/`system-audio`/`input-monitoring`), `permission.status` (`granted`/`denied`/`not-determined`/`restricted`), `os.error` (OSStatus/HRESULT/errno), `error.code` (een stabiele code zoals `E_CAPTURE_TAP_DENIED`, die ook in de UI en in meldingen gebruikt wordt).
  - **Diagnosebundel** (Instellingen → Hulp → "Diagnosebundel exporteren", of `dint-voice diag bundle`): een zip met de logs van de laatste 7 dagen, het systeemprofiel (zie *Systeeminformatie*), app-versie en build, instellingen **zonder** geheimen en paden in de thuismap vervangen door `~`, een pluginlijst (id, versie, permissies, ingeschakeld, laatste fout), schemaversie en aantallen uit `voice.db` (geen inhoud), en lokale crashdumps. Voor het opslaan toont de app een voorbeeld van de inhoud. Opslaan gebeurt via de bestandskiezer, nooit automatisch uploaden.
  - **Crashrapportage (opt-in):** standaard uit. Bij inschakelen geeft de gebruiker een DSN op (Sentry, self-hosted Sentry of GlitchTip). Zonder opt-in schrijft `crash-handler` minidumps alleen lokaal naar `logs/crashes/`. Bij de volgende start meldt de app: "Dint Voice is onverwacht gestopt · Diagnosebundel maken".
- **Regels**
  - **Nooit loggen:** transcripttekst (committed of tentative), dicteertekst, veldtekst/context, schermafbeeldingen, audio-samples, LLM-prompts en -antwoorden, API-sleutels, OAuth-tokens, CLIProxyAPI-secrets, iroh-koppelcodes. Wel toegestaan: lengtes, aantallen, duur, id's (UUIDv7), modelnamen, app-bundle-ID's.
  - Gevoelige waarden staan in `Sensitive<T>`: `Debug` en `Display` tonen `‹redacted len=123›`, en `serde` serialiseert voor logs niet. Domeintypen met tekst (`Dictation`, `Segment`, `TextContext`, `CompletionRequest`, `ScreenContext`) krijgen een **handgeschreven `Debug`** die de tekst weglaat. Nu zijn ze `#[derive(Debug)]`, dus `?dictation` lekt (zie **Nieuw**).
  - Een panic-hook logt locatie en thread. Het panic-bericht gaat eerst door `redact`, omdat een `expect()` waarden kan bevatten.
  - Plugin-stderr kan alles bevatten; daar hebben we geen controle over. In de diagnosebundel zitten zulke regels standaard **niet**. Een vinkje "Plugin-uitvoer meesturen" zet ze erbij, met een waarschuwing.
  - Sentry: `send_default_pii: false`, geen bijlagen, geen screenshots, `before_send` haalt `user`, `server_name` en `request` weg en gooit `extra` weg. Breadcrumbs komen alleen uit een allowlist van targets (`dint_*`) en alleen van niveau `warn` en hoger. Verzenden is uit te zetten zonder herstart.
  - De engine-worker (transcribe-cpp/ggml, native code) heeft een eigen `crash-handler`. Een crash daar wordt een fout in de app ("Spraakherkenning herstart"), geen app-crash.
- **Acceptatie**
  - End-to-end test: dicteer en verwerk een kanarie-tekst (`KANARIE-7f3a`) door de hele pipeline met tracing op `trace`. `grep -r KANARIE logs/` vindt niets, en ook de diagnosebundel bevat het niet.
  - Een geweigerde microfoontoestemming geeft precies één `warn`-regel met `permission=microphone permission.status=denied error.code=E_MIC_DENIED`, en de UI toont dezelfde code.
  - Bij logs van meer dan 7 dagen of meer dan 50 MB worden de oudste bestanden verwijderd. De app blijft starten als `logs/` niet schrijfbaar is (dan alleen stderr).
  - Een geforceerde crash (`dint-voice diag crash`, alleen in debug builds) levert zonder opt-in een minidump in `logs/crashes/` op en geen enkel netwerkverzoek. Met opt-in komt één event aan bij een test-DSN, zonder `user` of `server_name`.

---

#### Externe programma's starten (Middel)

| Onderdeel | Keuze |
|---|---|
| Tauri 2-plugin | `tauri-plugin-shell` 2.6.0 (`Command::sidecar` voor `externalBin`, scope met regex voor argumenten, `open`). Wordt bij Tauri alleen gebruikt voor het bundelen van `externalBin`. Starten zelf gaat ook daar via `dint-exec`, zodat de allowlist en checksums op één plek staan. De webview krijgt **geen** `shell:allow-execute` |
| GPUI-pad (Rust-crates) | `std::process::Command` (nooit via een shell) + `process-wrap` 11.0.0 (procesgroep op Unix, Job Object op Windows: kindprocessen stoppen mee met de app), `sha2` 0.11.3 (checksums), `minisign-verify` 0.3.0 (handtekening op de lijst met vertrouwde checksums), `which` 8.0.7 (programma op PATH vinden), `open` 5.4.5 (URL in de standaardbrowser, voor de OAuth-flow) |
| Host-service | **Nieuw: `crates/exec` (`dint-exec`)**. `ToolRegistry` met `ApprovedTool { id, path, sha256, version, args: ArgPolicy, env: EnvPolicy }`; `spawn(tool: ToolId, args: &[OsString], opts) -> Result<ManagedChild>`; `verify(tool) -> Result<()>`; `open_url(url)` (alleen `https:` en `http://127.0.0.1`). Gebruikt door `crates/engine` (worker), `crates/cliproxy`, `crates/plugin` (process plugins) en import (ffmpeg) |
| Extensiepunt of vaste service | **Vaste host-service.** Geen extensiepunt: plugins krijgen geen toegang om programma's te starten. Een process plugin is zelf het programma dat via `dint-exec` gestart wordt |
| Permissie | Geen nieuwe. Er komt bewust geen `run-programs`-permissie in v1. Het inschakelen van een process plugin geldt als goedkeuring van dat ene programma (met checksum, zie Regels) |
| PLAN-functies en fase | Fase 0 (`spike-cliproxy`), fase 1 (engine-worker, process plugins via `dint-exec`), fase 2 (C2 CLIProxyAPI-sidecar, §8.2 stap 1–2 en 6), fase 7 (B12 import van telefoonopnames met ffmpeg als terugval) |

- **Gebruik**
  - **Engine-worker:** eigen binary in de app-bundle (`Contents/MacOS/dint-engine`, naast `dint-voice.exe`, `/usr/lib/dint-voice/`). De checksum komt bij de build in de app terecht (`build.rs`), en de worker is gesigneerd samen met de app.
  - **CLIProxyAPI:** downloaden op verzoek → SHA-256 vergelijken met een **in de broncode vastgezette tabel** per versie en platform (niet alleen met `checksums.txt` uit dezelfde release) → opslaan in `<datamap>/tools/cliproxy/<versie>/` → starten met `spawn("cliproxy", ["--config", <pad>])`. Updates (§8.2 stap 6) volgen dezelfde stap. De pintabel kan later bijgewerkt worden met een met minisign ondertekende lijst uit de Dint-release.
  - **ffmpeg (B12):** decoderen gebeurt eerst in-process met `symphonia` 0.6.1 (wav, mp3, m4a/aac, flac, ogg/opus). ffmpeg alleen voor wat symphonia niet kan (AMR-gespreksopnames van Android, video). Niet meegeleverd (licentie). Bij het eerste gebruik zoekt de app ffmpeg op PATH (`which`), toont pad en versie, en de gebruiker keurt goed. De checksum wordt dan vastgelegd, en bij een gewijzigde binary wordt opnieuw gevraagd. Argumenten komen uit een vaste sjabloonlijst: `["-hide_banner", "-nostdin", "-i", <invoer>, "-ac", "1", "-ar", "16000", "-f", "wav", <uitvoer>]`.
  - **Process plugins:** `crates/plugin/src/process.rs` gaat via `dint-exec` in plaats van `Command::new`. Bij het inschakelen wordt een hash van de hele pluginmap opgeslagen (zonder `plugin-data/`), naast de goedkeuring van de permissies.
- **Regels**
  - **Nooit een shell-string.** Geen `sh -c`, `cmd /C` of `powershell -Command`. Programma plus argumenten als array (`&[OsString]`). Paden van gebruikers gaan als losse argumenten mee en worden nooit samengevoegd. Bij ffmpeg moet een invoerpad dat met `-` begint `./`-gerelateerd worden gemaakt.
  - **Alleen programma's op de allowlist:** `dint-engine`, `cliproxy`, `ffmpeg` (na goedkeuring) en ingeschakelde process plugins. `std::process::Command::new` buiten `crates/exec` wordt geweigerd door `clippy.toml` (`disallowed-methods`) in CI.
  - **Checksum vóór elke start** (gecached op pad + mtime + grootte). Klopt die niet, dan wordt er niet gestart, komt er een `error`-log met `error.code=E_TOOL_CHECKSUM`, en worden de plugin of sidecar uitgeschakeld met een melding.
  - **Schone omgeving:** `env_clear()` en daarna alleen `PATH`, `HOME`/`USERPROFILE`, `LANG`, `TMPDIR`/`TEMP`, `SystemRoot` (Windows), plus wat de tool expliciet nodig heeft. Geen API-sleutels uit de omgeving van de gebruiker doorgeven.
  - Kindprocessen draaien in een procesgroep of Job Object. Bij afsluiten of een crash van de app sterven ze mee, zodat er geen zwevende CLIProxyAPI blijft luisteren op `127.0.0.1`.
  - macOS: een binary die de app zelf downloadt, krijgt geen `com.apple.quarantine` (de app zet `LSFileQuarantineEnabled` niet aan). De checksum is dus de enige poort en moet strikt zijn.
- **Acceptatie**
  - Eén byte wijzigen in de CLIProxyAPI-binary of in een pluginbestand → de volgende start wordt geweigerd met `E_TOOL_CHECKSUM` en de gebruiker krijgt een melding om opnieuw goed te keuren.
  - Een bestandsnaam als `"; rm -rf ~ #.m4a"` of `-y.m4a` importeren via ffmpeg werkt correct en voert niets anders uit.
  - De app hard afsluiten (`kill -9` / Taakbeheer) → na 2 s draait er geen `cliproxy`, `dint-engine` of pluginproces meer.
  - CI faalt als ergens buiten `crates/exec` `Command::new` gebruikt wordt.

---

#### Systeeminformatie en capability-probe (Middel)

| Onderdeel | Keuze |
|---|---|
| Tauri 2-plugin | `tauri-plugin-os` 2.4.0 (platform, versie, arch, locale, hostname). Te weinig voor ons (geen GPU, RAM, compositor of toestemmingen); wordt bij Tauri niet gebruikt. Het profiel gaat als één command `system_profile` naar de webview |
| GPUI-pad (Rust-crates) | `os_info` 3.15.0 (OS en versie, editie, arch), `sysinfo` 0.40.5 (RAM, CPU-merk/kernen, vrije schijfruimte voor modellen), `sys-locale` 0.3.2, GPU: capabilities van de engine-worker (ggml-backends: Metal/Vulkan/CUDA met VRAM), aangevuld met `wgpu` 31.0.1 (adapters zonder worker) en `nvml-wrapper` 0.13.0 (CUDA-VRAM, dynamisch geladen, optioneel); Linux: `ashpd` 0.14.3 (portals en hun versies), `zbus` 6.6.0 (IBus/Fcitx, PipeWire/Pulse via D-Bus), `pipewire` 0.10.1 (verbindingstest); Windows: `windows` 0.101 (build-nummer, privacy-instellingen voor de microfoon) |
| Host-service | **Nieuw: `crates/probe` (`dint-probe`)**. `probe() -> SystemProfile` (snel, synchroon, < 200 ms) en `probe_gpu() -> GpuProfile` (async, via de engine-worker). `SystemProfile { os, os_version, arch, display: DisplayServer, desktop, ram_gb, cpu, disk_free_models_gb, permissions: Vec<PermissionStatus>, audio_backends, features: FeatureSupport }`. `FeatureSupport` is afgeleid: `system_audio_per_app`, `live_typing_method`, `screenshot_method`, `global_shortcuts` |
| Extensiepunt of vaste service | **Vaste host-service.** De platformplugins (capture, insertion, context, shortcuts) leveren hun eigen gezondheidscheck, die de probe samenvoegt (optionele methode `health()` op de traits, zie **Nieuw**) |
| Permissie | Geen. Plugins krijgen het profiel niet. Wel staan grove gegevens (`os`, `arch`, `locale`) in het `initialize`-bericht voor process plugins; hardware, hostname en gebruikersnaam blijven binnen |
| PLAN-functies en fase | Fase 1 (onboarding stap 3 toestemmingen, stap 4 modeladvies, macOS), fase 4 (B1: process tap vereist macOS 14.2+), fase 6 (Windows-build, Wayland/X11 + compositor, portals, IBus/Fcitx), fase 10 (prestaties en batterij). Gebruikt door de diagnosebundel en `dint-voice status` |

- **Gebruik**
  - **macOS:** versie ≥ 14.2 → `system_audio_per_app = true` (Core Audio process tap); daaronder is meetings-systeemgeluid uitgeschakeld met uitleg. Toestemmingen: microfoon (`AVCaptureDevice.authorizationStatus`), toegankelijkheid (`AXIsProcessTrusted`), schermopname (`CGPreflightScreenCaptureAccess`), invoerbewaking (`IOHIDCheckAccess`). Systeemgeluid kan niet vooraf opgevraagd worden: status `NotDetermined` tot de eerste tap-poging.
  - **Windows:** build-nummer. Process loopback per app (`PROCESS_LOOPBACK`) vereist build ≥ 20348 (in de praktijk Windows 11); op Windows 10 2004–22H2 valt de app terug op loopback van het standaardapparaat (§5, §11). Microfoontoegang via `CapabilityAccessManager\ConsentStore\microphone`.
  - **Linux:** `XDG_SESSION_TYPE`, `WAYLAND_DISPLAY`, `DISPLAY` → `Wayland`/`X11`/`XWayland`; `XDG_CURRENT_DESKTOP` + `DESKTOP_SESSION` → GNOME/KDE/Sway/Hyprland/overig. Portals: aanwezigheid en versie van `GlobalShortcuts`, `Screenshot`, `ScreenCast`, `Notification`. Input method: IBus of Fcitx5 actief. Audio: PipeWire (met `pipewire-pulse`) of alleen PulseAudio. Hieruit volgt `live_typing_method` (IBus-engine → AT-SPI → `wtype`/`ydotool`/`xdotool` → plakken) en de juiste uitleg in onboarding.
  - **Modeladvies (stap 4):** vaste tabel in `crates/engine`, gevoed door `ram_gb`, `GpuProfile` (backend + VRAM) en de gekozen talen. Bijv. < 8 GB RAM en geen GPU → klein streaming-model; ≥ 16 GB en Metal of ≥ 6 GB VRAM → Nemotron Streaming + Parakeet Ultra (§12.3). Ook een schijfcheck: genoeg vrije ruimte voor de download plus 20 %.
  - Onboarding stap 3 toont per toestemming de live status (`PermissionStatus`) en ververst die elke 2 s terwijl het venster focus heeft.
- **Regels**
  - De probe draait bij elke start, maar **blokkeert het opstarten nooit**: GPU en portals asynchroon, met een timeout van 3 s per check, en `Unknown` is een geldige uitkomst.
  - De probe vraagt **nooit zelf toestemming** (geen prompt bij het opstarten), maar gebruikt alleen preflight- en status-API's. Prompts komen uitsluitend uit onboarding of uit de functie zelf.
  - Het profiel verlaat de computer niet, behalve in de diagnosebundel. Geen hostname en geen gebruikersnaam; het serienummer wordt nooit gelezen.
  - Functies vragen `FeatureSupport` op in plaats van zelf OS-versies te controleren. Daardoor staat de platformlogica op één plek en kan die met een nep-profiel getest worden (ARCHITECTURE-regel 5).
- **Acceptatie**
  - Op macOS 14.1 (VM) staat systeemgeluid uit met uitleg; op 14.2+ staat het aan.
  - Op Ubuntu GNOME Wayland, KDE Wayland, Sway en een X11-sessie geeft `dint-voice status --json` de juiste `display`, `desktop`, portal-versies en `live_typing_method`.
  - De probe start koud in < 200 ms (zonder GPU). Een ontbrekende Vulkan-driver of NVML-bibliotheek geeft `Unknown` of `None` en geen crash.
  - Het modeladvies kiest op een machine met 8 GB zonder GPU een ander (kleiner) model dan op een M-serie Mac met 32 GB. Dit is met nep-profielen getest in `crates/engine`.

---

#### Commandoregel (`dint-voice` CLI) (Middel)

| Onderdeel | Keuze |
|---|---|
| Tauri 2-plugin | `tauri-plugin-cli` 2.5.0 (argumenten gedefinieerd in `tauri.conf.json`) + `tauri-plugin-single-instance` 2.5.5 (stuurt alleen argv door, geen antwoord). Worden bij Tauri **niet** gebruikt: `clap` parseert vóór `tauri::Builder`, en de single-instance-IPC hieronder geeft ook antwoorden terug (status, zoeken) |
| GPUI-pad (Rust-crates) | `clap` 4.6.10 (derive), `clap_complete` 4.6.12 (shell-completions), `clap_mangen` 0.3.4 (manpage), `interprocess` 2.4.11 (local sockets: Unix domain socket / Windows named pipe), later `rmcp` 3.12.1 voor `dint-voice mcp` (C7) |
| Host-service | **Nieuw: `crates/ipc` (`dint-ipc`)**: single-instance-lock plus besturings-API. JSON-RPC 2.0, één bericht per regel, dezelfde vorm als het pluginprotocol. Trait `ControlApi { toggle, start(mode), stop, status, transcribe(path, opts), export(meeting, exporter), search(query, limit), subscribe() }`, met `IpcServer` (in de app) en `IpcClient` (in de CLI). De CLI zelf zit in dezelfde binary (`apps/desktop/src/cli.rs`): zonder subcommando start de GUI, met een subcommando de client |
| Extensiepunt of vaste service | **Vaste host-service.** De CLI gebruikt de bestaande extensiepunten via de app: `exporter` voor `export`, `speech-engine` voor `transcribe`, en `voice-command`-acties voor `toggle` |
| Permissie | Geen pluginpermissie (de CLI is geen plugin). IPC-clients zijn processen van dezelfde gebruiker. Leesopdrachten (`search`, `export`, `mcp`) staan achter de instelling "Toegang voor scripts en MCP" (standaard **aan** voor `toggle`/`start`/`stop`/`status`, **uit** voor inhoud) |
| PLAN-functies en fase | Fase 1 (single instance, `toggle`/`start`/`stop`/`status`, A1 via Raycast/Alfred/Stream Deck), fase 5 (`search` C5, `export` C8, `transcribe`, ook voor A13 opnieuw transcriberen), fase 7 (`transcribe` als import B12), fase 9 (`dint-voice mcp` = C7, webhooks C9 los daarvan) |

- **Gebruik**
  - ```
    dint-voice                              # GUI starten (of het bestaande venster naar voren halen)
    dint-voice toggle | start [--meeting] [--title T] | stop
    dint-voice status [--json] [--watch]    # --watch: JSONL-stroom van events (voor Stream Deck)
    dint-voice transcribe <bestand> [--model M] [--language nl] [--format txt|srt|vtt|json] [--headless]
    dint-voice export <meeting-id|--last> [--exporter io.dint.markdown-export] [--to MAP]
    dint-voice search <zoekterm> [--limit 20] [--json]
    dint-voice diag bundle [--to MAP]
    dint-voice completions <bash|zsh|fish|powershell>
    dint-voice mcp                          # MCP-server via stdio (fase 9)
    ```
  - **Single instance:** de eerste instantie bindt de socket (`$XDG_RUNTIME_DIR/dint-voice/ipc.sock`, macOS `<datamap>/run/ipc.sock`, Windows `\\.\pipe\io.dint.voice-<gebruikers-SID>`). Een tweede `dint-voice` zonder subcommando stuurt `window.show` en stopt.
  - **Headless:** `transcribe`, `search` en `export` werken ook zonder draaiende app. De CLI opent dan zelf de store (SQLite WAL, `busy_timeout`) en start de engine-worker via `dint-exec`. Er komt geen venster, tray of overlay. Handig voor scripts en voor Dint Server, dat dezelfde subcommando's kan hergebruiken.
  - **Integraties:** Raycast, Alfred, Shortcuts.app en AutoHotkey roepen `dint-voice toggle` aan. Een Stream Deck-plugin gebruikt `status --watch` voor de knopstatus (opname aan of uit). De MCP-server (C7) is een dunne laag over `ControlApi::search` en een nieuwe `get_transcript`/`list_action_items`, zodat MCP en CLI hetzelfde pad gebruiken.
  - **Exitcodes:** 0 ok · 2 gebruiksfout · 3 geen draaiende instantie (voor `toggle`/`start`/`stop`) · 4 toestemming ontbreekt · 5 bezig (er loopt al een opname) · 6 uitgeschakeld in instellingen.
- **Regels**
  - **Opnemen gebeurt altijd in de app, nooit in het CLI-proces.** macOS kent toestemmingen (microfoon, toegankelijkheid) toe aan het verantwoordelijke proces. Als de CLI vanuit Terminal opneemt, zou Terminal de toestemming nodig hebben. `toggle`/`start`/`stop` zonder draaiende app geven exitcode 3, of starten de app op de achtergrond met `--start-hidden` en sturen het commando daarna.
  - **Geen localhost-HTTP:** alleen een local socket of named pipe. Socketmap `0700`, named pipe met een ACL voor alleen de huidige gebruiker, zodat browsers en andere gebruikers er niet bij kunnen.
  - Uitvoer: mensvriendelijk standaard en stabiel met `--json` (versieveld `"v": 1`). Fouten gaan naar stderr, zonder transcripttekst in foutmeldingen.
  - De IPC-API heeft een versie (`ipc.hello { version }`). Een oudere CLI tegen een nieuwere app geeft een duidelijke fout, geen vastloper.
  - Windows: de GUI-binary gebruikt `windows_subsystem = "windows"`. Voor CLI-uitvoer koppelt die zich met `AttachConsole(ATTACH_PARENT_PROCESS)` aan de console van de ouder. De installer zet `dint-voice` op PATH. macOS: Instellingen → "Commandoregel installeren" maakt een symlink in `/usr/local/bin` (of via Homebrew). Linux: pakketten installeren `/usr/bin/dint-voice`.
- **Acceptatie**
  - Met de app draaiend start `dint-voice toggle` een dictaat en stopt een tweede aanroep het, binnen 100 ms na de aanroep; zonder app geeft het exitcode 3.
  - Twee keer `dint-voice` starten levert één proces op; het venster komt naar voren.
  - `dint-voice transcribe opname.m4a --headless --format srt` werkt zonder draaiende app en zonder GUI-sessie (Linux over SSH) en schrijft geldige SRT naar stdout.
  - `dint-voice search` geeft exitcode 6 zolang "Toegang voor scripts en MCP" voor inhoud uit staat. Een ander OS-gebruikersaccount kan de socket of pipe niet openen.

---

#### Nieuw

**Crates (allemaal zonder GPUI of Tauri, bruikbaar door beide shells en waar zinvol door Dint Server)**
| Crate | Inhoud | Gebruikt door |
|---|---|---|
| `crates/notify` (`dint-notify`) | `Notifier`-trait, backends per platform, Niet storen (`QuietState`), in-app-meldingenlijst, filter op transcripttekst | desktop, plugin-host-API |
| `crates/diag` (`dint-diag`) | `diag::init`, rollende logs, `Sensitive<T>`/`redact`, panic-hook, `DiagnosticBundle`, `CrashReporter` (lokaal + opt-in Sentry) | desktop, engine-worker, CLI, server |
| `crates/exec` (`dint-exec`) | `ToolRegistry`, `ApprovedTool`, checksum- en handtekeningcontrole, `spawn` zonder shell, schone omgeving, procesgroep/Job Object, `open_url` | engine, cliproxy, plugin, import |
| `crates/probe` (`dint-probe`) | `SystemProfile`, `GpuProfile`, `PermissionStatus`, `FeatureSupport` | onboarding, capture, insertion, engine (modeladvies), diag, CLI |
| `crates/ipc` (`dint-ipc`) | Single-instance-lock, `ControlApi`, `IpcServer`/`IpcClient` (JSON-RPC over local socket/named pipe) | desktop, CLI, later MCP |

**Plugin-API (`crates/plugin`)**
- **Nieuwe permissie `notify`** (`Permission::Notify`, `"notify"`): plugins mogen via de host meldingen tonen. Aanvulling op de tabel in PLUGINS.md.
- **Host-API voor plugins** (roadmap "show notifications"): trait `HostApi { fn notify(&self, n: PluginNotification) -> Result<()> }`, beschikbaar voor ingebouwde plugins via de `Registrar`. Voor process plugins wordt het protocol **bidirectioneel**: een plugin mag tijdens of buiten een request een eigen request sturen (`{"jsonrpc":"2.0","id":"p-1","method":"host.notify","params":{...}}`). De host antwoordt op stdin. `Connection::request_locked` negeert nu berichten met een onbekend `id` en moet berichten met een `method` gaan afhandelen. Foutcode `-32001` voor een ontbrekende permissie. Later volgen `host.llm.complete` en `host.search` via hetzelfde mechanisme.
- **`initialize` uitbreiden** met `host: { os, arch, locale, app_version }` (grof, zonder hardware of hostname).
- **Process plugins starten via `dint-exec`** met een hash van de pluginmap, opgeslagen bij de goedkeuring. Bij een gewijzigde hash wordt de plugin uitgeschakeld tot de gebruiker opnieuw goedkeurt.
- **Optionele `health()`** op `AudioSource`, `TextInserter`, `ContextProvider` en `ShortcutSource` (standaard `Health::Unknown`), zodat `dint-probe` per backend kan melden wat werkt.
- Plugin-stderr: regels afkappen op 4 KB, maximaal 100 regels per seconde, veld `source="plugin-stderr"`.

**Core en codebeleid**
- Handgeschreven `Debug` zonder tekst voor `Dictation`, `Segment` en de tekstdragende types in `dint-plugin` (`TextContext`, `CompletionRequest`, `ScreenContext`, `MeetingExport`). Test: `format!("{:?}", x)` bevat de kanarie niet.
- `clippy.toml`: `disallowed-methods = ["std::process::Command::new"]` met een uitzondering voor `crates/exec`.
- `apps/desktop/src/main.rs`: `tracing_subscriber::fmt().init()` vervangen door `dint_diag::init(&dirs, ...)`. Daarvoor moeten de datamappen eerst bepaald worden; tot dan logt de app alleen naar stderr. Daarna `clap`-parsing, en per subcommando GUI of client.

**Instellingen (nieuwe sleutels)**
- `notifications.<kind>.enabled`, `notifications.show_text` (standaard `false`), `notifications.respect_quiet` (standaard `true`).
- `diagnostics.log_level`, `diagnostics.crash_reports.enabled` (standaard `false`), `diagnostics.crash_reports.dsn`.
- `tools.ffmpeg.path` + `tools.ffmpeg.sha256` (na goedkeuring).
- `ipc.control.enabled` (standaard `true`), `ipc.content_access.enabled` (standaard `false`; geldt voor `search`, `export` en `mcp`).

**Aanpassingen in PLAN.md (voorstel)**
- §2/§5: "Windows 10 (2004)+" klopt voor dicteren, maar **systeemgeluid per app vereist build ≥ 20348 (Windows 11)**. Daaronder valt de app terug op loopback van het hele apparaat. Graag zo vermelden in de platformmatrix.
- §3 C7: de MCP-server wordt het subcommando `dint-voice mcp` bovenop `dint-ipc`. Daardoor horen MCP, CLI, Raycast/Alfred en Stream Deck bij één API.
- §4-tabel "Belangrijkste afhankelijkheden": `tracing-appender` 0.2, `clap` 4.6, `interprocess` 2.4, `user-notify` 0.4 / `notify-rust` 4.19, `sysinfo` 0.40 / `os_info` 3.15, `process-wrap` 11, `sha2` 0.11 toevoegen; `sentry` 0.49 als optionele feature `crash-reports`.
- §11 risico's: "Diagnose zonder privacylek". Maatregel: kanarietest in CI, `Sensitive<T>`, diagnosebundel met voorbeeld, crashrapportage alleen opt-in.
