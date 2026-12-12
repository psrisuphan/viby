import React, { lazy, Suspense } from "react";
import ReactDOM from "react-dom/client";
import App from "./App";

const MiniApp = lazy(() => import("../features/playback/MiniApp"));
const TheaterApp = lazy(() => import("../features/playback/TheaterApp"));

import { getCurrentWindow } from "@tauri-apps/api/window";
import { initializeTheme } from "../features/settings/themeStore";
import { writeAutoScanTimestamp } from "../infrastructure/storage/autoScanTimestamp";

initializeTheme();

if (
  __VIBY_BROWSER_TEST__ &&
  new URLSearchParams(window.location.search).get("ipcScenario") ===
    "scan-start-auto-busy"
) {
  writeAutoScanTimestamp(Date.now() - 24 * 60 * 60 * 1000);
}

const windowLabel =
  "__TAURI_INTERNALS__" in window ? getCurrentWindow().label : "main";

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <Suspense fallback={null}>
      {windowLabel === "mini" ? (
        <MiniApp />
      ) : windowLabel === "theater" ? (
        <TheaterApp />
      ) : (
        <App />
      )}
    </Suspense>
  </React.StrictMode>,
);
