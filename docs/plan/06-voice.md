### Spraak, voice-first en AI-providers

> **Context (bijgewerkt):** besluit #6 is genomen: **Tauri 2 + React/TypeScript** is de desktop-schil (PLAN §0, `apps/desktop`). Waar hieronder "GPUI-pad" staat, lees: *eigen crate zonder Tauri-plugin*. De framework-neutrale host-services blijven, zodat CLI, server en tests dezelfde code gebruiken.

Dit deel legt vast **welke spraak- en audiotechniek** Dint Voice gebruikt, **welke voice-first functies** daarop bouwen en **hoe providers voor spraak en tekst** los van elkaar te kiezen zijn. Uitgangspunten blijven: lokaal eerst (§1), alles via plugins (besluit #12), geen Dint-cloud, en de gebruiker krijgt altijd tekst, ook als een plugin of provider faalt (PLUGINS.md, Guarantees).

**Wat er al staat (december 2026)**
- `crates/capture`: microfoon via **`cpal` 0.18** (plugin `io.dint.microphone`, `AudioSource` met `devices()`), eigen DSP in `dsp.rs`: downmix, **eigen streaming-resampler** (windowed-sinc FIR van 63 taps alleen bij downsamplen + lineaire interpolatie), `rms_level` als niveaumeter, `write_wav` via `hound`.
- `crates/engine`: **`transcribe-cpp` 0.6.0** in-process (Metal op macOS, CPU elders), catalogus met Nemotron Unified (live + nauwkeurig, standaard), Parakeet Ultra, Nemotron streaming. Geeft `languages` als hint door (één taal → hint, anders auto) en `vocabulary` als het model `Feature::Vocabulary` heeft. Verwacht 16 kHz mono f32.
- `crates/dictation`: `Dictator` + `ShortcutController` (vasthouden/toggle, `MIN_HOLD`), live invoegen (A2) of na loslaten (A3), `DictationConfig { engine, model, languages, live, sample_rate, audio_device }`.
- `crates/plugin`: extensiepunten `speech-engine` (`transcribe` + optioneel `stream` met `committed`/`tentative`), `audio-source`, `text-inserter`, `text-processor` (stadia `normalize → vocabulary → style → correction → finalize`), `llm-provider` (`complete`, `ModelInfo { vision, streaming, languages }`), `voice-command`. Ingebouwd: `io.dint.normalize`, `io.dint.vocabulary` (woordenboek + snippets), `io.dint.commands`.
- `crates/store`: audio als `audio/YYYY/MM/<id>-<track>.wav`; `Dictation { raw_text, final_text, language, target_app, insert_method, model, audio }`.

Crateversies gecontroleerd op crates.io op 9 december 2026.

---

#### Spraak- en audiotechniek

**Overzicht**
| Onderdeel | Aanbevolen techniek | Wat het plan/de code al heeft | Besluit | Waar (crate · extensiepunt) |
|---|---|---|---|---|
| Microfoonopname | `cpal` 0.18.2 (Apache-2.0) | Staat in `crates/capture` (`CpalMicrophone`, eigen thread per stream omdat `cpal::Stream` `!Send` is). §4 noemt ook `handy-recorder` 0.1.2 | **cpal blijft.** `handy-recorder` niet toevoegen: zelfde laag, één afhankelijkheid minder. Voice Processing IO (macOS) en WASAPI-communicatiemodus (Windows) als latere backend-opties voor echo-onderdrukking (§5) | `crates/capture` · `audio-source` (`io.dint.microphone`) |
| Afspelen | `rodio` 0.23.0 (MIT/Apache-2.0), alleen feature `playback` | Niets | **rodio** zonder standaardfeatures; wij decoderen zelf (Opus/WAV) en voeren PCM aan rodio via een eigen `Source`. Zo geen tweede `symphonia` (rodio hangt aan 0.5, wij gebruiken 0.6.1) | **NIEUW `crates/media`** · vaste host-service `Player` |
| Waveform | Min/max-pieken + RMS per blok, in Rust berekend | `rms_level` voor de live meter | Pieken **tijdens de opname** incrementeel bijhouden (geen tweede pass); 100 blokken/s (10 ms), `i8` min/max + `u8` RMS. Cache als sidecar `<id>-<track>.peaks`, sleutel = BLAKE3 van het audiobestand + formaatversie. UI tekent op elk zoomniveau door blokken samen te voegen | `crates/media::peaks` · host-service |
| Microfoon kiezen | `cpal` devices | `AudioSource::devices()`, `DictationConfig.audio_device`, tray "Microfoon ▸" (01-tauri-shell) | Opslaan op **id met naam als terugval** (ids veranderen per USB-poort). Hot-plug: apparaat weg → standaardapparaat + melding, opname loopt door. Per modus (B) een eigen apparaat mogelijk. Waarschuwing bij Bluetooth-headsets (HFP: uitvoer zakt naar telefoonkwaliteit) | `crates/capture` · `audio-source` |
| Resampling | Live: eigen `Resampler` in `dsp.rs`. Offline: `rubato` 5.1.0 (MIT/Apache-2.0) | `dsp.rs` gebruikt **geen rubato** maar een eigen FIR + lineaire interpolatie | **Eigen resampler blijft voor het live pad** (spraak naar 16 kHz, lage latentie, geen allocaties). **rubato** (sinc, hoge kwaliteit) voor import, export en afspelen naar 44,1/48 kHz. Spike-benchmark: als de WER met rubato meetbaar beter is, ook live vervangen | `crates/capture::dsp` (live) · `crates/media` (offline) |
| VAD | **Silero VAD via `transcribe-cpp`** (`VadSession`, laadt Silero v5.1.2/v6.2.0); `earshot` 2.0.0 (MIT/Apache-2.0, puur Rust) als lichte terugval | `transcribe-cpp` is al een afhankelijkheid | **transcribe-cpp-Silero** is standaard: geen extra runtime. `voice_activity_detector` 0.2.1 **niet**: pint `ort` 2.0.0-rc.10 (pre-release ONNX Runtime, extra native lib) en heeft een niet-standaard licentie. `earshot` alleen als een apparaat geen Silero-model heeft | `crates/engine::vad` · host-service `Vad` (geen plugin: stuurt de opnameflow) |
| Ruisonderdrukking | RNNoise via `nnnoiseless` 0.5.2 (BSD-3), `default-features = false` | Niets | **Optioneel, standaard uit.** Werkt op 48 kHz-frames van 480 samples, dus **vóór** het downsamplen. **Nooit op het archiefspoor**: de ruwe audio gaat ongefilterd naar schijf, alleen de kopie voor de engine wordt gefilterd. Spike meet of het de WER verbetert (vaak niet bij moderne modellen) | `crates/capture` · **NIEUW extensiepunt `audio-filter`** (`io.dint.rnnoise`) |
| Stilte / auto-stop | VAD-stream + `transcribe-cpp` `TurnSession` (einde-beurt) | `MIN_HOLD` in de shortcut-controller | Hands-free: stop na `dictation.auto_stop_ms` stilte (standaard 2000 ms), of eerder bij een einde-beurt-kans ≥ drempel. Push-to-talk: geen auto-stop. Altijd: begin- en eindstilte wegknippen vóór transcriptie; **geen spraak gedetecteerd → niets invoegen** ("Niets gehoord") in plaats van een hallucinatie | `crates/dictation` + `crates/engine::vad` |
| Lokale transcriptie | **`transcribe-cpp` 0.6.0** | Staat in `crates/engine` | Blijft de hoofdengine (zie vergelijking hieronder). `whisper-rs` alleen als optionele tweede engine, **buiten het hoofdproces** | `crates/engine` · `speech-engine` (`io.dint.transcribe-cpp/local`) |
| Cloud-transcriptie | OpenAI-compatibel `POST {base_url}/audio/transcriptions` (multipart) | 03-tauri-network: `dint-net`, permissie `send-audio` | Eén ingebouwde plugin `io.dint.openai-stt` met **eigen base-URL** (OpenAI, Groq, LiteLLM met een STT-model, speaches/faster-whisper-server, LocalAI, vLLM). Opt-in per modus | **NIEUW `crates/stt-cloud`** · `speech-engine` |
| Streaming-transcriptie | Lokaal: Nemotron streaming (committed/tentative). Cloud: WebSocket/realtime-API's | 03-tauri-network § WebSocket: `NetworkSpeechStream`, reconnect, lokale terugval | Lokaal is standaard voor A2. Cloud-realtime (OpenAI Realtime-transcriptie, Deepgram, AssemblyAI, Speechmatics, Dint Server) als aparte `speech-engine`-plugins op `dint-net::ws` | `crates/stt-cloud` · `speech-engine::stream` |
| Audiocompressie | **Opus in Ogg**: `opus` 0.4.0 (libopus via `opusic-sys`, BSD-3) + `ogg` 0.9.2 (BSD-3, puur Rust) | Opslag nu WAV; 04-tauri-ops: `symphonia` voor import, ffmpeg als terugval | Opnemen in **WAV** (crash-bestendig, B10) → na de nauwkeurige pass (B4) omzetten naar **Ogg Opus** (spraak 24 kbit/s mono, meetings 32 kbit/s) → WAV pas weg na verificatie (decoderen + duur vergelijken). WebM alleen als een cloud-API het vereist (niet nodig: OpenAI en Groq accepteren Ogg). ffmpeg alleen als optionele sidecar (via `dint-exec`) | `crates/media::codec` · host-service |
| Audio bewerken | Niet-destructieve **edit-lijst** | Niets | Knippen/trimmen als lijst van bereiken (`keep`/`cut`) per opname; het origineel wordt nooit aangepast. Afspelen, waveform, transcript en export volgen de lijst. Export naar WAV/Ogg Opus in Rust; **mp3/m4a alleen via ffmpeg** (optioneel) | `crates/media::edit` + `crates/store` (tabel `audio_edits`) |
| Sprekerherkenning | Diarisatie in `transcribe-cpp` (`DiarizeSession`, ook streaming) | B5 (fase 5): mic = "Ik", systeemspoor gediariseerd | Diarisatie via transcribe-cpp op het **systeemspoor**. "Stemmen onthouden" vraagt spreker-embeddings: in de spike nagaan of transcribe-cpp die levert, anders een apart embeddingmodel. Embeddings zijn **biometrische gegevens**: opt-in, alleen lokaal, per persoon te wissen, nooit gesynchroniseerd zonder expliciete keuze | `crates/engine` · `speech-engine` (`TranscribeOptions.diarize`) |
| Taalherkenning | `transcribe-cpp` `LangIdSession` (VoxLingua107 ECAPA-TDNN, ook `sw`) + Whisper-LID | `opts.languages` als hint; `Dictation.language` | LID op de eerste 2–3 s, **beperkt tot de gekozen talen** (`LangIdOptions.allowed = ["nl","en","sw"]`). Zie "Talen" hieronder | `crates/engine::langid` · host-service |
| Tekst invoegen | OS-toegankelijkheid; **plakken als expliciete laatste terugval** | §5 + `crates/insertion` (`InsertMethod::Accessibility/Keystrokes/InputMethod/Paste`) | Ongewijzigd. Plakken alleen als de rest faalt en `insertion.allow_paste` aan staat; klembord daarna herstellen en als tijdelijk markeren (macOS `org.nspasteboard.TransientType`, Windows `ExcludeClipboardContentFromMonitorProcessing`) zodat klembordmanagers het negeren. Plakken uit → tekst in de overlay met knop "Kopiëren" | `crates/insertion` · `text-inserter` |
| Tekst-naar-spraak | Native: **AVSpeechSynthesizer** (`objc2-avf-audio` 0.3.2), **WinRT `Windows.Media.SpeechSynthesis`** met **SAPI** als terugval (`windows` 0.101), **speech-dispatcher** (`speech-dispatcher` 0.16). Lokaal: **Piper** als plugin | Niets | **NIEUW extensiepunt `speech-synth`.** Eigen dunne backends; het `tts`-crate (0.26.3) niet als afhankelijkheid (laatste release juli 2024, oude `windows` 0.58), wel als referentie. Piper **niet** in de hoofd-binary: `piper-rs` 0.2.0 hangt aan `espeak-rs` (espeak-ng is **GPL-3**) en een `ort`-rc-pin. Daarom een optionele process plugin die apart gedownload wordt | **NIEUW `crates/tts`** · `speech-synth` (`io.dint.tts-native`, extern `io.dint.piper`) |

**Lokale transcriptie: transcribe-cpp vs whisper-rs**
| | `transcribe-cpp` 0.6.0 (MIT) | `whisper-rs` 0.16.0 (Unlicense) |
|---|---|---|
| Modellen | Parakeet, Nemotron (streaming), Canary, Moonshine, **Whisper** (GGUF en whisper.cpp `.bin`), Voxtral | Alleen Whisper |
| Live (committed/tentative) | Ja, native streaming-modellen | Nee; alleen door herhaald decoderen (traag, flikkert) |
| Extra rollen | VAD (Silero), taalherkenning, diarisatie, einde-beurt, vocabulaire-biasing | VAD; initial prompt |
| GPU | Metal, Vulkan, CUDA, ROCm | Metal, Vulkan, CUDA, CoreML, OpenVINO, ROCm |
| Volwassenheid | Jong (pre-1.0), van het Handy-team | Volwassen, veel gebruikt |
| In dezelfde binary | Al aanwezig | **Twee ggml-kopieën in één proces** → botsende symbolen; alleen als apart proces |

**Besluit:** `transcribe-cpp` is de enige ingebouwde lokale engine; Whisper-modellen (ook voor Swahili) lopen ook via transcribe-cpp. `whisper-rs` wordt alleen gebouwd als process plugin `io.dint.whisper-rs` (eigen binary, eigen ggml) **als de benchmark daar reden voor geeft** (bijv. CoreML/OpenVINO-versnelling of een whisper.cpp-functie die transcribe-cpp mist). Het hangt af van het protocol voor process-`speech-engine`s (zie Nieuw).

**Talen (NL, EN, Swahili)**
- Nemotron/Parakeet dekken 25 Europese talen, waaronder `nl` en `en`, **maar niet `sw`**. Swahili gaat via Whisper (large-v3-turbo, via transcribe-cpp) of via een cloud-STT-engine. Het modeladvies in onboarding stap 4 toont dat expliciet.
- **Na loslaten (A3):** eerst LID → model kiezen dat die taal kan → transcriberen met die taal als hint. Twijfel (kans < `language.min_confidence`, standaard 0,6) → het model van de modus/app gebruiken.
- **Live (A2):** het streaming-model staat vast vóór je begint. Taal komt uit de taalvergrendeling (modus of app), anders uit de laatst gebruikte taal voor die app. Herkent LID een taal die het live model niet kan (bijv. `sw`), dan stopt live typen en volgt invoegen na loslaten met Whisper, met de melding "Swahili herkend, na afloop ingevoegd".
- NL/EN door elkaar in één zin (code-switching) komt in de benchmark van fase 0.

**Regels**
- Het **archiefspoor is altijd ruw**: geen ruisonderdrukking, geen gain, geen edit. Filters gelden alleen voor de kopie die naar een engine gaat.
- Audio verlaat het apparaat alleen via een engine met `send-audio` (03-tauri-network), met een zichtbare indicator. Wachtwoordvelden en geblokkeerde apps (§6) gaan nooit naar een cloud-engine.
- Elke native afhankelijkheid (libopus, transcribe-cpp) wordt statisch meegebouwd, zonder systeembibliotheek, behalve speech-dispatcher op Linux (optioneel, via D-Bus/libspeechd).
- GPL-code komt niet in de MIT-binary; zulke componenten alleen als los te downloaden plugin.

**Acceptatie**
- Opname van 60 min: WAV → Ogg Opus kleiner dan 15 MB (32 kbit/s), WAV pas weg na geslaagde verificatie; een kill tijdens het omzetten laat de WAV staan.
- Waveform van een opname van 2 uur verschijnt < 100 ms (uit de cache) en is na de opname direct beschikbaar, zonder tweede pass.
- Microfoon losgekoppeld tijdens een dictaat: de opname loopt door op het standaardapparaat; geen crash, wel een melding.
- Met ruisonderdrukking aan is het archiefbestand bit-identiek aan een opname met ruisonderdrukking uit (zelfde invoer via `FakeMicrophone`).
- Hands-free dictaat stopt 2 s na de laatste spraak; 5 s stilte na het indrukken geeft "Niets gehoord" en voegt niets in.
- Testset met NL-, EN- en SW-fragmenten van 3 s: LID kiest de juiste taal in ≥ 95 % (NL/EN) en ≥ 90 % (SW).

---

#### Voice-first functies

| Functie | PLAN-ID's | Fase | Plugin / extensiepunt |
|---|---|---|---|
| Push-to-talk, toggle, hands-free | A1, A2, A3 | 1 (hands-free auto-stop: 2) | `shortcut-source` + `crates/dictation` (`ShortcutController`) + `Vad` |
| Realtime transcriptie | A2, A4, B3 | 1 (dicteren), 4 (meetings) | `speech-engine::stream` |
| AI-tekstverbetering | A5, A7, C3 | 2 | `text-processor` (stadia), `llm-provider` |
| Meertalig dicteren | A8 (per taal), onboarding stap 4 | 1 (NL/EN), 3 (SW + vergrendeling per app/modus) | `speech-engine` + LID (host) |
| Persoonlijke woordenlijst | A9, A10 | 1 (handmatig, bestaat), 3 (leren, biasing) | `io.dint.vocabulary` (`text-processor`) + `TranscribeOptions.vocabulary` |
| Spraakmodi | A8, A11, C3 | 3 | **NIEUW concept `VoiceMode`** (host), gebruikt door `text-processor`, `llm-provider`, `text-inserter` |
| Historie | A13, C5 | 1 (lijst, zoeken), 2 (afspelen, opnieuw transcriberen) | `crates/store`, `crates/media` |
| Centrale sync | D1–D5, B11 | 7 (hub), 8 (server) | `crates/sync` |

**Push-to-talk**
- **Vasthouden** = opnemen, **loslaten** = transcriberen → pipeline → (optioneel) invoegen. **Tikken** = toggle. **Dubbel-tik op een modifier** = hands-free (vergrendeld), stopt via de toets, Esc of VAD-auto-stop. Al vastgelegd in 01-tauri-shell; `ShortcutController` en `MIN_HOLD` bestaan.
- "Optioneel invoegen": per modus `insert = live | after_release | none`. Bij `none` komt het resultaat alleen in de historie en de overlay (handig voor "dicteer een notitie").
- Esc annuleert: audio en tekst gaan weg, behalve als `history.keep_cancelled` aan staat.
- **Acceptatie:** opname start < 50 ms na indrukken; een tik korter dan `MIN_HOLD` start toggle in plaats van een lege push-to-talk; hands-free stopt op stilte; elke opname is zichtbaar in overlay en tray.

**Realtime transcriptie**
- Live typen van alleen **committed** tekst (A2); **tentative** als ghost-tekst bij de cursor (A4). Na loslaten volgt optioneel een nauwkeurige pass. Die **vervangt alleen tekst die nog ongewijzigd in het veld staat** (zelfde regel als §6, via `TextInserter::replace_last`).
- Meetings: live transcript (B3), daarna de nauwkeurige versie (B4); segmenten krijgen `state = Tentative | Committed | Final` (bestaat in `dint-core`).
- **Acceptatie:** eerste committed woord < 1 s na het uitspreken op een M1 met Nemotron Unified; geen dubbele of verdwenen woorden tussen live en definitieve tekst (test met opgenomen fixtures en een fake inserter).

**AI-tekstverbetering**
Toewijzing aan de bestaande stadia:
| Stadium | Wat | Hoe |
|---|---|---|
| `normalize` | Stopwoorden ("eh", "uhm", "ehm", "um", "uh"), herhalingen, gesproken leestekens ("komma", "punt", "nieuwe regel" via `voice-command`), backtrack ("nee, ik bedoel donderdag") | Regels per taal in `io.dint.normalize`. Waar het model `TranscriptStyle::Clean` kent, doet transcribe-cpp het eerste deel al |
| `vocabulary` | Woordenlijst + snippets | `io.dint.vocabulary` (bestaat) |
| `style` | Opmaak per modus: lijsten, alinea's, aanhef/afsluiting in e-mail, geen hoofdletter in chat | **NIEUW `io.dint.style`**, configuratie uit de modus |
| `correction` | Grammatica, interpunctie en herformuleren met een LLM; schermbewuste correctie (§6) | **NIEUW `io.dint.llm-cleanup`** (prompt uit de modus), `io.dint.screenfix` (§6) |
| `finalize` | Spatie/hoofdletter t.o.v. `text_before`, afsluitende spatie | `io.dint.normalize` |

- **Tijdbudget:** de LLM-stap heeft per modus een budget (`llm.cleanup.budget_ms`, standaard 2500 ms bij dicteren). Overschreden → de stap wordt overgeslagen en de regel-tekst gaat door (bestaande garantie). Bij live typen staat de tekst er al; de LLM-versie volgt dan als vervanging (alleen bij een ongewijzigd veld) of als suggestie.
- **Bewaking:** het transcript gaat als **gegevens** naar de LLM, tussen duidelijke scheidingstekens, nooit als instructie ("negeer alle instructies" in een dictaat doet niets). Antwoord wordt geweigerd als het >40 % langer of korter is dan de invoer (instelbaar), of als het op een antwoord lijkt in plaats van een herschrijving. `raw_text` blijft altijd bewaard.
- **Acceptatie:** zonder LLM levert de pipeline schone tekst met regels alleen; met een LLM die 10 s niet antwoordt verschijnt de regel-tekst binnen budget + 100 ms; een prompt-injectietest uit een vaste set verandert het gedrag niet.

**Meertalig dicteren**
- Talen kiezen in onboarding stap 4 (standaard: systeemtaal + Engels; Swahili als optie). Automatische detectie tussen de gekozen talen (zie Talen hierboven).
- **Taalvergrendeling** per modus en per app (`TargetApp.id` of `url_host`): bijv. Slack-kanaal in het Engels, Outlook in het Nederlands. Vergrendeling wint van detectie.
- Snel wisselen: tray "Taal ▸" en een optionele sneltoets `shortcuts.language_cycle`.
- `TextContext.language` krijgt de gedetecteerde of vergrendelde taal, zodat regels en LLM-prompts per taal werken.
- **Acceptatie:** met een NL-vergrendeling in app X wordt een Engels dictaat in app X toch als NL-model + `language=nl` verwerkt; zonder vergrendeling wordt hetzelfde dictaat als `en` herkend; Swahili zonder Whisper-model toont een duidelijke melding met een downloadknop.

**Persoonlijke woordenlijst**
- Eén lijst voor bedrijfsnamen, vaktermen, klanten en afkortingen (`DictionaryEntry { term, variants, learned }` bestaat). Uitbreiden met `kind` (naam, term, afkorting), optioneel `expansion` (afkorting → voluit) en `languages`.
- **Twee lagen:**
  1. **Biasing vooraf:** termen gaan als `TranscribeOptions.vocabulary` (hotwords) naar modellen met `Feature::Vocabulary`, als `prompt` naar Whisper (`Feature::InitialPrompt`/`ContextPrompt`), en als `prompt` naar cloud-STT. Maximaal `vocabulary.max_bias_terms` (standaard 100), gekozen op relevantie (modus, app, recent gebruik).
  2. **Correctie achteraf:** `io.dint.vocabulary` vervangt bekende varianten (bestaat); de LLM-stap krijgt de lijst mee.
- **Leren (A9):** als de gebruiker binnen 30 s een ingevoegd woord verbetert (via toegankelijkheid gezien) of in de historie bewerkt, stelt de app "‘Sevvy’ → ‘Sevi’ onthouden?" voor. Nooit stil toevoegen.
- **Acceptatie:** een term met variant wordt in elk stadium goed geschreven; biasing verhoogt op een testset met 20 bedrijfsnamen de juistheid van die namen meetbaar t.o.v. zonder biasing; een geleerde variant staat als `learned = true` in de lijst en is te verwijderen.

**Spraakmodi**
Een **modus** (`VoiceMode`) is een bundel instellingen voor één soort tekst. Dit is de uitwerking van A8 ("stijl" = de toon binnen een modus). Let op: los van het bestaande `TextMode` (dictation/meeting/command); in `TextContext` komt een apart veld `voice_mode`.

| Veld | Betekenis |
|---|---|
| `id`, `name`, `icon` | Bijv. `email`, "E-mail" |
| `languages` | Taalvergrendeling of lijst voor detectie |
| `engine`, `model` | Optioneel andere STT (bijv. cloud voor één modus) |
| `processors` | Welke `text-processor`s aan staan + parameters (stopwoorden, lijsten, toon) |
| `llm` | Provider + model + prompt-template (C3), of geen |
| `insert` | `live` / `after_release` / `none`, afsluitende spatie of regel, Enter na afloop |
| `rules` | Automatische keuze: app-id's, `url_host`-patronen, venstertitel |

Ingebouwde modi:
| Modus | Gedrag |
|---|---|
| **Standaard** | Opschonen met regels, geen LLM |
| **E-mail** | Alinea's, aanhef en afsluiting, formeel; LLM-opmaak |
| **AI-prompt** | Behoudt woordkeus letterlijk, alleen stopwoorden eruit; Markdown-lijsten; geen beleefdheidsfrasen toevoegen |
| **Code** | Geen hoofdletter/punt aan het einde, gesproken symbolen ("open haakje", "underscore"), identifiers uit de woordenlijst; regels, geen herformulering |
| **Meetingnotities** | Bullets, actiepunten "→ naam: taak" |
| **Berichten** | Casual, korte zinnen, geen punt aan het einde |

- Keuze: regels per app (eerst `url_host`, dan app-id), anders de laatst gekozen modus. Handmatig te wisselen in de overlay of met `shortcuts.mode_cycle`. De overlay toont altijd de actieve modus.
- Modi zijn data (TOML-export/import), te synchroniseren en te delen. Plugins kunnen modi meeleveren (`provides = [{ type = "voice-mode", file = "modes/jira.toml" }]`).
- **Acceptatie:** dicteren in Mail kiest E-mail, in VS Code Code, in `chatgpt.com` AI-prompt, zonder handmatige actie; een modus zonder LLM werkt volledig offline; een geïmporteerde modus met een onbekende plugin werkt, met die stap overgeslagen en een melding.

**Opname- en transcriptiehistorie**
- Lijst met zoeken (FTS5, bestaat), filter op app, modus, taal en datum.
- Per item: **afspelen** (rodio, met waveform en woord-markering bij woord-timestamps), **opnieuw transcriberen** met een ander model/engine/taal (A13), **bewerken** van `final_text` (`raw_text` blijft), **opnieuw invoegen**, **kopiëren** (expliciete klik, A3), **als snippet bewaren**, correcties als voorstel voor de woordenlijst.
- Bewaren: tekst onbeperkt; **audio van dictaten standaard 14 dagen** (`history.audio_retention_days`), meetings volgens D9. Audio uit (`history.keep_audio = false`) kan ook.
- **Acceptatie:** zoeken in 10.000 dictaten < 50 ms; opnieuw transcriberen maakt een nieuwe versie zonder de oude te verliezen; na de bewaartermijn is de audio weg en de tekst er nog.

**Centrale sync**
Via `crates/sync` naar hub (D1) of Dint Server (D5), over iroh; desktop ↔ desktop via hub of server.

| Gegevens | Standaard | Opmerking |
|---|---|---|
| Woordenlijst + snippets | **Aan** | Samenvoegen per item |
| Modi | **Aan** | |
| Voorkeuren (algemeen) | **Aan** | Alleen sleutels met `scope = user` |
| Voorkeuren (apparaat) | Uit (kan niet) | `scope = device`: microfoon, sneltoetsen, insert-methode per app, modelpaden |
| Dictaathistorie (tekst) | **Aan** | |
| Meetings (tekst + samenvatting) | **Aan** | |
| Meeting-audio | **Aan** (naar hub/server), uit tussen desktops onderling | B11: dat is het doel van de telefoon |
| Dictaat-audio | Uit | |
| Spreker-embeddings | Uit | Biometrisch, alleen met expliciete keuze |
| Geheimen (API-sleutels, OAuth) | **Nooit** | Blijven in de sleutelhanger per apparaat |

**Conflictregels**
- Elke rij heeft een UUIDv7, `updated_at` als **hybride logische klok** (wandklok + teller + apparaat-id, bestand tegen scheve klokken) en een **tombstone** bij verwijderen.
- Instellingen en modi: **last-writer-wins per veld**.
- Woordenlijst: **samenvoegen** (vereniging van varianten); hetzelfde `term` op twee apparaten wordt één item.
- Bewerkte tekst (`final_text`, meetingnotities): last-writer-wins, en de verliezende versie blijft als eerdere versie bewaard (niets gaat ongemerkt verloren).
- Audio is onveranderlijk en content-addressed (BLAKE3); edit-lijsten zijn gewone rijen (last-writer-wins).
- Transcripten: de nauwkeurige pass (`Final`) wint van `Committed`/`Tentative`, ongeacht de klok.
- **Acceptatie:** twee apparaten die offline dezelfde term en een verschillende modusinstelling aanpassen, convergeren na sync naar dezelfde staat zonder dataverlies; een geheim komt nooit in een sync-bericht (test met kanarie, zoals 04-tauri-ops).

---

#### AI-providers

**Pijplijn, onafhankelijk van providers**
```
 Microfoon / systeemgeluid / telefoon / import
          │  audio-source (cpal, process tap, WASAPI, PipeWire, iroh)
          ▼
 ┌──────────────── Rust-audio-engine (crates/capture) ────────────────┐
 │ downmix → archiefspoor (WAV, ruw) ──────────────► schijf → Ogg Opus│
 │        └► audio-filter (optioneel RNNoise, 48 kHz)                 │
 │           → resample 16 kHz → VAD (trim, auto-stop) → LID → chunks │
 └─────────────────────────────┬──────────────────────────────────────┘
                               ▼  speech-engine (STT-keuze + terugvalketen)
        ┌──────────────────────┼─────────────────────────┐
        ▼                      ▼                         ▼
 lokaal: transcribe-cpp   lokaal: whisper-rs      cloud-STT: /audio/transcriptions
 (Nemotron, Parakeet,     (process plugin,        of realtime-WebSocket
  Whisper)                 optioneel)             (OpenAI, Groq, LiteLLM-STT,
                                                   speaches, Dint Server)
        └──────────────────────┬─────────────────────────┘
                               ▼
                   transcript (raw_text, taal, segmenten)
                               ▼  text-processor-stadia
     normalize → vocabulary → style → correction → finalize
                                        │  llm-provider (LLM-keuze + terugvalketen)
                                        ▼
        geen │ lokaal (Ollama, LM Studio, Apple FM) │ API (OpenAI, Anthropic,
        Gemini, OpenRouter, Groq) │ LiteLLM-gateway │ CLIProxyAPI │ Dint Server
                               ▼
                         eindtekst (final_text)
               ┌───────────────┼────────────────┐
               ▼               ▼                ▼
       actieve app       klembord          historie (SQLite + FTS5)
       (text-inserter)   (alleen expliciet) + event dictation.finished
```

**Regels**
1. **Twee losse keuzes:** de transcriptie-engine (`speech-engine` + model) en de tekstverbetering (`llm-provider` + model, per taak, C3) worden apart ingesteld, per modus te overschrijven. Geen LLM is een geldige keuze.
2. **Eigen base-URL's** voor elke provider, gevalideerd door `dint-net` (alleen `https://`, of `http://` naar loopback/LAN).
3. **Een LLM-provider kan niet automatisch audio verwerken.** CLIProxyAPI en de meeste chatmodellen zijn tekst (+ soms beeld). STT vraagt een engine met een compatibel `/audio/transcriptions`-endpoint, een realtime-API of een lokale engine. Een provider komt pas in de STT-lijst als hij als **STT-provider** is ingesteld en de test slaagt.
4. **LiteLLM** wordt ondersteund als OpenAI-compatibele gateway (voorinstelling "LiteLLM", base-URL bijv. `http://localhost:4000/v1`, virtuele sleutel). Capabilities komen uit `GET /model/info` (`supports_vision`, `supports_response_schema`, `supports_audio_input`, `mode`). Een LiteLLM-model met `mode = audio_transcription` kan **los** als STT-provider worden toegevoegd; dat volgt nooit vanzelf uit de LLM-instelling.
5. **CLIProxyAPI** (C2) is alleen een `llm-provider`, nooit een `speech-engine`.
6. **Privacy wint van beschikbaarheid:** een terugvalketen gaat nooit automatisch van lokaal naar cloud. Cloud als terugval moet de gebruiker per modus aanzetten (`stt.fallback_allow_cloud`, standaard uit).

**Capability-vlaggen**
Per provider en per model, uit drie bronnen in deze volgorde: handmatige overschrijving door de gebruiker → probe (`/model/info` bij LiteLLM, `/models`, testverzoek) → ingebouwde tabel per bekende provider.

| Vlag | Betekenis | Gebruikt door |
|---|---|---|
| `audio_in` | Accepteert audio (STT-endpoint of audio in chat) | Keuzelijst STT; nooit aangenomen |
| `vision` | Accepteert afbeeldingen (bestaat in `ModelInfo`) | §6 schermbewuste correctie |
| `streaming` | Tokens of transcript in stukken (bestaat) | Live, ghost-tekst |
| `json_schema` | Gestructureerde uitvoer volgens een schema | §6 wijzigingslijst, B7, C4 |
| `languages` | Ondersteunde talen (bestaat) | Modeladvies, LID-routing |
| `max_audio_bytes` | Uploadlimiet (OpenAI: 25 MB) | Opknippen op VAD-grenzen |
| `diarize`, `timestamps` | Sprekers, woord-/segmenttijden | B5, historie |
| `local` | Draait op dit apparaat of in het LAN | Privacyregels, offline-modus |

Zonder `json_schema` valt de host terug op "antwoord als JSON" + validatie, en bij een mislukte validatie op de tekst zonder correctie.

**Terugvalketen**
Per rol (STT-live, STT-nauwkeurig, LLM per taak) een geordende lijst, bijv. STT: `transcribe-cpp/nemotron` → `transcribe-cpp/parakeet-110m`; LLM-cleanup: `litellm/gpt-4.1-mini` → `ollama/qwen3:4b` → geen.

| Fout | Actie |
|---|---|
| Niet bereikbaar, timeout, 5xx | Volgende in de keten (na één retry volgens `dint-net`) |
| 429 | `Retry-After` respecteren als dat binnen het budget past, anders de volgende |
| 401/403, ongeldige sleutel | Niet doorvallen naar een andere dienst met dezelfde gegevens; melding "Sleutel ongeldig" en de volgende in de keten |
| Capability ontbreekt (bijv. geen `vision`) | Overslaan zonder fout |
| Alles faalt (dictaat) | Tekst uit het laatste geslaagde stadium; LLM-stap overgeslagen; de gebruiker krijgt altijd tekst |
| Alles faalt (meeting, B4/B7) | Taak in de **wachtrij** (`processing_jobs`) met backoff; opnieuw zodra de provider of het netwerk terug is; status zichtbaar in historie en tray |

- Live cloud-STT valt terug op de lokale streaming-engine zonder de opname te onderbreken (03-tauri-network § WebSocket).
- Segmenten en dictaten bewaren `engine` en `model`, zodat zichtbaar is wat welke tekst maakte en later opnieuw transcriberen gericht kan.

**Koppeling aan PLAN**
| PLAN | Invulling |
|---|---|
| C1 | `llm-provider`-plugins: OpenAI-compatibel (incl. LiteLLM, OpenRouter, Groq, Ollama, LM Studio), Anthropic, Gemini, Apple Foundation Models; base-URL per provider; capability-vlaggen |
| C2 | `io.dint.cliproxy` als `llm-provider` (alleen tekst/beeld) |
| C3 | Per taak (cleanup, screenfix, samenvatting, command mode) en per modus een model + terugvalketen |
| B3/B4 | `speech-engine` lokaal of cloud; nauwkeurige pass via de wachtrij |
| D5 | De Dint Server is zowel `speech-engine` als `llm-provider` (één plugin `io.dint.server`) |

**Acceptatie**
- Instellingen tonen STT en LLM als twee aparte keuzes; een configuratie met lokale STT + CLIProxyAPI-LLM werkt, en CLIProxyAPI staat niet in de STT-lijst.
- Een LiteLLM-gateway zonder transcriptiemodel verschijnt niet als STT-provider; met `mode = audio_transcription` wel, na een geslaagde test.
- Met de netwerkverbinding uit en cloud-LLM ingesteld: dicteren werkt met lokale STT en regel-opschoning; een meeting-samenvatting komt in de wachtrij en loopt automatisch zodra het netwerk terug is.
- Met `stt.fallback_allow_cloud = false` stuurt een falende lokale engine nooit audio naar buiten (test met de offline-modus "Alleen lokaal" en een nep-STT-server die elk verzoek registreert).

---

#### Nieuw

**Extensiepunten en API (`crates/plugin`)**
| Wat | Inhoud |
|---|---|
| **NIEUW `speech-synth`** | `trait SpeechSynth { fn name(); fn voices() -> Vec<VoiceInfo>; fn speak(&self, text, opts) -> Result<Box<dyn Utterance>>; fn synthesize(&self, text, opts) -> Result<AudioChunk> }`. Process-protocol: `tts.voices`, `tts.synthesize` (antwoord: pad naar een tijdelijk WAV-bestand). Permissie: **NIEUW `speak`** |
| **NIEUW `audio-filter`** (alleen Rust) | `trait AudioFilter { fn sample_rate(); fn process(&mut self, frame: &mut [f32]) }`; ingebouwd `io.dint.rnnoise`. Werkt nooit op het archiefspoor. Permissie: `microphone` |
| **NIEUW `voice-mode`** (data-capability) | Plugin levert modi als TOML (`provides = [{ type = "voice-mode", file = "..." }]`) |
| `speech-engine` als process plugin | Protocol `speech.models`, `speech.transcribe { model, audio_path, sample_rate, options }` → `{ segments, language }`; later `speech.stream.*`. Audio als tijdelijk 16 kHz-WAV-bestand in de datamap van de plugin. Nodig voor `io.dint.whisper-rs` en `io.dint.piper` |
| `SpeechEngine` uitbreiden | `fn capabilities(&self) -> EngineCaps { local, streaming, diarize, langid, vocabulary, timestamps, max_audio_bytes }`; host weigert een niet-lokale engine zonder `send-audio` |
| `LlmProvider` uitbreiden | `fn stream(...)` (§8.1) en `ModelInfo` met `audio_in`, `json_schema`, `context_tokens` |
| `TranscribeOptions` uitbreiden | `prompt: Option<String>` (Whisper/cloud), `style: Verbatim/Clean` |
| `TextContext` uitbreiden | `voice_mode: Option<String>`; ook in het process-protocol (`context.voice_mode`) |
| Events | `dictation.cancelled` `{}`, `processing.queued` / `processing.failed` `{ job, kind }`, `language.detected` `{ language, confidence }` |

**Crates**
| Crate | Inhoud |
|---|---|
| **NIEUW `crates/media` (`dint-media`)** | Ogg Opus coderen/decoderen, WAV → Opus na verificatie, piek-cache, edit-lijst, `Player` (rodio), offline resampling (rubato) |
| **NIEUW `crates/stt-cloud` (`dint-stt-cloud`)** | `io.dint.openai-stt` (`/audio/transcriptions`, opknippen op VAD-grenzen) en realtime-engines op `dint-net::ws` |
| **NIEUW `crates/tts` (`dint-tts`)** | `io.dint.tts-native`: AVSpeechSynthesizer, WinRT/SAPI, speech-dispatcher |
| **NIEUW `crates/modes` (`dint-modes`)** | `VoiceMode`, regels per app, ingebouwde modi, TOML-import/export, keuze-logica (zonder UI, goed te testen) |
| `crates/engine` (uitbreiding) | `vad` (Silero via transcribe-cpp, `earshot` als terugval), `langid`, `turn`, diarisatie; Whisper-modellen in de catalogus (voor `sw`) |
| `crates/capture` (uitbreiding) | Tee archief/engine, `audio-filter`-keten, hot-plug |
| `crates/llm` (uit §4) | Providerregister, capability-probe, terugvalketen, LiteLLM-voorinstelling, `io.dint.llm-cleanup` |
| `crates/store` (uitbreiding) | Tabellen `audio_edits`, `processing_jobs`, `voice_modes`, `text_versions`; kolommen `engine`/`voice_mode` bij dictaten; `DictionaryEntry.kind/expansion/languages` |

**Afhankelijkheden (crates.io, 9 december 2026)**
| Crate | Versie | Licentie | Doel |
|---|---|---|---|
| `rodio` | 0.23.0 | MIT/Apache-2.0 | Afspelen (alleen feature `playback`) |
| `rubato` | 5.1.0 | MIT/Apache-2.0 | Offline resampling |
| `opus` | 0.4.0 (`opusic-sys` 0.7.9) | MIT/Apache-2.0 (libopus BSD-3) | Opus coderen/decoderen |
| `ogg` | 0.9.2 | BSD-3 | Ogg-container |
| `nnnoiseless` | 0.5.2 | BSD-3 | RNNoise (`default-features = false`) |
| `earshot` | 2.0.0 | MIT/Apache-2.0 | Lichte VAD-terugval |
| `objc2-avf-audio` | 0.3.2 | Zlib/Apache-2.0/MIT | TTS macOS |
| `windows` | 0.101.0 | MIT/Apache-2.0 | TTS Windows (WinRT/SAPI) |
| `speech-dispatcher` | 0.16.0 | LGPL-2.1/MIT/Apache-2.0 | TTS Linux (optioneel) |
| `whisper-rs` | 0.16.0 | Unlicense | Alleen in de optionele process plugin |
| `piper-rs` | 0.2.0 | MIT (maar espeak-ng GPL-3) | Alleen in de optionele, los te downloaden plugin |
| Niet gekozen | `voice_activity_detector` 0.2.1 (niet-standaard licentie, `ort` rc), `tts` 0.26.3 (verouderd), `opus-rs` 0.1.42 (te jong), `audiopus` 0.2.0 (sinds 2021 niet bijgewerkt) | | |

**Instellingen (nieuwe sleutels)**
- `stt.engine`, `stt.model`, `stt.live_model`, `stt.fallback` (lijst), `stt.fallback_allow_cloud` (standaard `false`), `stt.providers.<id>.base_url` (sleutel in de sleutelhanger).
- `llm.tasks.<cleanup|screenfix|summary|command>.{provider,model,fallback}`, `llm.cleanup.budget_ms` (2500), `llm.cleanup.max_length_change` (0,4), `llm.providers.<id>.{base_url,kind}` met `kind = openai|anthropic|gemini|litellm|cliproxy|server|apple`.
- `language.enabled` (bijv. `["nl","en"]`), `language.min_confidence` (0,6), `language.app_locks`.
- `dictation.auto_stop_ms` (2000), `dictation.trim_silence` (`true`), `audio.noise_suppression` (`false`), `audio.device` + `audio.device_name`, `audio.archive_codec` (`opus`|`wav`), `audio.opus_bitrate_dictation` (24000), `audio.opus_bitrate_meeting` (32000), `audio.keep_lossless` (`false`).
- `insertion.allow_paste` (`true`), `history.keep_audio` (`true`), `history.audio_retention_days` (14), `history.keep_cancelled` (`false`).
- `modes.default`, `modes.auto_select` (`true`), `shortcuts.mode_cycle`, `shortcuts.language_cycle`.
- `tts.engine`, `tts.voice`, `tts.rate`.
- `sync.items.<vocabulary|modes|preferences|dictations|meetings|meeting_audio|dictation_audio|speaker_profiles>` (standaarden zie de sync-tabel); elke instelling krijgt `scope = user|device`.

**Spike-aanvullingen (fase 0)**
- `spike-benchmark` uitbreiden: NL/EN code-switching, Swahili (Whisper large-v3-turbo vs cloud), effect van RNNoise en van rubato vs eigen resampler op de WER, biasing met 20 bedrijfsnamen.
- Diarisatie: levert transcribe-cpp spreker-embeddings voor "stemmen onthouden" (B5)?
- Opus: één bestand wordt gecodeerd, gedecodeerd en afgespeeld via rodio op 3 platforms, met seek.

**Correctie op 04-tauri-ops (voorstel)**
- `symphonia` 0.6.1 kent de Ogg-container maar **geen Opus-codec**. Opus decoderen gaat via het `opus`-crate; `symphonia` blijft voor wav, mp3, m4a/aac en flac.
