import React, { lazy, Suspense } from "react";
import ReactDOM from "react-dom/client";
import App from "./App";

const MiniApp = lazy(() => import("../features/playback/MiniApp"));
const TheaterApp = lazy(() => import("../features/playback/TheaterApp"));

import { getCurrentWindow } from "@tauri-apps/api/window";
import { initializeTheme } from "../features/settings/themeStore";
import { writeAutoScanTimestamp } from "../infrastructure/storage/autoScanTimestamp";
import CrashScreen from "../shared/components/CrashScreen";
import ErrorBoundary from "../shared/components/ErrorBoundary";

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
    {/* Outside Suspense so a window that fails to load is caught as well. */}
    <ErrorBoundary
      area={`the ${windowLabel} window`}
      fallback={() => (
        <CrashScreen
          fullWindow
          title="Something went wrong"
          description="Viby couldn't show this window. Your music keeps playing while you reload."
        />
      )}
    >
      <Suspense fallback={null}>
        {windowLabel === "mini" ? (
          <MiniApp />
        ) : windowLabel === "theater" ? (
          <TheaterApp />
        ) : (
          <App />
        )}
      </Suspense>
    </ErrorBoundary>
  </React.StrictMode>,
);
