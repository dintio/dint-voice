### Framework en roadmap

> **Context (bijgewerkt):** besluit #6 is genomen: **Tauri 2 + React/TypeScript** is de desktop-schil (PLAN §0, `apps/desktop`). Waar hieronder "GPUI-pad" staat, lees: *eigen crate zonder Tauri-plugin*. De framework-neutrale host-services blijven, zodat CLI, server en tests dezelfde code gebruiken.

Dit deel weegt een extern advies ("blijf bij Tauri 2 + React/TypeScript + Tailwind; overstappen op GPUI is niet nodig voor goede audio/video") af tegen besluit #6 (**GPUI** + `gpui-component`, **Tauri 2** als terugval als `spike-gpui` faalt). Daarnaast voegt het de vierfasen-checklist uit dat advies samen met de bestaande fasen 0–10 uit PLAN §10. De bestaande fasen blijven staan; de checklist wordt erin ingepast.

**Stand van de code (9 december 2026)**
- **Gecommit (HEAD):** `apps/desktop` is een GPUI-schil (`gpui-kit` 0.13 = `gpui-component` 0.13) met hoofdvenster, historie, meetings, plugins en instellingen (± 490 regels views).
- **Werkmap (nog niet gecommit):** `apps/desktop` is al omgebouwd naar **Tauri 2**: `tauri`, `tauri-plugin-updater` en `tauri-plugin-process`, `build.rs`, de commands `start_dictation`/`stop_dictation`/`dictation_status` met een status-event, `.github/workflows/release.yml` met `latest.json`, en ARCHITECTURE-regel 2 herschreven naar "Tauri only in `apps/desktop`". Er is nog geen frontend (`apps/desktop/ui/` en `package.json` ontbreken). De GPUI-views zijn in de werkmap verwijderd.
- In de werkmap wordt besluit #6 dus al **stilzwijgend omgedraaid**, terwijl PLAN §0, §2, §4 en §11 nog GPUI noemen. Dit document stelt voor dat niet zo te laten, maar het besluit expliciet te nemen (zie de conclusie hieronder).
- Alle echte logica zit al buiten de schil: `core`, `plugin`, `store`, `capture` (cpal), `engine` (transcribe-cpp), `shortcuts` (handy-keys), `insertion` en `dictation` hangen niet van GPUI of Tauri af. Een overstap kost daardoor in beide richtingen weinig.

---

#### UI-framework: GPUI of Tauri 2

