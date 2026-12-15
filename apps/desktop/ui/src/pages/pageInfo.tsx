// Menu label and a one-line "what is this page for" per page. Shown as the
// sidebar tooltip and under each page title.

export type Page = "dictations" | "meetings" | "recordings" | "vocabulary" | "modes" | "models" | "plugins" | "settings";

export const PAGE_INFO: Record<Page, { label: string; description: string }> = {
  dictations: {
    label: "Dictations",
    description: "Everything you dictated in any app. Search, copy, edit or improve it, and pick your dictation shortcut.",
  },
  meetings: {
    label: "Meetings",
    description: "Record a call with your microphone and the other side's audio, and get a transcript and summary.",
  },
  recordings: {
    label: "Recordings",
    description: "Record your screen, a window, your camera or only the sound your Mac plays, and transcribe it.",
  },
  vocabulary: {
    label: "Vocabulary",
    description: "Names and terms Dint Voice should always spell right, and snippets it types when you say a trigger.",
  },
  modes: {
    label: "Voice modes",
    description: "How your words are cleaned up and formatted before they are typed, with a different style per app.",
  },
  models: {
    label: "Models",
    description: "Free AI models that run on this computer: nothing is sent to the internet, no account, no cost.",
  },
  plugins: {
    label: "Plugins",
    description: "Add extra features to Dint Voice and choose which plugins are allowed to run.",
  },
  settings: {
    label: "Settings",
    description: "Permissions, speech model, shortcuts, AI, recording, sync, notifications and updates.",
  },
};

/** The one-line description under a page title. */
export function PageIntro({ page }: { page: Page }) {
  return <p className="page-intro muted">{PAGE_INFO[page].description}</p>;
}
