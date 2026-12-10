# Plan: Dint Voice

Open-source dicteer- en meeting-platform: desktop-app (macOS, Windows, Linux), telefoon-app als opnameapparaat, en een optionele eigen server om alles te centraliseren.

Status: fase 1 bezig (december 2026): workspace, domeinmodel, lokale database, pluginarchitectuur en de eerste dicteer-crates (capture, engine, shortcuts, insertion, dictation) staan. De desktop-app is overgezet van GPUI naar **Tauri 2 + React**, met CI op drie platforms en een release-workflow met auto-update. Zie [ARCHITECTURE.md](ARCHITECTURE.md) en [RELEASING.md](RELEASING.md).

- **Repo:** [github.com/dintio/dint-voice](https://github.com/dintio/dint-voice), publiek, MIT
- **Releases:** GitHub Releases in dezelfde repo (desktop-installers, server-binaries, Docker-image)
- **Bundle-ID:** `io.dint.voice`

---

## 0. Besluiten

| # | Onderwerp | Besluit |
|---|---|---|
| 1 | Naam | **Dint Voice** |
| 2 | Doelgroep / repo | **Publiek, voor iedereen.** Open source (MIT). Geen account bij ons nodig |
| 3 | LLM | **Elke provider**: API-sleutel, lokaal model, of inloggen met een bestaand abonnement via **CLIProxyAPI** (OAuth). Werkt ook zonder LLM |
| 4 | Dicteerstijl | **Live typen** in het tekstveld is de standaard. Invoegen na loslaten alleen als terugval |
| 5 | Agenda | **Geen agenda-koppeling** |
| 6 | UI-framework | **Tauri 2 + React/TypeScript** (Vite). Rust-crates bevatten alle logica; de webview is alleen de UI. Eerder was GPUI gekozen; overgestapt op Tauri vanwege tray, updater, meldingen en andere officiële plugins |
| 7 | Platforms | **macOS, Windows en Linux** voor de desktop. Telefoon-app voor **iOS en Android** |
| 8 | Centralisatie | Optionele, zelf te hosten **Dint Server** voor teams/huishoudens. Zonder server werkt je eigen computer als **hub** |
| 9 | Bereikbaarheid | Telefoon ↔ computer/server koppelen via **QR-code**, verbinding via **iroh** (P2P, end-to-end versleuteld) met een kleine, zelf te hosten **Dint Relay** |
| 10 | Schermcontext | **Screenshot + toegankelijkheidsinformatie** van het actieve venster om gedicteerde tekst automatisch te corrigeren (opt-in) |
| 11 | Lokale database | **SQLite** (ingebouwd, WAL, FTS5-zoeken, UUIDv7-sleutels voor latere sync); audio als bestanden; geheimen in de sleutelhanger. Details in [ARCHITECTURE.md](ARCHITECTURE.md) |
| 12 | Uitbreidbaarheid | **Alles via plugins.** Elke functie is een extensiepunt; ingebouwde functies zijn zelf plugins. Externe plugins in elke taal (JSON-RPC via stdio), later WASM met sandbox. Details in [PLUGINS.md](PLUGINS.md) |

---

## 1. Achtergrond: Handy en Wispr Flow

### Handy (open source, MIT): de technische basis
- Tauri 2 + Rust + React. Spraakherkenning via **`transcribe-cpp`** (ggml; Metal op Mac, Vulkan/CPU op Windows en Linux) in een **apart worker-proces**.
- Herbruikbare crates van het Handy-team, allemaal **MIT**, en al cross-platform:
  - `transcribe-cpp` 0.6.0: engine (Parakeet, Whisper, Nemotron, Moonshine, Canary, diarisatie, VAD, taalherkenning)
  - `handy-recorder` 0.1.2: microfoonopname
  - `handy-keys` 0.3.6: globale sneltoetsen
- Streaming-modellen leveren tekst als **committed** (vast) + **tentative** (kan nog veranderen).
- Mist: systeemgeluid, live typen in het veld, meetings, telefoon, centrale opslag.

### Wispr Flow (commercieel, cloud): de functies om na te bouwen
- **Dicteren:** in elk tekstveld; opschonen (stopwoorden, leestekens, lijsten, "nee, ik bedoel donderdag"); **context awareness** (app/website + tekst rond de cursor, namen op het scherm); **stijlen per app**; **woordenboek** dat leert van correcties; **snippets**; **command mode** (selecteer tekst + gesproken opdracht → LLM → vervangen).
- **Notetaker:** microfoon + systeemgeluid zonder bot; live transcript; samenvatting met actiepunten per persoon; call-detectie; toestemmingsmelding; offline opnemen; vragen stellen over je meetings; MCP; iPhone-app voor gesprekken in persoon.
- Alles via **hun cloud**; dicteren is opnemen → loslaten → opgepoetst plakken. Pro ~€15 per maand.

### Waarin Dint Voice anders wordt
1. **Open source, zelf te hosten, geen abonnement.**
2. **Lokaal eerst:** spraakherkenning op je eigen apparaat of eigen server. Audio gaat nooit naar ons.
3. **Live typen** in het tekstveld, woord voor woord.
4. **Elke LLM**, inclusief inloggen met een bestaand ChatGPT/Claude/Gemini-abonnement via CLIProxyAPI.
5. **Telefoon op tafel als opnameapparaat**, met opslag op je eigen computer of server, niet in een cloud van derden.
6. **Schermbewuste correctie:** de app ziet wat er op je scherm staat en verbetert namen en termen in je dictaat.

---

## 2. Onderdelen

| Onderdeel | Wat | Platforms | Technologie |
|---|---|---|---|
| **Dint Voice Desktop** | Dicteren, meetings opnemen, hub voor je telefoon, beheer | macOS 14.2+, Windows 10 (2004)+ / 11, Linux (Wayland + X11) | Rust, Tauri 2 + React |
| **Dint Voice Mobile** | Opnemen (telefoon op tafel), memo's, meetings terugkijken, koppelen via QR | iOS 17+, Android 10+ | Expo/React Native + gedeelde Rust-core via UniFFI |
| **Dint Server** | Centrale opslag en verwerking voor meerdere gebruikers en apparaten | Linux (Docker, single binary); ook macOS/Windows | Rust (axum), SQLite of Postgres, bestanden of S3 |
| **Dint Relay** | Klein, stateless doorgeefluik zodat apparaten elkaar ook buiten het eigen netwerk vinden | Overal (Docker, single binary) | `iroh-relay` |
| **CLIProxyAPI** (extern, optioneel) | Inloggen bij LLM-abonnementen via OAuth | Meegeleverd als sidecar op desktop en server | Go-binary, MIT |

---

## 3. Functies

### A. Dicteren (desktop)
| # | Functie | Fase |
|---|---|---|
| A1 | Sneltoets: vasthouden, toggle, dubbel-tik op een modifier, muisknop, vergrendelde hands-free modus | 1 |
| A2 | **Live invoegen** in het tekstveld (standaard): streaming-model, alleen committed tekst | 1 |
| A3 | Terugval: invoegen na loslaten (Parakeet/Canary), zonder het klembord te overschrijven | 1 |
| A4 | Twijfeltekst als kleine "ghost"-tekst bij de cursor | 2 |
| A5 | Opschonen: stopwoorden, leestekens, lijsten, backtrack (regels + optioneel LLM) | 2 |
| A6 | **Context awareness:** actieve app/website, tekst rond de cursor, selectie (toegankelijkheids-API's) | 2 |
| A7 | **Schermbewuste autocorrectie** (zie §6): screenshot + veldtekst → LLM verbetert namen en termen → in het veld vervangen | 2 |
| A8 | Stijlen per app-categorie (formeel/casual), per taal | 3 |
| A9 | Woordenboek: handmatig + automatisch leren van correcties | 3 |
| A10 | Snippets (gesproken trefwoord → vaste tekst) | 3 |
| A11 | **Command mode:** selectie + gesproken opdracht → LLM → vervangen | 3 |
| A12 | Gesproken commando's: "enter", "nieuwe regel", "verstuur" | 3 |
| A13 | Historie met zoeken, opnieuw transcriberen, statistieken | 1 |

### B. Meetings
| # | Functie | Fase |
|---|---|---|
| B1 | Desktop: **microfoon + systeemgeluid** als twee aparte sporen (per platform, zie §5) | 4 |
| B2 | Kies bron: alle audio of één app (Teams, Zoom, browser) | 4 |
| B3 | Live transcript tijdens de meeting | 4 |
| B4 | Na afloop: nauwkeurige transcriptie die het live transcript vervangt | 4 |
| B5 | Sprekers: microfoonspoor = "Ik", systeemspoor gediariseerd; namen toewijzen en stemmen onthouden | 5 |
| B6 | Notitieblok tijdens de meeting | 5 |
| B7 | **Samenvatting via LLM:** besluiten, actiepunten per persoon, open vragen, met eigen templates | 5 |
| B8 | Call-detectie → "Opnemen?" of automatisch starten | 9 |
| B9 | Toestemmingsherinnering + standaardtekst om in de chat te plakken | 4 |
| B10 | Crash-bestendig: audio continu naar schijf, herstel na een crash | 4 |
| B11 | **Telefoon als opnameapparaat:** telefoon op tafel, opnemen, automatisch synchroniseren naar hub of server (zie §7) | 7 |
| B12 | Import van audiobestanden (ook ingebouwde gespreksopnames van de telefoon, zie §7.4) | 7 |

### C. Kennis en LLM
| # | Functie | Fase |
|---|---|---|
| C1 | LLM-providers: OpenAI-compatibel (OpenAI, OpenRouter, Groq, Ollama, LM Studio, eigen gateway), Anthropic, Gemini, Apple Foundation Models. Sleutels in de systeemsleutelhanger | 2 |
| C2 | **Inloggen met een abonnement via CLIProxyAPI** (Claude, ChatGPT/Codex, Gemini/Antigravity, Copilot, xAI, Kimi), zie §8 | 2 |
| C3 | Prompt-templates; per taak een ander model (opschonen, autocorrectie met beeld, samenvatten) | 2 |
| C4 | Lange transcripten: opdelen → samenvatten → samenvoegen | 5 |
| C5 | Zoeken in alle dictaten en meetings (SQLite FTS5 / Postgres FTS) | 5 |
| C6 | "Vraag het je meetings" (embeddings + RAG) | 9 |
| C7 | **MCP-server** (desktop en server): `search_meetings`, `get_transcript`, `list_action_items` | 9 |
| C8 | Export: Markdown naar een map (Obsidian, iCloud, Nextcloud, Dropbox) | 5 |
| C9 | Webhooks na elke meeting (JSON), voor eigen koppelingen (n8n, Zapier, ClickUp, CRM) | 9 |

### D. Apparaten, sync en server
| # | Functie | Fase |
|---|---|---|
| D1 | **Hub-modus** op de desktop: ontvangt opnames van je gekoppelde telefoon(s) | 7 |
| D2 | **Koppelen via QR-code** (telefoon ↔ desktop of server) | 7 |
| D3 | Verbinding via iroh: direct op het lokale netwerk, via NAT heen, of via Dint Relay; end-to-end versleuteld | 7 |
| D4 | Offline wachtrij op de telefoon; hervatbare upload in stukken | 7 |
| D5 | **Dint Server:** gebruikers, apparaten, centrale opslag, transcriptie op de server (GPU optioneel), samenvattingen, zoeken | 8 |
| D6 | Inloggen op de server: lokale accounts of OIDC (Authentik, Keycloak, Google, Microsoft) | 8 |
| D7 | Delen van meetings binnen de server (per persoon of groep) | 8 |
| D8 | Eenvoudige web-UI op de server: meetings bekijken, zoeken, delen, apparaten beheren | 8 |
| D9 | Bewaartermijnen en verwijderen (per gebruiker, per meeting, server-breed) | 8 |

### Bewust niet in de eerste versie
Agenda-koppeling, een bot die zelf aan calls deelneemt, een gehoste Dint-cloud, opnemen van normale telefoongesprekken door de app zelf (kan technisch niet; zie §7.4).

---

## 4. Architectuur

```
                         ┌──────────────────────────── Dint Relay (optioneel, stateless) ─┐
                         │ iroh-relay: helpt apparaten elkaar te vinden; ziet alleen      │
                         │ versleutelde pakketten                                         │
                         └───────────────▲──────────────────────────▲────────────────────┘
                                         │ QUIC (iroh)              │
┌─────────── Dint Voice Mobile ──────────┴─┐        ┌───────────────┴──────── Dint Voice Desktop ─────────┐
│ Expo/RN UI                               │        │ Tauri + React UI: hoofdvenster, overlays, tray      │
│ Opname (AVAudioSession / AudioRecord)    │ ─────► │ dictation · insertion · context/screenshot          │
│ Rust-core (UniFFI): sync, crypto, queue  │  QR-   │ capture (mic + systeem) · meetings                  │
│ Optioneel: on-device transcriptie        │ koppel │ engine-worker (transcribe-cpp)                      │
└──────────────────────────────────────────┘        │ llm-client ─► API / lokaal / CLIProxyAPI-sidecar    │
              │                                     │ store (SQLite) · hub-service (iroh endpoint)        │
              │ of rechtstreeks                     └───────────────────────────┬─────────────────────────┘
              ▼                                                                 │ sync (optioneel)
┌──────────────────────────────────────────── Dint Server (optioneel) ──────────▼─────────────────────────┐
│ axum API + iroh endpoint · auth (lokaal/OIDC) · gebruikers & apparaten · verwerkingswachtrij           │
│ engine-worker (transcribe-cpp, Vulkan/CUDA/CPU) · LLM (incl. CLIProxyAPI-sidecar) · SQLite/Postgres     │
│ opslag: bestanden of S3 · web-UI · MCP · webhooks                                                       │
└─────────────────────────────────────────────────────────────────────────────────────────────────────────┘
```

**Monorepo**
```
dint-voice/
├── apps/
│   ├── desktop/        Tauri 2-app (macOS, Windows, Linux), React-UI in desktop/ui/
│   ├── mobile/         Expo/React Native-app
│   ├── server/         Dint Server (axum) + web-UI
│   └── relay/          Dint Relay (iroh-relay, config + Dockerfile)
├── crates/
│   ├── core/           Domeinmodel: recordings, transcripts, speakers, devices
│   ├── engine/         transcribe-cpp worker + supervisor
│   ├── capture/        mic + systeemgeluid; backends: macos/, windows/, linux/
│   ├── insertion/      live typen; backends: macos/ (AX), windows/ (UIA), linux/ (IBus/AT-SPI/wtype)
│   ├── context/        actieve app, veldtekst, selectie, screenshots per platform
│   ├── llm/            providers, templates, structured output, map-reduce
│   ├── cliproxy/       download, verificatie, starten en OAuth-flow van CLIProxyAPI
│   ├── sync/           iroh-endpoint, koppelen (QR), versleuteling, hervatbare transfers
│   ├── store/          SQLite/Postgres, FTS, bestandsopslag
│   └── mobile-core/    UniFFI-bindings voor de telefoon (sync + crypto + wachtrij)
└── docs/
```
Alleen `apps/desktop` hangt af van Tauri. Platform-specifieke code zit achter traits in `capture`, `insertion` en `context`.

**Belangrijkste afhankelijkheden**
| Crate / tool | Versie (dec 2026) | Licentie | Doel |
|---|---|---|---|
| `tauri` 2 + React | 2.x | MIT/Apache-2.0 | Desktop-UI (macOS/Windows/Linux) |
| `transcribe-cpp`, `handy-recorder`, `handy-keys` | 0.6.0 / 0.1.2 / 0.3.6 | MIT | Spraak, microfoon, sneltoetsen |
| `iroh`, `iroh-relay`, `iroh-blobs` | 1.6.0 / 1.6.0 / 0.105 | MIT/Apache-2.0 | P2P-verbindingen, relay, bestandsoverdracht |
| Tauri-bundler + `tauri-plugin-updater` | 2.x | MIT/Apache-2.0 | `.dmg`, `.msi`/NSIS, AppImage/`.deb`/`.rpm` + auto-update (minisign), tray via Tauri |
| `uniffi` | 0.33 | MPL-2.0 | Rust-core in de telefoon-app |
| CLIProxyAPI | v8.1.x | MIT | OAuth-login bij LLM-abonnementen (sidecar) |

### GPUI per platform (gecontroleerd in de broncode)
- **macOS:** `WindowKind::PopUp` = non-activating `NSPanel`; `focus: false`; `ActivationPolicy::Accessory`. Overlay zonder focusverlies is ingebouwd.
- **Windows:** `gpui_windows` (Win32 + DirectWrite, D3D11). Overlay: `WS_EX_NOACTIVATE` + `WS_EX_TOPMOST` via `raw-window-handle`.
- **Linux:** `gpui_linux` (Wayland + X11, wgpu). Overlay op Wayland via layer-shell (`WindowKind::LayerShell` is in GPUI aanwezig); op X11 een override-redirect-venster.
- Ontbreekt in GPUI op alle platforms: tray (→ `tray-icon`) en auto-update (→ `cargo-packager-updater`).

---

## 5. Platformmatrix

| Functie | macOS | Windows | Linux |
|---|---|---|---|
| Sneltoetsen | `handy-keys` | `handy-keys` | `handy-keys`; op Wayland via `xdg-desktop-portal` GlobalShortcuts of compositor-config |
| Microfoon | Core Audio / Voice Processing IO (echo-onderdrukking) | WASAPI (+ AEC via Windows Communications-modus) | PipeWire / PulseAudio |
| **Systeemgeluid** | Core Audio **process tap** (per app of alles) | **WASAPI process loopback** (`PROCESS_LOOPBACK`, per app) of loopback op het standaardapparaat | **PipeWire monitor**-bron (per app via node-target) |
| **Live typen** | Accessibility (`AXUIElement`) → Unicode-toetsaanslagen → plakken | UI Automation (`ValuePattern`/`TextPattern`) → `SendInput` Unicode → plakken | **IBus/Fcitx input-method-engine** (beste op Wayland) → AT-SPI → `wtype`/`ydotool`/`xdotool` → plakken |
| Veldtekst/selectie (context) | AX | UI Automation | AT-SPI2 |
| **Screenshot actief venster** | ScreenCaptureKit | Windows.Graphics.Capture | X11: XComposite/XGetImage · Wayland: `xdg-desktop-portal` Screenshot/ScreenCast (eenmalige toestemming) |
| Wachtwoordvelden herkennen | `AXSecureTextField` | `IsPassword` | AT-SPI-rol `password text` |
| GPU voor spraak | Metal | Vulkan (CUDA optioneel) | Vulkan (CUDA optioneel) |
| Opslag geheimen | Keychain | Credential Manager | Secret Service (libsecret) |
| Installer | `.dmg` (gesigneerd + genotariseerd) | `.msi` / NSIS (gesigneerd) | AppImage, `.deb`, `.rpm`; later Flatpak |
| Autostart | Login item | Registry Run-key | XDG autostart |

Live typen en systeemgeluid zijn per platform het meeste werk. Linux/Wayland is het moeilijkst: de app wordt daar een echte input method (zoals een toetsenbordindeling), omdat Wayland vreemde toetsaanslagen bewust blokkeert.

---

## 6. Schermbewuste autocorrectie

Doel: als je in een chat (Slack, Teams, WhatsApp Web, ChatGPT) dicteert, ziet de app wat er op je scherm staat en corrigeert hij namen, productnamen en vaktermen automatisch.

**Werking**
1. Je dicteert; tekst verschijnt live in het veld (A2).
2. Bij het stoppen verzamelt `context`:
   - de ingevoegde tekst en zijn positie (bijgehouden door `insertion`);
   - de tekst rond de cursor en de zichtbare tekst in het venster via de toegankelijkheids-API's (goedkoop, nauwkeurig, privacyvriendelijk);
   - **een screenshot van alleen het actieve venster**, als de toegankelijkheidsinformatie te weinig oplevert (Electron-apps, canvas, afbeeldingen) of als de gebruiker dat altijd wil.
3. De LLM (met beeld) krijgt: transcript, ingevoegde tekst, schermcontext, woordenboek. Opdracht: *verbeter alleen herkenningsfouten (namen, termen, spelling) op basis van wat zichtbaar is; verander de betekenis niet.* Antwoord als gestructureerde lijst wijzigingen.
4. `insertion` past de wijzigingen **in het veld zelf** toe (bereik selecteren via AX/UIA/AT-SPI en vervangen), **alleen als het veld sinds het invoegen niet veranderd is**. Anders verschijnt de correctie als suggestie in de overlay.
5. Een kleine melding "3 woorden gecorrigeerd · Ongedaan maken". Cmd/Ctrl+Z werkt ook.

Ook handmatig te starten met een eigen sneltoets "Herstel": corrigeert de laatste dictatie of de huidige selectie.

**Privacy en veiligheid**
- **Opt-in**, per app aan of uit. Standaard geblokkeerd: wachtwoordmanagers, bankapps, privévensters van browsers, en elk veld dat als wachtwoordveld gemarkeerd is.
- Screenshot bijgesneden tot het actieve venster, alleen in het geheugen, **nooit opgeslagen**.
- Lokaal visiemodel mogelijk (bijv. Qwen-VL via Ollama/LM Studio), zodat er niets de computer verlaat.
- Toestemmingen: macOS "Schermopname"; Windows geen extra toestemming (Windows 11: randloze capture); Wayland: eenmalige portal-toestemming.

---

## 7. Telefoon, hub en server

### 7.1 Drie manieren om te werken
| Modus | Waar staan opnames | Voor wie |
|---|---|---|
| **Alleen lokaal** | Op deze computer | Eén persoon, alleen desktop |
| **Mijn computer als hub** | Op je eigen computer; de telefoon stuurt opnames daarheen zodra die bereikbaar is | Eén persoon met telefoon, geen server |
| **Dint Server** | Op een eigen server (thuis, kantoor, VPS); desktops en telefoons synchroniseren daarnaar | Teams, huishoudens, altijd-aan opslag |

Te combineren: de desktop kan lokaal werken én met een server synchroniseren.

### 7.2 Bereikbaarheid: de "kleine service" (iroh + Dint Relay)
Probleem: je telefoon moet je computer kunnen bereiken, ook als die achter een router of firewall zit, zonder poorten open te zetten.

Oplossing met **iroh** (Rust, MIT/Apache-2.0):
- Elk apparaat heeft een **sleutelpaar**; het adres ís de publieke sleutel. Verbindingen zijn **QUIC met end-to-end-versleuteling**.
- Op hetzelfde netwerk verbinden apparaten **direct**. Daarbuiten probeert iroh een **directe verbinding via hole punching**, en valt anders terug op een **relay**.
- De relay is de "kleine service": **Dint Relay** (`iroh-relay`), één binary of Docker-container. Hij **slaat niets op** en ziet alleen versleutelde pakketten. Iedereen kan er een draaien; de app gebruikt standaard publieke relays en je kunt je eigen relay instellen.
- **Is je computer uit?** Dan blijven opnames in een **versleutelde wachtrij op de telefoon** en worden ze verzonden zodra de computer weer bereikbaar is. Wil je dat ze altijd meteen veilig staan, gebruik dan een Dint Server (altijd aan) als doel.
- Transfers gaan in stukken met controlesommen (`iroh-blobs`), dus een onderbroken upload gaat verder waar hij was.

Alternatieven die we bewust niet als standaard nemen: Tailscale (vereist een account bij derden), Cloudflare Tunnel (vereist een domein en account), poort-forwarding (onveilig en lastig).

### 7.3 Koppelen via QR-code
```
Desktop / Server                                   Telefoon
────────────────                                   ────────
"Telefoon koppelen" → genereert eenmalige
koppelcode (geldig 5 min) en toont QR:
  dint://pair?node=<publieke sleutel>
             &relay=<relay-URL>
             &addr=<LAN-adressen>
             &code=<eenmalig geheim>
             &name=<apparaatnaam>
                                                   Scant QR in de app (of de camera)
                                                   → verbindt via iroh (LAN/direct/relay)
                                                   → stuurt eigen publieke sleutel + naam,
                                                     bewezen met het eenmalige geheim
Toont: "Pixel 8 van Bart wil koppelen.
Code: 482 913" → bevestigen
                                                   Toont dezelfde 6 cijfers → bevestigd
Beide slaan elkaars sleutel op als vertrouwd apparaat; koppelcode vervalt.
```
- Ontkoppelen kan aan beide kanten; de sleutel wordt dan ingetrokken.
- Bij een Dint Server werkt het hetzelfde, met extra: de telefoon wordt gekoppeld aan **jouw gebruikersaccount** op de server (de QR wordt getoond nadat je bent ingelogd in de web-UI of desktop-app).
- Meerdere telefoons en computers per gebruiker zijn mogelijk.

### 7.4 Telefoon-app: wat wel en niet kan
**Wel**
- **Telefoon op tafel bij een gesprek of meeting in persoon:** opnemen met de microfoon, ook met het scherm uit (achtergrondaudio), met pauze/hervat en markeringen.
- **Calls op een laptop of conferentiesysteem in dezelfde ruimte** (luidspreker aan): de telefoon neemt het geluid in de ruimte op.
- Spraakmemo's, meetings terugkijken, samenvattingen lezen, zoeken.
- Synchroniseren naar hub of server; optioneel transcriptie op de telefoon zelf (later; kleinere modellen).

**Niet (beperking van iOS en Android, niet van de app)**
- **Normale telefoongesprekken op de telefoon zelf opnemen kan een app niet.** iOS staat dat apps niet toe; Android blokkeert sinds versie 10 gespreksaudio voor apps (en Google Play verbiedt omwegen).
- Wel mogelijk: de **ingebouwde gespreksopname** van de telefoon gebruiken (iPhone: in de Telefoon-app, opgeslagen in Notities; veel Android-toestellen, waaronder OnePlus, in bepaalde regio's) en het bestand **delen naar Dint Voice** (share-extensie) of de opnamemap laten bewaken (Android). Daarna gaat het door dezelfde verwerking (B12).
- Of: zet het gesprek op de luidspreker en neem het op met de desktop of een tweede apparaat.

**Technologie:** Expo/React Native (zelfde kennis als `Sevi-Mobile`), met een Rust-core via UniFFI voor sync, versleuteling en wachtrij, zodat dezelfde code als op de desktop draait. Opname via native modules (AVAudioSession op iOS, foreground service + AudioRecord op Android).

### 7.5 Dint Server
- **Installatie:** `docker run ghcr.io/dintio/dint-server` of een enkele binary (Linux/macOS/Windows). Eén configuratiebestand; standaard SQLite + lokale map, op te schalen naar Postgres + S3.
- **Functies:** gebruikers en apparaten; ontvangt opnames van desktops en telefoons; **transcriptie en diarisatie op de server** (fijn als de telefoon dat niet kan; GPU optioneel); samenvattingen met de LLM van de server; zoeken; delen; web-UI; MCP en webhooks; bewaartermijnen.
- **Toegang:** via eigen domein (HTTPS) en/of via iroh (geen open poorten nodig; de server heeft dan ook een node-ID en QR-koppeling).
- **Inloggen:** lokale accounts of OIDC (Authentik, Keycloak, Google, Microsoft).
- **LLM op de server:** API-sleutels of een CLIProxyAPI-sidecar, centraal ingesteld door de beheerder.
- **Versleuteling:** in transport altijd; at-rest via schijf/S3-versleuteling. End-to-end met de server buiten de sleutel valt buiten v1, omdat de server zelf moet kunnen transcriberen.

---

## 8. LLM-koppeling en CLIProxyAPI

### 8.1 Providers
Eén interface (`complete`, `stream`, `structured`, met beeld) met adapters: OpenAI-compatibel (OpenAI, OpenRouter, Groq, Ollama, LM Studio, eigen gateway), Anthropic, Gemini, Apple Foundation Models. Per taak een ander model kiezen.

### 8.2 Inloggen met een abonnement via CLIProxyAPI
[CLIProxyAPI](https://github.com/router-for-me/CLIProxyAPI) (Go, MIT, v8.1.x) laat je inloggen met OAuth bij bestaande abonnementen en biedt ze aan als **OpenAI-/Claude-/Gemini-compatibele API op localhost**. Dint Voice gebruikt die als optionele sidecar.

**Integratie (`crates/cliproxy`)**
1. **Downloaden op verzoek** (niet standaard meegeleverd): juiste release-asset per platform van GitHub, controlesom verifiëren, opslaan in de app-map.
2. **Starten als child-process** op `127.0.0.1` met een gegenereerde config:
   - `management.allow-remote: false`, een willekeurige `secret-key` (bewaard in de sleutelhanger);
   - `oauth.auth-dir` binnen de app-map van Dint Voice;
   - eigen `access.api-keys`-sleutel waarmee Dint Voice de proxy aanroept.
3. **Account koppelen** vanuit de UI (onboarding of Instellingen → LLM → "Inloggen met abonnement"):
   - `GET /v8/management/oauth/auth-url?provider=<claude|codex|antigravity|copilot|xai|kimi|…>` → `{url, state}`
   - Dint Voice opent `url` in de standaardbrowser; de gebruiker logt in bij de provider.
   - De proxy vangt de callback zelf op; Dint Voice **pollt de status met `state`** tot `ok` of `error` (en kan annuleren).
   - Zonder browser op dezelfde machine (server): device-code-login waar de provider dat ondersteunt (Codex), of de callback-URL plakken.
4. **Gekoppelde accounts** tonen (`/auth-files`), uitschakelen, verwijderen, vernieuwen. De proxy ververst tokens zelf.
5. **Modellen** ophalen via de proxy en als provider "CLIProxyAPI (abonnement)" aanbieden in de modelkeuze.
6. Proxy-versie bijwerken via dezelfde download-en-verificatiestap.

**Directe login zonder proxy (`dint-llm::subscription`)**: voor Claude en Codex doet Dint Voice dezelfde OAuth-flow (PKCE) zelf: login-URL openen, de gebruiker plakt de `http://localhost:…?code=…`-URL terug, Dint Voice wisselt die om voor tokens (sleutelhanger, automatisch ververst) en praat direct met `api.anthropic.com` (OAuth-headers) of `chatgpt.com/backend-api/codex` (Responses API). Andere providers blijven via CLIProxyAPI.

**Waarschuwing in de app en README:** het gebruik van consumentenabonnementen via een proxy kan in strijd zijn met de voorwaarden van een provider en tot blokkering van je account leiden. Daarom: **uit standaard, als "experimenteel" gemarkeerd, op eigen risico**, en alleen met je eigen accounts. API-sleutels en lokale modellen blijven de aanbevolen route.

---

## 9. Installatie en registratie (onboarding)

Eén wizard, die alle opties laat zien en elke stap overslaanbaar maakt. Alles is later te wijzigen in Instellingen.

| Stap | Inhoud |
|---|---|
| 1. Welkom | Wat Dint Voice doet; taal van de app |
| 2. **Hoe wil je werken?** | Drie kaarten: **Alleen lokaal** · **Mijn computer als hub** (telefoon koppelen) · **Verbinden met een Dint Server** (URL of QR scannen, daarna inloggen: lokaal account of OIDC). Link: "Zelf een server opzetten" (Docker-commando) |
| 3. Toestemmingen | Per platform alleen wat nodig is: microfoon, toegankelijkheid/invoer, systeemgeluid, schermopname (alleen als autocorrectie aan gaat). Live status per toestemming, met knop naar de juiste systeeminstelling |
| 4. Talen en modellen | Gesproken talen kiezen → aanbevolen modellen op basis van talen en hardware (streaming + nauwkeurig); downloaden met voortgang |
| 5. **AI-koppeling (LLM)** | Opties: **Geen** · **API-sleutel** (OpenAI, Anthropic, Gemini, OpenRouter, Groq) · **Lokaal** (Ollama/LM Studio, automatisch gedetecteerd) · **Inloggen met abonnement** (CLIProxyAPI, experimenteel; provider kiezen → browser-login → status) · **Via mijn Dint Server**. Per optie een testknop |
| 6. Dicteren | Sneltoets kiezen; live typen (standaard) of na loslaten; **schermbewuste autocorrectie** aan/uit met uitleg en uitzonderingen |
| 7. Meetings | Systeemgeluid testen (speel een geluid af en zie het niveau); toestemmingsherinnering aan/uit; bewaartermijn |
| 8. **Telefoon koppelen** | Alleen bij hub of server: QR tonen, telefoon scant, 6-cijferige code bevestigen. Link naar App Store/Play Store/APK. Eigen relay instellen (optioneel) |
| 9. Klaar | Proefdictaat in een testveld; korte uitleg van sneltoetsen |

Telefoon-app onboarding: welkom → toestemming microfoon/notificaties → **QR scannen** (desktop of server) of "alleen op deze telefoon" → klaar.

Server: eerste beheerder via de web-UI of `dint-server admin create`; daarna dezelfde LLM-keuzes (stap 5) en OIDC-instellingen.

---

## 10. Fasering

Schatting voor één ontwikkelaar met AI-hulp, voltijds. Elke fase levert iets bruikbaars op.

| Fase | Inhoud | Duur | Resultaat |
|---|---|---|---|
| **0. Spikes** | (1) Systeemgeluid op macOS (process tap), Windows (process loopback), Linux (PipeWire). (2) Live typen: testmatrix van ~15 apps op macOS, plus proef met UIA (Windows) en IBus (Linux/Wayland). (3) NL-benchmark Nemotron vs Parakeet Ultra vs Canary. (4) `spike-gpui`: overlay zonder focusverlies op alle drie de platforms, tray, groot transcriptvenster. (5) iroh: telefoon ↔ laptop koppelen via QR, op LAN en via relay. (6) CLIProxyAPI: sidecar starten + OAuth-flow vanuit Rust. (7) Screenshot van het actieve venster + correctie via visiemodel | 2,5 weken | Go/no-go per aanname; keuze GPUI of Tauri |
| **1. Basis + live dicteren (macOS)** | Monorepo, CI voor 3 platforms, signing, open-source-bestanden. Engine-worker, modelbeheer, sneltoetsen, live invoegen + terugval, historie, tray, updater, onboarding (stappen 1, 3, 4, 6) | 4 weken | Publieke alpha op macOS |
| **2. LLM, context en autocorrectie** | Ghost-tekst, opschonen, providers, **CLIProxyAPI-login**, context awareness, **schermbewuste autocorrectie**, onboarding stap 5 | 3 weken | Elke LLM; dictaat corrigeert zichzelf op basis van het scherm |
| **3. Wispr-niveau dicteren** | Stijlen, leerbaar woordenboek, snippets, command mode, gesproken commando's | 3 weken | Gelijkwaardig aan Wispr Flow |
| **4. Meetings op de desktop (macOS)** | Mic + systeemgeluid, live + definitief transcript, toestemming, crash-bestendig, meeting-UI, onboarding stap 7 | 3 weken | Calls opnemen en transcriberen |
| **5. Meeting-intelligentie** | Sprekers, notitieblok, samenvattingen, zoeken, export | 3 weken | Samenvatting + actiepunten na elke call |
| **6. Windows en Linux** | Backends voor capture, insertion (UIA; IBus/AT-SPI/wtype), context/screenshots, sleutelhanger, installers (`.msi`, AppImage/`.deb`/`.rpm`), testen op Windows 11, Ubuntu (GNOME/Wayland), KDE, X11 | 5 weken | Gelijke functies op alle drie de platforms |
| **7. Hub + telefoon** | `crates/sync` (iroh), QR-koppeling, hub-modus op de desktop, telefoon-app (opnemen, wachtrij, sync, meetings bekijken, share-import), Dint Relay als Docker-image, onboarding stappen 2 en 8 | 6 weken | Telefoon op tafel → opname staat op je computer |
| **8. Dint Server** | API, auth (lokaal + OIDC), gebruikers/apparaten, opslag (SQLite/Postgres, bestanden/S3), verwerkingswachtrij met transcriptie + LLM, delen, web-UI, bewaartermijnen, Docker + binaries | 6 weken | Zelf gehoste centrale opslag voor een team |
| **9. Automatisering + kennis** | Call-detectie, vragen over meetings (RAG), MCP-server (desktop en server), webhooks | 3 weken | Agents kunnen je meetings doorzoeken |
| **10. Afronden** | Prestaties, batterij, geheugen, beveiligingsreview (sync, relay, server), documentatie, website, Homebrew/winget/Flathub, publieke beta | 3 weken | v1.0 |

**Totaal: ±10–11 maanden** voor één ontwikkelaar. Mijlpalen: na ±1 maand live dicteren op macOS; na ±4 maanden meetings + samenvattingen op macOS; na ±5 maanden alle desktopplatforms; na ±6,5 maanden telefoon + hub; na ±8 maanden server.

Met twee ontwikkelaars kunnen fase 6 (Windows/Linux) en 7–8 (telefoon/server) parallel lopen: ±6–7 maanden.

---

## 11. Risico's en maatregelen

| Risico | Impact | Maatregel |
|---|---|---|
| Live typen werkt niet overal; op Wayland nog lastiger | Rommelige tekst; kernfunctie | Methode per app; Linux via input-method-engine; automatische terugval op na loslaten; testmatrix door de community aan te vullen |
| Systeemgeluid verschilt per platform | Meetings werken niet overal gelijk | Spike in fase 0 op alle drie; terugval op loopback van het hele apparaat |
| Nederlands via streaming is zwakker (Nemotron NL ≈ C) | Fouten in live tekst | Definitieve versie met Parakeet Ultra/Canary + LLM + schermbewuste autocorrectie |
| GPUI vóór 1.0; Linux/Windows minder getest dan macOS | Bugs, upgrades kosten tijd | Versies pinnen, GPUI alleen in `crates/ui`, `spike-gpui` op 3 platforms, Tauri als terugval |
| Screenshots naar een LLM | Privacylek | Opt-in, per app, wachtwoordvelden/apps geblokkeerd, alleen actief venster, nooit opgeslagen, lokaal visiemodel mogelijk |
| CLIProxyAPI en voorwaarden van providers | Accountblokkade bij gebruikers, reputatie | Uit standaard, "experimenteel", duidelijke waarschuwing, op verzoek downloaden, API-sleutels als aanbevolen route |
| CLIProxyAPI verandert snel (externe Go-tool) | Integratie breekt | Versie pinnen + verifiëren; alleen de gedocumenteerde management-API gebruiken; later updaten na test |
| Telefoon kan gewone telefoongesprekken niet opnemen | Verkeerde verwachting | Duidelijk in app en README; share-import van ingebouwde gespreksopnames; luidspreker-tip |
| Achtergrondopname op iOS/Android wordt gestopt | Opname valt weg | Audio-achtergrondmodus (iOS), foreground service (Android), continu naar schijf, herstel |
| Sync/relay/server zijn een aanvalsoppervlak | Datalek | iroh E2E, sleutelgebaseerde koppeling met bevestigingscode, korte geldigheid van QR, intrekken van apparaten, beveiligingsreview in fase 10 |
| Privacy/AVG bij het opnemen van anderen | Juridisch risico voor gebruikers | Toestemmingsherinnering, bewaartermijnen, verwijderfunctie; README: gebruiker is zelf verantwoordelijk |
| Signing op 3 platforms | Installers worden geblokkeerd | Apple Developer ID (±€99/jaar), Windows code-signing (Azure Trusted Signing of certificaat), Linux via repo-handtekeningen |
| Omvang (desktop × 3, mobiel, server) | Te veel voor één persoon | Strikte fasering; macOS eerst; telefoon en server pas na een stabiele desktop; bijdragers werven na de alpha |

---

## 12. Open beslissingen

1. **Handy-code:** alleen de crates gebruiken (voorstel), of ook app-code overnemen (MIT, met naamsvermelding)?
2. **Code-signing:** Apple Developer-account en Windows-signing op naam van Dint.
3. **Standaardmodellen:** voorstel Nemotron Streaming (live) + Parakeet Ultra (definitief), kleiner model voor apparaten met weinig geheugen.
4. **Publieke relay:** standaard de publieke relays van iroh gebruiken, of meteen een eigen `relay.dint.io` draaien?
5. **Telefoon-app:** Expo + Rust-core (voorstel), of volledig native (Swift + Kotlin)?
6. **Server-database:** SQLite als standaard (voorstel, eenvoudig) met Postgres als optie, of Postgres verplicht?

---

## 13. Eerste concrete stappen

1. Rust installeren (`rustup`, stable) en de build-vereisten per platform documenteren.
2. Monorepo-structuur opzetten (§4) met CI voor macOS, Windows en Linux.
3. Spikes uit fase 0, in deze volgorde (grootste onzekerheid eerst):
   1. `spike-gpui` op drie platforms
   2. `spike-systemaudio` op drie platforms
   3. `spike-insert` (macOS-matrix + UIA + IBus)
   4. `spike-pair`: iroh + QR tussen telefoon en laptop
   5. `spike-cliproxy`: sidecar + OAuth-flow
   6. `spike-screenfix`: screenshot + visiemodel-correctie
   7. `spike-benchmark`: Nederlandse modellen
4. Resultaten in `docs/spikes/` vastleggen → definitieve keuzes → fase 1.

---

## 14. Uitwerking: Tauri-plugins, vensters, spraak, video en betrouwbaarheid

De uitwerking staat in [`docs/plan/`](plan/). Elk document koppelt een functie aan een **framework-neutrale host-service** (Rust-crate met trait) die de Tauri-app (`apps/desktop`) via commands, events en channels aanbiedt.

| Document | Inhoud | Prioriteit |
|---|---|---|
| [01-tauri-shell](plan/01-tauri-shell.md) | Global Shortcut, System Tray, Autostart, Single Instance, Positioner, Window State, Process | Essentieel / Middel |
| [02-tauri-data](plan/02-tauri-data.md) | Clipboard, Store, SQL, Stronghold → sleutelhanger, File System, Dialog, Opener | Essentieel / Hoog / Middel |
| [03-tauri-network](plan/03-tauri-network.md) | Updater, HTTP Client, WebSocket, Upload, Deep Linking | Essentieel / Hoog / Middel |
| [04-tauri-ops](plan/04-tauri-ops.md) | Notifications, Logging, Shell, OS Information, CLI | Hoog / Middel |
| [05-windows](plan/05-windows.md) | Vier vensters: opname-overlay, hoofdvenster, instellingen, snelmenu; focusregels | Essentieel |
| [06-voice](plan/06-voice.md) | Audiotechniek (cpal, rodio, rubato, VAD, RNNoise, Opus), voice-first functies, spraakmodi, AI-providers (LiteLLM, CLIProxyAPI, STT los van LLM) | Hoog |
| [07-video-reliability](plan/07-video-reliability.md) | Scherm-/webcamopname (nieuwe fase 9b), betrouwbaarheid van opnames, opname-statusmachine | Hoog |
| [08-framework-roadmap](plan/08-framework-roadmap.md) | Onderbouwing Tauri, IPC-regels, gecombineerde roadmap en bijgewerkte duur | – |

**Gebruik van de officiële Tauri-plugins (samenvatting)**
| Tauri-functie | Keuze in Dint Voice |
|---|---|
| Global Shortcut | **Eigen** `dint-shortcuts` (handy-keys): push-to-talk met losse modifier/loslaten kan de plugin niet |
| System Tray | Tauri `TrayIconBuilder` (ingebouwd), menumodel in `dint-shell` |
| Autostart | `tauri-plugin-autostart`, standaard uit |
| Clipboard | **Eigen** `dint-clipboard` (snapshot + herstel, A3) |
| Updater | `tauri-plugin-updater` (minisign, GitHub Releases), nooit tijdens opname |
| Single Instance | `tauri-plugin-single-instance` + `dint-ipc` voor de CLI |
| Positioner | **Eigen** plaatsing (`dint-shell::placement`, caret/cursor/multi-monitor) |
| Store / SQL | **Bestaand** `dint-store` (SQLite); webview krijgt geen `sql:`/`store:` |
| Notifications | `tauri-plugin-notification` achter `dint-notify`-beleid (geen transcripttekst) |
| Stronghold | **Niet** (deprecated): OS-sleutelhanger via `dint-secrets` |
| File System | **Eigen** `dint-store::media` (retentie, schijfruimte, `.part`-herstel) |
| HTTP / WebSocket | **Eigen** `dint-net` in Rust; de webview praat nooit direct met providers |
| Logging | **Eigen** `dint-diag` (rollende logs, redactie, diagnosebundel) |
| Window State | `tauri-plugin-window-state` (hoofd- en instellingenvenster) |
| Deep Linking | `tauri-plugin-deep-link` + strikte parser `dint-links` |
| Dialog / Opener | `tauri-plugin-dialog` / `tauri-plugin-opener` via Rust-commands met allowlist |
| Shell / Process | **Eigen** `dint-exec` (allowlist + checksum); `tauri-plugin-process` voor herstart |
| Upload | **Eigen** `dint-sync` (eigen server/S3/WebDAV, hervatbaar); geen Dint-cloud |
| OS Information | `dint-probe` (os, Wayland/X11, GPU, RAM → modeladvies) |
| CLI | `dint-voice` subcommando's via `dint-ipc` naar de lopende instantie |
