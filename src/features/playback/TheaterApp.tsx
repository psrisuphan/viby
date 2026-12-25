import { useCallback, useState } from "react";
import { useGlobalShortcuts } from "../../app/lifecycle/useGlobalShortcuts";
import { useUnhandledActionRejection } from "../../app/lifecycle/useUnhandledActionRejection";
import { leaveTheaterMode } from "../../infrastructure/ipc/tauri";
import ToastContainer from "../../shared/components/ToastContainer";
import { runWindowModeExit } from "../../shared/utils/actionFeedback";
import { useThemeStorageSync } from "../settings/useThemeStorageSync";
import FullscreenPlayer from "./FullscreenPlayer";
import { usePlayerSync } from "./usePlayerSync";

export default function TheaterApp() {
  usePlayerSync();
  useThemeStorageSync();
  useGlobalShortcuts({ search: false });
  useUnhandledActionRejection();
  const [isExiting, setIsExiting] = useState(false);

  const handleExit = useCallback(() => {
    void runWindowModeExit(
      setIsExiting,
      () => leaveTheaterMode(),
      "Couldn't leave theater mode.",
    );
  }, []);

  return (
    <div
      className={`app-container theater-mode ${
        isExiting ? "theater-window-exit" : "theater-window-enter"
      }`}
    >
      <FullscreenPlayer onExit={handleExit} />
      <ToastContainer />
    </div>
  );
}
