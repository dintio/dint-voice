// Wizard strings (`ui.language`). English and Dutch are translated; any other
// language can be picked and falls back to English text.
import { createContext, useContext } from "react";
import type { UiLanguage } from "./api";

const en = {
  appName: "Dint Voice",
  back: "Back",
  next: "Next",
  skip: "Skip",
  finish: "Finish",
  stepOf: "Step {n} of {total}",
  skipSetup: "Skip setup",
  // steps
  "step.welcome": "Welcome",
  "step.permissions": "Permissions",
  "step.languages": "Languages",
  "step.models": "Speech model",
  "step.dictation": "Dictation",
  "step.ai": "AI",
  "step.meetings": "Meetings",
  "step.done": "Done",
  // welcome
  "welcome.title": "Welcome to Dint Voice",
  "welcome.lead": "Speak instead of type, in any app. Dint Voice turns your voice into text while you talk and can record and transcribe meetings.",
  "welcome.f1": "Dictate anywhere with one shortcut, with live text as you speak",
  "welcome.f2": "Meetings: microphone and system audio, transcript and summary",
  "welcome.f3": "Optional AI clean-up, voice modes and your own vocabulary",
  "welcome.privacy": "Local-first and private",
  "welcome.privacyText": "Speech recognition runs on this device. Nothing leaves your computer unless you turn on a cloud service yourself.",
  "welcome.language": "App language",
  "welcome.otherLanguage": "Other language…",
  "welcome.untranslated": "Not translated yet, the app shows English text for now.",
  "welcome.time": "Setup takes about two minutes. Every step can be skipped and changed later in Settings.",
  // permissions
  "perm.title": "Permissions",
  "perm.lead": "Dint Voice only asks for what it needs. The status updates live.",
  "perm.required": "Required",
  "perm.optional": "Optional",
  "perm.allow": "Allow",
  "perm.openSettings": "Open System Settings",
  "perm.granted": "Allowed",
  "perm.denied": "Not allowed",
  "perm.not_determined": "Not asked yet",
  "perm.unsupported": "Not needed here",
  "perm.microphone": "Microphone",
  "perm.microphone.why": "To hear what you dictate.",
  "perm.accessibility": "Accessibility",
  "perm.accessibility.why": "To listen for the dictation shortcut and type the text into other apps.",
  "perm.screen": "Screen & system audio recording",
  "perm.screen.why": "For meetings: record the other participants (system audio) and the screen.",
  "perm.camera": "Camera",
  "perm.camera.why": "For video notes and camera recordings.",
  "perm.notifications": "Notifications",
  "perm.notifications.why": "To tell you when a transcript or summary is ready.",
  "perm.restartTitle": "Restart needed",
  "perm.restartText": "macOS applies Accessibility and Screen Recording only after Dint Voice restarts. After allowing them in System Settings, restart; setup continues where you left off.",
  "perm.restart": "Restart Dint Voice",
  "perm.missingRequired": "Dictation needs the required permissions. You can continue and allow them later.",
  // languages
  "lang.title": "Which languages do you speak?",
  "lang.lead": "Pick the languages you dictate in. This decides which speech models fit.",
  "lang.auto": "Auto-detect",
  "lang.autoHint": "Auto-detect recognises the language per dictation. Picking one language makes recognition a bit faster and more accurate.",
  "lang.more": "More languages",
  // models
  "models.title": "Speech model",
  "models.lead": "Speech recognition runs locally. Download a model once (about {size}); it works offline after that.",
  "models.recommended": "Recommended",
  "models.reasonLive": "Live text while you speak, covers your languages, fits this computer ({ram} GB memory, {tier} tier).",
  "models.reasonAccurate": "Optional: a more accurate model for the final text after you stop speaking.",
  "models.others": "Other models",
  "models.download": "Download",
  "models.cancel": "Cancel",
  "models.installed": "Installed",
  "models.inUse": "In use",
  "models.use": "Use",
  "models.live": "live",
  "models.languages": "{n} languages",
  "models.skipCloud": "Skip, use cloud speech later",
  "models.needModel": "Download a model to continue, or skip and set up cloud speech later.",
  "models.failed": "Download failed: {e}",
  "tier.low": "small",
  "tier.medium": "medium",
  "tier.high": "large",
  // dictation
  "dict.title": "Dictation",
  "dict.lead": "Choose how you start dictating.",
  "dict.shortcut": "Shortcut",
  "dict.record": "Record…",
  "dict.recording": "Press a key combination…",
  "dict.mode": "Mode",
  "dict.hold": "Hold to talk",
  "dict.toggle": "Press to start, press again to stop",
  "dict.live": "Live typing",
  "dict.liveHint": "Type text into the app while you speak. Off: the text is inserted after you stop.",
  // ai
  "ai.title": "AI (optional)",
  "ai.lead": "An AI model can clean up dictations, fix punctuation and summarise meetings. Without it, Dint Voice works fully.",
  "ai.none": "None",
  "ai.noneHint": "Only local speech recognition.",
  "ai.key": "API key",
  "ai.keyHint": "OpenAI, Anthropic, OpenRouter, Groq. Text is sent to the provider.",
  "ai.local": "Local",
  "ai.localHint": "Ollama or LM Studio on this computer. Nothing leaves your device.",
  "ai.provider": "Provider",
  "ai.apiKey": "API key",
  "ai.model": "Model",
  "ai.save": "Save",
  "ai.test": "Test",
  "ai.detect": "Detect",
  "ai.saved": "Saved",
  "ai.notFound": "Not found. Start Ollama or LM Studio and try again.",
  "ai.found": "Found {name}",
  // meetings
  "meet.title": "Meetings (optional)",
  "meet.lead": "Record meetings from any app (Zoom, Teams, Meet) with your microphone and the system audio.",
  "meet.systemAudio": "System audio",
  "meet.available": "Available",
  "meet.needsPermission": "Needs permission",
  "meet.unsupported": "Not available",
  "meet.allow": "Allow system audio",
  "meet.retention": "Keep meeting audio",
  "meet.forever": "Forever",
  "meet.days": "{n} days",
  "meet.consent": "Always tell participants that you record.",
  // done
  "done.title": "You're ready",
  "done.lead": "Try it: click in the field below, then use your shortcut ({shortcut}) and say something.",
  "done.placeholder": "Your dictation appears here…",
  "done.status": "Status",
  "done.idle": "Waiting for the shortcut",
  "done.recording": "Listening…",
  "done.transcribing": "Transcribing…",
  "done.inserted": "Inserted",
  "done.failed": "Failed",
  "done.start": "Start test dictation",
  "done.stop": "Stop",
  "done.autostart": "Start Dint Voice when I log in",
  "done.tips": "Tips",
  "done.tip1": "Hold the shortcut and speak; release to insert the text.",
  "done.tip2": "Everything you set here can be changed in Settings, including running this setup again.",
  "common.error": "Something went wrong: {e}",
};