**Vergelijking**
| Criterium | GPUI + `gpui-component` | Tauri 2 + React/TS/Tailwind | Voordeel |
|---|---|---|---|
| **Overlay zonder focus** (vereist door `crates/insertion`: de host mag tijdens het dicteren nooit focus pakken) | macOS: `WindowKind::PopUp` = non-activating `NSPanel`, ingebouwd. Windows: `WS_EX_NOACTIVATE` + `WS_EX_TOPMOST` via `raw-window-handle`. Linux: `WindowKind::LayerShell` (Wayland) en override-redirect (X11) | `focused(false)`/`focusable(false)` op het venster. Een echte non-activating panel op macOS kan alleen via `tauri-nspanel` 2.1.1 (community-crate). Windows: dezelfde `HWND`-truc. Linux: GTK3-venster; layer-shell alleen via een `gtk-layer-shell`-omweg op het onderliggende GTK-venster | **GPUI** (macOS duidelijk; Windows gelijk) |
| **Transparantie en vorm** (afgeronde, half-doorzichtige overlay) | `WindowBackgroundAppearance::Transparent/Blurred`, gerenderd op de GPU, op alle drie de platforms | `transparent: true`. Op macOS is daarvoor `macOSPrivateApi` nodig: dat mag buiten de App Store, maar het is privé-API. WebView2 werkt goed. Bij WebKitGTK hangt het af van de compositor (bekende randartefacten) | **GPUI** |
| **Linux / Wayland** | Native Wayland + X11 (Zed draait er in productie op). Vereist een Vulkan-geschikte GPU; in VM's zonder GPU zijn er problemen | WebKitGTK 4.1 met bekende problemen: trager, lege vensters op NVIDIA + Wayland (`WEBKIT_DISABLE_DMABUF_RENDERER=1`), vaak `GDK_BACKEND=x11` als omweg. Werkt wel op elke GPU, ook met software-rendering | **GPUI**, licht. **Voor beide geldt:** GNOME (Mutter) ondersteunt geen layer-shell, en Wayland geeft geen globale posities of "altijd bovenop". Een overlay bij de cursor op GNOME/Wayland kan dus met geen van beide frameworks; daar valt de overlay terug op een vaste plek of het tray-icoon |
| **Tray, updater en plugin-ecosysteem** | Niets ingebouwd. Dezelfde basiscrates als Tauri (`tray-icon` 0.28, `muda`), plus `ksni` (Linux). Updater: `cargo-packager-updater` 0.2.3 (weinig onderhoud) of `velopack`. Alles zelf in `dint-shell`/`dint-updater` (01, 03) | Officiële, onderhouden plugins: tray, updater (actief onderhouden; staat al in de werkmap), single-instance, autostart, deep-link, notification. **Maar** volgens 01–04 zijn er meerdere niet bruikbaar: `global-shortcut` (geen push-to-talk), `stronghold` (deprecated), `store`/`sql`/`fs` (logica blijft in Rust) | **Tauri**. Scheelt naar schatting 1–2 weken schilwerk in fase 1 en 6 |
| **Bundelgrootte en RAM** | Eén native binary (indicatief 15–40 MB), geen apart webview-proces, lager geheugengebruik | Kleine binary (indicatief 5–15 MB) plus de systeem-webview. WebView2 start extra processen; indicatief + 50–150 MB RAM per open webview | **GPUI** voor RAM, **Tauri** voor downloadgrootte. **Weegt licht:** spraakmodellen (0,5–2 GB) en transcribe-cpp domineren beide. Meten in de spike |
| **Webview-verschillen per OS** | N.v.t.: één renderer, overal dezelfde pixels (wel tekstrendering per platform: CoreText, DirectWrite, cosmic-text) | Drie engines om te testen. **WKWebView** (Safari-engine, versie gekoppeld aan macOS; 14.2+ = Safari 17+). **WebView2** (Chromium, evergreen; vooraf geïnstalleerd op Windows 11, op Windows 10 via bootstrapper). **WebKitGTK** (versie hangt af van de distributie, traagst, codecs via GStreamer-plugins). CSS/JS-functies op het laagste niveau van de drie | **GPUI** |
| **Ontwikkelsnelheid en werving** | Eén taal, geen IPC-laag. Wel lange incrementele compileertijden, een kleine community, weinig documentatie, en een API die de behoeften van Zed volgt | React/TS/Tailwind met HMR (Vite), een groot componenten-ecosysteem (Radix/shadcn) en veel potentiële bijdragers voor een open-sourceproject. Kost een tweede taal, een `pnpm`-toolchain, een IPC-laag en getypeerde bindings (`tauri-specta`/`ts-rs`) | **Tauri** (duidelijk) |
| **Volwassenheid** | **Vóór 1.0** (`gpui` 0.2.2), in de eerste plaats gebouwd voor Zed, met brekende wijzigingen tussen versies. `gpui-component` 0.13 (Longbridge) | Tauri 2 stabiel sinds oktober 2024 (nu 2.13), semver, met een externe beveiligingsaudit | **Tauri** |
| **Video-editor-UI** (nieuw, zie roadmap) | Geen video-element. Decoderen (VideoToolbox/Media Foundation/VA-API), textures uploaden en tijdlijn-widgets moeten we zelf bouwen | `<video>`, canvas/WebGL, tijdlijn-bibliotheken, CSS-animaties. Kanttekeningen: codecs verschillen per engine (WebKitGTK heeft `gst-plugins` nodig, HEVC werkt niet overal), en media moet via een eigen URI-schema uit Rust komen | **Tauri** (duidelijk) |
| **Toegankelijkheid** | Ondersteuning voor schermlezers is beperkt; bij de laatste controle was er geen volledige AccessKit-integratie. Moet in de spike geverifieerd worden | De toegankelijkheidsboom van de browser gaat naar VoiceOver, Narrator en Orca (WebKitGTK via ATK/AT-SPI); volwassen, met ARIA | **Tauri** (weegt zwaar: dicteren is juist voor mensen met RSI of een motorische beperking, en veel van hen gebruiken hulptechnologie) |
| **Testen** | `gpui`-testharnas (`TestAppContext`) in Rust; geen externe E2E | Vitest + Testing Library voor de UI. E2E via `tauri-driver` (WebDriver) alleen op Windows en Linux, **niet op macOS** | Gelijk |
| **Bestaande code in `apps/desktop`** | HEAD: GPUI-schil van ± 490 regels views, geen domeinlogica | Werkmap: Tauri-skelet (commands, status-event, updater, release-workflow), nog zonder frontend | **Neutraal.** Weggooien kost in beide richtingen hooguit enkele dagen |
| **Hetzelfde, ongeacht de keuze** | Sneltoetsen (`dint-shortcuts`, niet de Tauri-plugin), live typen (`crates/insertion`), audio (cpal), spraak (transcribe-cpp), opslag (`dint-store`), geheimen (sleutelhanger), sync (iroh) | Idem | – |

