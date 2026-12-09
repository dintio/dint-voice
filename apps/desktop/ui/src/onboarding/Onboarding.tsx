import type { ReactNode } from "react";

// TODO(scaffold): first-run wizard. Renders the wizard instead of `children`
// until onboarding is completed.
export function OnboardingGate({ children }: { children: ReactNode }) {
  return <>{children}</>;
}
