import { useEffect } from "react";
import { THEME_STORAGE_KEY } from "../../infrastructure/storage/storageKeys";
import { applyTheme, getStoredTheme, useThemeStore } from "./themeStore";

/**
 * Keep independently loaded windows (main, mini player, theater) in sync with
 * theme changes persisted by any window.
 */
export function useThemeStorageSync() {
  useEffect(() => {
    const handleStorage = (event: StorageEvent) => {
      if (event.key !== THEME_STORAGE_KEY && event.key !== null) return;

      const theme = getStoredTheme();
      applyTheme(theme);
      if (useThemeStore.getState().theme !== theme) {
        useThemeStore.setState({ theme });
      }
    };

    window.addEventListener("storage", handleStorage);
    return () => window.removeEventListener("storage", handleStorage);
  }, []);
}