export type StringKey = keyof typeof en;

const nl: Record<StringKey, string> = {
  appName: "Dint Voice",
  back: "Terug",
  next: "Volgende",
  skip: "Overslaan",
  finish: "Afronden",
  stepOf: "Stap {n} van {total}",
  skipSetup: "Installatie overslaan",
  "step.welcome": "Welkom",
  "step.permissions": "Toestemmingen",
  "step.languages": "Talen",
  "step.models": "Spraakmodel",
  "step.dictation": "Dicteren",
  "step.ai": "AI",
  "step.meetings": "Meetings",
  "step.done": "Klaar",
  "welcome.title": "Welkom bij Dint Voice",
  "welcome.lead": "Praten in plaats van typen, in elke app. Dint Voice zet je stem om in tekst terwijl je praat en kan meetings opnemen en uitschrijven.",
  "welcome.f1": "Overal dicteren met één sneltoets, met live tekst terwijl je praat",
  "welcome.f2": "Meetings: microfoon en systeemgeluid, transcript en samenvatting",
  "welcome.f3": "Optioneel AI-opschoning, spraakmodi en je eigen woordenlijst",
  "welcome.privacy": "Lokaal en privé",
  "welcome.privacyText": "Spraakherkenning draait op dit apparaat. Er verlaat niets je computer, tenzij je zelf een clouddienst aanzet.",
  "welcome.language": "Taal van de app",
  "welcome.otherLanguage": "Andere taal…",
  "welcome.untranslated": "Nog niet vertaald, de app toont voorlopig Engelse tekst.",
  "welcome.time": "De installatie duurt ongeveer twee minuten. Elke stap is over te slaan en later te wijzigen in Instellingen.",
  "perm.title": "Toestemmingen",
  "perm.lead": "Dint Voice vraagt alleen wat nodig is. De status werkt live bij.",
  "perm.required": "Nodig",
  "perm.optional": "Optioneel",
  "perm.allow": "Toestaan",
  "perm.openSettings": "Open Systeeminstellingen",
  "perm.granted": "Toegestaan",
  "perm.denied": "Niet toegestaan",
  "perm.not_determined": "Nog niet gevraagd",
  "perm.unsupported": "Hier niet nodig",
  "perm.microphone": "Microfoon",
  "perm.microphone.why": "Om te horen wat je dicteert.",
  "perm.accessibility": "Toegankelijkheid",
  "perm.accessibility.why": "Om de sneltoets te herkennen en de tekst in andere apps te typen.",
  "perm.screen": "Scherm- en systeemgeluidopname",
  "perm.screen.why": "Voor meetings: de andere deelnemers (systeemgeluid) en het scherm opnemen.",
  "perm.camera": "Camera",
  "perm.camera.why": "Voor videonotities en camera-opnames.",
  "perm.notifications": "Meldingen",
  "perm.notifications.why": "Om te laten weten wanneer een transcript of samenvatting klaar is.",
  "perm.restartTitle": "Herstart nodig",
  "perm.restartText": "macOS past Toegankelijkheid en Schermopname pas toe na een herstart van Dint Voice. Sta ze toe in Systeeminstellingen en herstart; de installatie gaat daarna verder waar je was.",
  "perm.restart": "Dint Voice herstarten",
  "perm.missingRequired": "Dicteren heeft de benodigde toestemmingen nodig. Je kunt doorgaan en ze later toestaan.",
  "lang.title": "Welke talen spreek je?",
  "lang.lead": "Kies de talen waarin je dicteert. Daarmee bepalen we welke spraakmodellen passen.",
  "lang.auto": "Automatisch herkennen",
  "lang.autoHint": "Automatisch herkent de taal per dictaat. Eén taal kiezen maakt de herkenning iets sneller en nauwkeuriger.",
  "lang.more": "Meer talen",
  "models.title": "Spraakmodel",
  "models.lead": "Spraakherkenning draait lokaal. Download één keer een model (ongeveer {size}); daarna werkt het offline.",
  "models.recommended": "Aanbevolen",
  "models.reasonLive": "Live tekst terwijl je praat, past bij je talen en bij deze computer ({ram} GB geheugen, klasse {tier}).",
  "models.reasonAccurate": "Optioneel: een nauwkeuriger model voor de definitieve tekst na het praten.",
  "models.others": "Andere modellen",
  "models.download": "Downloaden",
  "models.cancel": "Annuleren",
  "models.installed": "Geïnstalleerd",
  "models.inUse": "In gebruik",
  "models.use": "Gebruiken",
  "models.live": "live",
  "models.languages": "{n} talen",
  "models.skipCloud": "Overslaan, later cloudspraak gebruiken",
  "models.needModel": "Download een model om verder te gaan, of sla over en stel later cloudspraak in.",
  "models.failed": "Downloaden mislukt: {e}",
  "tier.low": "klein",
  "tier.medium": "middel",
  "tier.high": "groot",
  "dict.title": "Dicteren",
  "dict.lead": "Kies hoe je een dictaat start.",
  "dict.shortcut": "Sneltoets",
  "dict.record": "Opnemen…",
  "dict.recording": "Druk een toetscombinatie in…",
  "dict.mode": "Werking",
  "dict.hold": "Ingedrukt houden om te praten",
  "dict.toggle": "Druk om te starten, nogmaals om te stoppen",
  "dict.live": "Live typen",
  "dict.liveHint": "Typ de tekst in de app terwijl je praat. Uit: de tekst komt erin na het stoppen.",
  "ai.title": "AI (optioneel)",
  "ai.lead": "Een AI-model kan dictaten opschonen, interpunctie verbeteren en meetings samenvatten. Zonder AI werkt Dint Voice volledig.",
  "ai.none": "Geen",
  "ai.noneHint": "Alleen lokale spraakherkenning.",
  "ai.key": "API-sleutel",
  "ai.keyHint": "OpenAI, Anthropic, OpenRouter, Groq. Tekst gaat naar de provider.",
  "ai.local": "Lokaal",
  "ai.localHint": "Ollama of LM Studio op deze computer. Er verlaat niets je apparaat.",
  "ai.provider": "Provider",
  "ai.apiKey": "API-sleutel",
  "ai.model": "Model",
  "ai.save": "Opslaan",
  "ai.test": "Testen",
  "ai.detect": "Zoeken",
  "ai.saved": "Opgeslagen",
  "ai.notFound": "Niet gevonden. Start Ollama of LM Studio en probeer opnieuw.",
  "ai.found": "{name} gevonden",
  "meet.title": "Meetings (optioneel)",
  "meet.lead": "Neem meetings op uit elke app (Zoom, Teams, Meet) met je microfoon en het systeemgeluid.",
  "meet.systemAudio": "Systeemgeluid",
  "meet.available": "Beschikbaar",
  "meet.needsPermission": "Toestemming nodig",
  "meet.unsupported": "Niet beschikbaar",
  "meet.allow": "Systeemgeluid toestaan",
  "meet.retention": "Meeting-audio bewaren",
  "meet.forever": "Altijd",
  "meet.days": "{n} dagen",
  "meet.consent": "Laat deelnemers altijd weten dat je opneemt.",
  "done.title": "Je bent klaar",
  "done.lead": "Probeer het: klik in het veld hieronder, gebruik je sneltoets ({shortcut}) en zeg iets.",
  "done.placeholder": "Je dictaat verschijnt hier…",
  "done.status": "Status",
  "done.idle": "Wacht op de sneltoets",
  "done.recording": "Luistert…",
  "done.transcribing": "Uitschrijven…",
  "done.inserted": "Ingevoegd",
  "done.failed": "Mislukt",
  "done.start": "Proefdictaat starten",
  "done.stop": "Stoppen",
  "done.autostart": "Dint Voice starten bij inloggen",
  "done.tips": "Tips",
  "done.tip1": "Houd de sneltoets ingedrukt en praat; laat los om de tekst in te voegen.",
  "done.tip2": "Alles wat je hier instelt is te wijzigen in Instellingen, ook deze installatie opnieuw doorlopen.",
  "common.error": "Er ging iets mis: {e}",
};

