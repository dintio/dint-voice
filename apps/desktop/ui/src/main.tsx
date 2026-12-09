import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App";
import { OverlayWindow } from "./windows/Overlay";
import { QuickWindow } from "./windows/Quick";
import { RegionWindow } from "./windows/Region";
import "./styles.css";
import "./styles/shell.css";
import "./styles/ai.css";
import "./styles/media.css";
import "./styles/sync.css";
import "./styles/ops.css";
import "./styles/meetings.css";
import "./styles/history.css";

// One bundle, several windows: the Rust side opens `index.html#/<window>`.
const route = window.location.hash.replace(/^#\/?/, "").split("/")[0];

function Root() {
  switch (route) {
    case "overlay":
      return <OverlayWindow />;
    case "quick":
      return <QuickWindow />;
    case "region":
      return <RegionWindow />;
    case "settings":
      return <App initialPage="settings" standalone />;
    default:
      return <App />;
  }
}

document.documentElement.dataset.window = route || "main";

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <Root />
  </StrictMode>,
);