**Hoe dit te lezen.** GPUI wint op wat de **overlay** voelbaar beter maakt (focus, transparantie, native Wayland) en op geheugen. Tauri wint op **ecosysteem, volwassenheid, toegankelijkheid, bijdragers en video-UI**. Het externe advies klopt op één punt zeker: voor **opnamekwaliteit** maakt het framework niet uit. Audio en video blijven in Rust, dus de UI-keuze gaat over vensters en schermen, niet over opnemen. Onze verwachting vooraf is dat Tauri het overall wint zodra video in scope komt, maar dat de overlay op macOS en Linux daar meer werk kost. Die verwachting moet de spike bevestigen of weerleggen.

**Conclusie: besluit #6 niet stilzwijgend omdraaien**

1. **Alle logica in framework-neutrale crates, met een laag "host services" ertussen, zodat de schil vervangbaar is.**
   - **NIEUW `crates/host` (`dint-host`)**: de app-façade, dus *wat de app doet*. Dit wordt `AppCore` met de gedeelde staat (Store, Registry, `Dictator`, instellingen), acties (`start_dictation`, `stop_dictation`, `cancel`, `search_history`, `update_setting`, …), een eventbus (`tokio::sync::broadcast<AppEvent>`) en streams (`subscribe_transcript(id) -> impl Stream<TranscriptDelta>`, `subscribe_levels()`, `subscribe_peaks(id)`). Hierheen verhuizen nu al `apps/desktop/src/plugins.rs` (registry laden, overgeslagen plugins), `state.rs` (`AppState`) en de statusmachine uit `dictation.rs` (`DictationStatus`).
   - **`crates/shell` (`dint-shell`, voorstel uit 01)**: *OS-diensten rond vensters*, zoals tray, autostart, één instantie, plaatsing, vensterstand en afsluiten. Daarnaast `dint-updater`, `dint-secrets`, `dint-notify`, `dint-diag` en `dint-clipboard` uit 02–04.
   - Elke schil is alleen een **adapter**. GPUI roept `AppCore` direct aan en abonneert zich op de streams. Tauri zet dezelfde API om in commands, events en channels. **Elke `if` met domeinbetekenis in een `apps/desktop*`-crate is een bug.**
   - CI-controle (script): `cargo tree` faalt als een crate buiten `apps/` van `gpui`, `gpui-kit` of `tauri` afhangt. ARCHITECTURE-regel 2 wordt: "UI-framework alleen in `apps/desktop*`".
2. **Fase 0: `spike-gpui` en `spike-tauri` als head-to-head**, beide op dezelfde `dint-host`-API en met **dezelfde referentieschermen**: overlay, tray-menu, historielijst met zoeken, en een transcriptvenster van 2 uur. De GPUI-variant komt uit git (HEAD); de Tauri-variant uit de huidige werkmap. Tijdslimiet: **1 week per framework**. Het resultaat komt in `docs/spikes/ui-framework.md`. Daarna wordt besluit #6 in PLAN §0 expliciet bevestigd of gewijzigd, met dit document als motivering.
3. **Als Tauri wint**, verandert het volgende (zie verderop).

**Criteria voor de head-to-head**

