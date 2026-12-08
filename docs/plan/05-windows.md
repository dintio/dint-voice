### Vensters

> **Context (bijgewerkt):** besluit #6 is genomen: **Tauri 2 + React/TypeScript** is de desktop-schil (PLAN §0, `apps/desktop`). Waar hieronder "GPUI-pad" staat, lees: *eigen crate zonder Tauri-plugin*. De framework-neutrale host-services blijven, zodat CLI, server en tests dezelfde code gebruiken.

Dit deel legt het **venstermodel** van Dint Voice Desktop vast: welke vensters er zijn, met welke vlaggen per platform, en hoe ze onder **GPUI** (besluit #6) en onder **Tauri 2** (terugvaloptie) gebouwd worden.

**Hoofdregel: de app neemt nooit de toetsenbordfocus over terwijl je dicteert.** Live typen (A2) gaat naar het veld dat de focus heeft. Krijgt een venster van ons de focus, dan typen we in onszelf of breekt de invoer af (zie `crates/insertion`: "de host moet zijn eigen vensters ongefocust houden"). Elke keuze hieronder volgt uit deze regel.

Gecontroleerd in de broncode (december 2026): `gpui-pre` 0.3.16 (via `gpui-kit` 0.13; PLAN.md §4 noemt nog `gpui` 0.2.2), `tauri` 2.12.7, `tao` 0.37.3, `tray-icon` 0.25.1.

---

#### Overzicht

| # | Venster | Soort | Focus | Levenscyclus |
|---|---|---|---|---|
| 1 | **Opname-overlay** (pil + cursorballon) | Randloos, transparant, altijd bovenop, niet in taakbalk | **Nooit** | Bij start aangemaakt, daarna verborgen gehouden |
| 2 | **Hoofdvenster** | Normaal venster, eigen titelbalk | Normaal | Lui aangemaakt; sluiten = vernietigen (staat bewaard) |
| 3 | **Instellingen** | Normaal venster, één exemplaar | Normaal | Lui aangemaakt; sluiten = vernietigen |
| 4 | **Snelmenu** (vanuit menubalk/tray) | Randloos popover bij het tray-icoon | Mag toetsen ontvangen, **activeert de app niet** | Lui aangemaakt, daarna verborgen gehouden |

- **Geen venster = app draait door.** De app leeft in de tray. Sluiten van het laatste normale venster stopt de app **niet** (de GPUI-shell in `app.rs` op `HEAD` doet dat nog wel: `cx.quit()` bij nul vensters; dat moet weg).
- **macOS Dock-icoon:** `ActivationPolicy::Accessory` zolang alleen overlay/snelmenu bestaan; `Regular` zodra hoofdvenster of instellingen open zijn; terug naar `Accessory` als die sluiten.
- **Onboarding (§9)** krijgt geen eigen venstertype: de wizard draait in het hoofdvenster, in een modus zonder zijbalk.

---

#### 1. Opname-overlay

**Doel:** laten zien dat Dint Voice luistert, wat het doet en wat het van plan is te corrigeren. Zonder ooit de focus te pakken.

**Twee oppervlakken, dezelfde vlaggen**
| Oppervlak | Plaats | Inhoud |
|---|---|---|
| **1a Pil** | Onder in het midden van het **actieve scherm** (instelbaar: boven/onder, links/midden/rechts), 8 px boven de Dock/taakbalk (`visible_bounds`) | Status-icoon, niveaumeter/golfvorm, timer, icoon van de doel-app, korte melding |
| **1b Cursorballon** | Vlak onder (of boven, als er geen ruimte is) de **cursor in het doelveld** | Ghost-tekst (A4), correctievoorstel (§6), "3 woorden gecorrigeerd · Ongedaan maken" |

Twee aparte vensters, omdat de ballon vaak verplaatst (bij elke cursorwijziging) en de pil stil moet blijven staan. Allebei klein (pil ±240×44, ballon max. 480×120), met een transparante achtergrond en een eigen afgeronde vorm met schaduw.

**Toestanden**
| Toestand | Pil | Ballon | Klikbaar | Wanneer |
|---|---|---|---|---|
| `idle` | Verborgen (optie: mini-stip aan de schermrand) | Verborgen | Nee | Niet aan het dicteren |
| `listening` | Rode stip, niveaumeter, timer, doel-app | Ghost-tekst als die er is | Alleen "stop" en "vergrendel" | Sneltoets ingedrukt of hands-free (A1) |
| `processing` | Draaiend icoon, "Verwerken…" | Verborgen | Nee | Na loslaten: definitieve pass, opschonen, LLM |
| `ghost` (A4) | Als `listening` | **Tentative tekst** in grijs, cursief, op cursorpositie | Nee (klik gaat erdoorheen) | Streaming-model levert twijfeltekst |
| `suggestion` (§6) | "Correctie klaar" | Oud → nieuw per woord, knoppen **Toepassen** / **Negeren** | Ja, alleen de knoppen | Veld is sinds invoegen veranderd, dus niet automatisch vervangen (§6 stap 4) |
| `corrected` (§6) | Vinkje | "3 woorden gecorrigeerd · **Ongedaan maken**" (4 s, daarna weg) | Alleen "Ongedaan maken" | Correctie automatisch in het veld toegepast |
| `meeting` (B) | Rode stip + "Meeting 12:34", pauze/stop | Verborgen | Ja | Meeting-opname loopt |
| `error` | Rood, één regel: "Geen microfoon" / "Geen toegang tot toegankelijkheid" + knop "Oplossen" | Verborgen | Ja ("Oplossen" opent Instellingen) | Fout tijdens start of verwerking |
| `blocked` | "Niet in wachtwoordvelden" | Verborgen | Nee | `secure_field` of geblokkeerde app (§6 privacy) |

De toestandsmachine (`OverlayModel`) is **framework-neutraal** (zie Nieuw) en wordt gevoed door events van `dictation`, `capture`, `context` en `llm`. Overgangen gebeuren met animatie (zie Animaties); `error` blijft staan tot een klik of de volgende dictatie.

**Toetsenbord- en focusregels (overlay)**
1. Het overlayvenster wordt **nooit key/foreground/focused**: niet bij tonen, niet bij verplaatsen, niet bij klikken.
2. Een klik op een knop werkt **zonder activatie** (macOS `acceptsFirstMouse` + `canBecomeKeyWindow = NO`; Windows `WM_MOUSEACTIVATE → MA_NOACTIVATE`; Wayland `KeyboardInteractivity::None`).
3. Buiten de knoppen is de overlay **doorklikbaar** (click-through): Wayland `set_input_region`, Windows `WS_EX_TRANSPARENT` per toestand, macOS `ignoresMouseEvents` per toestand. In `ghost` en `processing` is het hele venster doorklikbaar.
4. Er is **geen toetsenbordbediening in de overlay zelf.** Accepteren/ongedaan maken gaat via een klik, via de globale sneltoets "Herstel" (`handy-keys`, observeert en slikt niets in) of via Cmd/Ctrl+Z in het doelveld.
5. Na elke toon/verberg/verplaats-actie controleert de host (debug-build) dat de frontmost app en het focusveld ongewijzigd zijn; zo niet: log `focus.stolen` met venster en actie.
6. Overlay is **uitgesloten van schermopnames**, zodat de LLM in §6 nooit onze eigen overlay "ziet": macOS `NSWindow.sharingType = .none`, Windows `SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)`, Tauri `content_protected(true)`.

**Plaatsing en meerdere schermen**
- **Actief scherm** = het scherm met het focusvenster van de doel-app (via `context`: AX-venster / `GetForegroundWindow` + `MonitorFromWindow` / `_NET_ACTIVE_WINDOW`). Geen doel-app: scherm onder de muis.
- **Cursorpositie** komt uit een nieuwe methode `ContextProvider::caret_rect()`: macOS `kAXBoundsForRangeParameterizedAttribute`, Windows UIA `TextPattern.GetSelection().GetBoundingRectangles()` met terugval op `GetGUIThreadInfo` (`rcCaret`), Linux AT-SPI `get_character_extents`; op Wayland de cursorrechthoek die de IBus-engine via `SetCursorLocation` krijgt.
- Geen cursorpositie bekend (Electron, canvas, terminal): ballon zakt in de **pil** in (tekst in de pil zelf).
- **Wissel van scherm** tijdens een dictatie: pil verhuist mee bij de volgende focuswijziging, met een korte fade (geen schuifanimatie over schermgrenzen).
- Schermwijzigingen (aansluiten, ontkoppelen, schaalfactor) volgen we via `cx.displays()` / `on_display_changed`; posities worden per `DisplayId`/UUID opnieuw berekend.
- Volledig-scherm-apps en andere Spaces/werkbladen: overlay verschijnt er ook (macOS `CanJoinAllSpaces | FullScreenAuxiliary`; Windows `TOPMOST`; Linux layer `Overlay`).

**Vensterbits per platform**
| Platform | Native constructie |
|---|---|
| **macOS** | `NSPanel` met `NSWindowStyleMaskNonactivatingPanel` + borderless, level `NSPopUpMenuWindowLevel` (101, in GPUI `NSPopUpWindowLevel`), `collectionBehavior = CanJoinAllSpaces \| FullScreenAuxiliary \| Stationary \| IgnoresCycle`, `canBecomeKeyWindow = NO`, `canBecomeMainWindow = NO`, `hidesOnDeactivate = NO`, `isOpaque = NO`, `backgroundColor = clear`, `hasShadow = NO` (schaduw zelf tekenen), `sharingType = none`. Tonen met **`orderFrontRegardless`**, nooit `makeKeyAndOrderFront`. App-policy `Accessory` |
| **Windows** | `WS_POPUP`, `WS_EX_NOACTIVATE \| WS_EX_TOPMOST \| WS_EX_TOOLWINDOW` (geen taakbalk, geen Alt+Tab) `\| WS_EX_LAYERED` (+ `WS_EX_TRANSPARENT` als doorklikbaar). `WM_MOUSEACTIVATE → MA_NOACTIVATE`. Tonen met `ShowWindow(SW_SHOWNOACTIVATE)` en `SetWindowPos(HWND_TOPMOST, …, SWP_NOACTIVATE)`; nooit `SetForegroundWindow`. DWM-rand uit, `WDA_EXCLUDEFROMCAPTURE` |
| **Linux Wayland** | `zwlr_layer_shell_v1`: layer `Overlay`, anchor `BOTTOM` (+ marge) op het gekozen `wl_output`, `keyboard_interactivity = none`, `exclusive_zone = 0` (schuift niets op), input-regio = alleen de knoppen. Werkt op KDE, Sway, Hyprland, wlroots, COSMIC. **Niet op GNOME/Mutter** (geen layer-shell) |
| **Linux X11** | Override-redirect-venster (geen WM-beheer, geen focus, geen taakbalk), ARGB-visual voor transparantie, `_NET_WM_WINDOW_TYPE_NOTIFICATION`; input-shape (`XShape`) voor doorklikken. `XRaiseWindow` na elke focuswissel, want override-redirect zit niet automatisch boven alles |

**GNOME op Wayland (geen layer-shell)**
- **Pil:** terugval op een gewone `xdg_toplevel` zonder positie (compositor kiest de plek) is lelijk en kan focus pakken. Daarom: (a) als de IBus-engine actief is, toont **IBus zelf** de ghost-tekst als **preedit** in het veld en de status als **IBus-property/candidate-paneel**; (b) de pil wordt een **systeemmelding** (`org.freedesktop.Notifications`, vervangend met `replaces_id`) of tray-status; (c) optie "Start onder XWayland" (`GDK_BACKEND`-achtig: GPUI X11-backend forceren) voor wie de echte overlay wil.
- Dit is een **bekende beperking**, geen bug: Wayland laat apps bewust niet zelf absoluut positioneren.

**In GPUI**
```rust
// pil (macOS/Windows/X11)
WindowOptions {
    kind: WindowKind::PopUp,          // macOS: NSPanel non-activating, level 101, alle Spaces
    focus: false, show: false,        // tonen doen we zelf, zonder activeren
    titlebar: None, is_movable: false, is_resizable: false, is_minimizable: false,
    window_background: WindowBackgroundAppearance::Transparent,
    display_id: Some(actief_scherm),
    window_bounds: Some(WindowBounds::Windowed(pil_bounds(&display))),
    ..Default::default()
}
// Wayland (niet-GNOME)
kind: WindowKind::LayerShell(LayerShellOptions {
    namespace: "dint-voice-overlay".into(), layer: Layer::Overlay,
    anchor: Anchor::BOTTOM, margin: Some((px(0.), px(0.), px(56.), px(0.))),
    keyboard_interactivity: KeyboardInteractivity::None, exclusive_zone: None, ..Default::default()
}),
```
Wat GPUI 0.3.16 al doet en wat wij moeten bijvullen (via `raw-window-handle`, `Window` implementeert `HasWindowHandle`):
| Platform | GPUI doet al | Wij voegen toe (crate `dint-winflags`) |
|---|---|---|
| macOS | `GPUIPanel` (NSPanel) + `NonactivatingPanel`, level 101, `CanJoinAllSpaces \| FullScreenAuxiliary`, `acceptsFirstMouse = YES`, `orderFront` bij `focus: false` | **`canBecomeKeyWindow` staat in GPUI hard op `YES`** → een klik maakt de panel key en het doelveld verliest key-status. Oplossing: eigen subclass/method-swizzle naar `NO` voor de overlay, of upstream-patch (`WindowOptions::can_become_key`). Verder `sharingType`, `ignoresMouseEvents`, `orderOut`/`orderFrontRegardless`, `setFrame` |
| Windows | `PopUp` = `WS_EX_TOOLWINDOW \| WS_EX_TOPMOST`, `SW_SHOWNOACTIVATE` bij `focus: false`, DWM-rand verborgen, transparantie via composition-attribuut | **Geen `WS_EX_NOACTIVATE`**, en GPUI antwoordt **`WM_MOUSEACTIVATE → MA_ACTIVATE`** (activeert bij elke klik). Oplossing: `SetWindowLongPtrW(GWL_EXSTYLE, … \| WS_EX_NOACTIVATE)` + window-subclass (`SetWindowSubclass`) die `MA_NOACTIVATE` teruggeeft. Verder `WDA_EXCLUDEFROMCAPTURE`, `WS_EX_TRANSPARENT`, `ShowWindow(SW_HIDE/SW_SHOWNOACTIVATE)`, `SetWindowPos` |
| X11 | `PopUp` = override-redirect + type `NOTIFICATION`, ARGB-visual als er een compositor is | Input-shape, `XRaiseWindow`, verplaatsen/verbergen via `x11rb` |
| Wayland | `LayerShell` met `target_output` via `display_id`, `set_input_region`, `set_exclusive_zone` | Marge bijwerken voor verplaatsen (GPUI heeft geen `set_margin`): voorlopig venster opnieuw openen; upstream-patch voorstellen |
| Alle | — | **GPUI heeft geen publieke `show()`/`hide()`/`set_position()` per venster.** Daarom native via `dint-winflags`, of (simpeler, eerste versie) bij elke toon-actie het venster opnieuw openen met `focus: false` en bij verbergen sluiten. Spike meet welke van de twee flikkert of focus pakt |

**In Tauri 2**
```rust
WebviewWindowBuilder::new(app, "overlay-pill", WebviewUrl::App("overlay.html".into()))
    .transparent(true)              // macOS: vereist "macOSPrivateApi": true in tauri.conf.json
    .decorations(false).shadow(false).resizable(false)
    .always_on_top(true).visible_on_all_workspaces(true)
    .skip_taskbar(true)
    .focused(false).focusable(false) // Win: WS_EX_NOACTIVATE · macOS: canBecomeKey = NO · Linux: accept_focus(false)
    .accept_first_mouse(true)
    .content_protected(true)         // niet zichtbaar in screenshots
    .visible(false)
    .position(x, y).inner_size(240., 44.)
    .build()?;
// doorklikken per toestand: window.set_ignore_cursor_events(true)
```
- **macOS:** Tauri maakt een `NSWindow`, geen `NSPanel`; `show()` roept in `tao` `makeKeyAndOrderFront` aan (met `focusable(false)` wordt het venster niet key, maar het blijft een gewoon venster: **niet boven volledig-scherm-apps**). Oplossing: community-plugin **`tauri-nspanel`** (zet het venster om naar een non-activating `NSPanel`); versie in de spike vastpinnen. `macOSPrivateApi` betekent: **geen Mac App Store** (geen probleem, we verspreiden via `.dmg`).
- **Windows:** `focusable(false)` zet `WS_EX_NOACTIVATE`; `skip_taskbar` geeft geen `WS_EX_TOOLWINDOW` (Alt+Tab-gedrag in de spike controleren; anders zelf zetten via `hwnd()`).
- **Linux:** geen layer-shell in Tauri. Wayland: `gtk-layer-shell` op het GTK-venster (`window.gtk_window()`), werkt niet op GNOME. X11: `always_on_top` werkt; geen echte override-redirect. Transparantie in WebKitGTK vereist een compositor en heeft bekende render-bugs.
- Inhoud in HTML/CSS (animaties met CSS, `prefers-color-scheme`), gestuurd via events uit Rust (`overlay://state`).

**Levenscyclus**
- Aangemaakt bij het starten van de app (verborgen), zodat de eerste dictatie geen opstartvertraging of flikkering heeft. Op Windows/X11 blijft het venster bestaan en wisselt alleen zichtbaarheid; op Wayland wordt de layer-surface per dictatie gemaakt en weer vernietigd (een verborgen layer-surface bestaat niet).
- Teken-frequentie omlaag als niets beweegt (`inactive_frame_interval`); niveaumeter maximaal 30 fps.

---

#### 2. Hoofdvenster

**Doel:** alles terugvinden en bewerken: dictaten, meetings, imports, transcripten, samenvattingen en de (video)editor.

**Inhoud**
| Zone | Inhoud |
|---|---|
| Zijbalk | Bibliotheek: Dictaten · Meetings · Imports · Zoeken; filters (app, taal, apparaat); Plugins. **Instellingen verhuizen naar een eigen venster** (nu nog een pagina in `main_window.rs`) |
| Lijst | Opnames met tijd, duur, bron (mic/systeem/telefoon), status (live/definitief/verwerken) |
| Detail | Transcript met sprekers (B5), samenvatting (B7), actiepunten, notities (B6), export (C8) |
| **Editor** | Golfvorm per spoor, afspelen, transcript-gestuurd knippen (tekst selecteren = fragment), sprekers hernoemen, opnieuw transcriberen. **Video** voor geïmporteerde schermopnames/calls: speler + tijdlijn |
| Dropzone | Hele venster: audio/video slepen = importeren (B12), met overlay "Laat los om te importeren" |

**Vensterbits**
| Platform | Instelling |
|---|---|
| macOS | Normaal `NSWindow`, transparante titelbalk met verplaatste traffic lights (`set_traffic_light_position`), vibrancy in de zijbalk (`Blurred`), native tabs uit |
| Windows | Normaal venster met eigen titelbalk (client-side), Mica (`MicaBackdrop`) op Windows 11, Snap Layouts via `on_hit_test_window_control` |
| Linux | Client-side decoraties op Wayland/GNOME (`WindowDecorations::Client`), server-side waar de compositor dat aanbiedt (KDE) |

- **GPUI:** `WindowKind::Normal`, `focus: true`, `titlebar: Some(TitlebarOptions { appears_transparent: true, .. })`, `app_owns_titlebar_drag: true`, `window_min_size: 720×480`, `window_background: Blurred/MicaBackdrop`, `app_id: "io.dint.voice"`. Bestanden: `div().on_drop::<ExternalPaths>(…)` + `FileDropEvent` (werkt op macOS, Windows, X11 en Wayland).
- **Tauri:** `WebviewWindowBuilder` met `title_bar_style(TitleBarStyle::Overlay)` + `hidden_title(true)` (macOS), `decorations(false)` + eigen titelbalk (Windows/Linux, `data-tauri-drag-region`), `drag_and_drop(true)` + `WindowEvent::DragDrop`.
- **Video in GPUI is een gat:** er is geen video-element. Nodig: decoderen (`ffmpeg-next` of GStreamer) naar frames → `img(RenderImage)`; op macOS kan `surface()` met `CVPixelBuffer` (zero-copy). Audio-only editor eerst; video pas als de spike een vloeiende 1080p30-weergave haalt. In Tauri is dit gewoon `<video>`.
- **Focus:** normaal venster. Maar: **zolang een dictatie loopt, wordt het hoofdvenster nooit door de app naar voren gehaald** (geen `activate_window` na import, melding, of klaar-met-verwerken). Dicteren *in* het hoofdvenster (bijv. notities) mag: dan is Dint Voice zelf de doel-app.
- **Levenscyclus:** lui aangemaakt (tray "Open Dint Voice", Dock-klik via `on_reopen`, sneltoets, deep link, of drop op het Dock-icoon). Sluiten = vernietigen; grootte, plaats, scherm en geopende pagina worden eerst bewaard. Eén exemplaar: opnieuw openen activeert het bestaande venster.

---

#### 3. Instellingen

**Doel:** alles wat je instelt, op één plek, los van de bibliotheek.

**Inhoud (tabs links)**
| Tab | Inhoud |
|---|---|
| **Microfoons** | Apparaat kiezen, live niveaumeter, echo-onderdrukking, systeemgeluid testen (§9 stap 7) |
| **Modellen** | Talen, streaming- en definitief model, download met voortgang, schijfgebruik, verwijderen |
| **Sneltoetsen** | Dicteren, hands-free, Herstel, command mode, snelmenu; opnemen van een combinatie |
| **Opslag** | Datamap (`DataDirs`), bewaartermijn, audio bewaren ja/nee, opruimen, export-map |
| Ook | Dicteren (live/na loslaten, overlaypositie), Autocorrectie (§6, per app), LLM (§8), Plugins, Netwerk, Over/updates (zie `03-tauri-network.md`) |

- **Vensterbits:** normaal venster, vaste breedte (±760), hoogte vrij, niet minimaliseerbaar op macOS (`is_minimizable: false`), geen Mica. macOS: `Regular`-policy zolang het open is.
- **GPUI:** `WindowKind::Normal`, `focus: true`, `is_resizable: true`, `window_min_size: 640×480`. Op macOS opent Cmd+, het venster.
- **Tauri:** apart `WebviewWindow` met label `settings`, `center()`, `resizable(true)`, `min_inner_size(640., 480.)`.
- **Focusregels:**
  - Tijdens het **opnemen van een sneltoets** pauzeert de host de globale sneltoets-listener, anders start je een dictatie terwijl je de toets kiest.
  - Microfoontest en model-download stoppen niet als het venster de focus verliest.
  - Een `error` in de overlay met knop "Oplossen" opent dit venster **op de juiste tab**; dat mag de focus pakken (de dictatie is dan al gestopt).
- **Levenscyclus:** lui aangemaakt, één exemplaar, sluiten = vernietigen (laatste tab + grootte bewaard).

---

#### 4. Snelmenu (menubalk/tray)

**Doel:** de vaakste acties zonder het hoofdvenster te openen.

**Inhoud:** status (klaar / luistert / meeting loopt) · **Start/stop dictaat** · **Start meeting** · microfoon kiezen · modus live/na loslaten · laatste 5 dictaten (klik = kopiëren) · Pauzeer autocorrectie 1 uur · Open Dint Voice · Instellingen · Stoppen.

**Gedrag**
- Opent onder (macOS) of boven (Windows) het tray-icoon. Positie komt uit `tray-icon`: het klik-event levert de rechthoek van het icoon (`TrayIconEvent::Click { rect, .. }`).
- Sluit bij Esc, klik erbuiten (focus kwijt) of na een actie.
- Toetsenbord: pijltjes + Enter. Het snelmenu **mag key worden, maar activeert de app niet**: de doel-app blijft de actieve app.
- Na "Start dictaat" verbergt het menu zich **eerst** en gaat de focus terug naar het vorige venster; pas daarna start de opname.

**Vensterbits per platform**
| Platform | Constructie |
|---|---|
| macOS | Non-activating `NSPanel` (GPUI `WindowKind::PopUp`), **wel** `canBecomeKeyWindow = YES`, transparant met vibrancy, sluit op `windowDidResignKey`. Na verbergen wordt het vorige key-venster vanzelf weer key (de app is nooit actief geworden) |
| Windows | `WS_POPUP \| WS_EX_TOOLWINDOW \| WS_EX_TOPMOST`, **met** activatie (anders geen toetsen). Vóór tonen `GetForegroundWindow()` onthouden; na verbergen `SetForegroundWindow(vorige)` (toegestaan, want wij zijn dan voorgrond). Sluit op `WM_ACTIVATE(WA_INACTIVE)` |
| Linux | Tray via StatusNotifierItem (`tray-icon`/`ksni`) levert **geen** klikpositie en vaak alleen een menu. Daarom: **native tray-menu** (`muda`) met dezelfde acties. Popover alleen op X11 (bij de muis) |

- **GPUI:** `WindowKind::PopUp`, `focus: true` (macOS: panel wordt key zonder app-activatie), `window_background: Blurred`, `display_id` = scherm van het tray-icoon. Tray zelf via `tray-icon` (GPUI heeft geen tray).
- **Tauri:** `TrayIconBuilder` (ingebouwd) + `tauri-plugin-positioner` (`Position::TrayCenter`); venster `decorations(false)`, `transparent(true)`, `always_on_top(true)`, `skip_taskbar(true)`, `focused(true)`; op macOS via `tauri-nspanel` als non-activating panel. Sluiten op `WindowEvent::Focused(false)`.
- **Levenscyclus:** lui aangemaakt bij de eerste klik, daarna verborgen gehouden (snel openen).

---

#### Gedeelde functies

**Donker/licht**
- Volgt het systeem, met keuze Systeem/Licht/Donker in Instellingen.
- GPUI: `window.appearance()` + `observe_window_appearance`; `gpui-component` `Theme::sync_system_appearance`. Linux leest `org.freedesktop.appearance color-scheme` via het portal (zit in GPUI).
- Tauri: `theme(None)` volgt het systeem, `WindowEvent::ThemeChanged`, CSS `prefers-color-scheme`.
- Overlay heeft een eigen, iets contrastrijker palet (moet leesbaar zijn boven elke achtergrond).

**Animaties**
- Overlay: verschijnen = fade + schaal 0,96→1 in 120 ms; verdwijnen 90 ms; toestandswissel = cross-fade 150 ms; niveaumeter ±30 fps.
- **Venster-animaties tekenen we zelf binnen het transparante venster** (opacity/transform op de inhoud), omdat geen van beide frameworks native venster-animaties per platform gelijk aanbiedt. Pas na de fade-out wordt het venster echt verborgen.
- GPUI: `with_animation` (respecteert `cx.reduce_motion()`); Tauri: CSS-transities + `prefers-reduced-motion`.
- "Bewegingen beperken" van het systeem = geen schaal/schuif, alleen korte fade.

**Grootte en plaats onthouden**
- Voor hoofdvenster en instellingen: `bounds`, `maximized/fullscreen`, **scherm-UUID** en schaalfactor, in SQLite via `store.set_setting("window.main", …)` (geen apart bestand).
- Herstellen alleen als dat scherm nog bestaat en de rechthoek minstens 50% zichtbaar is in `visible_bounds`; anders gecentreerd op het actieve scherm.
- GPUI: `window.window_bounds()` + `cx.observe_window_bounds` (debounce 500 ms), herstellen via `WindowOptions { window_bounds, display_id }`; op macOS aanvullend `native_window_state()`.
- Tauri: `tauri-plugin-window-state` (alleen voor `main` en `settings`, **niet** voor overlay en snelmenu).
- Overlay: alleen de **gekozen hoek/rand** en een eventuele handmatige verschuiving per scherm, geen absolute coördinaten.

**Slepen en neerzetten**
- Audio (`wav`, `m4a`, `mp3`, `flac`, `ogg`, `opus`) en video (`mp4`, `mov`, `mkv`, `webm`) in hoofdvenster → import (B12). Ook op het Dock-icoon (macOS `on_open_urls`/open-file) en op het tray-icoon waar het OS dat kan.
- Overlay en snelmenu nemen **geen** drops aan (anders onderschept een doorklikbare overlay een sleepactie naar de doel-app).
- Bestandscontrole in Rust (type op inhoud, niet op extensie), import op de achtergrond, voortgang in de lijst.

---

#### Functietabel: GPUI vs Tauri 2

| Functie | GPUI (gpui-pre 0.3.16) | Tauri 2 (2.12 / tao 0.37) | Bekende gaten |
|---|---|---|---|
| **Transparante achtergrond** | `WindowBackgroundAppearance::Transparent/Blurred/Mica*` op alle drie | `transparent(true)`; macOS alleen met `macOSPrivateApi` | **Linux X11:** alleen met compositor (ARGB); zonder compositor zwart. WebKitGTK: render-artefacten. Windows 10: `Blurred` beperkt |
| **Randloos** | `titlebar: None` + `PopUp`; CSD op Linux | `decorations(false)` | Wayland/GNOME: geen SSD, dus altijd eigen rand en schaduw tekenen |
| **Altijd bovenop** | `PopUp`: macOS level 101, Win `TOPMOST`, X11 override-redirect, Wayland layer `Overlay` | `always_on_top(true)` | Windows: andere `TOPMOST`-vensters en exclusieve full-screen games kunnen erboven. Wayland + Tauri: genegeerd zonder layer-shell |
| **Niet in taakbalk** | `PopUp` = `WS_EX_TOOLWINDOW`; macOS Accessory; X11 override-redirect | `skip_taskbar(true)` | Tauri/Windows: Alt+Tab-gedrag controleren; Wayland: hint, compositor beslist |
| **Tonen zonder focus** | macOS `orderFront` + NonactivatingPanel; Win `SW_SHOWNOACTIVATE` bij `focus:false`; Wayland `KeyboardInteractivity::None` | `focused(false)` + `focusable(false)` | **GPUI macOS: `canBecomeKeyWindow` altijd `YES`** · **GPUI Windows: geen `WS_EX_NOACTIVATE`, `MA_ACTIVATE` bij klik** · GPUI: geen publieke show/hide per venster · Tauri macOS: `NSWindow` i.p.v. `NSPanel` (→ `tauri-nspanel`) |
| **Klikken zonder focus** | Na onze patch (`MA_NOACTIVATE`, `canBecomeKey=NO`) | `accept_first_mouse(true)` + `focusable(false)` | X11: sommige WM's geven override-redirect toch focus bij klik → `XSetInputFocus` nooit aanroepen; spike |
| **Doorklikken** | Wayland `set_input_region`; elders native | `set_ignore_cursor_events` (heel venster) | Gedeeltelijk doorklikken (alleen knoppen raakbaar) in Tauri alleen per venster, niet per regio |
| **Meerdere schermen** | `cx.displays()`, `DisplayId`/UUID, `visible_bounds`, `display_id` in opties, `on_display_changed` | `available_monitors`, `monitor_from_point`, `cursor_position` | **Wayland: geen absolute positie** (alleen layer-shell-anker + marge per output); GNOME zonder layer-shell: geen plaatsing |
| **Volgen van de cursor (caret)** | Zelf via `context` (AX/UIA/AT-SPI/IBus) + verplaatsen | Zelfde Rust-code + `set_position` | Electron/canvas/terminals geven vaak geen caret-rechthoek → pil-terugval. Wayland: alleen via IBus |
| **Slepen en neerzetten** | `FileDropEvent`/`ExternalPaths` op macOS, Windows, X11, Wayland | `drag_and_drop(true)` + `WindowEvent::DragDrop` | Tauri: drag-drop-handler botst met HTML5-drag in de webview (één van beide kiezen) |
| **Donker/licht** | `appearance()`, `observe_window_appearance`, portal op Linux | `theme(None)`, `ThemeChanged` | Linux zonder portal (kale WM's): geen signaal → handmatige keuze |
| **Animaties** | `with_animation`, `reduce_motion` | CSS | Native venster-animaties niet gelijk op 3 OS'en → zelf tekenen in transparant venster |
| **Grootte/plaats onthouden** | `window_bounds()`, `observe_window_bounds`, `native_window_state` (macOS) | `tauri-plugin-window-state` | Wayland: compositor bepaalt de plek van toplevels; alleen grootte is betrouwbaar |
| **Tray** | **Niet in GPUI** → `tray-icon` + `muda` | Ingebouwd (`TrayIconBuilder`) | Linux SNI: geen klikpositie, GNOME heeft de AppIndicator-extensie nodig |
| **Uit screenshots houden** | Native (`sharingType`, `WDA_EXCLUDEFROMCAPTURE`) | `content_protected(true)` | Linux: bestaat niet; daarom alleen het **actieve venster** vastleggen (§6), nooit het hele scherm |
| **Video afspelen** | Geen element; zelf decoderen naar frames | `<video>` | Belangrijkste functioneel verschil voor de editor |

---

#### Spike-criterium: geen focusverlies

Onderdeel van `spike-gpui` (§10 fase 0, punt 4) en bij falen van de Tauri-terugval. **Faalt dit op een platform, dan is GPUI op dat platform no-go** (eerst één workaround, daarna Tauri).

**Opstelling**
- Doel-apps per platform: macOS TextEdit, Safari-tekstveld, Slack (Electron); Windows Kladblok, Word, Chrome-tekstveld; Linux gedit, Firefox, Kate. Plus een eigen mini-doel-app `focus-probe` die elk focus-in/out- en toetsevent met tijdstempel logt.
- Script (`spike-gpui/focus-test`): focus het doelveld, start live typen via `insertion` (één teken per 30 ms, 2000 tekens), en doe tegelijk:
  1. overlay 500× tonen/verbergen (pil én ballon);
  2. 200 toestandswissels, inclusief `ghost`-updates op elke 100 ms;
  3. 200× de ballon verplaatsen naar de nieuwe cursorpositie;
  4. 50× een synthetische klik op de knop "Ongedaan maken"/"Toepassen";
  5. wisselen van scherm (tweede monitor) en van Space/werkblad;
  6. doel-app in volledig scherm;
  7. met een actieve IME (Japans/Chinees) in het doelveld.

**Geslaagd als, op elk platform en elke desktop (macOS 14 en 15, Windows 10 en 11, GNOME Wayland, KDE Wayland, X11)**
| Meting | Eis |
|---|---|
| Frontmost app / voorgrondvenster (`NSWorkspace.frontmostApplication`, `GetForegroundWindow`, `_NET_ACTIVE_WINDOW`) | **0 keer** veranderd |
| Focus-out-events in `focus-probe` | **0** |
| Ingevoegde tekst | Alle 2000 tekens, in volgorde, geen dubbele |
| IME-compositie | Niet afgebroken |
| Cursorpositie in het doelveld | Ongewijzigd door overlay-acties |
| Overlay zichtbaar boven volledig-scherm-app en op tweede scherm | Ja (GNOME Wayland: terugval volgens "GNOME op Wayland" werkt) |
| Flikkering bij tonen (opnieuw openen vs. verborgen houden) | Gemeten en gekozen; tonen < 50 ms |

Resultaat in `docs/spikes/gpui-focus.md` met een tabel per platform en de gekozen workaround.

---

#### Acceptatie

- De focustest hierboven slaagt op macOS, Windows en Linux (X11 + KDE Wayland; GNOME Wayland met terugval), zowel lokaal als in een handmatige release-checklist.
- Tijdens 10 minuten live dicteren in TextEdit, Kladblok en gedit verandert de voorgrond-app nooit, ook niet bij klikken op "Ongedaan maken" in de overlay.
- De overlay staat op het scherm van de doel-app, ook na het wisselen van monitor, en verschijnt boven een volledig-scherm-app.
- De overlay is niet zichtbaar in de screenshot die §6 naar de LLM stuurt (test: screenshot bevat geen overlay-pixels).
- Ghost-tekst staat binnen 16 px van de cursor in TextEdit, Kladblok en gedit; zonder cursorpositie verschijnt hij in de pil.
- Een audio- of videobestand op het hoofdvenster slepen maakt een import aan; slepen op de overlay doet niets.
- Hoofdvenster en instellingen openen na herstarten op dezelfde plek en grootte; is dat scherm weg, dan gecentreerd op het actieve scherm.
- Wisselen van licht naar donker in het systeem past alle open vensters aan zonder herstart.
- Sluiten van het laatste normale venster laat de app in de tray doorlopen; Dock-icoon verdwijnt op macOS.
- "Bewegingen beperken" aan: geen schaal-animaties meer.

---

#### Nieuw

**Crates (zonder GPUI- of Tauri-afhankelijkheid, dus herbruikbaar door beide shells)**
| Crate | Inhoud |
|---|---|
| `crates/overlay` (`dint-overlay`) | `OverlayModel`: toestandsmachine (`idle`, `listening`, `processing`, `ghost`, `suggestion`, `corrected`, `meeting`, `error`, `blocked`), invoer uit events, uitvoer = te tonen inhoud + welke regio's klikbaar zijn. `Placement`: berekent pil- en ballonpositie uit scherm, `visible_bounds`, caret-rechthoek en voorkeur. Puur, getest zonder venster |
| `crates/winflags` (`dint-winflags`) | Werkt op `raw-window-handle`: `make_non_activating`, `set_click_through(regions)`, `exclude_from_capture`, `show_no_activate`, `hide`, `set_frame`, `remember_foreground`/`restore_foreground`. Backends `macos/` (objc2: NSPanel-flags, `canBecomeKey`-override), `windows/` (`windows`-crate: exstyle, subclass `MA_NOACTIVATE`, display affinity), `linux/` (`x11rb`: shape, raise). Geen-op op Wayland (daar doet layer-shell het) |
| `crates/context` (uitbreiding) | `ContextProvider::caret_rect()` en `active_display()` per platform (AX, UIA + `GetGUIThreadInfo`, AT-SPI, IBus-cursorlocatie) |
| `crates/store` (uitbreiding) | Instellingssleutels `window.main`, `window.settings` (bounds, scherm-UUID, toestand), `overlay.anchor`, `overlay.offset.<scherm>`; geen migratie nodig (bestaande `settings`-tabel) |

**Modules in `apps/desktop` (GPUI)**
| Module | Inhoud |
|---|---|
| `src/windows/mod.rs` | `WindowManager`: één handle per venster, lui openen, tonen/verbergen, Dock-policy wisselen, app niet stoppen bij nul vensters |
| `src/windows/overlay.rs` | Pil en ballon (GPUI-views op `OverlayModel`), `PopUp`/`LayerShell`-keuze, GNOME-terugval |
| `src/windows/main.rs` | Hoofdvenster (huidige `main_window.rs` + bibliotheek, editor, dropzone) |
| `src/windows/settings.rs` | Instellingenvenster met tabs (vervangt de pagina `views/settings.rs`) |
| `src/windows/quick.rs` | Snelmenu + tray (`tray-icon`, `muda`), foreground terugzetten |
| `src/windows/persist.rs` | Bounds bewaren/herstellen via `store` |

**Tauri-terugval:** dezelfde crates, plus `tauri-nspanel` (macOS), `tauri-plugin-window-state`, `tauri-plugin-positioner`, `gtk-layer-shell` (Wayland), en HTML-views `overlay.html`, `quick.html`.

**Extensiepunt en events**
- Nieuwe events (alleen lezen, voor plugins): `overlay.state` `{ state }`, `window.opened` / `window.closed` `{ window }`.
- Plugins tekenen **niet** in de overlay (geen focus- of privacyrisico); ze kunnen alleen een korte statusregel leveren via een bestaand event.

**Spike-aanvulling (fase 0, `spike-gpui`):** focustest hierboven op 7 desktops; `canBecomeKey`-override en `MA_NOACTIVATE`-subclass onder GPUI; verborgen houden vs. opnieuw openen; layer-shell-marge bijwerken; GNOME-terugval (IBus-preedit + melding); video-frames in GPUI (1080p30); `tray-icon`-klikpositie op 3 OS'en.
