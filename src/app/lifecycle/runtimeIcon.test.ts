// @vitest-environment jsdom

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
  getTray: vi.fn(),
  setTrayIcon: vi.fn(),
  setWindowIcon: vi.fn(),
}));

vi.mock("@tauri-apps/api/tray", () => ({
  TrayIcon: { getById: mocks.getTray },
}));
vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({ setIcon: mocks.setWindowIcon }),
}));

import { applyThemeRuntimeIcon } from "./runtimeIcon";

const USER_AGENTS = {
  macos: "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15",
  windows: "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36",
  linux: "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/605.1.15",
};

beforeEach(() => {
  vi.stubGlobal("__TAURI_INTERNALS__", {});
  vi.stubGlobal(
    "Image",
    class {
      naturalWidth = 1;
      naturalHeight = 1;
      onload?: () => void;
      set src(_url: string) {
        queueMicrotask(() => this.onload?.());
      }
    },
  );
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue({
    drawImage() {},
    fillRect() {},
    putImageData() {},
    getImageData: () => ({ data: new Uint8ClampedArray([0, 255, 0, 255]) }),
  } as unknown as CanvasRenderingContext2D as never);
  vi.spyOn(HTMLCanvasElement.prototype, "toBlob").mockImplementation((done) =>
    done({ arrayBuffer: async () => new ArrayBuffer(1) } as Blob),
  );
  mocks.getTray.mockResolvedValue({ setIcon: mocks.setTrayIcon });
});

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.clearAllMocks();
});

describe("applyThemeRuntimeIcon", () => {
  it("leaves the macOS menu bar icon alone and still themes the window", async () => {
    vi.spyOn(navigator, "userAgent", "get").mockReturnValue(USER_AGENTS.macos);

    await applyThemeRuntimeIcon("red");

    expect(mocks.setTrayIcon).not.toHaveBeenCalled();
    expect(mocks.setWindowIcon).toHaveBeenCalledTimes(1);
  });

  it.each(["windows", "linux"] as const)(
    "themes the tray and window icons on %s",
    async (platform) => {
      vi.spyOn(navigator, "userAgent", "get").mockReturnValue(
        USER_AGENTS[platform],
      );

      await applyThemeRuntimeIcon("red");

      expect(mocks.setTrayIcon).toHaveBeenCalledTimes(1);
      expect(mocks.setWindowIcon).toHaveBeenCalledTimes(1);
    },
  );
});