*Harde eisen (moet slagen; faalt één framework en het andere niet, dan valt het eerste af)*
| # | Criterium | Meting | Grens |
|---|---|---|---|
| K1 | Overlay pakt nooit focus | 100× tonen/verbergen tijdens live typen in 15 apps uit de `spike-insert`-matrix (o.a. TextEdit, Safari, Chrome, Slack, VS Code, Word, Teams), ook boven schermvullende apps en op alle Spaces/bureaubladen | 0 keer focusverlies, 0 verloren tekens, op macOS, Windows 11, KDE/Wayland en X11 |
| K2 | Overlay snel genoeg | Tijd van sneltoets tot zichtbare overlay (venster vooraf geladen en verborgen) | ≤ 50 ms (p95), zoals de acceptatie in 06-voice |
| K3 | Transparantie | Afgeronde, half-doorzichtige overlay zonder randartefacten, ook op meerdere schermen met verschillende schaal (100/150/200 %) | Op alle drie de platforms; een privé-API op macOS is toegestaan (geen App Store-doel) |
| K4 | Wayland | GNOME en KDE: overlay zichtbaar zonder focus (GNOME: vaste plek of tray-terugval is acceptabel), sneltoets via de portal, fractionele schaal 125/150 % | Werkt, of degradeert netjes met uitleg aan de gebruiker |
| K5 | Schildiensten | Tray + menu, autostart, één instantie + `dint://`-link, afsluiten zonder dataverlies tijdens een opname | Op alle drie de platforms |
| K6 | Updates | Ondertekende update (minisign) + rollback; macOS gesigneerd en genotariseerd; Windows gesigneerd | Op alle drie de platforms, zoals de acceptatie in 03-network |
| K7 | Toegankelijkheid | Met VoiceOver, Narrator en Orca: dicteren starten, historie doorzoeken en een instelling wijzigen; alle bedieningselementen hebben een naam | Alle drie de flows haalbaar |

*Gewogen criteria (als beide de harde eisen halen)*
| # | Criterium | Meting | Gewicht |
|---|---|---|---|
| W1 | Streaming-transcript | 20 updates/s (committed + tentative) in een venster met 2 uur transcript (± 20.000 segmenten); scrollen | Geen frame > 50 ms; geheugen stabiel. **Hoog** |
| W2 | Niveaumeter + waveform | Meter op 30 Hz; waveform van 2 uur zoomen en scrollen | Frames ≤ 16 ms. Middel |
| W3 | Ruststand | RAM en CPU in de tray zonder model; koude start tot de tray | Indicatief ≤ 150 MB, < 0,5 % CPU, ≤ 1 s. Middel |
| W4 | Video-voorbeeld | 1080p60 H.264 afspelen met zoeken in het hoofdvenster | Gehaald of niet; zo niet, een schatting van de extra weken. **Hoog** (zie roadmap) |
| W5 | Bouwsnelheid | Uren voor de referentieschermen; tijd van wijziging tot zichtbaar resultaat (HMR vs `cargo`) | **Hoog** |
| W6 | Dunne adapter | Regels code in de adapter versus in `dint-host`/`dint-shell` | Hoe dunner, hoe beter. Middel |
| W7 | Installer | Grootte per platform zonder modellen | Laag |
| W8 | Herstel | Webview-crash of GPU-reset: blijft een lopende opname doorgaan? | Middel (opname moet doorgaan; die draait in Rust) |

**Als Tauri wint**
- **Mappen:** `apps/desktop-tauri/` (Rust-crate, `tauri.conf.json`, `capabilities/`) en `apps/desktop-tauri/ui/` (React + TypeScript + Tailwind, Vite). Het `pnpm`-workspace staat in de root (`pnpm-workspace.yaml`, `package.json` met `@tauri-apps/cli`). Na het besluit verdwijnt de GPUI-app en mag `apps/desktop-tauri` weer `apps/desktop` heten (zoals in de huidige werkmap).
- **Webview zonder rechten:** geen `fs:`, `sql:`, `http:`, `shell:`, `clipboard-manager:`, `opener:` of `store:`-capabilities (zoals in 02–03). Alleen de eigen commands. Strikte CSP en geen externe content.
- **IPC: drie kanalen, elk met een eigen doel**
  | Soort | Waarvoor | Voorbeelden |
  |---|---|---|
  | **Commands** (`#[tauri::command]`, async, typen via `tauri-specta`) | Acties en queries (verzoek → antwoord) | `start_dictation`, `stop_dictation`, `cancel_dictation`, `search_history(query, page)`, `get_meeting(id)`, `update_setting(key, value)`, `pair_device()` |
  | **Events** (`emit`/`listen`) | Status: weinig berichten, kleine JSON | `dictation.status` (bestaat al als `STATUS_EVENT`), `meeting.state`, `settings.changed`, `permission.changed`, `update.available`, `plugin.loaded` |
  | **Channels** (`tauri::ipc::Channel<T>`, geordend, één per abonnement; de frontend maakt het kanaal en geeft het mee aan een `subscribe_*`-command) | Stromen met veel berichten | `TranscriptDelta { committed, tentative }`, niveaus (≤ 30 Hz, al in Rust teruggebracht tot één waarde per spoor), waveform-pieken (blokken uit `crates/media::peaks`), voortgang van model-download en upload |
