### Netwerk, sync en updates

> **Context (bijgewerkt):** besluit #6 is genomen: **Tauri 2 + React/TypeScript** is de desktop-schil (PLAN §0, `apps/desktop`). Waar hieronder "GPUI-pad" staat, lees: *eigen crate zonder Tauri-plugin*. De framework-neutrale host-services blijven, zodat CLI, server en tests dezelfde code gebruiken.

Dit deel koppelt de Tauri 2-plugins voor netwerk, sync en updates aan **framework-neutrale host-services**: Rust-crates met een trait die onder **beide shells** werken, GPUI (besluit #6) en Tauri 2 (terugvaloptie). De shell is alleen een dun laagje erboven:

- **GPUI:** `apps/desktop` roept de service rechtstreeks aan en abonneert zich op zijn eventstroom (`tokio::sync::broadcast`).
- **Tauri:** dezelfde service zit achter een paar `#[tauri::command]`s en events. De webview krijgt **nooit** zelf netwerkrechten (`tauri-plugin-http`/`-websocket`/`-upload` worden niet aan JS blootgesteld); al het netwerkverkeer loopt via Rust.
- **Gedeelde regels (gelden voor elk blok hieronder):** lokaal eerst, **geen Dint-cloud** (er bestaat geen server van ons waar data naartoe gaat), geheimen alleen in de sleutelhanger (`keyring` 4.2.0), nooit in SQLite of in logs.

Crateversies gecontroleerd op crates.io (december 2026).

---

#### Updater (Essentieel)

| Onderdeel | Invulling |
|---|---|
| Tauri 2-plugin | `tauri-plugin-updater` 2.14.1 (+ `tauri-plugin-process` 2.4.0 voor herstarten) |
| GPUI-pad (crate) | `cargo-packager-updater` 0.2.3 (laatste release juli 2025, dus weinig onderhoud) + `minisign-verify` 0.3.0. Alternatieven om in de spike te vergelijken: `velopack` 1.2.161 (delta-updates, eigen installer), `self_update` 1.3.4 |
| Host-service / crate | **NIEUW `crates/updater` (`dint-updater`)**, trait `UpdateService { check(channel), download(), install_when_idle(), rollback() }` met backends `PackagerBackend` (GPUI) en `TauriBackend` (wrapper om `tauri-plugin-updater`); gedeelde `ArtifactVerifier` (minisign/ed25519) |
| Extensiepunt of vaste service | **Vaste host-service.** Geen plugin: de updater bepaalt welke code er draait, dus hij mag niet vervangen of uitgeschakeld worden door plugins |
| Permission | Geen (alleen de host). Plugins kunnen de updater niet aanroepen |
| PLAN-ID's en fase | Fase 1 (updater in de alpha, macOS) · fase 6 (Windows/Linux-installers) · fase 2 (CLIProxyAPI-updates, C2 / §8.2 stap 6) · fase 1/4 (modelupdates) · fase 10 (beta-kanaal, Homebrew/winget/Flathub) |

- **Gebruik**
  - Manifest per kanaal (`stable.json`, `beta.json`) als asset van een vaste GitHub-release (`channel-stable`, `channel-beta`) in `dintio/dint-voice`. Velden: `version`, `pub_date`, `min_version`, `notes`, en per platform `url` + `signature` (minisign, ed25519). Het manifest zelf is óók ondertekend (`stable.json.minisig`).
  - De publieke sleutel zit ingebakken in de binary; de privésleutel staat alleen in de CI-secrets (GitHub Environments met verplichte goedkeuring). Een tweede sleutel ligt offline klaar voor sleutelrotatie (het manifest mag de nieuwe sleutel aankondigen, ondertekend met de oude).
  - Per platform: macOS `.app.tar.gz` (bundle vervangen; ook `codesign --verify` na uitpakken) · Windows NSIS/`.msi` in passieve modus · Linux AppImage vervangen. `.deb`/`.rpm`/Flatpak/Homebrew/winget: zelf-update **uit** (build-flag `distribution=package-manager`), alleen een melding "Nieuwe versie via je pakketbeheerder".
  - **Nooit tijdens een opname:** de service leest de `ActivityState` van de host (dicteren, meeting, sync-upload van audio). Downloaden mag op de achtergrond; installeren alleen als er niets opneemt, bij afsluiten, of na een expliciete klik ("Nu herstarten" is uitgegrijsd tijdens een opname).
  - **Rollback:** de vorige versie blijft bewaard (`updates/previous/`). Start de nieuwe versie twee keer niet tot "app.started", dan zet de launcher de vorige terug en meldt dat. Handmatig: Instellingen → Over → "Vorige versie terugzetten".
  - **CLIProxyAPI en spraakmodellen** gebruiken dezelfde `ArtifactVerifier`: het ondertekende manifest bevat een sectie `sidecars.cliproxyapi` (geteste versie + sha256 per platform) en `models` (catalogus met sha256 en grootte). Een nieuwe proxyversie komt dus pas na onze test bij gebruikers (§11).
- **Regels**
  - Alleen HTTPS naar `github.com`/`objects.githubusercontent.com`; geen telemetrie, geen apparaat-ID in het verzoek (alleen de standaard User-Agent `DintVoice/<versie> (<os>)`).
  - Een ongeldige handtekening, een lagere versie dan de huidige (**downgrade-bescherming**, behalve bij expliciete rollback) of een `pub_date` ouder dan het laatst geziene manifest (bescherming tegen bevriezen) = weigeren en melden, nooit stil doorgaan.
  - Automatisch controleren is in te stellen (dagelijks / alleen melden / uit); uit is volledig uit (geen enkel verzoek).
  - Updatechecks lopen via de gedeelde HTTP-client (proxy en timeouts gelden ook hier).
- **Acceptatie**
  - Testmatrix in CI op macOS 14, Windows 11 en Ubuntu 24.04: versie N installeren → N+1 publiceren naar een lokale testserver → update slaagt; een gemanipuleerd pakket of manifest wordt geweigerd.
  - Tijdens een lopende meeting wordt er niet geïnstalleerd; na het stoppen verschijnt "Klaar om bij te werken".
  - Een opzettelijk crashende N+1 wordt na twee mislukte starts automatisch teruggezet naar N, zonder dataverlies in `voice.db`.
  - Een gewijzigde CLIProxyAPI-binary (andere sha256) wordt niet gestart.

---

#### HTTP Client (Hoog)

| Onderdeel | Invulling |
|---|---|
| Tauri 2-plugin | `tauri-plugin-http` 2.10.0 (niet blootgesteld aan de webview; onder Tauri gebruiken we dezelfde Rust-client) |
| GPUI-pad (crate) | `reqwest` 0.13.5 (rustls) + `rustls-platform-verifier` 0.7.1 (bedrijfs-CA's uit het systeem) + `reqwest-middleware` 0.5.2 / `reqwest-retry` 0.9.1 (of `backon` 1.7.0) + `secrecy` 0.10.3 voor sleutels |
| Host-service / crate | **NIEUW `crates/net` (`dint-net`)**: één gedeelde `NetClient` (cheap clone, één connection pool) met profielen per doel (`llm`, `stt`, `cliproxy`, `server`, `update`, `download`) |
| Extensiepunt of vaste service | **Vaste host-service**, gebruikt door ingebouwde plugins (`llm-provider`, `speech-engine`, `exporter`) en later via de host-API (`net.fetch`) door process/WASM-plugins |
| Permission | Bestaand: `network`. Uitbreiden: nu ook verplicht voor `speech-engine` (cloud) en `exporter`s die naar een server sturen. Later (WASM) gescoped op hosts uit het manifest (`network = ["api.example.com"]`) |
| PLAN-ID's en fase | Fase 1 (modeldownloads, updater) · fase 2: C1, C2, C3 · fase 4: B3 (cloud-STT) · fase 7–8: D5, D6 · fase 9: C9 (webhooks) |

- **Gebruik**
  - LLM-providers (OpenAI-compatibel, Anthropic, Gemini, OpenRouter, Groq), LiteLLM of een andere eigen gateway, Ollama/LM Studio, de CLIProxyAPI-sidecar op `127.0.0.1`, de Dint Server via HTTPS, en cloud-STT-API's.
  - **Eigen base-URL's** per provider (instelling `base_url`), gevalideerd met `url` 2.5.9: alleen `https://`, of `http://` naar loopback/LAN (Ollama, LM Studio, CLIProxyAPI).
  - **Proxy:** systeemproxy (env-variabelen + macOS/Windows-instellingen; in de spike te verifiëren), of handmatig (HTTP/SOCKS5) in Instellingen → Netwerk. Proxy-wachtwoord in de sleutelhanger. Loopback gaat nooit via de proxy.
  - **Timeouts:** connect 10 s; streaming-antwoorden met een *idle*-timeout (60 s zonder bytes) in plaats van een totale timeout; downloads hervatbaar met `Range`.
  - **Retries:** exponentiële backoff met jitter (max 3), alleen bij verbindingsfouten, 429 en 502/503/504, met respect voor `Retry-After`. Nooit opnieuw proberen nadat een streaming-antwoord begonnen is, en geen niet-idempotente POST herhalen zonder idempotency-sleutel.
  - Offline-modus "Alleen lokaal": de client weigert elk verzoek dat niet naar loopback of het LAN gaat (handig voor volledig lokale installaties en om te testen dat er niets weglekt).
- **Regels**
  - **Nooit bodies loggen** (prompts, transcripten, audio, antwoorden). Logs bevatten methode, host, pad zonder query, status, duur en bytes. Headers `Authorization`, `x-api-key`, `api-key`, `Cookie` en query-parameters als `key=`/`token=` worden gemaskeerd.
  - Sleutels zitten als `SecretString` in het geheugen, komen uit de sleutelhanger en worden pas bij het versturen in de header gezet.
  - Geen standaardendpoint van Dint: zonder ingestelde provider gaat er niets het netwerk op.
  - TLS altijd geverifieerd; "onveilige certificaten toestaan" bestaat alleen per eigen server-URL, met een duidelijke waarschuwing (pinnen op vingerafdruk).
- **Acceptatie**
  - Eén `NetClient`-instantie in de hele app (test: alle providers delen de pool); werkt identiek onder de GPUI- en de Tauri-shell (dezelfde integratietests met `wiremock`).
  - Een test met een nep-provider die 429 + `Retry-After: 2` geeft: precies één nieuwe poging na ≥2 s; een afgebroken stream wordt niet opnieuw verstuurd.
  - Een log-scan in CI vindt geen API-sleutel of promptinhoud na een volledige testrun.
  - Met "Alleen lokaal" aan lukt Ollama op `localhost`, en mislukt `api.openai.com` met een duidelijke foutmelding.

---

#### WebSocket (Hoog)

| Onderdeel | Invulling |
|---|---|
| Tauri 2-plugin | `tauri-plugin-websocket` 2.5.1 (niet nodig: streaming loopt in Rust) |
| GPUI-pad (crate) | `tokio-tungstenite` 0.30.0 (rustls-features) · alternatief `tokio-websockets` 0.13.3 · `iroh` 1.6.0 voor de Dint Server via P2P |
| Host-service / crate | `dint-net::ws` (`WsConnector`: verbinden via dezelfde proxy/TLS-instellingen als de HTTP-client, heartbeat, reconnect) + een adapter `NetworkSpeechStream` die het `SpeechStream`-trait implementeert (intern een tokio-taak met kanalen, want `push()` is synchroon) |
| Extensiepunt of vaste service | **Extensiepunt `speech-engine`** (`SpeechEngine::stream`): OpenAI Realtime, Deepgram, AssemblyAI e.d. en de Dint Server zijn elk een eigen speech-engine-plugin. De WebSocket-laag zelf is een vaste host-service |
| Permission | `network` (bestaand) + **NIEUW `send-audio`** (audio verlaat het apparaat) |
| PLAN-ID's en fase | Fase 4: B3 (live transcript), B10 · fase 8: D5 (live transcript via de server) · A2 blijft lokaal standaard (fase 1) |

- **Gebruik**
  - Cloud-streaming-STT als speech-engine-plugin: audio in kleine frames (20–100 ms, PCM16) naar de provider; `committed`/`tentative` uit de provider-events worden omgezet naar `StreamUpdate`.
  - Dint Server: live transcriptie op de server-GPU. Het protocol (JSON-berichten + binaire audioframes) is gelijk over twee transports: een **iroh QUIC-stream** (standaard, geen open poorten, via Dint Relay) of **WebSocket over HTTPS** als de server op een eigen domein staat.
  - **Reconnect:** heartbeat elke 15 s; bij uitval exponentiële backoff (0,5 → 8 s). Audio die nog niet bevestigd is, staat in een ringbuffer (±10 s) en wordt na herverbinding opnieuw gestuurd.
  - **Terugval naar lokaal:** na 3 mislukte pogingen of >3 s achterstand schakelt de host over naar de lokale streaming-engine (bijv. Nemotron), zonder de opname te onderbreken. De overlay toont "Lokaal verder". Segmenten krijgen het veld `engine` mee.
  - Na afloop vervangt de nauwkeurige pass (B4) het live transcript, zoals bij lokale opnames.
- **Regels**
  - Lokaal is de standaard; een cloud-STT-engine is opt-in en per modus te kiezen (dicteren / meetings). Een zichtbare indicator in overlay en tray zolang audio naar buiten gaat.
  - De audio wordt **altijd ook lokaal** naar schijf geschreven (B10): een verbroken verbinding kost nooit opname.
  - API-sleutels in de sleutelhanger; tijdelijke tokens (bijv. ephemeral keys van OpenAI Realtime) alleen in het geheugen. Geen audio of tekst in logs.
  - Wachtwoordvelden en geblokkeerde apps (§6) gaan nooit naar een cloud-engine.
- **Acceptatie**
  - Met een nep-WebSocket-server die halverwege de verbinding verbreekt, loopt het transcript na herverbinding door zonder gaten of dubbele woorden.
  - Een server die 10 s niet reageert, leidt binnen 5 s tot de lokale engine; de opname op schijf is compleet.
  - Een plugin zonder `send-audio` kan geen speech-engine met netwerkstreaming registreren.
  - Live transcript via de Dint Server werkt zowel via iroh (zonder open poort) als via `wss://`.

---

#### Upload (Middel)

Smal gehouden: **opnames synchroniseren naar je EIGEN opslag**. Er is geen Dint-cloud en geen standaarddoel.

| Onderdeel | Invulling |
|---|---|
| Tauri 2-plugin | `tauri-plugin-upload` 2.5.0 (eenvoudige HTTP-upload met voortgang, niet hervatbaar; onvoldoende) |
| GPUI-pad (crate) | `iroh-blobs` 0.105.0 (BLAKE3, geverifieerde, hervatbare overdracht) · `blake3` 1.8.9 · tus 1.0-client zelf schrijven op `reqwest` (bestaande crates `tus-client` 0.1.1 en `tus_async_client` 0.2.1 zijn verouderd) · `opendal` 0.60.0 (S3, WebDAV) of `reqwest_dav` 0.4.0 / `rust-s3` 0.39.0 |
| Host-service / crate | `crates/sync` (`dint-sync`, al gepland in §4) uitgebreid met `UploadQueue` (trait `SyncTarget { has(hash), put_resumable(file, offset), commit(meeting) }`); doelen `IrohTarget` (hub/Dint Server) en `HttpTusTarget` (Dint Server via HTTPS). Gedeeld met de telefoon via `mobile-core` (UniFFI) |
| Extensiepunt of vaste service | Hub/Dint Server: **vaste host-service**. S3, WebDAV en Nextcloud: **extensiepunt `exporter`** (ingebouwde plugins `io.dint.s3-export`, `io.dint.webdav-export`), uitgebreid met audioverwijzingen |
| Permission | `network` + `write-files` (bestaand) + **NIEUW `send-audio`** (exporter krijgt audiobestanden alleen met deze permission) |
| PLAN-ID's en fase | Fase 7: B11, D1, D3, D4 · fase 8: D5, D9 · fase 5: C8 (export) · fase 8–9: S3/WebDAV/Nextcloud-exporters |

- **Gebruik**
  - **Offline wachtrij** in SQLite (tabel `upload_jobs`: bestand, BLAKE3-hash, grootte, doel, offset, status, pogingen, `next_attempt_at`); overleeft herstarts en crashes. Op de telefoon dezelfde code via UniFFI (D4).
  - **Dint Server / hub:** standaard `iroh-blobs` (hervat vanzelf, verifieert per blok). Via HTTPS: tus 1.0 (`POST` aanmaken, `HEAD` voor de offset, `PATCH` in stukken van 8 MB); de server implementeert hetzelfde in axum.
  - **Dedupe via contenthash:** eerst `has(blake3)`; bestaat het bestand al op het doel, dan alleen de metadata koppelen. Bij S3 als object-metadata `x-amz-meta-blake3`, bij WebDAV als bestandsnaam `<hash>.wav` of via een PROPFIND-eigenschap.
  - **Nextcloud** = WebDAV met chunked upload v2; app-wachtwoord (Login Flow v2) in de sleutelhanger.
  - Retries met backoff (1 min → 1 uur), pauze bij geen netwerk; op de telefoon optioneel "alleen via wifi" en "alleen tijdens opladen". Bandbreedtelimiet instelbaar.
- **Regels**
  - Alleen door de gebruiker ingestelde doelen; geen standaard-endpoint, geen analytics.
  - Uploaden pas na het sluiten van een audiobestand (WAV-header compleet), of bij hub-sync in afgesloten stukken; een lopende opname wordt nooit vertraagd door een upload.
  - Inloggegevens (S3-sleutels, WebDAV-wachtwoorden, server-tokens) in de sleutelhanger; de wachtrij bevat alleen een verwijzing naar de sleutel.
  - Lokaal verwijderen gebeurt pas na een bevestigde hashcontrole op het doel, en alleen als de gebruiker dat heeft aangezet (bewaartermijn, D9).
- **Acceptatie**
  - Een upload van 500 MB die halverwege afbreekt (netwerk uit, app gekilld), gaat na herstart verder vanaf de laatste offset; de hash op het doel klopt.
  - Hetzelfde bestand twee keer in de wachtrij zetten levert één object op het doel op.
  - Zonder ingesteld doel doet de app geen enkel uploadverzoek (netwerktest in CI).
  - Een exporter zonder `send-audio` ontvangt alleen tekst, geen audiopaden.

---

#### Deep Linking (Middel)

| Onderdeel | Invulling |
|---|---|
| Tauri 2-plugin | `tauri-plugin-deep-link` 2.6.3 + `tauri-plugin-single-instance` 2.5.5 (met de `deep-link`-feature) |
| GPUI-pad (crate) | macOS: GPUI `App::on_open_urls` (Apple Event) + `CFBundleURLTypes` in de `Info.plist` via `cargo-packager` · Windows: `HKCU\Software\Classes\dint` (installer of `winreg` 0.56.0), URL komt als argument binnen · Linux: `.desktop`-bestand met `MimeType=x-scheme-handler/dint;` · single instance + doorsturen: `interprocess` 2.4.11 (named pipe / Unix-socket; `single-instance` 0.3.3 is verouderd) · parsen: `url` 2.5.9 |
| Host-service / crate | **NIEUW `crates/links` (`dint-links`)**: `DeepLink`-enum + strikte parser, `LinkRouter`, en trait `InstanceChannel` (GPUI: `interprocess`; Tauri: single-instance-plugin). De parser wordt ook in `mobile-core` gebruikt |
| Extensiepunt of vaste service | **Vaste host-service** voor `pair`, `open`, `record` en `oauth`. **NIEUW extensiepunt `link-handler`** voor plugins, alleen onder `dint://plugin/<plugin-id>/…` |
| Permission | **NIEUW `handle-links`** (voor `link-handler`); de ingebouwde routes hebben geen plugin-permission nodig |
| PLAN-ID's en fase | Fase 7: D2 (`dint://pair`, §7.3) · fase 5: `dint://open/meeting/<id>` (vanuit export/Obsidian, C8) · fase 8: D6 (OIDC-callback) · fase 9: `dint://record/start` (automatisering, C7/C9) |

- **Gebruik**
  - `dint://pair?node=…&relay=…&addr=…&code=…&name=…`: koppelen met een hub of Dint Server (QR §7.3). Altijd gevolgd door het scherm met de 6-cijferige bevestigingscode.
  - `dint://open/meeting/<uuid>` en `dint://open/dictation/<uuid>`: hoofdvenster openen op dat item (UUIDv7, alleen lokaal bestaande ID's).
  - `dint://record/start?mode=meeting|dictation`: toont **altijd** een bevestigingsvenster ("Opname starten op verzoek van een link?"). `dint://record/stop` mag zonder bevestiging.
  - `dint://oauth/callback?code=…&state=…`: voor OIDC-login bij de Dint Server (D6) en plugin-flows (Nextcloud). Waar de provider het toestaat heeft een **loopback-redirect** (RFC 8252, `127.0.0.1:<random>`) de voorkeur. CLIProxyAPI vangt zijn eigen callbacks op (§8.2) en gebruikt dit pad niet.
  - De tweede instantie (gestart door het OS met de URL) stuurt de link via `InstanceChannel` naar de draaiende app en sluit zichzelf af. Bij een koude start wordt de link verwerkt zodra de app klaar is.
- **Regels**
  - **Strikt parsen:** alleen schema `dint`, een vaste allowlist van routes, onbekende parameters = weigeren, maximaal 2048 tekens, geen paden, geen `file:`/`javascript:`, geen doorgeven aan de shell of `open`. Fouten worden gemeld, nooit "best effort" uitgevoerd.
  - **Een link start nooit vanzelf een opname** en wijzigt nooit instellingen zonder bevestiging van de gebruiker. Hooguit 1 bevestigingsvenster tegelijk (rate-limit tegen spam).
  - OAuth: `state` + PKCE verplicht, eenmalig bruikbaar, maximaal 10 minuten geldig; de autorisatiecode verschijnt nooit in logs. Tokens gaan direct naar de sleutelhanger.
  - Koppelcodes uit `dint://pair` zijn eenmalig en maximaal 5 minuten geldig (§7.3); een link alleen is nooit genoeg om te koppelen.
- **Acceptatie**
  - Een fuzz-test op de parser (`cargo fuzz`, ook met misvormde UTF-8 en extreem lange URL's) vindt geen panics; elke niet-allowlisted URL wordt geweigerd.
  - Op macOS, Windows en Linux opent `dint://open/meeting/<id>` het item in de **al draaiende** instantie (geen tweede venster), zowel onder GPUI als onder Tauri.
  - `dint://record/start` zonder klik op "Starten" leidt nooit tot een opname (UI-test).
  - Een OAuth-callback met een onbekende of verlopen `state` wordt geweigerd.

---

#### Nieuw

**Crates (host-services, zonder afhankelijkheid van GPUI of Tauri)**
| Crate | Inhoud |
|---|---|
| `crates/net` (`dint-net`) | Gedeelde `NetClient` (reqwest + rustls-platform-verifier), proxy, timeouts, retries, redactie van logs, offline-modus "Alleen lokaal", `WsConnector` |
| `crates/updater` (`dint-updater`) | `UpdateService`, `ArtifactVerifier` (minisign), kanalen, rollback, ondertekende sidecar- en modelcatalogus |
| `crates/links` (`dint-links`) | `DeepLink`-parser, `LinkRouter`, `InstanceChannel` (single instance) |
| `crates/sync` (uitbreiding) | `UploadQueue`, `SyncTarget`, `IrohTarget`, `HttpTusTarget`, dedupe op BLAKE3 |

**Permissions (`crates/plugin/src/manifest.rs`)**
| Permission | Betekenis | Nodig voor |
|---|---|---|
| **`send-audio`** (nieuw) | Audio of opnames buiten het apparaat versturen | Cloud-`speech-engine`s, `exporter`s die audio uploaden (S3, WebDAV, Nextcloud) |
| **`handle-links`** (nieuw) | `dint://plugin/<id>/…`-links ontvangen | `link-handler` |
| `network` (uitgebreid) | Ook verplicht voor `speech-engine` (cloud) en exporters naar een server; later per host gescoped (WASM) | `llm-provider`, `speech-engine`, `exporter` |

**Extensiepunten en API**
- **NIEUW capability `link-handler`** (`{ type = "link-handler", path = "callback" }`), JSON-RPC-methode `link.open` `{ path, query }`.
- `MeetingExport` krijgt optionele `audio: [{ path, track, blake3, size }]`, alleen gevuld als de plugin `send-audio` heeft.
- Host-API (gepland in PLUGINS.md) krijgt `net.fetch`, zodat plugins via de gedeelde client (proxy, redactie, offline-modus) werken.
- Nieuwe events: `update.available` `{ version, channel }`, `sync.uploaded` `{ meeting, target }` (vereist `read-transcripts`), `sync.failed` `{ target, error }`.

**Opslag en instellingen**
- SQLite: migratie met tabel `upload_jobs` (geen geheimen; alleen een verwijzing naar de sleutel in de sleutelhanger).
- Instellingen → Netwerk: proxy (systeem/handmatig/uit), "Alleen lokaal", eigen base-URL's, eigen relay. Instellingen → Over: updatekanaal (stable/beta), automatisch controleren, vorige versie terugzetten.
- Releaseproces: minisign-sleutelpaar (+ offline reservesleutel), ondertekende kanaalmanifesten op GitHub Releases, update-testmatrix op 3 OS'en in CI.

**Spike-aanvulling (fase 0)**: `cargo-packager-updater` vs `velopack` op 3 platforms (bijwerken, rollback, handtekening), en `on_open_urls`/single instance onder GPUI op Windows en Linux.
