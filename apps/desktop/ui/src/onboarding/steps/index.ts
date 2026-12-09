// The wizard's steps, one file each. Each reuses the existing commands (api.ts, api/*.ts).
export { type StepProps } from "./common";
export { WelcomeStep } from "./WelcomeStep";
export { PermissionsStep } from "./PermissionsStep";
export { LanguagesStep } from "./LanguagesStep";
export { ModelsStep, BackgroundDownload } from "./ModelsStep";
export { DictationStep, shortcutLabel } from "./DictationStep";
export { AiStep } from "./AiStep";
export { MeetingsStep } from "./MeetingsStep";
export { DoneStep } from "./DoneStep";
