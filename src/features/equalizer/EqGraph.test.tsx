// @vitest-environment jsdom
import { act, cleanup, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
  calculateEqResponseBackend: vi.fn(),
}));

vi.mock("../../infrastructure/ipc/tauri", () => ({
  calculateEqResponseBackend: mocks.calculateEqResponseBackend,
}));

import { usePlayerStore } from "../playback/playerStore";
import EqGraph from "./EqGraph";

const RESPONSE_LENGTH = 360;
const goodResponse = () => Array.from({ length: RESPONSE_LENGTH }, () => 1);

function renderGraph(gains: number[]) {
  return render(<EqGraph mode="graphic" enabled preamp={0} gains={gains} />);
}

beforeEach(() => {
  vi.clearAllMocks();
  vi.spyOn(console, "error").mockImplementation(() => {});
  usePlayerStore.setState({ sampleRate: undefined });
  vi.stubGlobal(
    "ResizeObserver",
    class {
      observe() {}
      disconnect() {}
      unobserve() {}
    },
  );
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe("EqGraph response calculation failures", () => {
  it("keeps the previous curve indication after a later calculation fails", async () => {
    mocks.calculateEqResponseBackend
      .mockResolvedValueOnce(goodResponse())
      .mockRejectedValueOnce(new Error("backend down"))
      .mockResolvedValueOnce(goodResponse());

    const view = renderGraph([1, 0]);
    await waitFor(() =>
      expect(mocks.calculateEqResponseBackend).toHaveBeenCalledTimes(1),
    );
    await waitFor(() => expect(screen.queryByRole("alert")).toBeNull());

    view.rerender(<EqGraph mode="graphic" enabled preamp={0} gains={[2, 0]} />);
    const alert = await screen.findByRole("alert");
    expect(alert.textContent).toContain("showing previous curve");

    // The indicator clears on the next successful calculation.
    view.rerender(<EqGraph mode="graphic" enabled preamp={0} gains={[3, 0]} />);
    await waitFor(() => expect(screen.queryByRole("alert")).toBeNull());
  });

  it("shows the error indicator on a first-load failure with no previous curve", async () => {
    mocks.calculateEqResponseBackend.mockRejectedValueOnce(
      new Error("backend down"),
    );

    renderGraph([1, 0]);

    const alert = await screen.findByRole("alert");
    expect(alert.textContent).toContain("Couldn't calculate EQ response.");
    expect(alert.textContent).not.toContain("previous curve");
  });

  it("calculates the response at the current track's sample rate (S11)", async () => {
    mocks.calculateEqResponseBackend.mockResolvedValue(goodResponse());
    usePlayerStore.setState({ sampleRate: 44100 });

    renderGraph([1, 0]);

    await waitFor(() =>
      expect(mocks.calculateEqResponseBackend).toHaveBeenCalledWith(
        expect.objectContaining({ sampleRate: 44100 }),
      ),
    );

    // A track/rate change redraws at the new rate.
    act(() => usePlayerStore.setState({ sampleRate: 96000 }));
    await waitFor(() =>
      expect(mocks.calculateEqResponseBackend).toHaveBeenCalledWith(
        expect.objectContaining({ sampleRate: 96000 }),
      ),
    );
  });
});
