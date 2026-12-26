import { listen } from "@tauri-apps/api/event";
import { useCallback, useEffect, useRef, useState } from "react";
import { refreshPlaylistList } from "../../features/playlist/playlistList";
import { setFrontendVisible as setFrontendVisibleBackend } from "../../infrastructure/ipc/tauri";
import { clearArtworkCache } from "../../shared/hooks/useArtwork";

/**
 * Tracks whether the interface should be loaded. It unloads only when the backend
 * hides the window (tray, mini or theater mode). A page that is merely covered,
 * minimized or on another desktop is also `document.hidden`, but stays loaded so
 * returning to it is instant.
 */
export function useFrontendVisibility() {
  const [frontendVisible, setFrontendVisible] = useState(
    () => !document.hidden,
  );
  const frontendVisibleRef = useRef(frontendVisible);

  const markFrontendVisible = useCallback((visible: boolean) => {
    frontendVisibleRef.current = visible;
    setFrontendVisible(visible);
  }, []);

  useEffect(() => {
    let unlistenVisibility: (() => void) | undefined;
    let cancelled = false;
    const setVisibility = (visible: boolean) => {
      if (frontendVisibleRef.current === visible) return;
      frontendVisibleRef.current = visible;
      setFrontendVisible(visible);
      if (!visible) {
        clearArtworkCache();
        return;
      }
      // The mini and theater windows can add to playlists while this one is hidden.
      refreshPlaylistList().catch((err) =>
        console.error("Failed to refresh playlists:", err),
      );
    };
    const syncVisibility = () => {
      const visible = !document.hidden;
      if (visible) setVisibility(true);
      setFrontendVisibleBackend(visible).catch((err) =>
        console.error("Failed to sync frontend visibility:", err),
      );
    };
    const updateWindowActivity = () => {
      document.documentElement.classList.toggle(
        "app-window-inactive",
        !document.hasFocus(),
      );
    };

    listen<boolean>("frontend-visibility-changed", (event) =>
      setVisibility(event.payload),
    )
      .then((unlisten) => {
        if (cancelled) unlisten();
        else unlistenVisibility = unlisten;
      })
      .catch((err) =>
        console.error("Failed to listen for window visibility:", err),
      );
    window.addEventListener("focus", updateWindowActivity);
    window.addEventListener("blur", updateWindowActivity);
    document.addEventListener("visibilitychange", updateWindowActivity);
    document.addEventListener("visibilitychange", syncVisibility);
    updateWindowActivity();
    syncVisibility();

    return () => {
      cancelled = true;
      unlistenVisibility?.();
      window.removeEventListener("focus", updateWindowActivity);
      window.removeEventListener("blur", updateWindowActivity);
      document.removeEventListener("visibilitychange", updateWindowActivity);
      document.removeEventListener("visibilitychange", syncVisibility);
    };
  }, []);

  return { frontendVisible, markFrontendVisible };
}
