# Plan: Dint Voice, spraak- en meeting-app voor macOS

Status: concept, 8 december 2026. Nog niets gebouwd.

- **Naam:** Dint Voice
- **Repo:** [github.com/dintio/dint-voice](https://github.com/dintio/dint-voice), **publiek en open source (MIT)**. Iedereen mag het gebruiken, aanpassen en bijdragen.
- **Releases/updates:** GitHub Releases in dezelfde repo (gesigneerde `.dmg` + Sparkle-appcast voor auto-updates)
- **Bundle-ID:** `io.dint.voice`

Doel: een gratis, open-source Mac-app die **dicteren** (zoals Handy / Wispr Flow) en **meetings opnemen** (zoals Wispr Notetaker / Granola) combineert. Spraakherkenning lokaal, met **elke LLM** naar keuze voor opschonen, samenvatten en vragen stellen.

### Besluiten (8 december 2026)
| # | Onderwerp | Besluit |
|---|---|---|
| 1 | Naam | **Dint Voice** |
| 2 | Doelgroep / repo | **Publiek, voor iedereen.** Open source (MIT), geen account, geen eigen backend nodig |
| 3 | LLM | **Elke provider.** Geen vaste standaard; de gebruiker kiest (OpenAI-compatibel, Anthropic, lokaal, Apple). Werkt ook zonder LLM |
| 4 | Dicteerstijl | **Live typen** in het tekstveld is de standaard. Plakken na loslaten blijft alleen als terugval |
| 5 | Agenda | **Geen agenda-koppeling.** Meetings start je handmatig of via call-detectie |
| 6 | UI-framework | **GPUI** (Zed) + `gpui-component`, volledig Rust, geen webview. Tauri 2 + React is de terugvaloptie als `spike-gpui` in fase 0 faalt |

---

## 1. Wat we van Handy en Wispr Flow leren

### Handy (open source, MIT): de technische basis
- Tauri 2 + Rust-backend + React/TypeScript/Vite/Tailwind-frontend. De app is ~30 MB.
- Spraakherkenning via **`transcribe-cpp`** (ggml, Metal-versneld, GGUF-modellen). Draait in een **apart worker-proces**, zodat een crash van het model de app niet meeneemt.
- Losse, herbruikbare crates van hetzelfde team, allemaal **MIT**:
  - `transcribe-cpp` 0.6.0: engine (Parakeet, Whisper, Nemotron, Moonshine, Canary, diarisatie, VAD, taalherkenning)
  - `handy-recorder` 0.1.2: microfoonopname
  - `handy-keys` 0.3.6: globale sneltoetsen (ook losse modifiers zoals fn)
- Streaming-modellen leveren tekst als **committed** (vast) + **tentative** (kan nog veranderen).
- Beperkingen voor jou: alleen microfoon, tekst pas na loslaten, altijd een sneltoets, geen meetings.

### Wispr Flow (commercieel, cloud): de functies om na te bouwen
Gebaseerd op hun website en helpcenter (december 2026):

**Dicteren**
- Werkt in elk tekstveld. Sneltoets of muisknop, vasthouden of "hands-free" vergrendelen.
- Verwerkt in de cloud: verwijdert stopwoorden, voegt leestekens toe, maakt lijsten, en snapt **backtrack** ("nee, ik bedoel donderdag").
- **Context awareness:** leest via Accessibility de tekst rond je cursor en welke app of website actief is. Gebruikt namen op het scherm voor juiste spelling en past hoofdletters en leestekens aan de omringende tekst aan.
- **Stijlen per app-categorie** (e-mail, werkchat, privéchat, documenten, AI-tools): formeel, casual, heel casual.
- **Persoonlijk woordenboek** dat leert van je correcties: verbeter je een woord na het dicteren, dan onthoudt Flow het.
- **Snippets:** een gesproken trefwoord dat een vast stuk tekst invoegt.
- **Command mode** (eigen sneltoets, Fn+Ctrl): selecteer tekst en zeg "maak korter" of "vertaal naar Engels"; het resultaat vervangt de selectie. Zonder selectie maakt het nieuwe tekst. Zoekvragen gaan naar Perplexity.
- Gesproken commando "press enter", fluistermodus, 100+ talen.

**Notetaker**
- **Geen bot** in de call. Neemt **microfoon + systeemgeluid** van je Mac op (macOS-toestemming "Screen & System Audio Recording").
- Live transcript, een notitieblok voor eigen notities, en na afloop een samenvatting met **next steps per persoon**.
- Agenda-koppeling (Google/Outlook): herinneringen, "Join + Start", **automatische detectie van calls** en optioneel automatisch starten.
- **Toestemmingsmelding:** kan een bericht in de chat van Zoom/Meet/Teams plaatsen of aan de agenda-uitnodiging toevoegen.
- **Offline opnemen:** zonder internet neemt hij lokaal op en transcribeert achteraf.
- "Ask Wispr": vragen stellen over al je meetings. **MCP-koppeling**, delen, import uit Granola/Otter.
- Bewaartermijnen: geüploade audio 7 dagen, lokale audio 14 dagen.

**Hoe Wispr het doet (voor zover openbaar)**
- Alles gaat **via de cloud**: transcriptie en samenvatting door externe AI-providers als subverwerkers. Lokale opslag is alleen voor buffering en offline.
- Dicteren werkt met **opnemen → loslaten → opgepoetste tekst plakken**, niet woord-voor-woord live in het veld. Het voelt snel doordat de cloud binnen een seconde reageert.
- Kosten: Pro ~€15 per persoon per maand.

### Waarin Dint Voice anders wordt
1. **Open source en gratis:** MIT, geen account, geen abonnement, geen eigen server.
2. **Lokaal eerst:** spraakherkenning op je Mac (Metal); audio verlaat de Mac nooit. Alleen tekst gaat naar een LLM, en alleen als je er een instelt.
3. **Standaard live typen in het tekstveld**, woord voor woord terwijl je praat. Wispr plakt pas na het loslaten.
4. **Elke LLM:** OpenAI-compatibel (OpenAI, OpenRouter, Groq, Ollama, LM Studio, eigen gateways), Anthropic, Apple Foundation Models. Zonder LLM werkt alles behalve samenvatten en command mode.
5. **Open koppelingen:** een MCP-server zodat AI-agents je meetings kunnen doorzoeken, Markdown-export naar een map, en webhooks. Geen vaste koppelingen met specifieke diensten in de kern.

---

## 2. Functies (scope)

### A. Dicteren
| # | Functie | Fase |
|---|---|---|
| A1 | Sneltoets: vasthouden, toggle, dubbel fn, muisknop, vergrendelde hands-free modus | 1 |
| A2 | **Live invoegen** in het tekstveld (standaard): streaming-model, alleen committed tekst | 1 |
| A3 | Terugval: na loslaten invoegen (Parakeet/Canary) voor apps waar live niet werkt, zonder het klembord te overschrijven | 1 |
| A4 | Twijfeltekst als kleine "ghost"-tekst bij de cursor | 2 |
| A5 | Opschonen: stopwoorden, leestekens, lijsten, backtrack (regels + optioneel LLM) | 2 |
| A6 | Context awareness: app/website en tekst rond de cursor via Accessibility | 3 |
| A7 | Stijlen per app-categorie (formeel/casual), per taal | 3 |
| A8 | Woordenboek: handmatig + automatisch leren van correcties | 3 |
| A9 | Snippets (gesproken trefwoord → vaste tekst) | 3 |
| A10 | **Command mode:** selectie + gesproken opdracht → LLM → vervangen | 3 |
| A11 | Gesproken commando's: "enter", "nieuwe regel", "verstuur" | 3 |
| A12 | Historie met zoeken, opnieuw transcriberen, statistieken | 1 |

### B. Meetings (notetaker)
| # | Functie | Fase |
|---|---|---|
| B1 | Opname **microfoon + systeemgeluid** als twee aparte sporen (Core Audio process tap) | 4 |
| B2 | Kies bron: alle audio of één app (Teams, Zoom, Chrome voor Meet) | 4 |
| B3 | Live transcript tijdens de meeting (streaming-model) | 4 |
| B4 | Na afloop: nauwkeurige transcriptie (Parakeet Ultra) die het live transcript vervangt | 4 |
| B5 | Sprekers: microfoonspoor = "Ik", systeemspoor gediariseerd → Spreker 1..n, namen handmatig toewijsbaar en onthouden | 5 |
| B6 | Notitieblok tijdens de meeting; eigen notities worden meegenomen in de samenvatting | 5 |
| B7 | **Samenvatting via LLM:** besluiten, actiepunten per persoon, open vragen, in NL of EN, met eigen templates | 5 |
| B8 | Detectie van calls (microfoon in gebruik door Zoom/Teams/browser) → melding "Opnemen?", optioneel automatisch starten. Titel = app + tijd, zelf aan te passen | 6 |
| B10 | Toestemmingsherinnering + optionele standaardtekst om in de chat te plakken | 4 |
| B11 | Offline en crash-bestendig: audio continu naar schijf, herstel na een crash | 4 |
| B12 | Ook gesprekken in persoon en spraakmemo's (alleen microfoon) | 4 |

### C. Kennis en LLM
| # | Functie | Fase |
|---|---|---|
| C1 | LLM-providers: elke OpenAI-compatibele endpoint (OpenAI, OpenRouter, Groq, Ollama, LM Studio, eigen gateway), Anthropic, Apple Foundation Models. API-sleutels in de macOS Keychain. Per taak een ander model kiesbaar (opschonen vs. samenvatten) | 2 |
| C2 | Prompt-templates (opschonen, samenvatten, e-mail van maken, actiepunten) | 2 |
| C3 | Lange transcripten: opdelen in stukken → samenvatten → samenvoegen (map-reduce) | 5 |
| C4 | Zoeken in alle dictaten en meetings (SQLite FTS5) | 5 |
| C5 | "Vraag het je meetings" (embeddings + RAG, lokaal met sqlite-vec) | 6 |
| C6 | **MCP-server** in de app: `search_meetings`, `get_transcript`, `list_action_items` | 6 |
| C7 | Export: Markdown, automatisch naar een map (Obsidian, iCloud, Nextcloud, Dropbox), kopiëren als e-mail | 5 |
| C8 | Webhooks na elke meeting (JSON met transcript, samenvatting, actiepunten), zodat iedereen zelf koppelt (n8n, Zapier, Windmill, ClickUp, CRM) | 6 |

### Bewust niet in de eerste versie
Mobiel, Windows/Linux, **agenda-koppeling**, accounts en teamfuncties (gedeelde woordenboeken, SSO), cloud-sync, een bot die zelf aan calls deelneemt. Windows/Linux is later mogelijk omdat GPUI en `transcribe-cpp` cross-platform zijn; bijdragen uit de community zijn welkom.

---

## 3. Architectuur

```
┌──────────────────────────── Dint Voice (één Rust-binary) ───────────────────────────┐
│ UI: GPUI + gpui-component (Metal)                                                   │
│  Hoofdvenster: Home · Dicteren · Meetings · Meeting-detail · Zoeken/Ask · Instellingen│
│  Overlays: WindowKind::PopUp (NSPanel, non-activating, focus=false)                 │
│            → opname-indicator, ghost-tekst bij cursor, meeting-HUD                   │
│  Menubalk: NSStatusItem via `tray-icon`/objc2; ActivationPolicy::Accessory (geen Dock)│
├──────────────────────────────────────────────────────────────────────────────────────┤
│ hotkeys (handy-keys) ─► dictation-controller ─► insertion (AX / typen / plak)        │
│                              │                                                       │
│ audio-capture ──────────────►│◄────────────── meeting-controller                     │
│  • mic (handy-recorder / Voice Processing IO met echo-onderdrukking)                 │
│  • system (Core Audio process tap, per app of alles)                                 │
│  • ringbuffer → schijf (Opus/FLAC, per spoor)                                        │
│                              ▼                                                       │
│ engine-supervisor ── IPC ──► [worker-proces] transcribe-cpp + Metal                  │
│                                ASR (streaming + batch), VAD, diarisatie, LID          │
│ text-pipeline: regels → woordenboek → snippets → (LLM) → stijl                       │
│ llm-client (providers, templates, structured output, map-reduce)                     │
│ context (Accessibility: app, URL, veldtekst, selectie, cursorpositie)                │
│ storage: SQLite (rusqlite + FTS5 + sqlite-vec) + audiobestanden                      │
│ integrations: call-detectie, MCP-server, Markdown-export, webhooks                   │
└──────────────────────────────────────────────────────────────────────────────────────┘
```

UI en core communiceren direct via GPUI-`Entity`'s en kanalen: geen IPC-brug of getypeerde JS-bindings nodig.

**Stack**
- **UI:** [GPUI](https://github.com/zed-industries/zed/tree/main/crates/gpui) (Apache-2.0, 0.2.x, vóór 1.0) + [GPUI Kit / `gpui-component`](https://github.com/longbridge/gpui-kit) (Apache-2.0, 0.13, 75+ componenten: formulieren, tabellen, virtuele lijsten, Markdown, grafieken, thema's, AccessKit). Versies exact vastpinnen; upgraden is een bewuste taak.
- **Core:** Rust (tokio), `objc2-*` voor macOS-API's (Core Audio, AVFoundation, ApplicationServices/AX, Security/Keychain, AppKit voor NSStatusItem, ScreenCaptureKit als fallback).
- Cargo-workspace met losse crates (`ui`, `capture`, `engine`, `dictation`, `insertion`, `meetings`, `llm`, `store`, `integrations`). Alleen `ui` hangt af van GPUI, zodat een overstap naar Tauri de rest niet raakt.
- **Updates:** GPUI heeft geen updater. Optie A: [Sparkle](https://sparkle-project.org) via objc2 (standaard op macOS, appcast op GitHub Releases). Optie B: eigen updater die GitHub Releases leest en de app vervangt. Voorkeur: Sparkle.
- **Distributie:** gesigneerd en genotariseerd met een Apple Developer ID; later ook Homebrew (`brew install --cask dint-voice`).
- Open-source-basis: `LICENSE` (MIT), `CONTRIBUTING.md`, issue-templates, CI (lint, tests, build) op elke PR, en `THIRD_PARTY_NOTICES.md` voor de crates van Handy (MIT) en GPUI/gpui-component (Apache-2.0).

### Waarom GPUI (en wat het kost)
Gecontroleerd in de broncode van GPUI en GPUI Kit (8 december 2026):

| Behoefte | GPUI | Status |
|---|---|---|
| Overlay die je tekstveld niet de focus afneemt | `WindowKind::PopUp` maakt een `NSPanel` met `NonactivatingPanel` op `NSPopUpWindowLevel`; `WindowOptions { focus: false }` | **Ingebouwd** |
| Menubalk-app zonder Dock-icoon | `App::set_activation_policy(ActivationPolicy::Accessory)` | **Ingebouwd** |
| Grote transcripten vloeiend tonen | Virtuele lijsten + Markdown in `gpui-component` | **Ingebouwd** |
| Toegankelijkheid (VoiceOver) | AccessKit in GPUI Kit | **Ingebouwd** |
| Tray-icoon (NSStatusItem) | Niet in GPUI of GPUI Kit | **Zelf**: `tray-icon`-crate of objc2, ~1–2 dagen |
| Klik-door overlay (`ignoresMouseEvents`) | Niet in de API | **Zelf**: objc2 op het native venster, klein |
| Auto-update | Niet aanwezig | **Zelf**: Sparkle via objc2, ~2–3 dagen |
| Stabiliteit | Vóór 1.0, breaking changes | **Risico**: versies pinnen, upgrades plannen |

Winst t.o.v. Tauri: één taal, geen webview (lager geheugen naast de spraakmodellen), geen IPC-laag, native Metal-rendering. Kosten: tray en updater zelf bouwen, minder documentatie, kleinere groep potentiële bijdragers.

### Kernbeslissingen
1. **Systeemgeluid:** Core Audio **process taps** (`AudioHardwareCreateProcessTap`, macOS 14.2+; dat wordt de minimale macOS-versie). Je kunt per app tappen, er is geen virtuele driver zoals BlackHole nodig, en het vraagt alleen de toestemming "Screen & System Audio Recording". Fallback: ScreenCaptureKit audio.
2. **Twee sporen apart opslaan** (mic en systeem). Dat geeft gratis een betrouwbare "Ik vs. de anderen"-scheiding en betere diarisatie.
3. **Echo:** met speakers in plaats van AirPods hoort de microfoon de anderen ook. Oplossing: Apple's Voice Processing IO (ingebouwde echo-onderdrukking), anders WebRTC AEC, plus ontdubbelen op basis van timing.
4. **Twee modellen tegelijk:** een streaming-model (Nemotron) voor live tekst, en Parakeet Ultra of Canary voor de definitieve, nauwkeurige versie. De worker houdt beide geladen als er genoeg geheugen is.
5. **Live invoegen in het tekstveld** (A2, de standaard), in volgorde van voorkeur:
   - a. **Accessibility** (`AXUIElement`, `kAXSelectedTextAttribute` zetten): voegt in op de cursor zonder klembord, ook met Unicode. Werkt in native apps en de meeste browsers.
   - b. **Unicode-toetsaanslagen** (`CGEventKeyboardSetUnicodeString`) voor apps waar AX niet werkt (Electron, terminals).
   - c. **Plakken** als laatste redmiddel (klembord herstellen).
   - d. Werkt geen enkele methode live (bijv. Google Docs-canvas), dan valt die app automatisch terug op invoegen na loslaten (A3).
   - Per app wordt onthouden welke methode werkt (testmatrix in fase 0, uitbreidbaar door de community).
   - Alleen **committed** tekst wordt getypt; tentative tekst staat als ghost-tekst bij de cursor (cursorpositie via `kAXBoundsForRangeParameterizedAttribute`).
   - Optionele **eindcorrectie:** na het stoppen wordt het ingevoegde stuk via AX geselecteerd en vervangen door de Parakeet- en LLM-versie. Dat gebeurt alleen als het veld sindsdien niet veranderd is; anders blijft de live tekst staan.
6. **Privacy:** audio en transcripten blijven lokaal (SQLite + bestanden in `~/Library/Application Support/io.dint.voice/`), met instelbare bewaartermijnen. Alleen tekst gaat naar een LLM, en alleen als je dat instelt. Per meeting een "nooit naar de cloud"-optie. Geen telemetrie, of alleen opt-in en anoniem.
7. **LLM-laag:** één interface (`complete`, `stream`, `structured`) met adapters per provider. Prompts zijn bewerkbare templates. Uitvoer voor samenvattingen is gestructureerde JSON (besluiten, actiepunten, open vragen), zodat het ook werkt met kleinere lokale modellen.

---

## 4. Fasering

Schatting voor één ontwikkelaar met AI-hulp, voltijds. Elke fase eindigt met iets bruikbaars.

| Fase | Inhoud | Duur | Resultaat |
|---|---|---|---|
| **0. Spikes** | (1) Systeemgeluid via process tap naar wav, per app. (2) AX-invoegen getest in ~15 apps (Slack, Chrome/Gmail, Google Docs, Notes, Mail, VS Code/Cursor, Terminal/Ghostty, WhatsApp, Teams, ClickUp). (3) NL-benchmark: Nemotron vs Parakeet Ultra vs Canary op eigen opnames, met foutpercentage en snelheid. (4) **`spike-gpui`**: PopUp-overlay bij de cursor terwijl je in een ander veld typt (focus blijft), NSStatusItem-menu naast de GPUI-runloop, transcriptvenster met 3 uur tekst, geheugen en CPU gemeten | 1,5 week | Go/no-go per kernaanname, en definitieve keuze GPUI of Tauri |
| **1. Basis + live dicteren** | Workspace, CI, signing, open-source-bestanden, tray (NSStatusItem) en Sparkle-updater. Engine-worker, modelbeheer (downloaden/kiezen), sneltoetsen (A1), **live invoegen (A2)** met terugval (A3), historie (A12), tray, instellingen, onboarding voor toestemmingen | 4 weken | Live dicteren in elk tekstveld, eerste publieke alpha |
| **2. Opschonen + LLM** | Ghost-tekst (A4), opschoonregels (A5), LLM-providers en templates (C1/C2), optionele eindcorrectie | 2 weken | Nettere tekst, elke LLM te koppelen |
| **3. Wispr-niveau dicteren** | Context awareness (A6), stijlen (A7), woordenboek dat leert (A8), snippets (A9), command mode (A10), gesproken commando's (A11) | 3 weken | Gelijkwaardig aan Wispr Flow, maar lokaal |
| **4. Meeting-opname** | Mic + systeem (B1/B2), live transcript (B3), definitieve transcriptie (B4), toestemming (B10), crash-bestendig (B11), memo's (B12), meeting-UI | 3 weken | Calls opnemen en transcriberen |
| **5. Meeting-intelligentie** | Sprekers (B5), notitieblok (B6), samenvattingen en actiepunten (B7, C3), zoeken (C4), export (C7) | 3 weken | Na elke call een samenvatting met actiepunten |
| **6. Automatisering + kennis** | Call-detectie (B8), Ask (C5), MCP-server (C6), webhooks (C8) | 2–3 weken | Start bij calls, en AI-agents kunnen je meetings doorzoeken |
| **7. Afronden** | Prestaties, batterij, geheugen, foutafhandeling, updates, documentatie, website/README, Homebrew-cask, publieke beta | 2 weken | v1.0 |

**Totaal: ±4–5 maanden.** Na fase 1 (±1 maand) is er een publieke alpha met live dicteren; na fase 4 (±2,5 maand) neemt hij calls op.

---

## 5. Risico's en maatregelen

| Risico | Impact | Maatregel |
|---|---|---|
| Nederlands via streaming is zwakker (Nemotron NL ≈ C) | Live tekst bevat fouten | Eindcorrectie met Parakeet Ultra/Canary (NL B/B+) + LLM. Benchmark in fase 0. Live alleen voor EN als NL tegenvalt |
| Live invoegen werkt niet overal (Google Docs-canvas, Electron, terminals, autocomplete-velden) | Rommelige tekst; extra belangrijk omdat live de standaard is | Methode per app, blocklist, automatisch terugvallen op invoegen na loslaten. Testmatrix in fase 0, door gebruikers aan te vullen |
| Echo bij speakers | Dubbele tekst in meetings | Voice Processing IO / AEC + ontdubbelen. Koptelefoon aanraden |
| Diarisatie bij >4 sprekers of door elkaar praten | Verkeerde sprekers | Model tot 4 sprekers + handmatig corrigeren; stemmen van bekende sprekers onthouden (geen agenda om namen uit te halen) |
| macOS-toestemmingen (Accessibility, Microfoon, Systeemaudio) | Onboarding-frictie | Begeleide onboarding met statuscontrole, zoals Handy en Wispr |
| Geheugen bij twee modellen + LLM lokaal | Traag op Macs met 8–16 GB | Modellen ontladen na inactiviteit, kwantisatie (Q8/Q4), kleinere modellen als optie, minimale systeemeisen documenteren |
| Privacy/AVG bij het opnemen van anderen | Juridisch risico voor gebruikers | Toestemmingsherinnering, lokale opslag, bewaartermijnen, verwijderfunctie. Duidelijke uitleg in de README dat gebruikers zelf verantwoordelijk zijn voor toestemming |
| Signing en notarisatie voor een publieke app | Gatekeeper blokkeert ongesigneerde downloads | Apple Developer-account (±€99/jaar) op naam van Dint; signing in CI met geheime certificaten |
| GPUI vóór 1.0: API verandert, weinig documentatie | Upgrades kosten tijd; bijdragers haken af | Versies pinnen, GPUI alleen in de `ui`-crate, `spike-gpui` als go/no-go, Tauri als terugval |
| Tray en updater ontbreken in GPUI | Extra werk | `tray-icon`/objc2 en Sparkle; in fase 1 inplannen |
| Onderhoud van een publiek project (issues, PR's) | Tijd | Hergebruik van de MIT-crates van Handy, kleine geteste crates, duidelijke `CONTRIBUTING.md`, issue-templates |

---

## 6. Open beslissingen

Besluiten 1–5 staan bovenaan. Nog open:

1. **Code van Handy:** alleen de crates (`transcribe-cpp`, `handy-recorder`, `handy-keys`) gebruiken, of ook delen van de app-code overnemen (MIT, met naamsvermelding)? Voorstel: alleen de crates, de app zelf schoon opbouwen.
2. **Apple Developer-account:** op naam van Dint, nodig voor signing en notarisatie van publieke releases.
3. **Standaardmodel bij installatie:** voorstel Nemotron Streaming (live, meertalig) + Parakeet Ultra (nauwkeurige eindversie), met een kleiner model voor Macs met weinig geheugen.

---

## 7. Eerste concrete stappen

1. Rust installeren (`rustup`, stable). Xcode staat er al; Metal-toolchain controleren.
2. In `dintio/dint-voice`: Cargo-workspace met GPUI + `gpui-component` (gepinde versies), CI, `CONTRIBUTING.md` en issue-templates opzetten.
3. De drie spikes uit fase 0 bouwen:
   - `spike-systemaudio`: process tap op Teams/Chrome → `.wav`
   - `spike-insert`: AX-invoegen + fallbacks, met testmatrix in een tabel
   - `spike-benchmark`: Nemotron vs Parakeet Ultra vs Canary op 10–20 eigen NL/EN-opnames
   - `spike-gpui`: overlay zonder focusverlies, menubalk-icoon, groot transcriptvenster
4. Resultaten bespreken → fase 1 starten.