- **Nooit ruwe audio of video over IPC.** Opnemen, coderen en afspelen van audio (rodio-`Player`) gebeuren in Rust. Video afspelen in de webview gaat via een eigen URI-schema `dint-media://<opname-uuid>/<spoor>` met `Range`-ondersteuning; Rust controleert het ID, en JavaScript geeft nooit een pad mee. Een live voorbeeld van scherm of webcam wordt een native venster of miniaturen met een lage framerate (≤ 2 fps), geen framestroom.
- **Overlay:** een apart, vooraf geladen `WebviewWindow` (`overlay`): transparant, `focused(false)`, `always_on_top`, `skip_taskbar`, `visible_on_all_workspaces`; op macOS een `NSPanel` via `tauri-nspanel`. Een lichte pagina zonder zware React-boom, zodat K2 haalbaar blijft.
- **Testen:** Rust-tests ongewijzigd; Vitest voor de UI; E2E met `tauri-driver` op Windows en Linux; op macOS handmatige checklist.
- **Documentatie bijwerken:** PLAN §0 besluit #6, §2 (technologie desktop), §4 (diagram, monorepo, afhankelijkheden, "GPUI per platform" → "Tauri per platform"), §11 (risico "GPUI vóór 1.0" → "WebKitGTK-kwaliteit en macOS-privé-API").

**Doelarchitectuur per laag**
| Laag | Optie GPUI | Optie Tauri 2 | Gelijk? |
|---|---|---|---|
| Desktop-framework | `gpui` 0.2 + `gpui-component` 0.13 in `apps/desktop` | Tauri 2.13 in `apps/desktop-tauri` | Nee |
| Frontend | Rust-views (GPUI) | React + TypeScript (Vite), `pnpm` | Nee |
| Styling | `gpui-component`-thema's | Tailwind CSS (+ Radix/shadcn-componenten) | Nee |
| Brug UI ↔ logica | Directe aanroepen van `dint-host` + abonnement op `broadcast` | Commands, events, channels; TS-typen via `tauri-specta` | Nee (logica gelijk) |
| Audio-engine | Rust + `cpal` 0.18 (`crates/capture`), DSP en WAV in Rust | Idem | **Ja** |
| Schermopname | Native per platform in **NIEUW `crates/screen`**: ScreenCaptureKit (macOS), Windows.Graphics.Capture, PipeWire via `xdg-desktop-portal` ScreenCast (Wayland) / XComposite (X11). Crates (bijv. `screencapturekit`, `windows-capture`) kiezen in de spike | Idem | **Ja** |
| Video-encoding | **Hardware-encoders van het OS**: VideoToolbox (macOS), Media Foundation (Windows; NVENC/QSV/AMF via MFT), VA-API/NVENC (Linux, via GStreamer of FFmpeg van de distributie). Fragmented MP4 (crash-bestendig, zoals B10). FFmpeg (LGPL-build) alleen als optioneel goedgekeurd programma via `dint-exec` (04-ops). Zelf geen H.264/HEVC-encoder meeleveren (licenties) | Idem | **Ja** |
| Lokale AI | **`transcribe-cpp` 0.6.0** (primair; draait ook Whisper-modellen); `whisper-rs` alleen als optionele process plugin (06-voice) | Idem | **Ja** |
| Remote AI | OpenAI-compatibel (`io.dint.openai-stt`, `crates/llm`) met LiteLLM als voorinstelling, Anthropic, Gemini; CLIProxyAPI als sidecar (§8) | Idem | **Ja** |
| Database | SQLite via `dint-store` (WAL, FTS5, UUIDv7) | Idem (geen `tauri-plugin-sql`) | **Ja** |
| Instellingen | Tabel `settings` in `dint-store` (getypeerd `SettingKey<T>`, 02-data) | Idem (géén Tauri Store, anders dan het externe advies) | **Ja** |
| Credentials | OS-sleutelhanger via `dint-secrets` (`keyring-core`); `FileVault` als terugval | Idem (géén Stronghold: deprecated, zie 02-data) | **Ja** |
| Sync | `iroh` + eigen **Dint Server** / **Dint Relay**; **geen Dint-cloud** | Idem | **Ja** |
| Updates | `dint-updater` met `cargo-packager-updater` of `velopack` (spike) | `dint-updater` met `tauri-plugin-updater` als backend; zelfde manifest en minisign-sleutel | Nee (backend) |
| Distributie | `cargo-packager`: `.dmg`, `.msi`/NSIS, AppImage/`.deb`/`.rpm` | Tauri-bundler: dezelfde formaten | Nee (tool) |
| CI | GitHub Actions, matrix macOS/Windows/Linux, signing-secrets in Environments | Idem + UI-build/typecheck (zoals in de werkmap: `ci.yml`, `release.yml`) | Grotendeels |