const STRINGS: Partial<Record<UiLanguage, Record<StringKey, string>>> = { en, nl };

/** UI languages with translations. */
export const TRANSLATED_LANGUAGES = Object.keys(STRINGS);
export const isTranslated = (lang: UiLanguage) => TRANSLATED_LANGUAGES.includes(lang);

/** ISO 639-1 codes: every language the app language picker offers. */
export const ALL_LANGUAGES = (
  "aa ab af ak am an ar as av ay az ba be bg bi bm bn bo br bs ca ce ch co cr cs cu cv cy da de dv dz ee el en eo es " +
  "et eu fa ff fi fj fo fr fy ga gd gl gn gu gv ha he hi ho hr ht hu hy hz ia id ie ig ii ik io is it iu ja jv ka kg " +
  "ki kj kk kl km kn ko kr ks ku kv kw ky la lb lg li ln lo lt lu lv mg mh mi mk ml mn mr ms mt my na nb nd ne ng nl " +
  "nn no nr nv ny oc oj om or os pa pi pl ps pt qu rm rn ro ru rw sa sc sd se sg si sk sl sm sn so sq sr ss st su sv " +
  "sw ta te tg th ti tk tl tn to tr ts tt tw ty ug uk ur uz ve vi vo wa wo xh yi yo za zh zu"
).split(" ");

export type T = (key: StringKey, vars?: Record<string, string | number>) => string;

export function translator(lang: UiLanguage): T {
  return (key, vars) => {
    let s = STRINGS[lang]?.[key] ?? en[key] ?? key;
    if (vars) for (const [k, v] of Object.entries(vars)) s = s.replaceAll(`{${k}}`, String(v));
    return s;
  };
}

export const I18n = createContext<{ lang: UiLanguage; t: T }>({ lang: "en", t: translator("en") });
export const useI18n = () => useContext(I18n);

/** Language name in the UI language, e.g. "nl" → "Nederlands"/"Dutch". */
export function languageName(code: string, lang: UiLanguage): string {
  try {
    const name = new Intl.DisplayNames([lang], { type: "language" }).of(code);
    if (name && name !== code) return name.charAt(0).toUpperCase() + name.slice(1);
  } catch {
    // Older WebViews without Intl.DisplayNames.
  }
  return code.toUpperCase();
}

/** Language name in that language itself, e.g. "nl" → "Nederlands", "de" → "Deutsch". */
export const nativeLanguageName = (code: string) => languageName(code, code);
