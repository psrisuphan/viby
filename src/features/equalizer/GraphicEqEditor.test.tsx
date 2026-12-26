// @vitest-environment jsdom
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import { useState } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({ calculateEqResponseBackend: vi.fn() }));
vi.mock("../../infrastructure/ipc/tauri", () => ({
  calculateEqResponseBackend: mocks.calculateEqResponseBackend,
}));

import { usePlayerStore } from "../playback/playerStore";
import GraphicEqEditor from "./GraphicEqEditor";

const response = () => Array(360).fill(1);
const changes = vi.fn();

function Editor({ disabled = false }: { disabled?: boolean }) {
  const [gains, setGains] = useState<number[]>(Array(10).fill(0));
  return (
    <GraphicEqEditor
      gains={gains}
      disabled={disabled}
      labelSuffix="hertz gain"
      onChange={(index, value) => {
        changes(index, value);
        setGains(gains.map((gain, i) => (i === index ? value : gain)));
      }}
    />
  );
}

const point = (label: string) =>
  screen.getByRole("slider", { name: `${label} hertz gain` });

beforeEach(() => {
  vi.clearAllMocks();
  vi.spyOn(console, "error").mockImplementation(() => {});
  mocks.calculateEqResponseBackend.mockImplementation(async () => response());
  usePlayerStore.setState({ sampleRate: undefined });
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("GraphicEqEditor", () => {
  it("raises and lowers a point, and moves between points, by keyboard", async () => {
    render(<Editor />);
    await waitFor(() => expect(mocks.calculateEqResponseBackend).toBeCalled());
    const first = point("32");
    first.focus();
    fireEvent.keyDown(first, { key: "ArrowUp" });
    expect(first.getAttribute("aria-valuetext")).toBe("+0.1 dB");

    fireEvent.keyDown(first, { key: "ArrowRight" });
    expect(document.activeElement).toBe(point("64"));
    expect(changes).toHaveBeenCalledTimes(1);
    fireEvent.keyDown(point("64"), { key: "End" });
    expect(changes).toHaveBeenLastCalledWith(1, 12);
    fireEvent.doubleClick(point("64"));
    expect(changes).toHaveBeenLastCalledWith(1, 0);
  });

  it("takes an exact value, limits it, and drops it on Escape", async () => {
    render(<Editor />);
    const box = screen.getByRole("textbox", { name: /^1k hertz gain/ });
    fireEvent.change(box, { target: { value: "-3,4" } });
    fireEvent.blur(box);
    expect(changes).toHaveBeenLastCalledWith(5, -3.4);
    fireEvent.change(box, { target: { value: "99" } });
    fireEvent.blur(box);
    expect(changes).toHaveBeenLastCalledWith(5, 12);
    fireEvent.change(box, { target: { value: "4" } });
    fireEvent.keyDown(box, { key: "Escape" });
    fireEvent.blur(box);
    expect(changes).toHaveBeenCalledTimes(2);
    await act(async () => {});
  });

  it("can't be changed while disabled", async () => {
    render(<Editor disabled />);
    fireEvent.keyDown(point("32"), { key: "ArrowUp" });
    fireEvent.doubleClick(point("32"));
    expect(changes).not.toHaveBeenCalled();
    await act(async () => {});
  });

  it("says when the curve is out of date, until it works again", async () => {
    mocks.calculateEqResponseBackend
      .mockResolvedValueOnce(response())
      .mockRejectedValueOnce(new Error("backend down"));
    render(<Editor />);
    await act(async () => {});
    expect(screen.queryByRole("alert")).toBeNull();
    fireEvent.keyDown(point("32"), { key: "ArrowUp" });
    expect((await screen.findByRole("alert")).textContent).toContain(
      "Couldn't update the graph.",
    );
    fireEvent.keyDown(point("32"), { key: "End" });
    await waitFor(() => expect(screen.queryByRole("alert")).toBeNull());
  });

  it("calculates at the current track's sample rate (S11)", async () => {
    usePlayerStore.setState({ sampleRate: 44_100 });
    render(<Editor />);
    await waitFor(() =>
      expect(mocks.calculateEqResponseBackend).toHaveBeenLastCalledWith(
        expect.objectContaining({ sampleRate: 44_100, preamp: 0 }),
      ),
    );
    act(() => usePlayerStore.setState({ sampleRate: 96_000 }));
    await waitFor(() =>
      expect(mocks.calculateEqResponseBackend).toHaveBeenLastCalledWith(
        expect.objectContaining({ sampleRate: 96_000 }),
      ),
    );
  });
});
