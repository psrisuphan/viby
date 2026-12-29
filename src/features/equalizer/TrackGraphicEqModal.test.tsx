// @vitest-environment jsdom
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Track, TrackEqOverride } from "../../shared/types";

const mocks = vi.hoisted(() => ({
  clear: vi.fn(),
  delete: vi.fn(),
  get: vi.fn(),
  preview: vi.fn(),
  save: vi.fn(),
}));

vi.mock("../../infrastructure/ipc/tauri", () => ({
  calculateEqResponseBackend: async () => Array(360).fill(0),
  clearTrackEqOverride: mocks.clear,
  deleteTrackEqOverride: mocks.delete,
  getTrackEqOverride: mocks.get,
  previewTrackEqOverride: mocks.preview,
  saveTrackEqOverride: mocks.save,
}));

vi.mock("../../shared/hooks/useArtwork", () => ({
  useArtwork: () => ({ artworkUrl: null }),
}));

import { useUiStore } from "../../app/state/uiStore";
import { useToastStore } from "../../shared/state/toastStore";
import { usePlayerStore } from "../playback/playerStore";
import TrackGraphicEqModal from "./TrackGraphicEqModal";

const track: Track = {
  id: "track-1",
  title: "Track One",
  artist: "Artist",
  album: "Album",
  album_artist: "Artist",
  genre: "Genre",
  year: null,
  track_number: null,
  disc_number: null,
  duration_secs: 180,
  file_path: "/music/track-1.mp3",
  file_size: 0,
  date_added: "2024-01-01T00:00:00Z",
};

const anchorRect = new DOMRect(100, 400, 40, 40);

function savedOverride(enabled: boolean): TrackEqOverride {
  return {
    track_id: track.id,
    enabled,
    preamp_db: 2.5,
    gains: [1, 0, 0, 0, 0, 0, 0, 0, 0, -1],
    updated_at: "2024-01-01T00:00:00Z",
  };
}

function renderModal(
  trackOverride: TrackEqOverride | null,
  options: {
    overrideLoadState?: "idle" | "loading" | "loaded" | "failed";
    onRetry?: () => void;
    onSaved?: (override: TrackEqOverride) => void;
    onDeleted?: () => void;
    onClose?: () => void;
  } = {},
) {
  return render(
    <TrackGraphicEqModal
      track={track}
      trackOverride={trackOverride}
      overrideLoadState={options.overrideLoadState}
      anchorRect={anchorRect}
      onRetry={options.onRetry}
      onSaved={options.onSaved ?? vi.fn()}
      onDeleted={options.onDeleted ?? vi.fn()}
      onClose={options.onClose ?? vi.fn()}
    />,
  );
}

