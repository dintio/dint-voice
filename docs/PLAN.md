# Plan: Dint Voice, spraak- en meeting-app voor macOS

Status: concept, 8 december 2026. Nog niets gebouwd.

- **Naam:** Dint Voice
- **Repo:** [github.com/dintio/dint-voice](https://github.com/dintio/dint-voice) (privé)
- **Releases/updates:** later een publieke repo `dintio/dint-voice-releases` (alleen installers + update-metadata)
- **Bundle-ID:** `io.dint.voice`

Doel: een Mac-app die **dicteren** (zoals Handy / Wispr Flow) en **meetings opnemen** (zoals Wispr Notetaker / Granola) combineert. Lokaal waar het kan, met een LLM naar keuze voor opschonen, samenvatten en vragen stellen.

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

### Waarin onze app anders wordt
1. **Lokaal eerst:** spraakherkenning op je Mac (Metal); audio verlaat de Mac niet, tenzij je zelf een cloud-LLM kiest.
2. **Echt live typen in het tekstveld** als optie, naast de Wispr-aanpak (loslaten → opgepoetst plakken).
3. **Eigen LLM naar keuze**, inclusief lokaal (Ollama/LM Studio) of via een eigen gateway (bijv. de Sevi-agentgateway).
4. **Koppelingen:** actiepunten naar ClickUp, meetings naar Nextcloud of Twenty CRM, en een MCP-server zodat agents (pi, Claude) je meetings kunnen doorzoeken. Koppelingen zijn optioneel en los van de kern, zodat Dint Voice ook buiten Sevi bruikbaar is.

---

## 2. Functies (scope)

### A. Dicteren
| # | Functie | Fase |
|---|---|---|
| A1 | Sneltoets: vasthouden, toggle, dubbel fn, muisknop, vergrendelde hands-free modus | 1 |
| A2 | Na loslaten plakken (Parakeet Ultra, NL/EN) zonder je klembord te overschrijven | 1 |
| A3 | **Live invoegen** in het tekstveld (streaming-model, alleen committed tekst) | 2 |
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
| B5 | Sprekers: microfoonspoor = "Ik", systeemspoor gediariseerd → Spreker 1..n, namen toewijsbaar | 5 |
| B6 | Notitieblok tijdens de meeting; eigen notities worden meegenomen in de samenvatting | 5 |
| B7 | **Samenvatting via LLM:** besluiten, actiepunten per persoon, open vragen, in NL of EN, met eigen templates | 5 |
| B8 | Detectie van calls (microfoon in gebruik door Zoom/Teams/browser) → melding "Opnemen?" | 6 |
| B9 | Agenda-koppeling (Google/Outlook/Apple Calendar via EventKit): titel en deelnemers | 6 |
| B10 | Toestemmingsherinnering + optionele standaardtekst om in de chat te plakken | 4 |
| B11 | Offline en crash-bestendig: audio continu naar schijf, herstel na een crash | 4 |
| B12 | Ook gesprekken in persoon en spraakmemo's (alleen microfoon) | 4 |

### C. Kennis en LLM
| # | Functie | Fase |
|---|---|---|
| C1 | LLM-providers: OpenAI-compatibel (incl. Ollama/LM Studio/OpenRouter/agentgateway), Anthropic, Apple Foundation Models | 2 |
| C2 | Prompt-templates (opschonen, samenvatten, e-mail van maken, actiepunten) | 2 |
| C3 | Lange transcripten: opdelen in stukken → samenvatten → samenvoegen (map-reduce) | 5 |
| C4 | Zoeken in alle dictaten en meetings (SQLite FTS5) | 5 |
| C5 | "Vraag het je meetings" (embeddings + RAG, lokaal met sqlite-vec) | 6 |
| C6 | **MCP-server** in de app: `search_meetings`, `get_transcript`, `list_action_items` | 6 |
| C7 | Export: Markdown, naar een map (Obsidian/Nextcloud), kopiëren als e-mail | 5 |
| C8 | Integraties: ClickUp-taken uit actiepunten, Twenty CRM-notitie bij een contact | 6 |

### Bewust niet in de eerste versie
Mobiel, Windows/Linux, teamfuncties (gedeelde woordenboeken, SSO), cloud-sync, een bot die zelf aan calls deelneemt.

---

## 3. Architectuur

```
┌────────────────────────── Tauri-app (één proces) ──────────────────────────┐
│ React UI (webview)                                                          │
│  Home · Dicteren · Meetings · Meeting-detail · Zoeken/Ask · Instellingen    │
│  Overlay-vensters: opname-indicator, ghost-tekst bij cursor, meeting-HUD    │
└───────────────▲─────────────────────────────────────────────────────────────┘
                │ tauri commands + events (tauri-specta, getypeerd)
┌───────────────┴──────────────── Rust-core ──────────────────────────────────┐
│ hotkeys (handy-keys) ─► dictation-controller ─► insertion (AX / typen / plak)│
│                              │                                              │
│ audio-capture ──────────────►│◄────────────── meeting-controller            │
│  • mic (handy-recorder / Voice Processing IO met echo-onderdrukking)        │
│  • system (Core Audio process tap, per app of alles)                        │
│  • ringbuffer → schijf (Opus/FLAC, per spoor)                               │
│                              ▼                                              │
│ engine-supervisor ── IPC ──► [worker-proces] transcribe-cpp + Metal         │
│                                ASR (streaming + batch), VAD, diarisatie, LID │
│ text-pipeline: regels → woordenboek → snippets → (LLM) → stijl              │
│ llm-client (providers, templates, structured output, map-reduce)            │
│ context (Accessibility: app, URL, veldtekst, selectie, cursorpositie)       │
│ storage: SQLite (rusqlite + FTS5 + sqlite-vec) + audiobestanden             │
│ integrations: kalender (EventKit/Google/MS Graph), call-detectie, MCP, ClickUp│
└──────────────────────────────────────────────────────────────────────────────┘
```

**Stack**
- Tauri 2, Rust (tokio), React 19 + TypeScript + Vite + Tailwind + shadcn/Radix (bekende stack uit Sevi-Admin), Zustand of TanStack Query.
- macOS-API's via `objc2-*` (Core Audio, AVFoundation, ApplicationServices/AX, EventKit, ScreenCaptureKit als fallback).
- Cargo-workspace met losse crates (`capture`, `engine`, `dictation`, `insertion`, `meetings`, `llm`, `store`, `integrations`), zodat stukken los te testen en later herbruikbaar zijn.
- Updates via `tauri-plugin-updater`, gesigneerd en genotariseerd met Developer ID (zelfde aanpak als Sevi-Admin, via `dintio/dint-voice-releases`).

### Kernbeslissingen
1. **Systeemgeluid:** Core Audio **process taps** (`AudioHardwareCreateProcessTap`, macOS 14.2+; jij draait 26.7). Je kunt per app tappen, er is geen virtuele driver zoals BlackHole nodig, en het vraagt alleen de toestemming "Screen & System Audio Recording". Fallback: ScreenCaptureKit audio.
2. **Twee sporen apart opslaan** (mic en systeem). Dat geeft gratis een betrouwbare "Ik vs. de anderen"-scheiding en betere diarisatie.
3. **Echo:** met speakers in plaats van AirPods hoort de microfoon de anderen ook. Oplossing: Apple's Voice Processing IO (ingebouwde echo-onderdrukking), anders WebRTC AEC, plus ontdubbelen op basis van timing.
4. **Twee modellen tegelijk:** een streaming-model (Nemotron) voor live tekst, en Parakeet Ultra of Canary voor de definitieve, nauwkeurige versie. De worker houdt beide geladen als er genoeg geheugen is.
5. **Live invoegen in het tekstveld** (A3), in volgorde van voorkeur:
   - a. **Accessibility** (`AXUIElement`, `kAXSelectedTextAttribute` zetten): voegt in op de cursor zonder klembord, ook met Unicode. Werkt in native apps en de meeste browsers.
   - b. **Unicode-toetsaanslagen** (`CGEventKeyboardSetUnicodeString`) voor apps waar AX niet werkt (Electron, terminals).
   - c. **Plakken** als laatste redmiddel (klembord herstellen).
   - Per app wordt onthouden welke methode werkt (testmatrix in fase 2).
   - Alleen **committed** tekst wordt getypt; tentative tekst staat als ghost-tekst bij de cursor (cursorpositie via `kAXBoundsForRangeParameterizedAttribute`).
   - Optionele **eindcorrectie:** na het stoppen wordt het ingevoegde stuk via AX geselecteerd en vervangen door de Parakeet- en LLM-versie. Dat gebeurt alleen als het veld sindsdien niet veranderd is; anders blijft de live tekst staan.
6. **Privacy:** audio en transcripten blijven lokaal (SQLite + bestanden in `~/Library/Application Support/...`), met instelbare bewaartermijnen. Alleen tekst gaat naar een LLM, en alleen als je dat instelt. Per meeting een "nooit naar de cloud"-optie.

---

## 4. Fasering

Schatting voor één ontwikkelaar met AI-hulp, voltijds. Elke fase eindigt met iets bruikbaars.

| Fase | Inhoud | Duur | Resultaat |
|---|---|---|---|
| **0. Spikes** | (1) Systeemgeluid via process tap naar wav, per app. (2) AX-invoegen getest in ~15 apps (Slack, Chrome/Gmail, Google Docs, Notes, Mail, VS Code/Cursor, Terminal/Ghostty, WhatsApp, Teams, ClickUp). (3) NL-benchmark: Nemotron vs Parakeet Ultra vs Canary op je eigen opnames, met foutpercentage en snelheid. | 1 week | Go/no-go per kernaanname |
| **1. Basis + dicteren** | Repo, workspace, CI, signing. Engine-worker, modelbeheer (downloaden/kiezen), sneltoetsen (A1), plakken na loslaten (A2), historie (A12), tray, instellingen, onboarding voor toestemmingen | 3 weken | Vervangt Handy voor dagelijks gebruik |
| **2. Live + opschonen + LLM** | Live invoegen (A3/A4) met fallbacks, opschoonregels (A5), LLM-providers en templates (C1/C2), optionele eindcorrectie | 2–3 weken | Tekst verschijnt live in het veld |
| **3. Wispr-niveau dicteren** | Context awareness (A6), stijlen (A7), woordenboek dat leert (A8), snippets (A9), command mode (A10), gesproken commando's (A11) | 3 weken | Gelijkwaardig aan Wispr Flow, maar lokaal |
| **4. Meeting-opname** | Mic + systeem (B1/B2), live transcript (B3), definitieve transcriptie (B4), toestemming (B10), crash-bestendig (B11), memo's (B12), meeting-UI | 3 weken | Calls opnemen en transcriberen |
| **5. Meeting-intelligentie** | Sprekers (B5), notitieblok (B6), samenvattingen en actiepunten (B7, C3), zoeken (C4), export (C7) | 3 weken | Na elke call een samenvatting met actiepunten |
| **6. Automatisering + kennis** | Call-detectie (B8), agenda (B9), Ask (C5), MCP-server (C6), ClickUp/Twenty (C8) | 3 weken | Gaat automatisch, en je agents kunnen je meetings doorzoeken |
| **7. Afronden** | Prestaties, batterij, geheugen, foutafhandeling, updates, documentatie, beta voor collega's | 2 weken | v1.0 |

**Totaal: ±4–5 maanden.** Na fase 1 (±1 maand) gebruik je hem al dagelijks; na fase 4 (±2,5 maand) neemt hij je calls op.

---

## 5. Risico's en maatregelen

| Risico | Impact | Maatregel |
|---|---|---|
| Nederlands via streaming is zwakker (Nemotron NL ≈ C) | Live tekst bevat fouten | Eindcorrectie met Parakeet Ultra/Canary (NL B/B+) + LLM. Benchmark in fase 0. Live alleen voor EN als NL tegenvalt |
| Live invoegen werkt niet overal (Google Docs-canvas, Electron, terminals, autocomplete-velden) | Rommelige tekst | Methode per app, blocklist, terugvallen op plakken na loslaten. Testmatrix in fase 0 |
| Echo bij speakers | Dubbele tekst in meetings | Voice Processing IO / AEC + ontdubbelen. Koptelefoon aanraden |
| Diarisatie bij >4 sprekers of door elkaar praten | Verkeerde sprekers | Model tot 4 sprekers + handmatig corrigeren + namen uit de agenda |
| macOS-toestemmingen (Accessibility, Microfoon, Systeemaudio) | Onboarding-frictie | Begeleide onboarding met statuscontrole, zoals Handy en Wispr |
| Geheugen bij twee modellen + LLM lokaal | Traag op 16 GB | Modellen ontladen na inactiviteit, kwantisatie (Q8/Q4), LLM bij voorkeur extern |
| Privacy/AVG bij het opnemen van anderen | Juridisch risico | Toestemmingsherinnering, lokale opslag, bewaartermijnen, verwijderfunctie. **Juridisch laten toetsen voor zakelijk gebruik** |
| Onderhoud van eigen app | Tijd | Hergebruik van de MIT-crates van Handy in plaats van eigen engine. Kleine, geteste crates |

---

## 6. Open beslissingen

1. ~~Naam en repo~~ Besloten: **Dint Voice**, `dintio/dint-voice`.
2. **Alleen voor jou, of ook voor anderen (Sevi-team, of later als product)?** Dat bepaalt of teamfuncties en een beheerconsole later nodig zijn.
3. **Welke LLM standaard?** Extern (Anthropic/OpenAI via de agentgateway) of lokaal (Ollama)? Voor samenvattingen van meetings in het NL raad ik een sterk extern model aan, met een lokale optie voor gevoelige gesprekken.
4. **Live typen vs. opgepoetst plakken als standaard?** Voorstel: beide aanbieden, en kiezen per sneltoets.
5. **Agenda:** Apple Calendar via EventKit (simpel, alles wat al in macOS staat) of direct Google/Outlook?
6. **Code van Handy:** alleen de crates (`transcribe-cpp`, `handy-recorder`, `handy-keys`) gebruiken, of ook delen van de app-code overnemen (MIT, met naamsvermelding)?

---

## 7. Eerste concrete stappen

1. Rust installeren (`rustup`) en Tauri-vereisten controleren (Xcode staat er al, pnpm ook).
2. In `dintio/dint-voice`: Tauri 2 + React + shadcn-sjabloon, Cargo-workspace en CI opzetten.
3. De drie spikes uit fase 0 bouwen:
   - `spike-systemaudio`: process tap op Teams/Chrome → `.wav`
   - `spike-insert`: AX-invoegen + fallbacks, met testmatrix in een tabel
   - `spike-benchmark`: Nemotron vs Parakeet Ultra vs Canary op 10–20 eigen NL/EN-opnames
4. Resultaten bespreken → fase 1 starten.
