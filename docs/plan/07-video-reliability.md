### Video-opname en betrouwbaarheid

> **Context (bijgewerkt):** besluit #6 is genomen: **Tauri 2 + React/TypeScript** is de desktop-schil (PLAN §0, `apps/desktop`). Waar hieronder "GPUI-pad" staat, lees: *eigen crate zonder Tauri-plugin*. De framework-neutrale host-services blijven, zodat CLI, server en tests dezelfde code gebruiken.

Dit deel voegt **scherm- en video-opname** toe aan het plan (nieuwe scope; PLAN §3 kent tot nu toe alleen audio) en legt vast **hoe opnames betrouwbaar worden**: wat er gebeurt als een microfoon wegvalt, de laptop in slaap gaat, de schijf volloopt of de app crasht. Betrouwbaarheid is belangrijker dan UI-polish: een mooie app die één meeting kwijtraakt, verliest het vertrouwen van de gebruiker.

Uitgangspunten blijven: lokaal eerst, alles via plugins (besluit #12), geen Dint-cloud, `core` zonder I/O, platformcode achter extensiepunten met een fake voor tests (ARCHITECTURE-regels 1, 3 en 5).

**Wat er al staat of al gepland is (december 2026)**
- `crates/capture`: microfoon via `cpal` 0.18 (`CpalMicrophone`, `FakeMicrophone`), `rms_level`, `write_wav` (32-bit float). `AudioSource::open` levert alleen samples, **zonder tijdstempels en zonder foutmeldingen**: fouten in de cpal-error-callback worden nu alleen gelogd.
- `crates/store`: `meetings.status` (`recording`, `processing`, `ready`, `interrupted`, `failed`), `audio_files` met `track` (`microphone`, `system`, `mixed`), `Store::recover_interrupted()` zet `recording` bij het opstarten op `interrupted`.
- Al gepland in eerdere delen: `.part`-schrijven, `recover_partials()`, `check_space()` en bewaartermijn in `MediaStore` (02-tauri-data § File System); `upload_jobs` met hervatbare uploads (03-tauri-network § Upload); updater met testmatrix en "nooit tijdens een opname" (03 § Updater); single instance (01-tauri-shell § Single Instance, 04-tauri-ops § CLI); `processing_jobs` en terugvalketens voor providers (06-voice § AI-providers); `dint-exec` voor sidecars met checksum (04 § Externe programma's); `dint-probe` voor toestemmingen (04 § Systeeminformatie).

Crateversies gecontroleerd op crates.io op 9 december 2026.

---

#### Scherm- en video-opname

**Doel.** Een meeting, demo of uitleg opnemen als **scherm (+ optioneel webcam) met losse audiosporen**, daarna automatisch transcriberen, samenvatten en ondertitelen met dezelfde pijplijn als audio-meetings. Opnemen gebeurt **native in Rust**, niet via WebView-API's (`getDisplayMedia`/`MediaRecorder`): die geven geen systeemgeluid per app, geen hardware-encoder naar keuze, geen crash-bestendige bestanden en werken niet onder GPUI.

**Nieuwe functies (voorstel voor PLAN §3, blok E)**
| # | Functie | Fase |
|---|---|---|
| E1 | Schermopname: heel scherm, één venster, of een **regio** (overlay per monitor) | 6b |
| E2 | Webcam als **apart spoor**; beeld-in-beeld pas bij het exporteren | 6b |
| E3 | **Losse sporen:** microfoon, systeemgeluid, scherm, webcam; één gedeelde klok | 6b |
| E4 | **Hardware-encoding** (VideoToolbox, NVENC, Quick Sync, AMF, VA-API, Media Foundation) via de ffmpeg-sidecar | 6b |
| E5 | **Pauze/hervat** met een expliciete toestandsmachine | 4 (audio) / 6b (video) |
| E6 | **Transcriptie van video:** audiosporen door de bestaande `speech-engine` (B3/B4); geïmporteerde video via B12 | 6b |
| E7 | **Automatische ondertitels:** SRT en WebVTT uit de segmenten; optioneel als zacht spoor of ingebrand bij exporteren | 6b |
| E8 | **Herstel na crash:** gefragmenteerde bestanden, periodiek flushen, herstel bij het opstarten | 4 (audio) / 6b (video) |
| E9 | Exporteren als één MP4 (scherm + webcam-PiP + gemengde audio + ondertitels) | 6b |

**Bewust niet in 6b:** video op de telefoon, live streamen, bewerken (knippen gaat via de bestaande edit-lijst van `dint-media`, pas later voor video), cursor-effecten/zoom à la Screen Studio, video naar een LLM sturen.

##### Platformkeuzes

| Onderdeel | macOS | Windows | Linux |
|---|---|---|---|
| **Scherm/venster** | **ScreenCaptureKit** via `screencapturekit` 12.0.1 (MIT/Apache-2.0; features `macos_14_0`, `macos_15_0`). `SCShareableContent` → schermen/vensters/apps; `SCContentFilter` (scherm **zonder onze eigen vensters**, of één venster); `SCStreamConfiguration`: `pixelFormat` NV12 (`420v`), `minimumFrameInterval` 1/30, `showsCursor`, `queueDepth` 6, `sourceRect` voor een regio | **Windows.Graphics.Capture** via `windows-capture` 2.0.1 (MIT). `GraphicsCaptureItem` voor monitor of `HWND`; `IsBorderRequired = false` (Windows 11; Windows 10 toont een gele rand) en `IsCursorCaptureEnabled`. Frames als BGRA-texture → CPU-kopie → NV12 | **xdg-desktop-portal ScreenCast** via `ashpd` 0.14.3 (MIT): `CreateSession` → `SelectSources` (monitor/venster, `cursor_mode`, `persist_mode = 2` met `restore_token`) → `Start` → `OpenPipeWireRemote` (fd) → **`pipewire`** 0.10.1 (MIT) stream op de node-id; formaat NV12/BGRx, DMA-BUF later. X11 zonder portal: `xcap` 0.9.11 (Apache-2.0) als terugval |
| **Eigen vensters uitsluiten** | `SCContentFilter(excludingWindows:)` + `NSWindow.sharingType = .none` | `SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)` (Windows 10 2004+) via `windows` 0.101.0 | Niet mogelijk via de portal: de bedieningsbalk staat dan op een ander scherm of klapt in tot een stip |
| **Regio kiezen** | Eigen overlay per monitor (`WindowKind::PopUp`) → `sourceRect` | Eigen overlay per monitor → bijsnijden in Rust vóór het encoden | Portal kiest de monitor; daarna onze overlay voor de regio (layer-shell op KDE/wlroots; op GNOME geen layer-shell → regio kiezen in een voorbeeldvenster van de stream) |
| **Webcam** | **AVFoundation rechtstreeks** via `objc2-av-foundation` 0.3.2 (`AVCaptureVideoDataOutput`, tijdstempels op de host-klok). `nokhwa` heeft hier een AVFoundation-backend, maar levert geen capture-tijdstempels | `nokhwa` 0.10.11 (Apache-2.0), feature `input-msmf` | `nokhwa`, feature `input-v4l`; in Flatpak de **Camera-portal** (`ashpd`) → PipeWire-node |
| **Systeemgeluid** | Zoals **B1** (§5): Core Audio process tap. ScreenCaptureKit kan ook audio leveren (`capturesAudio`), maar we houden **één audiopad**, gedeeld met meetings. SCK-audio alleen als de spike aantoont dat sync daarmee duidelijk beter is | Zoals B1: WASAPI process loopback (build ≥ 20348) of loopback van het standaardapparaat | Zoals B1: PipeWire monitor-bron (de ScreenCast-portal levert geen audio) |
| **Microfoon** | Bestaande `io.dint.microphone` (cpal) | idem | idem |
| **Hardware-encoder** | `h264_videotoolbox` / `hevc_videotoolbox` | `h264_nvenc`, `h264_qsv`, `h264_amf`, `h264_mf` (generiek Media Foundation) | `h264_vaapi` (Intel/AMD), `h264_nvenc` |
| **Toestemming** | TCC "Schermopname" (`CGPreflightScreenCaptureAccess`/`CGRequestScreenCaptureAccess`; vaak herstart nodig). macOS 15 vraagt apps die zonder systeemkiezer opnemen periodiek om herbevestiging; `SCContentSharingPicker` (macOS 14+) vermijdt dat. Camera: `NSCameraUsageDescription` | Geen voor scherm. Camera: Instellingen → Privacy → Camera, inclusief "Bureaublad-apps toegang geven" | Portal-dialoog bij elke start, tenzij `restore_token` (persist mode 2). Camera: portal in Flatpak, anders `/dev/video*`-rechten |

##### Encoder: ffmpeg als gedownloade LGPL-sidecar

**Besluit:** video wordt gecodeerd door **ffmpeg als apart proces** (sidecar), gestart via `dint-exec`, aangestuurd met `ffmpeg-sidecar` 2.7.1 (MIT, **`default-features = false`**: geen eigen download van ongecontroleerde, vaak GPL-builds). Eén ffmpeg-proces **per videospoor**, zodat een vastgelopen encoder alleen dat spoor raakt.

| Optie | Oordeel |
|---|---|
| **ffmpeg-sidecar (LGPL-build, gedownload op verzoek)** | **Gekozen.** Eén pad voor alle hardware-encoders op drie platforms; crash van de encoder ≠ crash van de app; LGPL eenvoudig na te leven (apart programma, vervangbaar, broncode + configuratie gepubliceerd); ook bruikbaar voor nabewerking (remux, audio uit video halen, ondertitels inbranden, miniaturen) |
| `ffmpeg-next` 9.1.0 (libav* in het proces) | Nee: dynamisch linken van LGPL-bibliotheken in de app-bundle, lastige builds per platform, en een crash in een driver neemt de hele app mee |
| `gstreamer` 0.25.4 | Nee als standaard: runtime van ±100 MB op macOS/Windows, ingewikkeld verpakken, de goede H.264-software-encoder (x264) is GPL. Wel een mogelijke **`encoder`-plugin op Linux** later (`pipewiresrc` + `vaapih264enc`) |
| Native encoders (AVAssetWriter met `movieFragmentInterval`, Media Foundation via `windows-capture`) | Later als **extra `encoder`-plugins** (`io.dint.avf-encoder`, `io.dint.mf-encoder`) voor 4K zonder pijp-overhead. Niet in 6b: drie keer zoveel code om te onderhouden |
| `muxide` 0.5.0 (pure-Rust MP4-muxer) | Interessant voor een native pad later (muxen zonder ffmpeg); codeert zelf niet |

**Licentie en build**
- **Alleen LGPL-builds**: geen `--enable-gpl`, geen `--enable-nonfree`. Dus **geen** libx264/libx265/libfdk-aac. Toegestaan: VideoToolbox/AudioToolbox, NVENC (`nv-codec-headers`, MIT), Quick Sync (`libvpl`, MIT), AMF, VA-API, Media Foundation, libvpx en SVT-AV1 (BSD), libopus, ingebouwde AAC-encoder, libass (ISC) voor ondertitels.
- **Bron:** Windows en Linux: `lgpl`-varianten van BtbN/FFmpeg-Builds, of (voorkeur, reproduceerbaar) een eigen build in onze CI. macOS: **eigen build in CI** (er is geen betrouwbare LGPL-build van derden), gesigneerd en genotariseerd met ons Developer ID.
- **Distributie:** niet in de installer. Downloaden bij het eerste gebruik van video, via het ondertekende manifest van de updater (`sidecars.ffmpeg`: versie + sha256 per platform, zoals CLIProxyAPI in 03-tauri-network). Opslaan in `<datamap>/tools/ffmpeg/<versie>/`. Licentietekst en een link naar de exacte broncode + configure-regel staan in Instellingen → Over → Licenties.
- **ffmpeg van PATH** (04-tauri-ops § Externe programma's) blijft voor import (B12). Voor video-opname alleen na een capability-test (`-encoders`, `-hwaccels`, één seconde test-encode) en een waarschuwing als het een GPL-build is.
- **Software-terugval zonder hardware-encoder:** VP9 (libvpx) of AV1 (SVT-AV1) in MKV/WebM, royaltyvrij. H.264 alleen via hardware-encoders, waarvan de OS- of driverleverancier de patentlicentie draagt. **Open punt:** laten toetsen of dit voor alle distributiekanalen klopt (§12).

**Encoder kiezen:** bij het eerste gebruik `ffmpeg -hide_banner -encoders` plus een test-encode van 1 s per kandidaat, in deze volgorde: macOS VideoToolbox; Windows NVENC → QSV → AMF → MF; Linux VA-API → NVENC; daarna software (VP9). Het resultaat wordt bewaard met driver- en ffmpeg-versie en opnieuw getest na een update.

**Standaarden:** maximaal 1080p (Retina wordt geschaald), 30 fps (15 fps voor "presentatie"), H.264 High, VBR ±4 Mbit/s → **±1,8 GB per uur** schermspoor; webcam 720p30 ±2 Mbit/s → ±0,9 GB/uur. 4K30 is in te stellen, maar niet standaard: NV12 via de pijp is dan ±370 MB/s.

##### Sporen, containers en klok

**Elk spoor een eigen bestand** (zoals audio nu al per spoor gaat): een kapot of gestopt spoor raakt de andere niet, en elk spoor wordt los hersteld.

```
<datamap>/
├── audio/YYYY/MM/<id>-microphone.wav(.part)     bestaand (B10), daarna Ogg Opus (06-voice)
├── audio/YYYY/MM/<id>-system.wav(.part)
├── video/YYYY/MM/<id>-screen.mp4(.part)         NIEUW: gefragmenteerde MP4, H.264
├── video/YYYY/MM/<id>-webcam.mp4(.part)
└── video/YYYY/MM/<recording-id>.session.json    NIEUW: zelfbeschrijvend manifest voor herstel
```
- `video/` staat naast `audio/` en valt onder dezelfde `MediaStore` (relatieve paden, scopes, schijfruimte, bewaartermijn). Dit vervangt de notitie "Video: nu niet bouwen" in 02-tauri-data.
- **Tijdens het opnemen: gefragmenteerde MP4.** ffmpeg schrijft naar **stdout** (`-movflags +frag_keyframe+empty_moov+default_base_moof -frag_duration 2000000 -f mp4 pipe:1`) en **Rust schrijft het bestand**. Daardoor bepalen wij wanneer er geflusht wordt, zien we elke fragmentgrens (`moof`+`mdat`, gelezen met `mp4-atom` 0.17.1) en controleren we schijfruimte per write. GOP = 2 s, gelijk aan de fragmentlengte, dus elk fragment begint met een keyframe.
- **Bij het afronden:** remux zonder hercoderen (`-c copy -movflags +faststart`) naar een gewone MP4 die overal afspeelt, daarna `sha256` en hernoemen. MKV alleen bij de software-terugval (VP9/AV1).
- **Audio blijft WAV** tijdens het opnemen (B10), zoals gepland in 02-tauri-data en 06-voice. Let op: `write_wav` schrijft nu 32-bit float (±230 MB per uur per spoor bij 16 kHz). De 115 MB/uur in 02-tauri-data geldt voor 16-bit. Voor de schijfschatting tellen we de echte waarde.
- **Exporteren (E9):** ffmpeg combineert scherm, webcam (beeld-in-beeld, positie instelbaar), een gemengde audio (mic + systeem, met `amix`) en optioneel ondertitels (zacht spoor `mov_text` of ingebrand met `subtitles`) tot één MP4 (H.264 + AAC).

**Gedeelde klok en A/V-sync**
1. **`RecordingClock`**: één monotone klok per opname (`std::time::Instant`; onder de motorkap `mach_absolute_time`, `QueryPerformanceCounter`, `CLOCK_MONOTONIC`). Nulpunt `t0` = start van `Recording`.
2. **Elke bron stempelt met de eigen hardwaretijd**, die naar de klok wordt omgerekend: ScreenCaptureKit en AVFoundation `CMSampleBuffer`-PTS (host-klok = `mach_absolute_time`), WGC `SystemRelativeTime` (QPC), PipeWire `spa_meta_header.pts`, cpal `InputCallbackInfo::timestamp().capture`. Bij bronnen zonder tijdstempel (`nokhwa`) stempelen we bij aankomst; de fout is dan ±1 frame.
3. **Audio is de maatstaf** binnen een audiospoor: de mediatijd is het aantal samples gedeeld door de samplerate. Elke 10 s wordt een **sync-punt** `(mediatijd, kloktijd)` gelogd. Drift > 20 ms → de resampler wordt een fractie bijgestuurd (zonder hoorbaar effect). Zo blijven mic, systeemgeluid en video samen binnen één frame.
4. **Video wordt constante framerate** via een **frame-pacer** in Rust: op elke kloktick (1/30 s) gaat het nieuwste frame naar de encoder. Ontbreekt er een nieuw frame (schermopname levert alleen frames bij verandering), dan herhaalt de pacer het vorige frame. Daardoor ligt de PTS van elk videoframe vast als `tick × 1/fps`, en sluiten video en audio aan zonder dat er tijdstempels door de pijp hoeven.
5. **Gaten** (pauze, apparaatwissel, slaapstand) worden per spoor vastgelegd in `track_events`. In audio vullen we stilte aan zodat de sporen gelijk lopen; in video herhaalt de pacer het laatste frame of toont hij een zwart frame met "bron niet beschikbaar".
6. **Doel:** afwijking tussen audio en video ≤ 40 ms over 2 uur (binnen de lipsync-tolerantie van ITU-R BT.1359).

**Terugdruk:** tussen capture en encoder zit een begrensde wachtrij (8 frames). Loopt de encoder achter, dan **valt de pacer frames weg** (gelogd als `dropped_frames`), maar de capture-callback blokkeert nooit. **Audio wordt nooit weggegooid.**

##### Regio kiezen

- Een **transparant, randloos overlay-venster per monitor** (GPUI `WindowKind::PopUp` op macOS/Windows/X11, layer-shell op KDE/wlroots), boven alles, niet-activerend, uitgesloten van de opname. Slepen tekent een rechthoek met de afmetingen in pixels; Enter bevestigt, Esc annuleert. Klikken op een venster selecteert dat venster (macOS/Windows via `SCShareableContent`/`EnumWindows`).
- Coördinaten in **fysieke pixels per monitor** (DPI per monitor verschilt). In v1 ligt een regio op één monitor.
- Vooraf instelbaar: 16:9-verhouding vergrendelen, vaste maten (1280×720, 1920×1080), "laatste regio".
- Linux/Wayland: eerst de portal (monitor kiezen), daarna de regio-overlay of, op GNOME, een voorbeeldvenster om bij te snijden.

##### Pauze en hervat

- Pauze = **niets opnemen** (privacy). Bronnen blijven tot 5 minuten open voor snel hervatten; daarna worden ze gesloten zodat ook het OS-opnamelampje uitgaat. Bij hervatten gaan ze weer open, en dan loopt de **Arming-controle** opnieuw voor de bronnen.
- In de bestanden is de pauze **weggeknipt** (continue tijdlijn). De pauzes staan in `track_events`, zodat transcript en notities op de juiste plek blijven.
- Toestanden en overgangen: zie het diagram onder **Betrouwbaarheid van opnames**.

##### Transcriptie en ondertitels

- **Video-opname:** de audiosporen gaan door de bestaande pijplijn (live B3, nauwkeurig B4, sprekers B5, samenvatting B7). Er is geen aparte videotranscriptie. De tijden van segmenten liggen op de tijdlijn van de opname en vallen dus samen met de video.
- **Geïmporteerde video** (`.mp4`, `.mov`, `.mkv`, `.webm`): ffmpeg haalt de audio eruit (bestaand sjabloon uit 04-tauri-ops, `-vn -ac 1 -ar 16000`) → B12. De video blijft gekoppeld voor afspelen en exporteren.
- **Ondertitels (E7):** ingebouwde `exporter` `io.dint.subtitles` en `dint-voice transcribe --format srt|vtt` (bestaat al in 04-tauri-ops). Regels: maximaal 42 tekens per regel, 2 regels, 1–7 s per blok, splitsen op woordtijden als het model die levert (`timestamps`), anders op leestekens. WebVTT met sprekers (`<v Bart>`). Alleen `final`-segmenten. Eigen kleine writer (±150 regels, met snapshot-tests); geen crate nodig (`subparse` 0.7.0 is MPL-2.0 en sinds 2021 niet bijgewerkt).
- Optioneel bij exporteren: ondertitels als zacht spoor (`mov_text`) of ingebrand (`subtitles`-filter, libass).

##### Extensiepunten en permissies

| Extensiepunt | Trait (schets) | Ingebouwd | Permissie |
|---|---|---|---|
| **NIEUW `video-source`** (alleen Rust) | `trait VideoSource { fn name(); fn kind() -> VideoKind /* Screen, Window, Region, Webcam */; fn targets() -> Result<Vec<VideoTarget>>; fn open(&self, target: &VideoTarget, cfg: &VideoConfig, sink: VideoSink, events: SourceEventSink) -> Result<Box<dyn VideoStream>>; fn health() -> Health }`. `VideoFrame { pts_ns, width, height, format: Nv12/Bgra, planes, strides }` | `io.dint.screen-macos` (SCK), `io.dint.screen-windows` (WGC), `io.dint.screen-linux` (portal + PipeWire, X11-terugval), `io.dint.webcam` (AVFoundation / nokhwa) | **NIEUW `screen-record`** (Screen/Window/Region), **NIEUW `camera`** (Webcam) |
| **NIEUW `encoder`** (alleen Rust) | `trait VideoEncoder { fn name(); fn probe(&self) -> Result<EncoderCaps /* codecs, hw, containers, max_size, fragmented */>; fn start(&self, job: EncodeJob) -> Result<Box<dyn EncodeSession>> }`; `EncodeSession { push(frame) -> Backpressure, finish() -> EncodedTrack }`. De host geeft het uitvoer-handle; een encoder kiest zelf geen paden | `io.dint.ffmpeg-encoder`; later `io.dint.avf-encoder`, `io.dint.mf-encoder`, `io.dint.gst-encoder` | `screen-record` (een encoder ziet elk frame); webcamframes alleen met `camera` |
| `audio-source` (uitbreiding) | `open_ex(..., sink: AudioPacketSink, events: SourceEventSink)` met standaardimplementatie over `open`. `AudioPacket { samples, capture_ns }`; `SourceEvent::{DeviceLost, Stalled, FormatChanged, PermissionRevoked, Recovered}` | bestaande microfoon, B1-backends | ongewijzigd |
| `exporter` (uitbreiding) | `MeetingExport` krijgt optioneel `video: [{ path, kind, codec, duration_ms }]`, alleen met `send-audio` | `io.dint.subtitles` (alleen tekst) | `send-audio` geldt voortaan voor **audio én video** (naam blijft voor compatibiliteit) |

Video-bronnen en encoders zijn, net als `audio-source`, latentiekritisch en OS-gebonden. Daarom alleen ingebouwde Rust-plugins tot er WASM-plugins zijn.

**Nieuwe events:** `recording.state_changed` `{ recording, state, reason }`, `recording.source_changed` `{ recording, track, kind, status }` (geen inhoud, geen toestemming nodig), `recording.ready` `{ meeting, recording, tracks }`.

##### Databaseschema (nieuwe migratie, nummer volgt bij het mergen)

```sql
-- Eén opnamesessie (audio-meeting of video). Een meeting kan meerdere sessies hebben
-- (bijv. "verder opnemen" na een crash); meeting_offset_ms plaatst ze op de tijdlijn.
CREATE TABLE recordings (
    id                BLOB PRIMARY KEY NOT NULL,           -- UUIDv7, ook in bestandsnamen
    meeting_id        BLOB NOT NULL REFERENCES meetings(id) ON DELETE CASCADE,
    kind              TEXT NOT NULL CHECK (kind IN ('audio', 'screen', 'webcam', 'screen_webcam')),
    state             TEXT NOT NULL CHECK (state IN ('arming', 'recording', 'paused', 'finalizing',
                                                     'done', 'failed', 'interrupted')),
    device_id         TEXT NOT NULL,                       -- dit apparaat (sync-sleutel)
    request_id        BLOB UNIQUE,                         -- idempotente start (zie Betrouwbaarheid)
    meeting_offset_ms INTEGER NOT NULL DEFAULT 0,
    started_at        INTEGER NOT NULL,
    ended_at          INTEGER,
    duration_ms       INTEGER NOT NULL DEFAULT 0,          -- zonder pauzes
    stop_reason       TEXT CHECK (stop_reason IN ('user', 'disk_full', 'all_sources_lost', 'sleep',
                                                  'shutdown', 'error', 'recovered')),
    error_code        TEXT,                                -- stabiele code, bijv. E_ENCODER_EXITED
    recovered         INTEGER NOT NULL DEFAULT 0,
    updated_at        INTEGER NOT NULL
) STRICT;
-- Hooguit één actieve opname per apparaat, afgedwongen door de database zelf.
CREATE UNIQUE INDEX recordings_one_active ON recordings(device_id)
    WHERE state IN ('arming', 'recording', 'paused', 'finalizing');
CREATE INDEX recordings_meeting ON recordings(meeting_id);

CREATE TABLE video_files (
    id            BLOB PRIMARY KEY NOT NULL,
    recording_id  BLOB NOT NULL REFERENCES recordings(id) ON DELETE CASCADE,
    relative_path TEXT NOT NULL UNIQUE,                    -- t.o.v. de mediamap: video/YYYY/MM/...
    container     TEXT NOT NULL CHECK (container IN ('mp4', 'mkv', 'webm')),
    codec         TEXT NOT NULL,                           -- h264, hevc, vp9, av1
    encoder       TEXT NOT NULL,                           -- bijv. h264_videotoolbox
    width         INTEGER NOT NULL,
    height        INTEGER NOT NULL,
    fps_num       INTEGER NOT NULL,
    fps_den       INTEGER NOT NULL,
    duration_ms   INTEGER NOT NULL DEFAULT 0,
    bytes         INTEGER NOT NULL DEFAULT 0,
    sha256        TEXT,                                    -- gezet bij afronden
    created_at    INTEGER NOT NULL
) STRICT;

-- Eén rij per spoor; verwijst naar een audio- of videobestand.
CREATE TABLE tracks (
    id              BLOB PRIMARY KEY NOT NULL,
    recording_id    BLOB NOT NULL REFERENCES recordings(id) ON DELETE CASCADE,
    kind            TEXT NOT NULL CHECK (kind IN ('microphone', 'system', 'mixed', 'screen', 'webcam')),
    audio_file_id   BLOB REFERENCES audio_files(id) ON DELETE SET NULL,
    video_file_id   BLOB REFERENCES video_files(id) ON DELETE SET NULL,
    source          TEXT NOT NULL,                         -- capability-id, bijv. io.dint.microphone/default
    device_id       TEXT,
    device_name     TEXT,
    start_offset_ns INTEGER NOT NULL DEFAULT 0,            -- t.o.v. t0 van de RecordingClock
    status          TEXT NOT NULL CHECK (status IN ('active', 'degraded', 'ended', 'failed')),
    CHECK (audio_file_id IS NULL OR video_file_id IS NULL)
) STRICT;
CREATE INDEX tracks_recording ON tracks(recording_id);

-- Gaten, pauzes, apparaatwissels en sync-punten per spoor (append-only).
CREATE TABLE track_events (
    seq          INTEGER PRIMARY KEY,
    recording_id BLOB NOT NULL REFERENCES recordings(id) ON DELETE CASCADE,
    track_id     BLOB REFERENCES tracks(id) ON DELETE CASCADE, -- NULL = hele opname
    clock_ns     INTEGER NOT NULL,                         -- RecordingClock
    media_ms     INTEGER,                                  -- positie in het bestand
    kind         TEXT NOT NULL CHECK (kind IN ('pause', 'resume', 'gap_start', 'gap_end', 'device_switch',
                                               'sync', 'silence', 'clipping', 'dropped_frames',
                                               'sleep', 'wake', 'permission_revoked')),
    detail       TEXT NOT NULL DEFAULT '{}'                -- JSON, zonder inhoud of transcripttekst
) STRICT;
CREATE INDEX track_events_recording ON track_events(recording_id, clock_ns);
```
- `meetings.status` blijft het grove overzicht (`recording` geldt ook tijdens een pauze). De fijne toestand staat in `recordings.state`.
- `Store::recover_interrupted()` wordt uitgebreid: `recordings` in `arming`/`recording`/`paused`/`finalizing` → `interrupted`, en per sessie een herstel-job in `processing_jobs` (06-voice).
- `dint-core`: `RecordingState`, `RecordingKind`, `TrackKind` (bestaand `Track` blijft voor audio), `TrackEventKind`, plus de pure overgangsfunctie (zie diagram).

##### Nieuwe crate `crates/video` (`dint-video`)

| Module | Inhoud |
|---|---|
| `source/` | `video-source`-plugins: `macos.rs` (SCK + AVFoundation), `windows.rs` (WGC + nokhwa/MSMF), `linux.rs` (portal + PipeWire, `xcap`-terugval, nokhwa/V4L2), `fake.rs` (`ScriptedVideoSource`: testbeeld met framenummer + flits op vaste tijden) |
| `pacer.rs` | Frame-pacer (CFR op de `RecordingClock`), begrensde wachtrij, frames wegvallen, BGRA→NV12, bijsnijden |
| `encode/` | `io.dint.ffmpeg-encoder`: argument-sjablonen, encoder-probe, stdout → `FragmentWriter`; `fake.rs` (`FakeEncoder`, kan op frame N "crashen") |
| `fmp4.rs` | Fragmentgrenzen herkennen, afgekapt bestand herstellen tot het laatste volledige fragment (`mp4-atom`) |
| `region.rs` | Pure logica voor regio's (fysieke pixels, DPI, clampen, verhoudingen), zonder UI |
| `subtitles.rs` | SRT/WebVTT-writer en de regels voor het opknippen in blokken |
| `export.rs` | Combineren tot één MP4 (PiP, `amix`, ondertitels) |

Afhankelijk van `dint-plugin`, `dint-core`, `dint-capture` (sessie en klok) en `dint-exec`. **Niet** van GPUI: de regio-overlay zelf is UI in `apps/desktop` en gebruikt alleen `region.rs`.

##### Fase 6b: Scherm- en video-opname (na fase 6)

Na fase 6, omdat video **alle drie de platformbackends** nodig heeft en voortbouwt op meetings (fase 4–5) en de sidecar-infrastructuur (updater, `dint-exec`). Vóór fase 7 (telefoon), zodat de desktop af is voordat de telefoon begint.

| Onderdeel | Duur |
|---|---|
| Spike in fase 0 (`spike-video`, zie **Nieuw**) | +0,5 week (in fase 0) |
| `dint-video` basis: `video-source`/`encoder`-API, pacer, fMP4-writer, herstel, fakes | 1 week |
| macOS: SCK, AVFoundation-webcam, eigen vensters uitsluiten, regio-overlay; LGPL-ffmpeg-build in CI + signing | 1 week |
| Windows: WGC, webcam, encoder-probe (NVENC/QSV/AMF/MF) | 0,75 week |
| Linux: portal + PipeWire, `restore_token`, X11-terugval, V4L2/Camera-portal, VA-API | 1 week |
| UI: bron kiezen, bedieningsbalk, afspelen met transcript, ondertitels, exporteren | 0,75 week |
| Testmatrix, sync-meting en duurtests op drie platforms | 0,5 week |
| **Totaal** | **5 weken** (+0,5 week spike) |

Het totaal van PLAN §10 gaat daarmee van ±10–11 naar **±11,5–12 maanden**. Video staat niet op het kritieke pad: fase 6b kan ook na fase 8 komen, of parallel aan fase 7–8 als er twee ontwikkelaars zijn.

---

#### Betrouwbaarheid van opnames

**Kern:** een opname mag **nooit stil mislukken** en **nooit verloren gaan**. Elke fout leidt tot (1) een zichtbare melding, (2) zo veel mogelijk doorgaan, en (3) een geldig bestand op schijf. Deze laag krijgt voorrang boven UI-polish: **+1,5 week in fase 4** (de opnamesessie, preflight, gaten en bronwissel, slaap/wake, schijfwacht, fault-injection-harness). Die tijd komt uit fase 10 (polish), niet uit de tests.

**Opbouw**
- **`RecordingSession`** in `crates/capture` (`session.rs`): voert de toestandsmachine uit, beheert sporen (`TrackWriter`-trait: WAV-writer in `capture`, video-writer in `dint-video`), bewaakt bronnen, schijf en energie. Eén sessie voor audio-meetings (fase 4) en video (fase 6b). Ook dictaten gebruiken de preflight en bronbewaking, maar zonder sessiebestand.
- **Pure toestandsmachine** in `dint-core` (`recording.rs`): `fn transition(state, event) -> Result<(State, Vec<Action>)>`. Geen I/O, dus volledig te testen (ook met property-tests) en herbruikbaar in `mobile-core`.
- **`dint-testkit`** (alleen dev-dependency): `ScriptedAudioSource`, `ScriptedVideoSource`, `FakeClock`, `FakePower`, `FakeSpace`, `FaultyWriter` (ENOSPC/EIO op byte N, trage fsync), `FakeEncoder`, `FakeProvider`, failpoints via `fail` 0.5.1 achter feature `failpoints` (alleen in testbuilds).
- **Stabiele foutcodes** (`E_MIC_LOST`, `E_DISK_LOW`, ...) in logs, UI en meldingen (04-tauri-ops § Logging).

**Per onderdeel**

| Onderdeel | Detectie | Gedrag | Feedback | Crate | Testaanpak |
|---|---|---|---|---|---|
| **Microfoon losgekoppeld** | cpal-error-callback (apparaat niet beschikbaar) → `SourceEvent::DeviceLost`; **watchdog**: 500 ms geen callback → `Stalled`; apparaatlijst-meldingen (macOS `kAudioHardwarePropertyDevices`, Windows `IMMNotificationClient`, PipeWire-registry) | Sessie blijft in `Recording`; het spoor gaat naar `degraded`. `gap_start`, stilte aanvullen zodat de sporen gelijk lopen, 3× opnieuw openen (250 ms, 1 s, 2 s), daarna wisselen volgens het beleid (zie Bluetooth). Komt het apparaat terug → terugwisselen bij de volgende stilte (VAD) | Overlay en tray **oranje**; melding "Microfoon 'Jabra' losgekoppeld · verder met MacBook-microfoon"; het gat is zichtbaar op de tijdlijn en in het transcript ("[geen audio 00:12]") | `capture` (`StreamSupervisor`, `DeviceWatcher`) | `ScriptedAudioSource` met script `Disconnect@3s, Reconnect@8s`: WAV loopt door, lengte = kloktijd ±10 ms, `track_events` bevat `gap_start/gap_end`, geen panic. Handmatig: USB-microfoon eruit trekken op 3 OS'en |
| **Bluetooth-headset valt weg** | Als hierboven, plus wissel van standaardapparaat en **`FormatChanged`** (A2DP → HFP: 48 → 16/8 kHz) | Wisselvolgorde: gekozen apparaat (op id, dan naam) → systeemstandaard → ingebouwde microfoon. Resampler opnieuw opzetten zonder de uitvoersnelheid te veranderen. `device_switch` in `track_events`. Systeemgeluid via loopback van het standaardapparaat (Windows 10) **volgt de nieuwe uitvoer**; process tap/process loopback in de spike controleren | Melding met de naam van het nieuwe apparaat en knop "Ander apparaat…"; vooraf een waarschuwing dat HFP de kwaliteit verlaagt (06-voice) | `capture` | Fake met `FormatChanged 48k→16k` midden in een spoor: uitvoer blijft 16 kHz, geen klik > -20 dBFS op de overgang, sync-punten blijven binnen 20 ms. Handmatig: AirPods/Jabra uitzetten tijdens een meeting (macOS, Windows, Linux/PipeWire) |
| **Invoerniveau vooraf controleren** | **Preflight-meter** in `Arming` (RMS + piek in dBFS per bron, met de bestaande `rms_level`); tijdens de opname een `LevelMonitor` per spoor | Microfoon < -60 dBFS gedurende **5 s** → waarschuwing, geen stop. **Exact digitale nul** → apart geval: dempen, privacy-schakelaar of een geweigerde toestemming (macOS levert dan stilte). Clipping (> -1 dBFS, > 1 % van de samples) → waarschuwing. Systeemgeluid: stilte is normaal, alleen een waarschuwing na 30 s stilte terwijl een call gedetecteerd is (B8) | Meter in de bedieningsbalk; "We horen niets via 'MacBook-microfoon'. Gedempt?" met de knoppen "Wissel" en "Negeren voor deze opname"; `silence`/`clipping` in `track_events` | `capture` (`LevelMonitor`); UI in `apps/desktop` | Fake bronnen met stilte, nullen, ruis en clipping; `FakeClock` voor de 5-secondengrens; property-test: geen waarschuwing bij spraak met pauzes < 5 s |
| **Slaapstand/wake** | macOS `NSWorkspace` `willSleep`/`didWake` (`objc2-app-kit`); Windows `WM_POWERBROADCAST` (`PBT_APMSUSPEND`/`PBT_APMRESUMEAUTOMATIC`); Linux logind `PrepareForSleep` (`zbus` 6.6.0) met een **delay-inhibitor** om af te ronden | Tijdens een opname: **idle-slaap tegenhouden** (`keepawake` 0.6.1: IOPMAssertion / `SetThreadExecutionState` / logind-inhibit) en **App Nap uit** (macOS). Bij echte slaap (deksel dicht): `Recording → Paused` (reden `sleep`), alle writers flushen en fsyncen. Na wake **niet stil hervatten** (privacy): vragen "Hervatten / Afronden"; na 10 min zonder antwoord → `Finalizing`. Instelling `recording.after_wake = ask \| resume \| finalize` | Melding en bedieningsbalk "Gepauzeerd door slaapstand"; tray **geel** | `dint-shell::power` (nieuw: `PowerEvents`, `KeepAwake`); sessie in `capture` | Trait `PowerEvents` met `FakePower` (`WillSleep`, `DidWake` na 2 uur): toestanden en fsync-aanroepen controleren. Handmatig: `pmset sleepnow`, `rundll32 powrprof.dll,SetSuspendState 0,1,0`, `systemctl suspend`, deksel dicht |
| **Weinig schijfruimte** | **Preflight**: `fs4::available_space` op de mediamap tegen een schatting (bitrate × geplande duur; standaard 2 uur). **Monitor**: elke 30 s (video) of 60 s (audio), plus elke write-fout (`ENOSPC`, `EIO`, verdwenen externe schijf) | Waarschuwen onder 30 min resterende opnametijd. **Veilig stoppen** bij < max(500 MB, 2 min opname) met video, of < 200 MB met alleen audio: `Finalizing` met `stop_reason = disk_full`. Eerst stopt video (grootste verbruiker) en loopt audio door; daarna alles. Een write-fout leidt meteen tot afronden van wat er is | Vooraf: "Genoeg ruimte voor ±1 u 20 min". Tijdens: "Nog 25 min ruimte". Na het stoppen: melding met link naar Opslag | `store::media` (`check_space`, uit 02-tauri-data) + `capture` (`DiskGuard`) | `FakeSpace` met aflopende waarden; `FaultyWriter` met ENOSPC op byte N → geldig WAV/MP4 tot het laatste fragment. CI: kleine volumes (Linux `tmpfs size=64m`, macOS `hdiutil create -size 64m`, Windows VHD) |
| **Onafgemaakte opnames na een crash** | Bij het opstarten (vóór de UI): `recordings` in een actieve toestand, `.part`-bestanden, `*.session.json` zonder rij | **Vooraf beperken:** WAV-header elke 2 s bijwerken, `sync_data` elke 10 s; video in fragmenten van 2 s, door Rust geschreven en geflusht; `session.json` naast de bestanden (sporen, paden, klok, samplerate, fps), zodat herstel ook werkt als de laatste SQLite-commit verloren is (WAL + `synchronous=NORMAL`). **Herstel:** WAV-header uit de bestandsgrootte (bestaand plan), fMP4 afkappen tot het laatste volledige fragment en remuxen, rijen aanvullen, `interrupted` → herstel-job → `done` (`recovered = 1`) of `failed`. Daarna het nauwkeurige transcript (B4) | "Opname van 14:02 hersteld (42 min; hooguit de laatste 2 s ontbreken)" met "Openen" en "Verder opnemen" (nieuwe sessie in dezelfde meeting) | `capture` + `video` (`fmp4.rs`) + `store` (`recover_interrupted`, `recover_partials`) | **Kill-harness**: subproces neemt op met fakes, `SIGKILL`/`TerminateProcess` op een willekeurig moment (100 runs per OS in CI) → herstel geeft afspeelbare bestanden met lengte ≥ kloktijd − 2 fragmenten. **Stroomuitval-simulatie**: bestanden op willekeurige bytes afkappen en de laatste SQLite-transactie terugdraaien. `cargo fuzz` op de fMP4-herstelparser |
| **AI-provider niet beschikbaar** | Terugvalketen en foutklassen uit 06-voice (timeout, 5xx, 429, 401) | **Opnemen hangt nooit van een provider af.** Live cloud-STT valt terug op lokaal zonder onderbreking; nauwkeurige transcriptie en samenvatting gaan naar `processing_jobs` met backoff (1 min → 1 uur, met jitter); nooit automatisch van lokaal naar cloud (`stt.fallback_allow_cloud`) | Meetingstatus "Wacht op AI-provider (opnieuw om 14:32)"; tray-badge; knop "Nu opnieuw" of "Lokaal model gebruiken" | `llm`, `engine`, `store` (`processing_jobs`) | `FakeProvider` met scripts (5xx, 429 met `Retry-After`, hangen, ongeldige sleutel); de opname loopt door en de job loopt zodra de fake weer antwoordt |
| **Offline transcriptie** | `dint-net`-modus "Alleen lokaal" of geen netwerk; preflight: staan de lokale modellen er (sha256)? | Lokaal is standaard. Ontbreekt het model en is er geen netwerk: **toch opnemen**, transcriptie in de wachtrij tot het model er is. Nooit een opname weigeren vanwege transcriptie | Vooraf "Model 'Parakeet' ontbreekt; opname wordt later getranscribeerd" | `engine` (modelbeheer), `capture` (preflight) | CI-job zonder netwerk (Linux `unshare -n`; elders een netclient-fake die elk verzoek laat falen en registreert): volledige meeting → transcript + lokale samenvatting of een samenvatting in de wachtrij; nul uitgaande verzoeken |
| **Mislukte uploads opnieuw** | `upload_jobs` (03-tauri-network): netwerkfouten, offsets, hashcontrole | Hervatbaar (iroh-blobs / tus), backoff 1 min → 1 uur met jitter, **geen maximaal aantal pogingen**; na 24 uur zichtbaar als probleem. Pas uploaden na het afronden; video in stukken van 8 MB; **nooit tijdens een opname concurreren om schijf-I/O** (pauzeren of gelimiteerd). Lokaal pas verwijderen na een bevestigde hash op het doel | Per meeting: "Gesynchroniseerd", "Wacht (offline)", "Mislukt: opnieuw om …"; tray-teller | `sync` | Fake doel dat de verbinding op willekeurige offsets verbreekt (proptest op offsets); app killen midden in een upload → hervat, eindhash klopt; dubbel in de wachtrij → één object |
| **Dubbele opnames voorkomen** | Drie lagen: (1) **single instance** (01-tauri-shell / 04-tauri-ops: één proces per datamap); (2) **opnamelock**: exclusieve `fs4`-lock op `<datamap>/run/recording.lock` zolang een sessie actief is, plus de **partiële unique index** `recordings_one_active`; (3) **idempotente id's**: elke startopdracht (sneltoets, tray, CLI, deep link, B8) draagt een `request_id` (UUIDv7) | Een tweede `start` met dezelfde `request_id` geeft de bestaande sessie terug; een andere `start` tijdens een opname → "Er loopt al een opname" (CLI exitcode 5). Toggle-sneltoets 300 ms ontdenderd. Opname-id's zijn UUIDv7 en staan in de bestandsnamen, dus upload/sync is idempotent (server upsert op id, dedupe op BLAKE3) | Bij een geweigerde start: de lopende opname naar voren met de tekst "loopt al sinds 14:02" | `capture` (sessie, lock), `store` (index), `ipc`/`shell` (single instance) | 50 gelijktijdige `start`s uit threads en via IPC → precies één sessie; twee processen op dezelfde datamap → het tweede krijgt exitcode 5; property-test op willekeurige reeksen van start/stop/toggle |
| **Audio- en videoklok synchroon** | Sync-punten elke 10 s (`mediatijd`, `kloktijd`) per spoor; drift berekend in ppm | Audio bijsturen bij drift > 20 ms (resampler-ratio); video CFR via de pacer; gaten aangevuld (zie **Gedeelde klok**). Na afloop een **sync-controle**: maximale afwijking opgeslagen in `recordings` (detail) | Alleen bij een probleem: "Audio en beeld liepen tot 120 ms uit elkaar; gecorrigeerd bij exporteren" | `capture` (klok, sync-punten), `video` (pacer) | **Klapbord-test**: `ScriptedVideoSource` + `ScriptedAudioSource` maken op vaste tijden een flits en een piep, met een kunstmatige klokdrift van 200 ppm over 2 uur (`FakeClock`). Na encoden de flits en de piep zoeken: afwijking ≤ 40 ms. Op echte hardware: een sync-testvideo afspelen en opnemen (scherm + systeemgeluid) op 3 OS'en |
| **Duidelijke onboarding voor toestemmingen** | `dint-probe` (`PermissionStatus` per toestemming, elke 2 s ververst in onboarding); tijdens een opname: `SourceEvent::PermissionRevoked` (bijv. macOS SCK-stream stopt met een fout) | Vragen **op het moment van gebruik** (de eerste meeting, de eerste schermopname), nooit bij het opstarten. Wordt een toestemming tijdens een opname ingetrokken, dan stopt alleen dat spoor; de rest loopt door | Per toestemming: uitleg, live status, knop naar de juiste systeeminstelling (zie tabel hieronder); na het toekennen op macOS zo nodig "Dint Voice opnieuw starten" | `probe`, `apps/desktop` (onboarding), packaging (`Info.plist`, entitlements) | `dint-probe` met nep-profielen (geweigerd, onbepaald, ingetrokken); handmatig per release met `tccutil reset Microphone io.dint.voice` (ook `Camera`, `ScreenCapture`, `Accessibility`), Windows-privacyschakelaars, Flatpak-portals |
| **Opname-indicatoren en actieve bronnen** | Afgeleid uit de sessie: toestand + status per spoor | **Altijd zichtbaar zolang er een bron open is**: bedieningsbalk (timer, pauze, stop, niveau per bron, uitgesloten van de opname), tray-icoon per toestand (grijs inactief · rood opname · geel pauze · oranje bron-probleem · blauw verwerken · rood met uitroepteken fout), en een **bronnenlijst** in tray-menu en balk ("● Microfoon (Jabra) · ● Systeemgeluid (Teams) · ● Scherm 1 (1920×1080) · ○ Webcam (uit)"). De OS-indicatoren (macOS-stip en schermopname-icoon, de Windows-microfoon, de GNOME-schermdeling) worden nooit onderdrukt. Valt de overlay weg, dan blijft de tray; is er geen tray (GNOME zonder AppIndicator), dan een blijvende melding of een klein venster | Zie gedrag | `dint-shell::tray` (`TrayState`), `apps/desktop` | Pure mapping toestand → icoon/menu met snapshot-tests (`insta` 1.49.0); **invariant** (proptest over willekeurige eventreeksen): er is een bron open ⇒ een indicator is zichtbaar |
| **Bewaartermijn en automatisch verwijderen** | Dagelijkse taak + bij het opstarten (`enforce_retention`, 02-tauri-data) | Nieuw: **`retention.video_days`** los van `retention.audio_days` (video is ±15× groter): eerst gaat video weg, later audio, transcript en samenvatting blijven. Vastgezette meetings, actieve of herstellende opnames en nog niet geverifieerde uploads worden nooit verwijderd. Volgorde: databasetransactie, daarna de bestanden; wezen ruimt de wekelijkse controle op | Instellingen tonen "In de komende 7 dagen worden 3 video's verwijderd (4,2 GB)"; de meeting toont "video verwijderd" | `store::media` | `FakeClock` + property-test: vastgezet, actief en niet-geüpload blijft altijd staan; een crash midden in het verwijderen → geen rij zonder bestand die als "aanwezig" geldt |
| **Automatische updates op elk OS testen** | Updater-testmatrix (03-tauri-network § Updater) | Uitbreiding: nooit installeren in `Arming`/`Recording`/`Paused`/`Finalizing` of tijdens herstel; een onderbroken opname van versie N moet in N+1 herstelbaar zijn (`session.json` met een versieveld, migraties testen met zo'n sessie); de ffmpeg-sidecar wordt via hetzelfde manifest bijgewerkt en na de update opnieuw getest | "Klaar om bij te werken na deze opname" | `updater`, release-CI | CI per OS: N-2 en N-1 → N, rollback, gemanipuleerd pakket; scenario "kill tijdens opname in N → update naar N+1 → herstel slaagt" |

**Toestemmingen per platform**
| Toestemming | macOS | Windows | Linux |
|---|---|---|---|
| Microfoon | TCC; `Info.plist` **`NSMicrophoneUsageDescription`**; entitlement `com.apple.security.device.audio-input` (hardened runtime). Link: `x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone` | Instellingen → Privacy → Microfoon + "Bureaublad-apps toegang geven" (`ms-settings:privacy-microphone`) | PipeWire/Pulse; Flatpak: `--socket=pulseaudio` of de portal |
| Camera | TCC; **`NSCameraUsageDescription`**; entitlement `com.apple.security.device.camera`; `?Privacy_Camera` | `ms-settings:privacy-webcam` + bureaublad-apps | `/dev/video*` (groep `video`); Flatpak: Camera-portal |
| Scherm | TCC "Schermopname" (geen `Info.plist`-sleutel); `?Privacy_ScreenCapture`; macOS 15: periodieke herbevestiging, tenzij `SCContentSharingPicker` | Geen; Windows 10 toont een gele rand | ScreenCast-portal; `restore_token` bewaren (geen geheim, wel in `settings` per monitor/venster) |
| Systeemgeluid | **`NSAudioCaptureUsageDescription`** (process tap, macOS 14.2+); status pas bekend bij de eerste tap (04-tauri-ops) | Geen | Geen (PipeWire); Flatpak: pulseaudio-socket |
| Toegankelijkheid / invoerbewaking | TCC (`AXIsProcessTrusted`, `IOHIDCheckAccess`); `?Privacy_Accessibility`, `?Privacy_ListenEvent` | Geen (UIPI-beperking bij admin-vensters) | AT-SPI aan; GlobalShortcuts-portal |

##### Recording state machine

```
                         start(request_id)  [lock vrij, geen actieve sessie]
   ┌────────┐  ───────────────────────────────────────────────►  ┌──────────┐
   │  Idle  │                                                     │  Arming  │  preflight: toestemmingen, schijf,
   └────────┘  ◄──── geannuleerd / preflight faalt / time-out ─── └────┬─────┘  apparaten, niveaumeter, encoder
      ▲  ▲          (melding; niets op schijf achtergelaten)            │
      │  │                                                              │ elke verplichte bron levert data (≤ 5 s)
      │  │                                                              ▼
      │  │                    pause / slaapstand              ┌─────────────────┐
      │  │            ┌────────────────────────────────────── │    Recording    │ ◄─┐ bron weg/terug, wissel,
      │  │            ▼                                       │ (evt. degraded) │ ──┘ gat, stilte, drift:
      │  │      ┌──────────┐   resume (Arming-controle        └────────┬────────┘     blijft Recording
      │  │      │  Paused  │ ──  per bron opnieuw) ──────────────────► │
      │  │      └────┬─────┘                                           │
      │  │           │ stop / geen antwoord na wake (10 min)           │ stop / schijf vol /
      │  │           │ / pauze > max                                   │ alle bronnen weg / afsluiten
      │  │           ▼                                                 ▼
      │  │      ┌──────────────────────────────────────────────────────────┐
      │  │      │ Finalizing: writers flushen, WAV-header, fMP4 → MP4      │
      │  │      │ remuxen, sha256, rijen bijwerken, jobs (B4/B7) inplannen │
      │  │      └───────────────┬──────────────────────────┬───────────────┘
      │  │                 ok   │                          │  fout
      │  │                      ▼                          ▼
      │  └──── bevestigd ──  ┌──────┐                 ┌────────┐
      │                      │ Done │                 │ Failed │  (bestanden blijven bewaard;
      │                      └──────┘                 └────────┘   "Opnieuw afronden")
      │                          ▲                          ▲
      │                          │ herstel ok               │ herstel faalt
      │                      ┌───┴──────────────────────────┴───┐
      └── (na herstel) ───── │ Interrupted: crash/kill in Arming,│ ◄── volgende start: rij in een
                             │ Recording, Paused of Finalizing   │     actieve toestand of .part/
                             └───────────────────────────────────┘     session.json zonder afronding
```
- **Idle → Arming** maakt de rij (`arming`), `session.json` en de lock aan. Bronkeuze (portal-dialoog, systeemkiezer, regio-overlay) gebeurt **vóór** Arming, zodat de 5-secondengrens niet afhangt van de gebruiker.
- **Arming → Idle** verwijdert alles weer (er is nog niets opgenomen). Valt een **optionele** bron uit (webcam), dan gaat de sessie toch door, met een melding.
- **Recording → Finalizing** wanneer alle bronnen weg zijn: na 30 s zonder enige bron, zodat een korte USB-hapering geen opname beëindigt.
- **Afsluiten van de app** tijdens een opname: bevestigen (`lifecycle.confirm_quit_during_meeting`, 01-tauri-shell), daarna `Finalizing` binnen het afsluitbudget. Lukt dat niet, dan herstelt de volgende start (Interrupted).
- **Done/Failed → Idle** zodra de UI het heeft getoond. `Failed` verwijdert nooit bestanden.

##### Testmatrix betrouwbaarheid

Lagen: **U** = unit/fake in CI op alle drie de OS'en · **F** = foutinjectie (failpoints, `FaultyWriter`, kill-harness) in CI · **V** = integratie met virtuele apparaten in CI (Linux: `snd-aloop`/`pw-loopback`, `v4l2loopback`, headless Weston/Mutter met portal; macOS: virtuele audiodriver op een self-hosted runner met vooraf toegekende TCC; Windows: virtuele audiodriver + WGC op een runner met GPU) · **H** = handmatig per release op echte hardware (checklist in `docs/release-checklist.md`).

| Scenario | U | F | V | H macOS 14/15 | H Windows 10/11 | H Linux GNOME-W / KDE-W / X11 |
|---|---|---|---|---|---|---|
| Microfoon losgekoppeld | ✓ | ✓ (DeviceLost, Stalled) | ✓ (loopback-apparaat verwijderen) | USB-mic | USB-mic | USB-mic |
| Bluetooth weg / HFP-wissel | ✓ | ✓ (FormatChanged) | – | AirPods | BT-headset | BT-headset (PipeWire) |
| Preflight-niveau / 5 s stilte / digitale nul | ✓ | – | ✓ | gedempte mic | privacyschakelaar | gedempte bron |
| Slaapstand/wake | ✓ (`FakePower`) | ✓ (fsync-failpoint) | – | deksel dicht + `pmset` | slaapstand | `systemctl suspend` |
| Weinig schijf / ENOSPC / externe schijf weg | ✓ | ✓ (`FaultyWriter`) | ✓ (klein volume) | USB-stick eruit | USB-stick eruit | USB-stick eruit |
| Crash/kill tijdens opname, herstel | ✓ | ✓ (100× kill, afkappen) | ✓ | Activiteitenweergave → Stop | Taakbeheer | `kill -9` |
| Stroomuitval (WAL-verlies) | – | ✓ (laatste transactie weg) | – | harde uitschakeling | harde uitschakeling | harde uitschakeling |
| AI-provider weg | ✓ (`FakeProvider`) | ✓ | – | netwerk uit | netwerk uit | netwerk uit |
| Offline transcriptie | ✓ | – | ✓ (`unshare -n`) | vliegtuigmodus | vliegtuigmodus | netwerk uit |
| Upload hervatten | ✓ | ✓ (verbreken op offset) | ✓ (lokale tus-server) | wifi wisselen | wifi wisselen | wifi wisselen |
| Dubbele start / tweede proces | ✓ (proptest) | ✓ (race) | ✓ | sneltoets + tray tegelijk | idem | idem |
| A/V-sync (klapbord, drift) | ✓ (`FakeClock`) | – | ✓ (Linux) | sync-video, 2 uur | sync-video, 2 uur | sync-video, 2 uur |
| Toestemming geweigerd/ingetrokken | ✓ (nep-profiel) | – | – | `tccutil reset`, intrekken tijdens opname | privacyschakelaars | portal weigeren |
| Indicator altijd zichtbaar | ✓ (invariant) | ✓ (overlay-crash) | – | stip + menubalk | taakbalk-icoon | GNOME-indicator, geen tray |
| Bewaartermijn | ✓ (`FakeClock`) | ✓ (crash tijdens verwijderen) | – | – | – | – |
| Update tijdens/na onderbroken opname | – | ✓ | ✓ (updatematrix) | N-1 → N | N-1 → N (MSI + NSIS) | AppImage, `.deb`, `.rpm` |
| Encoder crasht / loopt achter | ✓ (`FakeEncoder`) | ✓ (kill ffmpeg) | ✓ | VideoToolbox | NVENC + QSV + AMF | VA-API + NVENC |
| Duurtest 8 uur met willekeurige fouten | – | ✓ (nachtelijke "chaos soak") | ✓ | 1× per release | 1× per release | 1× per release |

**Releasecriterium:** geen release met een rode regel in U/F/V. Een H-regel mag alleen met een bekend probleem dat in de releasenotes staat.

---

#### Nieuw

**Crates**
| Crate | Inhoud |
|---|---|
| **NIEUW `crates/video` (`dint-video`)** | `video-source`-plugins per platform, frame-pacer, `io.dint.ffmpeg-encoder`, fMP4-writer en -herstel, regio-logica, SRT/WebVTT, exporteren (PiP, `amix`, ondertitels), fakes |
| **NIEUW `crates/testkit` (`dint-testkit`, alleen dev)** | `ScriptedAudioSource`, `ScriptedVideoSource`, `FakeClock`, `FakePower`, `FakeSpace`, `FaultyWriter`, `FakeEncoder`, `FakeProvider`, kill-harness, failpoints |
| `crates/capture` (uitbreiding) | `RecordingSession`, `RecordingClock`, `TrackWriter`, `StreamSupervisor`/`DeviceWatcher`, `LevelMonitor`, `DiskGuard`, opnamelock, `session.json` |
| `crates/core` (uitbreiding) | `RecordingState` + pure `transition()`, `RecordingKind`, `TrackKind`, `TrackEventKind`, `StopReason` |
| `crates/store` (uitbreiding) | Migratie met `recordings`, `video_files`, `tracks`, `track_events`; `recover_interrupted()` voor sessies; `MediaStore` met `video/`-boom en `retention.video_days` |
| `crates/shell` (uitbreiding) | `dint-shell::power`: `PowerEvents` (sleep/wake per platform), `KeepAwake` (`keepawake`), App Nap uit |

**Extensiepunten, permissies en events (`crates/plugin`)**
- **NIEUW `video-source`** en **NIEUW `encoder`** (alleen Rust, ingebouwd; zie de tabel bij Extensiepunten).
- **NIEUWE permissies `screen-record`** (scherm, venster, regio; ook voor encoders) en **`camera`** (webcam). Ze komen naast de bestaande `read-screen` (veldtekst + screenshot van het actieve venster voor §6), die **geen** continue opname toestaat.
- `audio-source` uitbreiden met `open_ex` (tijdstempels + `SourceEvent`s) en optioneel `health()`.
- `send-audio` (03-tauri-network) geldt ook voor video; `MeetingExport.video` alleen met die permissie.
- Events: `recording.state_changed`, `recording.source_changed`, `recording.ready`.

**Afhankelijkheden (crates.io, 9 december 2026)**
| Crate | Versie | Licentie | Doel |
|---|---|---|---|
| `screencapturekit` | 12.0.1 | MIT/Apache-2.0 | Scherm/venster op macOS |
| `objc2-av-foundation`, `objc2-core-media`, `objc2-app-kit` | 0.3.2 | Zlib/Apache-2.0/MIT | Webcam macOS, tijdstempels, slaap-meldingen, `sharingType` |
| `windows-capture` | 2.0.1 | MIT | Windows.Graphics.Capture |
| `windows` | 0.101.0 | MIT/Apache-2.0 | `SetWindowDisplayAffinity`, energie-events, privacystatus |
| `ashpd` | 0.14.3 | MIT | ScreenCast- en Camera-portal |
| `pipewire` | 0.10.1 | MIT | Frames van de portal-stream |
| `xcap` | 0.9.11 | Apache-2.0 | X11-terugval zonder portal |
| `nokhwa` | 0.10.11 | Apache-2.0 | Webcam Windows (MSMF) en Linux (V4L2) |
| `ffmpeg-sidecar` | 2.7.1 | MIT | ffmpeg aansturen (`default-features = false`) |
| `mp4-atom` | 0.17.1 | MIT/Apache-2.0 | Fragmentgrenzen, herstel |
| `fs4` | 1.1.1 | MIT/Apache-2.0 | Opnamelock, vrije ruimte |
| `keepawake` | 0.6.1 | MIT | Slaap tegenhouden tijdens opname |
| `zbus` | 6.6.0 | MIT | logind `PrepareForSleep` + inhibitor |
| `fail` (dev) | 0.5.1 | Apache-2.0 | Failpoints (laatste release 2022; anders een eigen macro) |
| `proptest` / `insta` (dev) | 1.12.0 / 1.49.0 | MIT/Apache-2.0 / Apache-2.0 | Property- en snapshot-tests |
| ffmpeg (sidecar, geen crate) | vastgepind in het manifest | **LGPL-2.1+** (eigen build) | Encoderen, remuxen, exporteren |
| Niet gekozen | `ffmpeg-next` 9.1.0 (in-process), `gstreamer` 0.25.4 (runtime, x264 GPL; later plugin), `scap` 0.0.8 (te jong), `muxide` 0.5.0 (later), `subparse` 0.7.0 (MPL, verouderd), `gst-plugin-fmp4` 0.14.5 (MPL-2.0, alleen met GStreamer) | | |

**Instellingen (nieuwe sleutels)**
- `video.max_resolution` (`"1080p"`), `video.fps` (30), `video.bitrate_kbps` (4000), `video.encoder` (`"auto"`), `video.show_cursor` (`true`), `video.webcam.device`, `video.webcam.resolution` (`"720p"`), `video.region.last`, `video.linux.restore_tokens` (per bron), `video.macos.use_system_picker` (`true` op macOS 15+), `video.macos.system_audio_via_sck` (`false`).
- `recording.after_wake` (`"ask"`), `recording.pause_keep_sources_s` (300), `recording.min_free_mb_audio` (200), `recording.min_free_mb_video` (500), `recording.silence_warning_s` (5), `recording.all_sources_lost_s` (30).
- `retention.video_days` (standaard **30**, keuze in onboarding stap 7), naast `retention.audio_days`.
- `tools.ffmpeg.source` (`"managed"` \| `"path"`), `tools.ffmpeg.encoder_probe` (cache met de ffmpeg- en driverversie).

**Packaging**
- macOS `Info.plist`: `NSMicrophoneUsageDescription`, `NSCameraUsageDescription`, `NSAudioCaptureUsageDescription` (in het Nederlands en Engels); entitlements `com.apple.security.device.audio-input` en `com.apple.security.device.camera`.
- Release-CI: LGPL-ffmpeg-build per platform (macOS gesigneerd + genotariseerd), sha256 in het updater-manifest (`sidecars.ffmpeg`), broncode + configure-regel bij de release.
- Linux: `.desktop`/Flatpak-manifest met de portals ScreenCast en Camera; Flatpak-permissie `--device=all` alleen als V4L2 buiten de portal nodig is.

**Aanpassingen in PLAN.md (voorstel)**
- §3: nieuw blok **E. Scherm- en video-opname** (E1–E9 hierboven). B10 verwijst naar "Betrouwbaarheid van opnames".
- §4: `crates/video` en `crates/testkit` in de monorepo; afhankelijkhedentabel aanvullen met `screencapturekit`, `windows-capture`, `pipewire`, `nokhwa`, `ffmpeg-sidecar` en ffmpeg (LGPL-sidecar).
- §5: rijen **Schermopname** (SCK · WGC · portal + PipeWire/X11), **Webcam** (AVFoundation · MSMF · V4L2/portal), **Video-encoder** (VideoToolbox · NVENC/QSV/AMF/MF · VA-API/NVENC) en **Slaap/wake** (NSWorkspace · `WM_POWERBROADCAST` · logind).
- §9 stap 3: camera en schermopname pas vragen bij het eerste gebruik; stap 7: bewaartermijn video apart.
- §10: **fase 6b (5 weken)** na fase 6; **+1,5 week in fase 4** voor de betrouwbaarheidslaag, gecompenseerd uit fase 10; `spike-video` (+0,5 week) in fase 0. Totaal ±11,5–12 maanden.
- §11 risico's: (1) *schermopname legt gevoelige inhoud vast* (meldingen, wachtwoorden) → eigen vensters uitsluiten, apps uitsluiten (SCK `excludingApplications`; op Windows alleen via vensteropname), duidelijke indicator, korte standaardbewaartermijn voor video; (2) *ffmpeg-licentie en H.264-patenten* → alleen LGPL-builds, H.264 alleen via hardware, juridische toets (§12); (3) *Wayland/GNOME* (geen layer-shell, portal-dialoog bij elke start) → `restore_token`, kiezen in een voorbeeldvenster; (4) *macOS 15-herbevestiging* → `SCContentSharingPicker`; (5) *schijfverbruik* (±2,7 GB/uur scherm + webcam) → preflight, schijfwacht, aparte bewaartermijn.
- §12 open beslissing 7: ffmpeg zelf bouwen op alle platforms (reproduceerbaar) of BtbN-LGPL-builds voor Windows/Linux; en de patentvraag voor H.264-software-encoding.
- 02-tauri-data: de notitie "Video: nu niet bouwen" vervalt; `video/` naast `audio/`. De schijfschatting gebruikt 32-bit float (huidige `write_wav`) of `write_wav` gaat naar 16-bit PCM.

**Spike-aanvulling (fase 0): `spike-video`**
1. Per platform 10 minuten 1080p30 scherm + mic + systeemgeluid via de pijp naar ffmpeg (NV12, hardware-encoder): CPU, geheugen, wegvallende frames, A/V-afwijking (klapbord). Daarnaast 4K30 voor de grens.
2. SCK-audio vs process tap: sync en betrouwbaarheid; `SCContentSharingPicker` op macOS 15.
3. Portal + PipeWire op GNOME en KDE (Wayland), `restore_token` na een herstart, regio-overlay op GNOME.
4. `kill -9` midden in een fMP4-opname → herstel met `mp4-atom` en remux; afspelen in QuickTime, Windows Media Player, VLC en de browser.
5. Bluetooth-wissel en apparaatverlies met cpal op 3 OS'en: welke `SourceEvent`s komen echt binnen, en hoe snel.