beforeEach(() => {
  mocks.clear.mockReset().mockResolvedValue(undefined);
  mocks.delete.mockReset().mockResolvedValue(undefined);
  mocks.get.mockReset().mockResolvedValue(null);
  mocks.preview.mockReset().mockResolvedValue(undefined);
  mocks.save.mockReset();
  useUiStore.setState({ isSettingsOpen: false, settingsInitialTab: "general" });
  usePlayerStore.setState({ currentTrack: track });
  useToastStore.setState({
    toasts: [],
    currentAnnouncement: null,
    pendingAnnouncements: [],
  });
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("TrackGraphicEqModal preview semantics", () => {
  it("previews a saved disabled override as disabled instead of clearing it", async () => {
    const override = savedOverride(false);
    renderModal(override);

    await waitFor(() =>
      expect(mocks.preview).toHaveBeenCalledWith(
        track.id,
        false,
        override.preamp_db,
        override.gains,
      ),
    );
    expect(mocks.clear).not.toHaveBeenCalled();
  });

  it("shows user-visible feedback when the preview fails during editing", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    mocks.preview.mockRejectedValue(new Error("backend down"));
    renderModal(savedOverride(true));

    await waitFor(() =>
      expect(
        useToastStore
          .getState()
          .toasts.some(
            (toast) =>
              toast.type === "error" &&
              toast.message.includes("Couldn't preview track EQ settings."),
          ),
      ).toBe(true),
    );
  });

  it("shows user-visible feedback when restoring global EQ fails after toggling off", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    renderModal(savedOverride(true));
    await waitFor(() => expect(mocks.preview).toHaveBeenCalled());
    mocks.clear.mockRejectedValue(new Error("backend down"));

    fireEvent.click(
      screen.getByRole("checkbox", { name: "Override global EQ" }),
    );

    await waitFor(() =>
      expect(
        useToastStore
          .getState()
          .toasts.some(
            (toast) =>
              toast.type === "error" &&
              toast.message.includes(
                "Couldn't restore global EQ for this track.",
              ),
          ),
      ).toBe(true),
    );
  });

  it("clears the track override when the user toggles override off", async () => {
    renderModal(savedOverride(true));
    await waitFor(() =>
      expect(mocks.preview).toHaveBeenCalledWith(
        track.id,
        true,
        expect.any(Number),
        expect.any(Array),
      ),
    );

    fireEvent.click(
      screen.getByRole("checkbox", { name: "Override global EQ" }),
    );

    await waitFor(() => expect(mocks.clear).toHaveBeenCalledWith(track.id));
  });

  it("keeps a saved disabled override when Done is clicked without toggling", async () => {
    const onClose = vi.fn();
    const onDeleted = vi.fn();
    render(
      <TrackGraphicEqModal
        track={track}
        trackOverride={savedOverride(false)}
        anchorRect={anchorRect}
        onSaved={vi.fn()}
        onDeleted={onDeleted}
        onClose={onClose}
      />,
    );
    await waitFor(() =>
      expect(mocks.preview).toHaveBeenCalledWith(
        track.id,
        false,
        expect.any(Number),
        expect.any(Array),
      ),
    );

    fireEvent.click(screen.getByRole("button", { name: "Done" }));

    await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
    expect(mocks.delete).not.toHaveBeenCalled();
    expect(mocks.clear).not.toHaveBeenCalled();
    expect(onDeleted).not.toHaveBeenCalled();
  });

  it("deletes the saved override when the user explicitly toggles off and saves", async () => {
    const onClose = vi.fn();
    const onDeleted = vi.fn();
    render(
      <TrackGraphicEqModal
        track={track}
        trackOverride={savedOverride(true)}
        anchorRect={anchorRect}
        onSaved={vi.fn()}
        onDeleted={onDeleted}
        onClose={onClose}
      />,
    );
    await waitFor(() => expect(mocks.preview).toHaveBeenCalled());

    fireEvent.click(
      screen.getByRole("checkbox", { name: "Override global EQ" }),
    );
    await waitFor(() => expect(mocks.clear).toHaveBeenCalledWith(track.id));

    fireEvent.click(screen.getByRole("button", { name: "Done" }));

    await waitFor(() => expect(mocks.delete).toHaveBeenCalledWith(track.id));
    expect(onDeleted).toHaveBeenCalledTimes(1);
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(mocks.save).not.toHaveBeenCalled();
  });

  it("does not preview or clear live EQ when the override fetch failed", async () => {
    const onRetry = vi.fn();
    const onSaved = vi.fn();
    const onDeleted = vi.fn();
    const onClose = vi.fn();
    renderModal(null, {
      overrideLoadState: "failed",
      onRetry,
      onSaved,
      onDeleted,
      onClose,
    });

    expect(screen.getByRole("button", { name: "Retry" })).toBeTruthy();
    await waitFor(() => expect(onRetry).not.toHaveBeenCalled());
    expect(mocks.preview).not.toHaveBeenCalled();
    expect(mocks.clear).not.toHaveBeenCalled();

    const cancelButtons = screen.getAllByRole("button", { name: "Cancel" });
    const cancelButton = cancelButtons[cancelButtons.length - 1];
    if (!cancelButton) throw new Error("expected Cancel button");
    fireEvent.click(cancelButton);
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(mocks.preview).not.toHaveBeenCalled();
    expect(mocks.clear).not.toHaveBeenCalled();
    expect(mocks.get).not.toHaveBeenCalled();
    expect(onSaved).not.toHaveBeenCalled();
    expect(onDeleted).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    expect(onRetry).toHaveBeenCalledTimes(1);
  });

  it("closes without clearing runtime or database on Done after a failed fetch", async () => {
    const onClose = vi.fn();
    renderModal(null, { overrideLoadState: "failed", onClose });

    fireEvent.click(screen.getByRole("button", { name: "Done" }));

    await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
    expect(mocks.clear).not.toHaveBeenCalled();
    expect(mocks.preview).not.toHaveBeenCalled();
    expect(mocks.delete).not.toHaveBeenCalled();
    expect(mocks.save).not.toHaveBeenCalled();
  });

  it("previews an explicit user edit after a failed fetch instead of clearing", async () => {
    renderModal(null, { overrideLoadState: "failed" });

    fireEvent.click(
      screen.getByRole("checkbox", { name: "Override global EQ" }),
    );

    await waitFor(() =>
      expect(mocks.preview).toHaveBeenCalledWith(
        track.id,
        true,
        expect.any(Number),
        expect.any(Array),
      ),
    );
    expect(mocks.clear).not.toHaveBeenCalled();
  });

  it("restores the saved override when Cancel follows an explicit edit after a failed fetch", async () => {
    const onSaved = vi.fn();
    const onClose = vi.fn();
    const saved = savedOverride(false);
    mocks.get.mockResolvedValueOnce(saved);
    renderModal(null, {
      overrideLoadState: "failed",
      onSaved,
      onClose,
    });

    fireEvent.click(
      screen.getByRole("checkbox", { name: "Override global EQ" }),
    );
    await waitFor(() =>
      expect(mocks.preview).toHaveBeenCalledWith(
        track.id,
        true,
        expect.any(Number),
        expect.any(Array),
      ),
    );
    mocks.preview.mockClear();

    const cancelButtons = screen.getAllByRole("button", { name: "Cancel" });
    const cancelButton = cancelButtons[cancelButtons.length - 1];
    if (!cancelButton) throw new Error("expected Cancel button");
    fireEvent.click(cancelButton);

    await waitFor(() =>
      expect(mocks.preview).toHaveBeenCalledWith(
        track.id,
        false,
        saved.preamp_db,
        saved.gains,
      ),
    );
    expect(mocks.get).toHaveBeenCalledWith(track.id);
    expect(mocks.clear).not.toHaveBeenCalled();
    expect(onSaved).toHaveBeenCalledWith(saved);
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("clears the previewed override when Cancel follows an explicit edit and no override is saved", async () => {
    const onDeleted = vi.fn();
    const onClose = vi.fn();
    mocks.get.mockResolvedValueOnce(null);
    renderModal(null, {
      overrideLoadState: "failed",
      onDeleted,
      onClose,
    });

    fireEvent.click(
      screen.getByRole("checkbox", { name: "Override global EQ" }),
    );
    await waitFor(() => expect(mocks.preview).toHaveBeenCalled());
    mocks.preview.mockClear();

    const cancelButtons = screen.getAllByRole("button", { name: "Cancel" });
    const cancelButton = cancelButtons[cancelButtons.length - 1];
    if (!cancelButton) throw new Error("expected Cancel button");
    fireEvent.click(cancelButton);

    await waitFor(() => expect(mocks.clear).toHaveBeenCalledWith(track.id));
    expect(mocks.get).toHaveBeenCalledWith(track.id);
    expect(mocks.preview).not.toHaveBeenCalled();
    expect(onDeleted).toHaveBeenCalledTimes(1);
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("closes the modal and opens global EQ settings without restoring preview work", async () => {
    const onClose = vi.fn();
    render(
      <TrackGraphicEqModal
        track={track}
        trackOverride={savedOverride(true)}
        anchorRect={anchorRect}
        onSaved={vi.fn()}
        onDeleted={vi.fn()}
        onClose={onClose}
      />,
    );
    await waitFor(() => expect(mocks.preview).toHaveBeenCalled());

    fireEvent.click(
      screen.getByRole("button", { name: /Global EQ settings/i }),
    );

    expect(onClose).toHaveBeenCalledTimes(1);
    expect(useUiStore.getState().isSettingsOpen).toBe(true);
    expect(useUiStore.getState().settingsInitialTab).toBe("equalizer");
    expect(mocks.clear).not.toHaveBeenCalled();
    expect(mocks.preview).toHaveBeenCalledTimes(1);
  });
});

describe("TrackGraphicEqModal unsaved changes", () => {
  const discardDialog = () =>
    screen.queryByRole("dialog", { name: "Discard track EQ changes?" });
  const clickOutside = () =>
    fireEvent.click(
      document.querySelector(".track-eq-popover-scrim") as HTMLElement,
    );
  const pressEscape = (target: Element = document.body) =>
    fireEvent.keyDown(target, { key: "Escape" });

  async function renderEdited() {
    const onClose = vi.fn();
    const saved = savedOverride(true);
    renderModal(saved, { onClose });
    fireEvent.click(screen.getByRole("button", { name: "Reset" }));
    await waitFor(() =>
      expect(mocks.preview).toHaveBeenLastCalledWith(
        track.id,
        true,
        0,
        Array(10).fill(0),
      ),
    );
    mocks.preview.mockClear();
    return { onClose, saved };
  }

  it.each([
    ["clicking outside", clickOutside],
    ["Escape", () => pressEscape()],
  ])("closes immediately on %s when nothing changed", async (_, close) => {
    const onClose = vi.fn();
    renderModal(savedOverride(true), { onClose });
    close();
    expect(discardDialog()).toBeNull();
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it.each([
    ["clicking outside", clickOutside],
    ["Escape", () => pressEscape()],
  ])("asks before discarding edits on %s", async (_, close) => {
    const { onClose, saved } = await renderEdited();
    close();

    expect(discardDialog()).toBeTruthy();
    expect(onClose).not.toHaveBeenCalled();
    expect(mocks.preview).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole("button", { name: "Discard changes" }));
    expect(onClose).toHaveBeenCalledTimes(1);
    await waitFor(() =>
      expect(mocks.preview).toHaveBeenCalledWith(
        track.id,
        true,
        saved.preamp_db,
        saved.gains,
      ),
    );
  });

  it("keeps the edits and the preview when the user keeps editing", async () => {
    const { onClose } = await renderEdited();
    clickOutside();
    fireEvent.click(screen.getByRole("button", { name: "Keep editing" }));

    expect(discardDialog()).toBeNull();
    expect(onClose).not.toHaveBeenCalled();
    expect(mocks.preview).not.toHaveBeenCalled();

    // Escape in the confirmation also returns to the editor.
    pressEscape();
    expect(discardDialog()).toBeTruthy();
    pressEscape();
    expect(discardDialog()).toBeNull();
    expect(onClose).not.toHaveBeenCalled();
  });

  it("does not ask when edits were changed back to the saved profile", async () => {
    const onClose = vi.fn();
    renderModal(savedOverride(true), { onClose });
    const toggle = screen.getByRole("checkbox", { name: "Override global EQ" });
    fireEvent.click(toggle);
    fireEvent.click(toggle);
    clickOutside();
    expect(discardDialog()).toBeNull();
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("drops a typed value on the first Escape instead of closing", () => {
    const onClose = vi.fn();
    renderModal(savedOverride(true), { onClose });
    const input = screen.getByDisplayValue("2.5") as HTMLInputElement;
    fireEvent.change(input, { target: { value: "9" } });
    pressEscape(input);
    expect(input.value).toBe("2.5");
    expect(onClose).not.toHaveBeenCalled();
    pressEscape(input);
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("closes a toggle-only preview without asking and restores global EQ", async () => {
    const onClose = vi.fn();
    renderModal(null, { onClose });
    fireEvent.click(
      screen.getByRole("checkbox", { name: "Override global EQ" }),
    );
    await waitFor(() => expect(mocks.preview).toHaveBeenCalled());
    mocks.clear.mockClear();
    pressEscape();
    expect(discardDialog()).toBeNull();
    expect(onClose).toHaveBeenCalledOnce();
    await waitFor(() => expect(mocks.clear).toHaveBeenCalledWith(track.id));
  });

  it("asks before discarding a disabled saved profile", () => {
    renderModal(savedOverride(true));
    fireEvent.click(
      screen.getByRole("checkbox", { name: "Override global EQ" }),
    );
    pressEscape();
    expect(discardDialog()).toBeTruthy();
  });

  it("asks after an edit even when the saved override could not be loaded", () => {
    const onClose = vi.fn();
    renderModal(null, { overrideLoadState: "failed", onClose });
    fireEvent.click(
      screen.getByRole("checkbox", { name: "Override global EQ" }),
    );
    const input =
      document.querySelector<HTMLInputElement>(".eq-preamp .eq-num");
    if (!input) throw new Error("Missing preamp input");
    fireEvent.change(input, { target: { value: "4" } });
    fireEvent.blur(input);
    clickOutside();
    expect(discardDialog()).toBeTruthy();
    expect(onClose).not.toHaveBeenCalled();
  });
});
