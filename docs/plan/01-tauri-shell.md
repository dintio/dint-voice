### Desktop-schil

> **Context (bijgewerkt):** besluit #6 is genomen: **Tauri 2 + React/TypeScript** is de desktop-schil (PLAN §0, `apps/desktop`). Waar hieronder "GPUI-pad" staat, lees: *eigen crate zonder Tauri-plugin*. De framework-neutrale host-services blijven, zodat CLI, server en tests dezelfde code gebruiken.

Dit document beschrijft de functies van de desktop-schil (de "shell") rond dicteren en meetings: sneltoets, tray, autostart, één instantie, overlay-positie, vensterstand en afsluiten.

**Uitgangspunt.** De UI-keuze is **GPUI** (besluit #6). **Tauri 2** is de terugval als `spike-gpui` faalt, en wordt serieus overwogen. Daarom zit elke functie achter een **framework-neutrale host-service**: een Rust-crate met een trait in de workspace. De GPUI-app en een eventuele Tauri-app zijn dan alleen **adapters** (± 100–300 regels per functie). Regel 2 uit [ARCHITECTURE.md](../ARCHITECTURE.md) blijft gelden: library-crates hangen nooit af van GPUI of Tauri.

**Twee soorten diensten**
| Soort | Betekenis | Voorbeeld |
|---|---|---|
| **Extensiepunt** | Trait in `crates/plugin`, registratie via `Registrar`, te vervangen door een plugin, vereist een `Permission` | `ShortcutSource` |
| **Vaste host-service** | Trait in de nieuwe crate `crates/shell` (`dint-shell`). Eén implementatie per schil, **niet** te vervangen door plugins. Plugins kunnen er hooguit iets aan bijdragen (menu-item, event) | tray, autostart, één instantie, afsluiten |

**Nieuwe crate `crates/shell` (`dint-shell`)**
- Traits en **pure logica zonder UI** (plaatsing, clampen, menumodel, afsluitvolgorde, IPC-protocol). Goed te testen zonder hardware.
- Backends voor het GPUI-pad achter Cargo-features (`tray`, `autostart`, `instance`, `lifecycle`).
- Hangt niet af van GPUI of Tauri. De adapter in `apps/desktop` (GPUI) of `apps/desktop-tauri` (terugval) koppelt de traits aan vensters en de event-loop.

Versies gecontroleerd op crates.io op 9 december 2026.

---

#### Global Shortcut (Essentieel)

| Onderdeel | Keuze |
|---|---|
| **Tauri 2-plugin** | `tauri-plugin-global-shortcut` 2.4.1 (gebruikt `global-hotkey` 0.11.0). **Niet geschikt voor push-to-talk**: geen losse modifiers (rechter Option, Fn), geen muisknoppen, geen Wayland. Hooguit voor gewone combinaties zoals "Instellingen openen" |
| **GPUI-pad (crates)** | `handy-keys` 0.3.6 (macOS CGEventTap, Windows low-level hook, Linux X11/evdev); `ashpd` 0.14.3 voor de `xdg-desktop-portal` **GlobalShortcuts** op Wayland |
| **Host-service** | `crates/shortcuts` (`dint-shortcuts`, bestaat al als stub), plugin `io.dint.shortcuts`. Werkt **onder beide schillen gelijk**: ook onder Tauri gebruiken we `dint-shortcuts`, niet de Tauri-plugin |
| **Soort** | **Extensiepunt**: bestaande trait `ShortcutSource` (`validate`, `listen` → `ShortcutEvent::Pressed/Released`). De host bewaart de binding; de bron meldt alleen indrukken en loslaten |
| **Permissie** | Bestaand: `shortcuts` (al afgedwongen in `Registrar::shortcut_source`) |
| **PLAN-ID's en fase** | A1 (fase 1, macOS), A11 en §6 "Herstel"-sneltoets (fase 2–3), B-meetings sneltoets (fase 4), Windows/Linux + Wayland-portal (fase 6), onboarding stap 3 en 6 |
| **Platforms** | macOS: toestemming **Toegankelijkheid/Invoerbewaking**. Windows: hook werkt niet boven vensters met adminrechten (UIPI). X11: `handy-keys`. Wayland: portal (KDE, GNOME 48+, Hyprland), anders compositor-config + CLI |

- **Gebruik**
  - **Dicteren (A1):** vasthouden = push-to-talk; tikken = toggle; dubbel-tik op een modifier = hands-free vergrendeld; muisknop als optie. De host maakt van `Pressed/Released` de modi (tijdsdrempel `shortcuts.hold_threshold_ms`), niet de bron.
  - **Esc annuleert** een lopende opname. Esc wordt **alleen tijdens een opname** geregistreerd en daarna weer losgelaten.
  - Extra bindingen: `shortcuts.command` (A11 command mode), `shortcuts.fix` (§6 Herstel), `shortcuts.meeting` (meeting starten/stoppen).
  - **Wayland:** via de portal registreren we sneltoetsen met een *voorkeur*; de gebruiker bevestigt in de systeemdialoog. `Activated`/`Deactivated` geven indrukken/loslaten, dus push-to-talk werkt. Zonder portal: de onboarding toont hoe je `dint-voice dictate toggle` aan een toets koppelt in de compositor (zie **Single Instance**).
  - **Onboarding §9:** stap 3 vraagt de toestemming (live status), stap 6 laat de sneltoets kiezen en meteen testen.
- **Regels**
  - **Geen keylogger.** De bron meldt alleen de geconfigureerde binding. Toetsaanslagen worden nooit gelogd, opgeslagen of naar plugins gestuurd.
  - Een plugin met `shortcuts` krijgt alleen events van **zijn eigen** bindingen.
  - Ongeldige of botsende binding → `validate` faalt met een duidelijke reden; de oude binding blijft actief.
  - Een opname via de sneltoets toont **altijd** de overlay of het tray-icoon in opnamestand. Nooit stil opnemen.
- **Acceptatie**
  - Rechter Option (macOS) en rechter Ctrl (Windows) als push-to-talk: opname start < 50 ms na indrukken en stopt bij loslaten, ook als een andere app focus heeft.
  - Op GNOME en KDE onder Wayland werkt push-to-talk via de portal; zonder portal werkt `dint-voice dictate toggle` via een compositor-sneltoets.
  - Een fake `ShortcutSource` in tests stuurt `Pressed/Released`; hold, toggle en dubbel-tik worden correct herkend zonder hardware.

---

#### System Tray (Essentieel)

| Onderdeel | Keuze |
|---|---|
| **Tauri 2-plugin** | Geen plugin: tray zit in **Tauri-core** (`tauri::tray::TrayIconBuilder`, feature `tray-icon`; intern `tray-icon` + `muda`) |
| **GPUI-pad (crates)** | `tray-icon` 0.28.0 + `muda` 0.22.2 (macOS, Windows; Linux via libappindicator/GTK). Op Linux beter: `ksni` 0.3.8 (StatusNotifierItem via D-Bus, puur Rust, geen GTK-loop naast GPUI) |
| **Host-service** | `dint-shell::tray`: trait `TrayHost` (`set_state`, `set_menu`, `on_action`) + een **menumodel zonder UI** (`TrayMenu`, `TrayItem`, `TrayAction`). De schil vertaalt het model naar `muda`/`ksni`/Tauri |
| **Soort** | **Vaste host-service.** Later mogen plugins menu-items bijdragen (PLUGINS.md Roadmap), via nieuwe capability `tray-action` |
| **Permissie** | Geen voor de host. Plugin-items: **NIEUW** `tray-menu` |
| **PLAN-ID's en fase** | Fase 1 (tray in §10), A1/A13, B1/B9 (fase 4), D1 hub-status (fase 7), C2 CLIProxyAPI-status (fase 2) |
| **Platforms** | macOS: menubalk, **template-icoon** (zwart-wit, past bij licht/donker). Windows: systeemvak. Linux: KDE/Xfce standaard; GNOME alleen met de AppIndicator-extensie (Ubuntu heeft die standaard) |

- **Gebruik**
  - **Icoonstand:** klaar · **opnemen** (rood) · transcriberen · gepauzeerd · fout. Tooltip met de duur ("Meeting · 12:04").
  - **Menu:** status-regel · Dicteren starten/stoppen (toont de sneltoets) · Meeting starten/stoppen · Pauzeren · Microfoon ▸ (uit `AudioSource::devices`) · Taal ▸ · Laatste dictaat kopiëren · Historie · Instellingen · Afsluiten.
  - **Hub/telefoon (D1):** "Hub: 1 telefoon verbonden · 2 opnames in de wachtrij". **Server:** "Gesynchroniseerd met server.example.nl".
  - **CLIProxyAPI (C2):** "Abonnement-login: actief / gestopt" als de sidecar aan staat.
  - **Venster sluiten ≠ afsluiten.** Met tray blijft de app draaien (`app.keep_running_in_tray`, standaard aan). Nu sluit `app.rs` de app als het laatste venster dicht gaat; dat wordt conditioneel.
- **Regels**
  - **A3:** "Laatste dictaat kopiëren" is de **enige** plek waar het klembord wordt gezet, en alleen na een expliciete klik. Geen automatische klembordacties vanuit de tray.
  - Opnemen is **altijd zichtbaar** in de tray (icoon + statusregel). Een plugin kan de opnamestand niet verbergen.
  - De tray is **niet de enige weg**: alles in het menu kan ook vanuit het hoofdvenster (GNOME zonder extensie heeft geen tray).
  - Plugin-items staan in een eigen sectie, met plugin-naam, en mogen alleen een `TrayAction` naar hun eigen plugin sturen.
- **Acceptatie**
  - Op macOS, Windows en KDE/GNOME (met extensie) toont de tray binnen 100 ms de opnamestand na start via de sneltoets.
  - Meeting starten en stoppen vanuit het tray-menu werkt zonder dat het hoofdvenster open is.
  - `spike-gpui` bewijst dat `tray-icon` (macOS/Windows) en `ksni` (Linux) naast de GPUI-event-loop draaien zonder te blokkeren.
  - Unit-test: het menumodel geeft de juiste items per stand (idle, dicteren, meeting, hub verbonden).

---

#### Autostart (Essentieel)

| Onderdeel | Keuze |
|---|---|
| **Tauri 2-plugin** | `tauri-plugin-autostart` 2.7.0 (intern `auto-launch`) |
| **GPUI-pad (crates)** | `auto-launch` 0.6.1 (Windows Run-key, Linux XDG `.desktop`); macOS liever `smappservice-rs` 0.1.3 of `objc2-service-management` 0.3.2 (`SMAppService.mainApp`, macOS 13+, zichtbaar in Systeeminstellingen → Inloggen); Flatpak via `ashpd` 0.14.3 (portal **Background**) |
| **Host-service** | `dint-shell::autostart`: trait `Autostart` (`is_enabled`, `enable`, `disable`). Onder Tauri: adapter om de plugin, of dezelfde crate (geen Tauri-code nodig) |
| **Soort** | **Vaste host-service** |
| **Permissie** | Geen. Plugins kunnen autostart **niet** wijzigen |
| **PLAN-ID's en fase** | §5 platformmatrix (Autostart), onboarding stap 9, fase 1 (macOS), fase 6 (Windows/Linux) |
| **Platforms** | macOS: login item. Windows: `HKCU\…\Run`. Linux: `~/.config/autostart/dint-voice.desktop`; Flatpak: Background-portal |

- **Gebruik**
  - Optie **"Starten bij inloggen"** in Instellingen → Algemeen en als vinkje in onboarding stap 9.
  - Start met argument `--autostart`: **alleen tray**, geen hoofdvenster, geen modellen laden vóór de eerste sneltoets (snelle login).
  - **Hub-modus (D1):** bij het aanzetten van hub-modus stelt de app voor om autostart aan te zetten, omdat de telefoon de computer anders niet bereikt. Niet automatisch aanzetten.
  - De app **leest de echte systeemstand** bij elke start en toont die, ook als de gebruiker het login item zelf heeft verwijderd.
- **Regels**
  - **Standaard uit.** Alleen aan na een expliciete keuze.
  - Bij autostart **nooit automatisch opnemen**, ook niet als call-detectie (B8) aan staat: eerst een melding.
  - Bij verwijderen van de app (uninstaller) en bij "Alles wissen" wordt de autostart-registratie opgeruimd.
  - Instelling `app.autostart` is alleen een spiegel; de waarheid staat in het besturingssysteem.
- **Acceptatie**
  - Na aanzetten en opnieuw inloggen staat Dint Voice in de tray, zonder hoofdvenster, op alle drie de platforms.
  - Uitzetten verwijdert de registratie volledig (geen Run-key, geen `.desktop`, geen login item).
  - Een nieuwe installatie heeft autostart uit.

---

#### Single Instance (Essentieel)

| Onderdeel | Keuze |
|---|---|
| **Tauri 2-plugin** | `tauri-plugin-single-instance` 2.5.5 (Linux via D-Bus/`zbus`, Windows via `windows-sys`; feature `deep-link` werkt samen met `tauri-plugin-deep-link` 2.6.3) |
| **GPUI-pad (crates)** | `interprocess` 2.4.11 (local socket: Unix domain socket op macOS/Linux, named pipe op Windows) + `fs4` 1.1.1 (bestandsvergrendeling). macOS-URL's komen binnen via GPUI `on_open_urls` |
| **Host-service** | `dint-shell::instance`: `InstanceGuard::acquire(data_dir)` → `Primary(IpcServer)` of `Secondary(IpcClient)`; berichttype `IpcCommand`. Draait **vóór** de UI start, dus identiek onder GPUI en Tauri. Onder Tauri mag de plugin, maar dan met hetzelfde `IpcCommand`-formaat |
| **Soort** | **Vaste host-service** |
| **Permissie** | Geen voor de host. Plugins die eigen `dint://`-links willen ontvangen: **NIEUW** `deep-links` (later) |
| **PLAN-ID's en fase** | Fase 1 (één opnameproces), D2 QR/`dint://pair` (fase 7), A1 Wayland-terugval via CLI (fase 6), B10 (fase 4) |
| **Platforms** | Socket in de data-map (`<data>/run/instance.sock`, rechten 0600); Windows-pipe `\\.\pipe\io.dint.voice-<hash>` met ACL alleen voor de huidige gebruiker |

- **Gebruik**
  - **Eén opnameproces.** Twee processen op dezelfde `voice.db` en microfoon geven dubbele opnames en schrijfconflicten. De sleutel is afgeleid van de **data-map**, dus `DINT_VOICE_DATA_DIR=/tmp/dv` (seed-data, tests) mag naast de gewone app draaien.
  - **Doorsturen naar de lopende app** als één JSON-regel: `{ "argv": [...], "cwd": "...", "url": "dint://..." }`. Antwoord `{ "ok": true }` of een fout.
  - **CLI** (bruikbaar voor Wayland-sneltoetsen, scripts, Stream Deck):
    - `dint-voice dictate start|stop|toggle`
    - `dint-voice meeting start|stop`
    - `dint-voice show` · `dint-voice quit`
    - `dint-voice open <dint://…>`
  - **Deep links:** `dint://pair?…` (D2) opent het koppelscherm in de lopende app; een tweede start opent alleen het bestaande venster.
  - **Dint Server** is een apart binary met een eigen lock op zijn data-map; deze service geldt alleen voor de desktop.
- **Regels**
  - IPC alleen voor **dezelfde gebruiker**: socketrechten 0600, pipe-ACL, en een check op de peer-UID (Unix) of SID (Windows). Geen TCP-poort.
  - **Koppelen vraagt altijd bevestiging** in de UI (6-cijferige code, §7.3). Een `dint://pair`-link via IPC start nooit stil een koppeling.
  - Een IPC-commando dat opname start toont de overlay, net als de sneltoets. `meeting start` via de CLI toont ook de toestemmingsherinnering (B9).
  - Koppelcodes en andere geheimen uit links **nooit loggen** en nooit doorgeven aan plugins.
  - Verouderd lock- of socketbestand na een crash wordt opgeruimd: lukt verbinden niet en is de lock vrij, dan wordt dit proces primary.
- **Acceptatie**
  - Twee keer starten geeft één proces; de tweede start brengt het hoofdvenster naar voren en stopt binnen 500 ms.
  - `dint-voice dictate toggle` vanuit een terminal start en stopt een dictaat in de lopende app.
  - Na `kill -9` start de app de volgende keer gewoon als primary.
  - Een proces van een andere gebruiker op dezelfde machine kan geen commando sturen (test op Linux en Windows).

---

#### Positioner (Essentieel)

| Onderdeel | Keuze |
|---|---|
| **Tauri 2-plugin** | `tauri-plugin-positioner` 2.4.0 (vaste posities zoals `TopCenter`, `TrayCenter`; geen cursor-/caret-anker, geen Wayland). Overlay zonder focus op macOS onder Tauri: `tauri-nspanel` 2.1.1 |
| **GPUI-pad (crates)** | GPUI `cx.displays()` (bounds per scherm), `WindowKind::PopUp` (macOS `NSPanel`), `WindowKind::LayerShell` (Wayland). Cursorpositie: eigen kleine platformcode (`NSEvent.mouseLocation`, `GetCursorPos`, X11 `XQueryPointer`) of `mouse_position` 0.1.4 (oud, laatste release 2024). Reserve voor schermlijst: `display-info` 0.5.10 |
| **Host-service** | `dint-shell::placement`: **pure functie** `place(anchor, overlay_size, monitors) -> Placement` + trait `OverlayWindow` (`show_at`, `hide`) in de adapter. Dezelfde rekenregels onder GPUI en Tauri; de Tauri-plugin is niet nodig |
| **Soort** | **Vaste host-service.** De caret-positie komt wel uit het extensiepunt `ContextProvider` (nieuw veld `caret_rect`) |
| **Permissie** | Host: geen. Caret via `ContextProvider` valt onder het bestaande `read-screen` |
| **PLAN-ID's en fase** | Fase 1 (opname-overlay), A4 ghost-tekst bij de cursor (fase 2), §6 correctiemelding (fase 2), A11 (fase 3), B9 toestemmingsmelding (fase 4) |
| **Platforms** | macOS/Windows/X11: vrije positie. **Wayland:** apps mogen zichzelf niet plaatsen en kennen de cursor niet → layer-shell met anker op een schermrand |

- **Gebruik**
  - **Ankers** in volgorde van terugval: **caret** (rechthoek van de tekstcursor via AX/UIA/AT-SPI) → **muiscursor** → **schermrand** (`overlay.anchor`, standaard onder-midden) → **tray-icoon** (voor het tray-paneel, uit het klik-event van de tray).
  - **Opname-overlay:** klein balkje met niveaumeter en status, onder of boven de caret-regel, **nooit over het tekstveld** waarin getypt wordt. Past het niet, dan omdraaien (boven ↔ onder) en binnen het scherm schuiven.
  - **Multi-monitor:** het scherm van het **actieve venster** (anders van de cursor). Gebruik het werkgebied (zonder menubalk, Dock, taakbalk). Reken in logische pixels; per scherm de eigen schaalfactor (gemengde DPI).
  - **Meetings:** de meeting-overlay (timer, stoppen, notitie) staat standaard rechtsboven op het scherm van de call-app.
- **Regels**
  - De overlay **neemt nooit focus** en is niet klikbaar-door-te-tikken: anders gaat live typen (A2) naar het verkeerde veld.
  - De overlay staat **niet** in schermdeling en screenshots waar het platform dat toestaat (macOS `sharingType = none`, Windows `WDA_EXCLUDEFROMCAPTURE`), en nooit in de eigen screenshot voor autocorrectie (§6).
  - In **wachtwoordvelden** geen ghost-tekst (A4) en geen caret-anker; alleen het opname-icoon aan de rand.
  - Caret-informatie wordt alleen in het geheugen gebruikt en niet opgeslagen.
- **Acceptatie**
  - Unit-tests voor `place`: caret onderaan het scherm → overlay erboven; twee schermen met schaal 1.0 en 2.0 → overlay volledig op het juiste scherm; negatieve coördinaten (scherm links van het hoofdscherm) werken.
  - Tijdens dicteren in TextEdit/Notepad/gedit verliest het tekstveld nooit de focus door de overlay.
  - Op GNOME en KDE (Wayland) verschijnt de overlay aan de ingestelde schermrand via layer-shell.

---

#### Window State (Gemiddeld)

| Onderdeel | Keuze |
|---|---|
| **Tauri 2-plugin** | `tauri-plugin-window-state` 2.5.1 (bewaart in een eigen JSON-bestand). Onder Tauri **niet** gebruiken voor opslag, zodat de stand in beide schillen op één plek staat; hooguit als voorbeeldcode |
| **GPUI-pad (crates)** | Geen extra crate: GPUI `WindowBounds` (`Windowed`/`Maximized`/`Fullscreen`), `cx.displays()`, opslag via `dint-store` (`Store::setting`/`set_setting`) |
| **Host-service** | `dint-shell::window_state`: `WindowStateStore` (lezen/schrijven als JSON in de tabel `settings`) + pure functie `clamp(saved, monitors) -> Rect`. Adapters vertalen naar GPUI-`WindowBounds` of Tauri-`PhysicalPosition/Size` |
| **Soort** | **Vaste host-service** |
| **Permissie** | Geen |
| **PLAN-ID's en fase** | Fase 1 (hoofdvenster, historie A13), fase 4–5 (meetingvenster, transcriptvenster B3/B6), fase 6 (Windows/Linux) |
| **Platforms** | macOS/Windows/X11: positie + grootte. **Wayland:** alleen grootte en gemaximaliseerd (positie bepaalt de compositor) |

- **Gebruik**
  - Per venster één sleutel: `window.main`, `window.meeting`, `window.transcript`, `window.settings`. Waarde: `{ x, y, width, height, state, display, scale }`.
  - Opslaan bij verplaatsen/schalen (gedebounced, 500 ms) en bij afsluiten.
  - **Overlays worden niet bewaard**: die plaatst de Positioner elke keer opnieuw.
- **Regels**
  - **Clampen:** valt minder dan ±50% van het venster (of de titelbalk) binnen een zichtbaar werkgebied, dan centreren op het hoofdscherm. Grootte nooit groter dan het werkgebied en nooit kleiner dan het minimum van het venster.
  - Onbekend scherm (laptop zonder externe monitor) → zelfde regel, geen venster buiten beeld.
  - Alleen in de lokale database, niet synchroniseren naar hub of server (hoort bij dit apparaat).
- **Acceptatie**
  - Venster verplaatsen en vergroten, herstarten → zelfde positie en grootte (macOS, Windows, X11) of zelfde grootte (Wayland).
  - Venster op een extern scherm, scherm loskoppelen, herstarten → venster volledig zichtbaar op het hoofdscherm.
  - Unit-tests voor `clamp` met negatieve coördinaten, gemengde schaal en een verdwenen scherm.

---

#### Process (Gemiddeld)

| Onderdeel | Keuze |
|---|---|
| **Tauri 2-plugin** | `tauri-plugin-process` 2.4.0 (`exit`, `restart` vanuit de frontend); in Rust `AppHandle::exit/restart` en `RunEvent::ExitRequested` om afsluiten uit te stellen |
| **GPUI-pad (crates)** | GPUI `cx.quit()` en `cx.on_app_quit` (heeft een **kort tijdsbudget**; in `spike-gpui` meten). `process-wrap` 11.0.0 (process group, Windows **Job Object** met kill-on-close), `signal-hook` 0.4.6 (SIGTERM/SIGINT/SIGHUP), `ctrlc` 3.5.4 (Windows-console). Bijwerken via `cargo-packager-updater` 0.2.3 |
| **Host-service** | `dint-shell::lifecycle`: `ShutdownCoordinator` + trait `ShutdownParticipant` (`name`, `order`, `shutdown(deadline)`). `exit(code)` en `restart(args)` lopen altijd via de coordinator. De schil roept de coordinator aan **vóórdat** het framework afsluit |
| **Soort** | **Vaste host-service.** Plugins doen mee via de bestaande `Plugin::shutdown` (registry), niet via een eigen trait |
| **Permissie** | Geen. Plugins kunnen de app niet afsluiten of herstarten |
| **PLAN-ID's en fase** | Fase 1 (engine-worker, plugins, updater), C2 CLIProxyAPI-sidecar (fase 2), **B10** crash-bestendig (fase 4), D1/D4 hub-transfers (fase 7) |
| **Platforms** | macOS: `applicationShouldTerminate` → later bevestigen. Windows: `WM_QUERYENDSESSION`/`WM_ENDSESSION` (uitloggen, updates). Linux: SIGTERM bij uitloggen; systemd-inhibit niet nodig |

- **Gebruik: afsluitvolgorde** (totaal budget 5 s, daarna hard stoppen)
  1. Geen nieuwe opnames: sneltoetsen en IPC-commando's weigeren.
  2. **Lopende meeting?** Bij handmatig afsluiten eerst vragen: "Meeting loopt nog. Stoppen en opslaan?" Bij uitloggen/afsluiten van het systeem niet vragen, wel opslaan.
  3. **Opname afronden:** `AudioStream::stop`, WAV-header afmaken (`hound` `finalize`), `Store::finalize_audio_file` (duur, sha256), meeting naar `processing` (nabewerking bij de volgende start). Een dictaat in uitvoering: committed tekst bewaren, niets meer invoegen.
  4. **Engine-worker:** `shutdown`-verzoek, 2 s wachten, dan doden.
  5. **Plugin-processen:** `Registry::shutdown` (bestaand: `shutdown`, 2 s, dan kill).
  6. **CLIProxyAPI-sidecar:** SIGTERM / `TerminateProcess`, 2 s, dan kill. Geheimen blijven in de sleutelhanger.
  7. **Hub/sync:** iroh-verbindingen netjes sluiten; transfers zijn hervatbaar (D4), dus niet wachten tot ze klaar zijn.
  8. SQLite: WAL-checkpoint, database sluiten. Daarna de single-instance-lock vrijgeven en afsluiten.
  - **Herstarten:** na een update, na wisselen van GPU-backend of taal van de app. Volgorde: afsluiten via de coordinator → nieuw proces met `--restarted` → dat wacht tot de lock vrij is.
  - **Kinderen sterven mee:** alle child-processen (engine, plugins, sidecar) in een Job Object (Windows), process group + `PR_SET_PDEATHSIG` (Linux) of een bewakingspijp (macOS). Ook na een crash van de app blijven er geen wezen achter.
- **Regels**
  - **Nooit audio kwijt.** Audio gaat continu naar schijf (B10). Faalt het nette afsluiten, dan herstelt `Store::recover_interrupted` bij de volgende start en wordt de WAV-header gerepareerd.
  - `cx.quit()` of `AppHandle::exit` nooit direct aanroepen vanuit UI-code; altijd `lifecycle.exit()`.
  - Tijdens afsluiten **niets meer invoegen** in andere apps en het klembord niet aanraken (A3).
  - Geen netwerkverkeer bij afsluiten behalve het sluiten van bestaande verbindingen (lokaal eerst, geen Dint-cloud).
- **Acceptatie**
  - Afsluiten via tray tijdens een meeting: beide WAV-bestanden zijn geldig, `audio_files` heeft duur en sha256, de meeting staat op `processing`.
  - Na afsluiten draait er geen `dint-voice`-, engine-, plugin- of CLIProxyAPI-proces meer (ook niet na `kill -9` van de app).
  - Uitloggen tijdens een opname (macOS, Windows, Linux) levert een afspeelbaar bestand op.
  - Herstarten na een update geeft precies één nieuw proces, met hetzelfde venster en dezelfde tray-stand.

---

#### Nieuw

**Permissies** (`crates/plugin/src/manifest.rs`, enum `Permission`)
| Permissie | Staat toe | Nodig voor | Fase |
|---|---|---|---|
| `tray-menu` | Eigen items in een aparte sectie van het tray-menu | capability `tray-action` | 9 (of eerder met plugin-UI) |
| `deep-links` | Links `dint://plugin/<plugin-id>/…` ontvangen | event `link.opened` | later |

Geen nieuwe permissie voor sneltoetsen (bestaand `shortcuts`) of caret (bestaand `read-screen`). Autostart, single instance, vensterstand en afsluiten zijn **niet** voor plugins beschikbaar.

**Traits en types**
| Naam | Waar | Soort |
|---|---|---|
| `ShortcutSource::features() -> ShortcutFeatures` (`modifier_only`, `release`, `mouse_buttons`, `system_dialog`) | `crates/plugin` | uitbreiding extensiepunt |
| `ScreenContext.caret_rect: Option<Rect>` | `crates/plugin` (types) | uitbreiding extensiepunt |
| Capability `tray-action` + trait `TrayContribution` | `crates/plugin` | nieuw extensiepunt (later) |
| `EventKind::LinkOpened` (`link.opened`) | `crates/plugin` | nieuw event (later, met `deep-links`) |
| `TrayHost`, `TrayMenu`, `TrayItem`, `TrayAction`, `TrayState` | `dint-shell::tray` | host-service |
| `Autostart` | `dint-shell::autostart` | host-service |
| `InstanceGuard`, `IpcServer`, `IpcClient`, `IpcCommand` | `dint-shell::instance` | host-service |
| `place()`, `Anchor`, `Monitor`, `Placement`, `OverlayWindow` | `dint-shell::placement` | host-service |
| `WindowStateStore`, `clamp()` | `dint-shell::window_state` | host-service |
| `ShutdownCoordinator`, `ShutdownParticipant`, `exit()`, `restart()` | `dint-shell::lifecycle` | host-service |

**Crates**
| Crate | Inhoud | Afhankelijkheden (versie dec 2026) |
|---|---|---|
| `crates/shell` (`dint-shell`) **nieuw** | Traits + pure logica + GPUI-pad-backends achter features | `tray-icon` 0.28.0, `muda` 0.22.2, `ksni` 0.3.8, `auto-launch` 0.6.1, `smappservice-rs` 0.1.3, `ashpd` 0.14.3, `interprocess` 2.4.11, `fs4` 1.1.1, `process-wrap` 11.0.0, `signal-hook` 0.4.6, `ctrlc` 3.5.4 |
| `crates/shortcuts` (bestaat, stub) | `ShortcutSource` met `handy-keys` + Wayland-portal | `handy-keys` 0.3.6, `ashpd` 0.14.3 |
| `apps/desktop-tauri` (alleen bij terugval) | Tauri-adapter van dezelfde traits | `tauri` 2.13.0, `tauri-plugin-single-instance` 2.5.5, `tauri-plugin-autostart` 2.7.0, `tauri-plugin-process` 2.4.0, `tauri-plugin-deep-link` 2.6.3, `tauri-nspanel` 2.1.1 |

**Instellingen** (tabel `settings`, JSON; geen geheimen)
| Sleutel | Standaard | Betekenis |
|---|---|---|
| `shortcuts.dictate` | `"right_option"` (macOS), `"right_ctrl"` (Windows/Linux) | Push-to-talk/toggle |
| `shortcuts.dictate_mode` | `"hold"` | `hold` · `toggle` · `double_tap` · `hands_free` |
| `shortcuts.hold_threshold_ms` | `250` | Grens tussen tikken en vasthouden |
| `shortcuts.command` | leeg | A11 command mode |
| `shortcuts.fix` | leeg | §6 Herstel |
| `shortcuts.meeting` | leeg | Meeting starten/stoppen |
| `shortcuts.backend` | `"auto"` | `auto` · `handy-keys` · `portal` |
| `app.keep_running_in_tray` | `true` | Venster sluiten laat de app in de tray |
| `app.autostart` | `false` | Spiegel van de systeemstand |
| `app.start_hidden` | `true` | Bij autostart alleen de tray |
| `overlay.anchor` | `"caret"` | `caret` · `cursor` · `top_center` · `bottom_center` · `top_right` |
| `overlay.offset` | `{ "x": 0, "y": 8 }` | Afstand tot het anker (logische px) |
| `overlay.hide_from_capture` | `true` | Overlay niet in schermdeling/screenshots |
| `window.<label>` | – | Vensterstand per venster (`main`, `meeting`, `transcript`, `settings`) |
| `lifecycle.shutdown_timeout_ms` | `15000` | Totaal budget voor netjes afsluiten |
| `lifecycle.confirm_quit_during_meeting` | `true` | Vragen bij afsluiten tijdens een meeting |

**Voor `spike-gpui` (fase 0) extra te controleren**
- `tray-icon` (macOS/Windows) en `ksni` (Linux) naast de GPUI-event-loop.
- Tijdsbudget van `on_app_quit` en of afsluiten uit te stellen is (macOS `NSTerminateLater`, Windows `WM_QUERYENDSESSION`).
- Overlay-plaatsing met `WindowKind::PopUp` op meerdere schermen met verschillende schaal, en `WindowKind::LayerShell` op GNOME/KDE.
- `handy-keys`: losse modifiers, Fn-toets en muisknoppen op alle drie de platforms.
