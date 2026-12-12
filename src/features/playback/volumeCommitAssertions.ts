import { act, fireEvent } from "@testing-library/react";
import { expect, vi } from "vitest";
import { setVolume } from "../../infrastructure/ipc/tauri";

// The mocked backend deliberately doesn't echo the new volume. This makes
// each player's preview policy observable independently of IPC timing.
export function expectVolumeCommit(slider: HTMLElement, holdsPreview: boolean) {
  const pointer = { pointerId: 7, button: 0, isPrimary: true };
  fireEvent.pointerDown(slider, { ...pointer, clientX: 80 });
  fireEvent.pointerUp(slider, { ...pointer, clientX: 65 });
  expect(setVolume).toHaveBeenLastCalledWith(0.65, { immediate: true });

  act(() => vi.advanceTimersByTime(299));
  expect(slider.getAttribute("aria-valuenow")).toBe(
    holdsPreview ? "0.65" : "0.5",
  );
  act(() => vi.advanceTimersByTime(1));
  expect(slider.getAttribute("aria-valuenow")).toBe("0.5");
  expect(vi.mocked(setVolume).mock.calls).toEqual([
    [0.8, undefined],
    [0.65, undefined],
    [0.65, { immediate: true }],
  ]);
}
