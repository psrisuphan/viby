import { getCurrentWindow, LogicalSize } from "@tauri-apps/api/window";
import { useCallback, useEffect, useState } from "react";
import { useGlobalShortcuts } from "../../app/lifecycle/useGlobalShortcuts";
import { useUnhandledActionRejection } from "../../app/lifecycle/useUnhandledActionRejection";
import { useUiStore } from "../../app/state/uiStore";
import { leaveMiniPlayer } from "../../infrastructure/ipc/tauri";
import ToastContainer from "../../shared/components/ToastContainer";
import {
  runActionWithFeedback,
  runWindowModeExit,
} from "../../shared/utils/actionFeedback";
import { useThemeStorageSync } from "../settings/useThemeStorageSync";
import MiniPlayer from "./MiniPlayer";
import { usePlayerSync } from "./usePlayerSync";

const MINI_SIZE = new LogicalSize(420, 200);
const MINI_QUEUE_SIZE = new LogicalSize(420, 500);

export default function MiniApp() {
  usePlayerSync();
  useThemeStorageSync();
  useGlobalShortcuts({ search: false });
  useUnhandledActionRejection();
  const isQueueOpen = useUiStore((s) => s.isQueueOpen);
  const [isExiting, setIsExiting] = useState(false);

  useEffect(() => {
    const targetSize = isQueueOpen ? MINI_QUEUE_SIZE : MINI_SIZE;
    void runActionWithFeedback(() => getCurrentWindow().setSize(targetSize), {
      failureMessage: "Couldn't resize the mini player.",
    });
  }, [isQueueOpen]);

  const handleExpand = useCallback(() => {
    void runWindowModeExit(
      setIsExiting,
      () => leaveMiniPlayer(),
      "Couldn't return from the mini player.",
    );
  }, []);

  return (
    <div
      className={`app-container mini-player-mode ${
        isExiting ? "mini-window-exit" : "mini-window-enter"
      }`}
    >
      <MiniPlayer onExpand={handleExpand} />
      <ToastContainer />
    </div>
  );
}
