// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.hoisted(() => {
  const values = new Map<string, string>();
  Object.defineProperty(globalThis, "localStorage", {
    configurable: true,
    value: {
      getItem: (key: string) => values.get(key) ?? null,
      setItem: (key: string, value: string) => values.set(key, value),
      removeItem: (key: string) => values.delete(key),
    },
  });
});
vi.mock("../../infrastructure/ipc/tauri", () => ({}));
vi.mock("../../shared/components/CustomScrollbar", () => ({
  default: () => null,
}));
vi.mock("../../features/library/FolderManagementModal", () => ({
  default: () => null,
}));

import { useUiStore } from "../state/uiStore";
import Sidebar from "./Sidebar";

beforeEach(() => {
  useUiStore.setState({ isSearchOpen: false, isSidebarCollapsed: false });
});

afterEach(cleanup);

describe("Sidebar search entry", () => {
  it.each([false, true])(
    "opens search and shows its shortcut (collapsed: %s)",
    (isSidebarCollapsed) => {
      useUiStore.setState({ isSidebarCollapsed });
      render(<Sidebar />);

      const search = screen.getByRole("button", { name: "Search" });
      expect(search.title).toMatch(/(⌘|Ctrl)\+K/);
      expect(search.querySelector(".nav-shortcut")?.textContent).toMatch(
        /^(⌘|Ctrl)\+K$/,
      );

      fireEvent.click(search);
      expect(useUiStore.getState().isSearchOpen).toBe(true);
    },
  );
});
