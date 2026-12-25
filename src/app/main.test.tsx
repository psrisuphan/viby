// @vitest-environment jsdom
import { act, screen } from "@testing-library/react";
import type { ReactNode } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
  label: "main",
  roots: [] as { unmount: () => void }[],
}));

const broken = (name: string) => () => {
  throw new Error(`${name} render failed`);
};

vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({ label: mocks.label }),
}));
vi.mock("../features/settings/themeStore", () => ({
  initializeTheme: vi.fn(),
}));
vi.mock("./App", () => ({ default: broken("main") }));
vi.mock("../features/playback/MiniApp", () => ({ default: broken("mini") }));
vi.mock("../features/playback/TheaterApp", () => ({
  default: broken("theater"),
}));
vi.mock("react-dom/client", async (importOriginal) => {
  const { createRoot } =
    await importOriginal<typeof import("react-dom/client")>();
  return {
    default: {
      createRoot: (element: HTMLElement) => {
        const root = createRoot(element);
        mocks.roots.push(root);
        return { render: (node: ReactNode) => root.render(node) };
      },
    },
  };
});

beforeEach(() => {
  vi.resetModules();
  vi.spyOn(console, "error").mockImplementation(() => {});
  document.body.innerHTML = '<div id="root"></div>';
  vi.stubGlobal("__TAURI_INTERNALS__", {});
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
});

afterEach(() => {
  act(() => {
    for (const root of mocks.roots.splice(0)) root.unmount();
  });
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

it.each(["main", "mini", "theater"])(
  "shows a crash screen with Reload when the %s window fails to render",
  async (label) => {
    mocks.label = label;
    await act(async () => {
      await import("./main");
    });
    expect(await screen.findByRole("alert")).toBeTruthy();
    expect(screen.getByRole("button", { name: "Reload" })).toBeTruthy();
    expect(console.error).toHaveBeenCalledWith(
      `Rendering failed in the ${label} window:`,
      expect.objectContaining({ message: `${label} render failed` }),
      expect.any(String),
    );
  },
);
