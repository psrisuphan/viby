// @vitest-environment jsdom
import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { THEME_STORAGE_KEY, useThemeStore } from "./themeStore";
import { useThemeStorageSync } from "./useThemeStorageSync";

function dispatchStorage(key: string | null) {
  window.dispatchEvent(new StorageEvent("storage", { key }));
}

describe("useThemeStorageSync", () => {
  beforeEach(() => {
    localStorage.clear();
    useThemeStore.setState({ theme: "viby" });
    document.documentElement.removeAttribute("data-theme");
    document.documentElement.style.colorScheme = "";
  });

  afterEach(() => {
    cleanup();
    localStorage.clear();
  });

  it("applies and rehydrates theme changes stored by another window", () => {
    renderHook(() => useThemeStorageSync());
    const stored = JSON.stringify({
      state: { theme: "github-light" },
      version: 0,
    });
    localStorage.setItem(THEME_STORAGE_KEY, stored);

    act(() => dispatchStorage(THEME_STORAGE_KEY));

    expect(useThemeStore.getState().theme).toBe("github-light");
    expect(document.documentElement.getAttribute("data-theme")).toBe(
      "github-light",
    );
    expect(document.documentElement.dataset.colorScheme).toBe("light");
    expect(document.documentElement.style.colorScheme).toBe("light");
  });

  it("ignores storage events for unrelated keys", () => {
    renderHook(() => useThemeStorageSync());
    localStorage.setItem(
      THEME_STORAGE_KEY,
      JSON.stringify({ state: { theme: "dracula" }, version: 0 }),
    );

    act(() => dispatchStorage("unrelated-key"));

    expect(useThemeStore.getState().theme).toBe("viby");
    expect(document.documentElement.getAttribute("data-theme")).toBeNull();
  });

  it("restores the default theme when storage is cleared", () => {
    renderHook(() => useThemeStorageSync());
    localStorage.setItem(
      THEME_STORAGE_KEY,
      JSON.stringify({ state: { theme: "dracula" }, version: 0 }),
    );
    act(() => dispatchStorage(THEME_STORAGE_KEY));
    expect(useThemeStore.getState().theme).toBe("dracula");

    localStorage.removeItem(THEME_STORAGE_KEY);
    act(() => dispatchStorage(null));

    expect(useThemeStore.getState().theme).toBe("viby");
    expect(document.documentElement.getAttribute("data-theme")).toBeNull();
    expect(document.documentElement.dataset.colorScheme).toBe("dark");
  });

  it("stops synchronizing after unmount", () => {
    const { unmount } = renderHook(() => useThemeStorageSync());
    unmount();
    localStorage.setItem(
      THEME_STORAGE_KEY,
      JSON.stringify({ state: { theme: "dracula" }, version: 0 }),
    );

    act(() => dispatchStorage(THEME_STORAGE_KEY));

    expect(useThemeStore.getState().theme).toBe("viby");
  });
});