---

#### Gecombineerde roadmap

De vier fasen uit het externe advies vervangen PLAN §10 **niet**; elk punt krijgt een plek in de bestaande fasen 0–10. Statussen: **al gepland** (staat in PLAN of in 01–06 met fase), **naar voren** (stond later gepland en hoort eerder), **eerder dan extern** (bij ons al eerder dan het advies voorstelt), **nieuw** (stond nergens).

**Checklist → PLAN**
| Extern | Checklistpunt | PLAN-fase | Functie-ID('s) | Status |
|---|---|---|---|---|
| 1 | Native microfoonopname | 1 | A1, A2 (`crates/capture`, cpal) | Al gepland; code bestaat |
| 1 | Globale push-to-talk | 1 (macOS), 6 (Windows/Linux, Wayland-portal) | A1 (`crates/shortcuts`, `handy-keys`) | Al gepland; code bestaat |
| 1 | Zwevende overlay | 0 (spike), 1 | A2; A4 ghost-tekst (fase 2) | Al gepland (01-shell, Positioner) |
| 1 | Tray | 1 | §10 fase 1 (01-shell) | Al gepland |
| 1 | Microfoonkeuze | 1 | A1 + 06-voice "Microfoon kiezen" (`AudioSource::devices`, hot-plug) | Al gepland |
| 1 | Lokale transcriptie | 1 | A2, A3 (`crates/engine`, transcribe-cpp) | Al gepland; code bestaat |
| 1 | Remote transcriptie | 2 → **1** | C1 + `io.dint.openai-stt` (06-voice) | **Naar voren**: batch-STT als opt-in in fase 1 (één kleine plugin, achter `send-audio`); cloud-realtime blijft fase 2 |
| 1 | Klembord + optioneel invoegen | 1 | A2, A3, A13 (02-data Clipboard); `insert = none` per modus (06-voice) | Al gepland |
| 2 | Streaming | 1 (dicteren), 4 (meetings) | A2, A4, B3 | **Eerder dan extern**: live typen is de kernbelofte (besluit #4) |
| 2 | AI-verbetering | 2 | A5, A7, C3 | Al gepland |
| 2 | LiteLLM + CLIProxyAPI | 2 | C1, C2 (§8; LiteLLM als voorinstelling, 06-voice) | Al gepland |
| 2 | Woordenlijst | 1 (handmatig, bestaat), 3 (leren, biasing) | A9, A10 | Al gepland |
| 2 | Meertalig | 1 (NL/EN), 3 (SW, taal per app/modus) | A8, onboarding stap 4 | Al gepland |
| 2 | Eigen spraakmodi | 3 | A8, A11, C3 (`VoiceMode`, `crates/modes`, 06-voice) | **Nieuw in PLAN §3**: uitgewerkt in 06-voice als invulling van A8; tekst van A8 aanpassen ("Spraakmodi en stijlen") |
| 2 | Historie | 1 (lijst, zoeken), 2 (afspelen, opnieuw transcriberen), 5 (zoeken in alles) | A13, C5 | Al gepland; FTS5 bestaat |
| 3 | Gesigneerde updates | 1 | §10 fase 1 (03-network Updater) | **Eerder dan extern** |
| 3 | Signing + notarisatie | 1 (macOS), 6 (Windows/Linux) | §11 (signing) | **Eerder dan extern** |
| 3 | Eén instantie | 1 | 01-shell Single Instance | **Eerder dan extern**: hoort bij de eerste alpha (twee processen op één `voice.db` en microfoon = dubbele opnames) |
| 3 | Autostart | 1 (macOS), 6 | §5, 01-shell | Al gepland |
| 3 | Crashherstel | 1 (basis) + 4 (meetings) | B10; `recover_interrupted` (bestaat), 04-ops crash-handler | **Deels naar voren**: in fase 1 lokale minidumps, herstart van de engine-worker en dictaataudio als `.part`; volledige meeting-B10 blijft fase 4 |
| 3 | Toestemmingenbeheer | 1 | Onboarding stap 3, 04-ops capability-probe | **Eerder dan extern**: zonder Toegankelijkheid/Microfoon werkt fase 1 niet |
| 3 | Veilige credentials | 2 → **1** | 02-data Stronghold → `dint-secrets` (C1, C2) | **Naar voren**: Keychain (macOS) in fase 1, nodig voor remote STT; Windows/Linux in fase 6 |
| 3 | Geautomatiseerd testen | 1 en elke fase | CI (bestaat: fmt, clippy, tests op 3 platforms) | **Eerder dan extern**; per fase acceptatietests uit 01–06 |
| 4 | HD-schermopname | **9b** (nieuw) | **E1** (nieuw) | **Nieuw** |
| 4 | Systeemgeluid | 4 (macOS), 6 | B1, B2 | Al gepland (eerder dan extern) |
| 4 | Webcam | **9b** | **E2** | **Nieuw** |
| 4 | Ondertitels | 5 (export) + 9b (bij video) | **E4** | **Nieuw** |
| 4 | Centrale sync | 7 (hub), 8 (server) | D1–D9, sync-tabel in 06-voice | Al gepland; via iroh en eigen server, geen Dint-cloud |
| 4 | Android-companion-app | 7 | B11, B12, D2–D4 | Al gepland: **bestaande fase 7** (Expo/React Native, **iOS én Android**, Rust-core via UniFFI) |
| 4 | Koppelingen met productiviteitstools | 5 (export), 8–9 (S3/WebDAV/Nextcloud), 9 (MCP, webhooks) | C7, C8, C9 | Al gepland |
| – | Tekst-naar-spraak (voorlezen) | **9** | **A14** (nieuw) | **Nieuw in PLAN** (extensiepunt `speech-synth` en `crates/tts` staan al in 06-voice, maar zonder fase) |

**Wat naar voren gaat (en waarom)**
- **Eén instantie, toestemmingen, gesigneerde updates, signing en CI** horen bij elke publieke alpha, niet bij "productierijpheid". Dat staat al zo in fase 1; het externe advies zet ze te laat.
- **Veilige credentials → fase 1.** Zodra er in fase 1 één API-sleutel is (remote STT), moet de sleutelhanger er zijn; anders ontstaat er een tijdelijke opslag die we later moeten migreren (ARCHITECTURE-regel 4).
- **Crashherstel (basis) → fase 1.** `recover_interrupted` bestaat al. Daarbij komen lokale minidumps (`dint-diag`), herstart van de engine-worker zonder app-crash, en dictaataudio eerst als `.part`. De meeting-variant van B10 blijft in fase 4, omdat er eerder geen meetings zijn.
- **Remote batch-STT → fase 1**, opt-in en standaard uit. Lokaal blijft standaard (besluit "lokaal eerst").

**Wat nieuw is en waar het komt**

Voorstel voor PLAN §3 (nieuwe sectie E en één A-regel):

| # | Functie | Fase |
|---|---|---|
| A14 | **Voorlezen (TTS):** selectie, samenvatting of antwoord laten voorlezen; native stemmen (AVSpeechSynthesizer, WinRT/SAPI, speech-dispatcher), Piper als plugin (06-voice) | 9 |
| E1 | **Schermopname:** heel scherm, venster of regio, tot 1080p60/1440p30; microfoon + systeemgeluid als aparte sporen; overlay niet in beeld (`overlay.hide_from_capture`) | 9b |
| E2 | **Webcam:** apart spoor + zwevende cameraballon (zelfde overlay-techniek, zonder focus) | 9b |
| E3 | **Hardware-encoding:** H.264 (HEVC/AV1 waar beschikbaar) via OS-encoders, fragmented MP4, continu naar schijf, herstel na een crash | 9b |
| E4 | **Ondertitels:** SRT/WebVTT uit transcriptsegmenten (met tijdcodes); optioneel vertaald via LLM; bij video als zachte ondertitels, inbranden alleen via ffmpeg (optioneel) | 5 (export bij meetings), 9b (video) |
| E5 | **Eenvoudige montage:** trimmen en knippen via de bestaande edit-lijst (`crates/media::edit`), export | 9b |
| E6 | **Delen:** export naar een map; upload naar de eigen Dint Server (fase 8); geen Dint-cloud | 9b |

- **Waarom fase 9b (na fase 9, vóór afronden):** video is een nieuw product naast dicteren en meetings en hoort niet op het kritieke pad. Door het in één keer voor alle drie de platforms te bouwen, kunnen we de capture-backends van fase 6 (screenshots, PipeWire-portal) hergebruiken. Wordt video belangrijker, dan kan 9b direct na fase 6 komen; de afhankelijkheden laten dat toe.
- **Privacy:** schermopname is opt-in met een zichtbare indicator; toestemming per platform (macOS "Schermopname", Wayland-portal). Webcam en scherm worden nooit automatisch gestart (ook niet door call-detectie B8).
- **Fase 0 krijgt een kleine extra spike:** `spike-screenrec`, met 60 s 1080p60 opnemen via de OS-encoder op alle drie de platforms, plus de video-afspeelproef W4 uit de head-to-head.
- **Invloed op de frameworkkeuze:** ook al komt video pas in 9b, de UI-keuze in fase 0 moet ermee rekening houden (W4). Onder GPUI kost de video-UI (speler, tijdlijn) naar schatting het hoge eind van de bandbreedte; onder Tauri het lage eind.

**Bijgewerkte duur**
| Fase | Was | Wordt | Reden |
|---|---|---|---|
| 0. Spikes | 2,5 weken | **3,5 weken** | Head-to-head `spike-gpui` vs `spike-tauri` (+ 1 week), `spike-screenrec` |
| 1. Basis + live dicteren (macOS) | 4 weken | **5 weken** | `dint-host`, `dint-secrets`, remote batch-STT, basis-crashherstel, toestemmingsstatus |
| 2. LLM, context, autocorrectie | 3 weken | 3 weken | – |
| 3. Wispr-niveau dicteren | 3 weken | 3 weken | Spraakmodi waren al meegerekend (A8) |
| 4. Meetings (macOS) | 3 weken | 3 weken | – |
| 5. Meeting-intelligentie | 3 weken | **3,5 weken** | E4 SRT/WebVTT-export |
| 6. Windows en Linux | 5 weken | 5 weken | – |
| 7. Hub + telefoon (iOS + Android) | 6 weken | 6 weken | – |
| 8. Dint Server | 6 weken | 6 weken | – |
| 9. Automatisering + kennis | 3 weken | **4 weken** | A14 voorlezen (TTS) |
| **9b. Scherm- en camera-opname** (nieuw) | – | **4–6 weken** | E1–E6 op drie platforms; 4 bij Tauri, 6 of meer bij GPUI |
| 10. Afronden | 3 weken | 3 weken | Plus beveiligingsreview van video-opslag en delen |

**Totaal: ± 12–13 maanden** voor één ontwikkelaar (was ± 10–11). Nieuwe mijlpalen: live dicteren op macOS na ± 2 maanden; meetings + samenvattingen op macOS na ± 5 maanden; alle desktopplatforms na ± 6 maanden; telefoon + hub na ± 7,5 maanden; server na ± 9 maanden; video na ± 11 maanden; v1.0 na ± 12–13 maanden. Met twee ontwikkelaars kan 9b parallel aan 7–8 lopen: ± 7–8 maanden.

**Waar we bewust afwijken van het externe advies**
- **Instellingen:** `dint-store` in plaats van Tauri Store, en **credentials** via de OS-sleutelhanger in plaats van Stronghold (deprecated). Zo werken ze onder elke schil, de server en de CLI (02-data).
- **Lokale AI:** `transcribe-cpp` is primair (draait ook Whisper-modellen, plus streaming en diarisatie); `whisper-rs`/Whisper.cpp alleen als optionele plugin (06-voice).
- **Remote AI:** LiteLLM is één voorinstelling van de OpenAI-compatibele provider, geen verplichte gateway.
- **Sync:** geen "eigen backend" als dienst van ons, maar iroh + een **zelf te hosten** Dint Server/Relay (besluit #8, #9; geen Dint-cloud).
- **Video-encoding:** liever de OS-encoders dan een meegeleverde FFmpeg (licenties, bundelgrootte); FFmpeg blijft een optioneel, goedgekeurd extern programma.
- **Volgorde:** streaming, updates, signing, één instantie, toestemmingen en tests zitten bij ons in fase 1, niet in latere fasen.
