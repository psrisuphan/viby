import { describe, expect, it } from "vitest";
import {
  getClickSelectionMode,
  getSelectedTracksInVisibleOrder,
  getSongRowKeyAction,
  isSelectAllShortcut,
  updateSongSelection,
} from "./songSelection";

const tracks = [{ id: "a" }, { id: "b" }, { id: "c" }, { id: "d" }];
const none = { shiftKey: false, ctrlKey: false, metaKey: false, altKey: false };
const shift = { ...none, shiftKey: true };
const ctrl = { ...none, ctrlKey: true };
const meta = { ...none, metaKey: true };
const alt = { ...none, altKey: true };

describe("song selection", () => {
  it("maps row keys to actions only when the row itself has focus", () => {
    expect(getSongRowKeyAction("ArrowDown", true, 2, none)).toEqual({
      type: "move",
      index: 3,
      extend: false,
    });
    expect(getSongRowKeyAction("ArrowUp", true, 2, shift)).toEqual({
      type: "move",
      index: 1,
      extend: true,
    });
    expect(getSongRowKeyAction("Enter", true, 2, none)).toEqual({
      type: "play",
    });
    for (const modifiers of [ctrl, meta]) {
      expect(getSongRowKeyAction(" ", true, 2, modifiers)).toEqual({
        type: "toggle",
      });
    }
    for (const key of ["Enter", " ", "ArrowDown"]) {
      expect(getSongRowKeyAction(key, false, 2, none)).toBeNull();
    }
    expect(getSongRowKeyAction(" ", false, 2, ctrl)).toBeNull();
  });

  it("leaves plain Space for the global play/pause shortcut", () => {
    expect(getSongRowKeyAction(" ", true, 2, none)).toBeNull();
    expect(getSongRowKeyAction(" ", true, 2, shift)).toBeNull();
  });

  it("does not move for arrows with command modifiers", () => {
    for (const modifiers of [ctrl, meta, alt]) {
      expect(getSongRowKeyAction("ArrowDown", true, 2, modifiers)).toBeNull();
    }
  });

  it("maps remove and reorder keys only where they are allowed", () => {
    const allowed = { canRemove: true, canReorder: true };
    for (const key of ["Delete", "Backspace"]) {
      expect(getSongRowKeyAction(key, true, 2, none, allowed)).toEqual({
        type: "remove",
      });
      expect(getSongRowKeyAction(key, false, 2, none, allowed)).toBeNull();
      expect(getSongRowKeyAction(key, true, 2, none)).toBeNull();
    }
    expect(getSongRowKeyAction("ArrowUp", true, 2, alt, allowed)).toEqual({
      type: "reorder",
      delta: -1,
    });
  });

  it("uses Cmd on macOS and Ctrl elsewhere", () => {
    expect(getClickSelectionMode(none, "macos")).toBe("replace");
    expect(getClickSelectionMode(shift, "macos")).toBe("range");
    expect(getClickSelectionMode(meta, "macos")).toBe("toggle");
    expect(getClickSelectionMode(ctrl, "macos")).toBe("replace");
    expect(getClickSelectionMode(ctrl, "windows")).toBe("toggle");
    expect(getClickSelectionMode(meta, "linux")).toBe("replace");
    expect(getClickSelectionMode({ ...shift, ctrlKey: true }, "linux")).toBe(
      "add-range",
    );
    expect(isSelectAllShortcut("a", meta, "macos")).toBe(true);
    expect(isSelectAllShortcut("a", ctrl, "macos")).toBe(false);
    expect(isSelectAllShortcut("A", ctrl, "linux")).toBe(true);
    expect(isSelectAllShortcut("a", none, "linux")).toBe(false);
  });

  it("replaces the selection and moves the anchor", () => {
    expect(
      updateSongSelection(new Set(["a", "c"]), tracks, "b", "a", "replace"),
    ).toEqual({ selectedIds: new Set(["b"]), anchorId: "b" });
  });

  it("selects a range in the visible order and keeps its anchor", () => {
    const visible = [tracks[3], tracks[1], tracks[0]];
    const range = updateSongSelection(
      new Set(["d"]),
      visible,
      "a",
      "d",
      "range",
    );
    expect(range).toEqual({
      selectedIds: new Set(["d", "b", "a"]),
      anchorId: "d",
    });
    expect(getSelectedTracksInVisibleOrder(visible, range.selectedIds)).toEqual(
      visible,
    );
    // The range shrinks again instead of accumulating.
    expect(
      updateSongSelection(range.selectedIds, visible, "b", "d", "range")
        .selectedIds,
    ).toEqual(new Set(["d", "b"]));
  });

  it("selects one row when a range has no visible anchor", () => {
    expect(
      updateSongSelection(new Set(["a"]), tracks, "c", null, "range"),
    ).toEqual({ selectedIds: new Set(["c"]), anchorId: "c" });
  });

  it("toggles single rows without losing the others", () => {
    const added = updateSongSelection(
      new Set(["a", "c"]),
      tracks,
      "b",
      "a",
      "toggle",
    );
    expect(added.selectedIds).toEqual(new Set(["a", "b", "c"]));
    expect(
      updateSongSelection(
        added.selectedIds,
        tracks,
        "c",
        added.anchorId,
        "toggle",
      ).selectedIds,
    ).toEqual(new Set(["a", "b"]));
  });

  it("adds a range to the existing selection", () => {
    expect(
      updateSongSelection(new Set(["d"]), tracks, "b", "a", "add-range"),
    ).toEqual({ selectedIds: new Set(["a", "b", "d"]), anchorId: "a" });
  });
});
