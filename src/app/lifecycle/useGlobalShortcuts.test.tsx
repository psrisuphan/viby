// @vitest-environment jsdom

import {
  closestCenter,
  DndContext,
  KeyboardSensor,
  useSensor,
  useSensors,
} from "@dnd-kit/core";
import { SortableContext, useSortable } from "@dnd-kit/sortable";
import {
  act,
  cleanup,
  createEvent,
  fireEvent,
  render,
  screen,
} from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Track } from "../../shared/types";

const mocks = vi.hoisted(() => ({
  exitApp: vi.fn(() => Promise.resolve()),
  nextTrack: vi.fn(() => Promise.resolve()),
  pausePlayback: vi.fn(() => Promise.resolve()),
  previousTrack: vi.fn(() => Promise.resolve()),
  resumePlayback: vi.fn(() => Promise.resolve()),
  seekTo: vi.fn(() => Promise.resolve()),
  setVolume: vi.fn(() => Promise.resolve()),
}));

vi.mock("../../infrastructure/ipc/tauri", () => mocks);

import { usePlayerStore } from "../../features/playback/playerStore";
import AccessibleDialog from "../../shared/components/AccessibleDialog";
import AccessibleSlider from "../../shared/components/AccessibleSlider";
import ContextMenu from "../../shared/components/ContextMenu";
import Dropdown from "../../shared/components/Dropdown";
import { useUiStore } from "../state/uiStore";
import { useGlobalShortcuts } from "./useGlobalShortcuts";

function Harness({
  children,
  search,
}: {
  children?: React.ReactNode;
  search?: boolean;
}) {
  useGlobalShortcuts({ search });
  return <div>{children}</div>;
}

function DragHandle() {
  const { attributes, listeners, setNodeRef } = useSortable({ id: "a" });
  return (
    <div ref={setNodeRef} {...attributes} {...listeners}>
      Drag
    </div>
  );
}

function DragList({ onDragStart }: { onDragStart: () => void }) {
  const sensors = useSensors(useSensor(KeyboardSensor));
  return (
    <DndContext
      sensors={sensors}
      collisionDetection={closestCenter}
      onDragStart={onDragStart}
    >
      <SortableContext items={["a"]}>
        <DragHandle />
      </SortableContext>
    </DndContext>
  );
}

/** What a browser does for a mouse press on a focusable element. */
function clickWithMouse(element: HTMLElement) {
  fireEvent.pointerDown(element);
  act(() => element.focus());
  fireEvent.pointerUp(element);
  fireEvent.click(element);
}

/** What a browser does when Tab lands on an element. */
function tabTo(element: HTMLElement) {
  fireEvent.keyDown(document.activeElement ?? document.body, { key: "Tab" });
  act(() => element.focus());
  fireEvent.keyUp(element, { key: "Tab" });
}

/** Presses Space on the focused element, including the browser's click on keyup. */
function pressSpace(init: KeyboardEventInit = {}) {
  const target = document.activeElement ?? document.body;
  const keyDown = createEvent.keyDown(target, {
    key: " ",
    code: "Space",
    ...init,
  });
  fireEvent(target, keyDown);
  const keyUp = createEvent.keyUp(target, { key: " ", code: "Space", ...init });
  fireEvent(target, keyUp);
  if (
    !keyDown.defaultPrevented &&
    !keyUp.defaultPrevented &&
    target.matches("button, input[type='checkbox']")
  ) {
    fireEvent.click(target);
  }
  return { keyDown, keyUp };
}

beforeEach(() => {
  for (const mock of Object.values(mocks)) mock.mockClear();
  usePlayerStore.setState({
    currentTrack: { id: "track-1", title: "Track One" } as Track,
    isPlaying: true,
    volume: 0.5,
  });
  useUiStore.setState({ isSearchOpen: false });
});

afterEach(cleanup);

describe("Space play/pause shortcut", () => {
  it("toggles playback when nothing is focused", () => {
    render(<Harness />);
    pressSpace();
    expect(mocks.pausePlayback).toHaveBeenCalledTimes(1);

    usePlayerStore.setState({ isPlaying: false });
    pressSpace();
    expect(mocks.resumePlayback).toHaveBeenCalledTimes(1);
  });

  it("toggles playback instead of re-clicking a button used with the mouse", () => {
    const onClick = vi.fn();
    render(
      <Harness>
        <button type="button" onClick={onClick}>
          Next
        </button>
      </Harness>,
    );
    clickWithMouse(screen.getByRole("button"));
    expect(onClick).toHaveBeenCalledTimes(1);

    const { keyDown, keyUp } = pressSpace();

    expect(mocks.pausePlayback).toHaveBeenCalledTimes(1);
    expect(onClick).toHaveBeenCalledTimes(1);
    expect(keyDown.defaultPrevented).toBe(true);
    // Firefox-style engines click on keyup regardless of keydown.
    expect(keyUp.defaultPrevented).toBe(true);
  });

  it("still activates a button reached with Tab", () => {
    const onClick = vi.fn();
    render(
      <Harness>
        <button type="button" onClick={onClick}>
          Next
        </button>
      </Harness>,
    );
    tabTo(screen.getByRole("button"));

    pressSpace();

    expect(onClick).toHaveBeenCalledTimes(1);
    expect(mocks.pausePlayback).not.toHaveBeenCalled();
  });

  it("counts Option+Tab as keyboard navigation", () => {
    const onClick = vi.fn();
    render(
      <Harness>
        <button type="button" onClick={onClick}>
          Next
        </button>
      </Harness>,
    );
    fireEvent.keyDown(document.body, { key: "Tab", altKey: true });
    act(() => screen.getByRole("button").focus());
    pressSpace();
    expect(onClick).toHaveBeenCalledTimes(1);
    expect(mocks.pausePlayback).not.toHaveBeenCalled();
  });

  it("follows the latest input when a Tab-focused button is then clicked", () => {
    const onClick = vi.fn();
    render(
      <Harness>
        <button type="button" onClick={onClick}>
          Next
        </button>
      </Harness>,
    );
    const button = screen.getByRole("button");
    tabTo(button);
    clickWithMouse(button);
    onClick.mockClear();

    pressSpace();

    expect(onClick).not.toHaveBeenCalled();
    expect(mocks.pausePlayback).toHaveBeenCalledTimes(1);
  });

  it("keeps a mouse-used button inert after other keys and restored focus", () => {
    const onClick = vi.fn();
    render(
      <Harness>
        <button type="button" onClick={onClick}>
          Next
        </button>
      </Harness>,
    );
    const button = screen.getByRole("button");
    clickWithMouse(button);
    onClick.mockClear();
    // A dialog opened by a shortcut and closed with Escape restores focus.
    act(() => button.blur());
    fireEvent.keyDown(document.body, { key: "Escape" });
    act(() => button.focus());

    pressSpace();

    expect(onClick).not.toHaveBeenCalled();
    expect(mocks.pausePlayback).toHaveBeenCalledTimes(1);
  });

  it("does not mistake focus returned by a mouse-opened menu for keyboard use", () => {
    const onClick = vi.fn();
    render(
      <Harness>
        <button type="button" onClick={onClick}>
          Card
        </button>
      </Harness>,
    );
    fireEvent.pointerDown(document.body);
    fireEvent.keyDown(document.body, { key: "Escape" });
    act(() => screen.getByRole("button").focus());

    pressSpace();

    expect(onClick).not.toHaveBeenCalled();
    expect(mocks.pausePlayback).toHaveBeenCalledTimes(1);
  });

  it("applies the same rule to checkboxes and sliders", () => {
    render(
      <Harness>
        <input type="checkbox" aria-label="Select" />
        <AccessibleSlider
          className="volume"
          value={0.5}
          min={0}
          max={1}
          step={0.1}
          pageStep={0.2}
          ariaLabel="Volume"
          onValueChange={() => {}}
        >
          {null}
        </AccessibleSlider>
      </Harness>,
    );
    const checkbox = screen.getByRole<HTMLInputElement>("checkbox");
    clickWithMouse(checkbox);
    expect(checkbox.checked).toBe(true);
    pressSpace();
    expect(checkbox.checked).toBe(true);
    expect(mocks.pausePlayback).toHaveBeenCalledTimes(1);

    tabTo(screen.getByRole("slider"));
    pressSpace();
    expect(mocks.pausePlayback).toHaveBeenCalledTimes(1);

    tabTo(checkbox);
    pressSpace();
    expect(checkbox.checked).toBe(false);
    expect(mocks.pausePlayback).toHaveBeenCalledTimes(1);
  });

  it("is not blocked by a song row, but leaves modified Space to it", () => {
    const onRowKeyDown = vi.fn((event: React.KeyboardEvent) =>
      event.preventDefault(),
    );
    render(
      <Harness>
        <ul>
          <li
            data-song-index={0}
            // biome-ignore lint/a11y/noNoninteractiveTabindex: mirrors the focusable song row
            tabIndex={0}
            onKeyDown={onRowKeyDown}
          >
            Song
          </li>
        </ul>
      </Harness>,
    );
    const row = screen.getByRole("listitem");
    clickWithMouse(row);
    pressSpace();
    tabTo(row);
    onRowKeyDown.mockClear();
    pressSpace();
    expect(mocks.pausePlayback).toHaveBeenCalledTimes(2);
    expect(onRowKeyDown).not.toHaveBeenCalled();

    pressSpace({ shiftKey: true });
    pressSpace({ ctrlKey: true });
    expect(onRowKeyDown).toHaveBeenCalledTimes(2);
    expect(mocks.pausePlayback).toHaveBeenCalledTimes(2);
  });

  it("stays out of text fields, editable content and selects", () => {
    render(
      <Harness>
        <input aria-label="Filter" />
        <textarea aria-label="Notes" />
        <select aria-label="Preset" />
        {/* biome-ignore lint/a11y/useSemanticElements: exercises contenteditable */}
        <div
          role="textbox"
          aria-label="Editor"
          contentEditable
          suppressContentEditableWarning
          tabIndex={0}
        />
      </Harness>,
    );
    for (const name of ["Filter", "Notes", "Preset", "Editor"]) {
      clickWithMouse(screen.getByLabelText(name));
      expect(pressSpace().keyDown.defaultPrevented).toBe(false);
    }
    expect(mocks.pausePlayback).not.toHaveBeenCalled();
  });

  it("stays out of modal dialogs", () => {
    render(
      <Harness>
        <AccessibleDialog
          ariaLabel="Confirm"
          overlayClassName=""
          contentClassName=""
          onClose={() => {}}
        >
          <button type="button">OK</button>
        </AccessibleDialog>
      </Harness>,
    );
    clickWithMouse(screen.getByRole("button", { name: "OK" }));
    expect(pressSpace().keyDown.defaultPrevented).toBe(false);
    expect(mocks.pausePlayback).not.toHaveBeenCalled();
  });

  it("stays out of open menus and listboxes, even without focus in them", () => {
    const { unmount } = render(
      <Harness>
        <ContextMenu
          x={0}
          y={0}
          items={[{ label: "Play", onClick: () => {} }]}
          onClose={() => {}}
        />
      </Harness>,
    );
    fireEvent.pointerDown(screen.getByRole("menuitem"));
    pressSpace();
    act(() => (document.activeElement as HTMLElement).blur());
    pressSpace();
    expect(mocks.pausePlayback).not.toHaveBeenCalled();
    unmount();

    render(
      <Harness>
        <Dropdown
          value="a"
          options={[{ value: "a", label: "A" }]}
          onChange={() => {}}
          ariaLabel="Preset"
        />
      </Harness>,
    );
    const trigger = screen.getByRole("button", { name: "Preset" });
    clickWithMouse(trigger);
    expect(trigger.getAttribute("aria-expanded")).toBe("true");
    act(() => trigger.blur());
    pressSpace();
    expect(mocks.pausePlayback).not.toHaveBeenCalled();
  });

  it("toggles once while Space is held", () => {
    const onClick = vi.fn();
    render(
      <Harness>
        <button type="button" onClick={onClick}>
          Next
        </button>
      </Harness>,
    );
    clickWithMouse(screen.getByRole("button"));
    for (const target of [screen.getByRole("button"), document.body]) {
      mocks.pausePlayback.mockClear();
      fireEvent.keyDown(target, { key: " " });
      expect(fireEvent.keyDown(target, { key: " ", repeat: true })).toBe(false);
      fireEvent.keyDown(target, { key: " ", repeat: true });
      fireEvent.keyUp(target, { key: " " });
      expect(mocks.pausePlayback).toHaveBeenCalledTimes(1);
    }
  });

  it("lets an element that handles Space itself keep it", () => {
    render(
      <Harness>
        <section
          aria-label="Custom"
          // biome-ignore lint/a11y/noNoninteractiveTabindex: exercises a custom key handler
          tabIndex={0}
          onKeyDown={(event) => event.preventDefault()}
        />
      </Harness>,
    );
    tabTo(screen.getByRole("region"));
    pressSpace();
    expect(mocks.pausePlayback).not.toHaveBeenCalled();
  });
});

describe("Space on a drag handle", () => {
  const settle = () =>
    act(() => new Promise<void>((resolve) => setTimeout(resolve, 0)));

  it("toggles playback after a mouse press", async () => {
    const onDragStart = vi.fn();
    render(
      <Harness>
        <DragList onDragStart={onDragStart} />
      </Harness>,
    );
    clickWithMouse(screen.getByText("Drag"));
    pressSpace();
    await settle();
    expect(onDragStart).not.toHaveBeenCalled();
    expect(mocks.pausePlayback).toHaveBeenCalledTimes(1);
  });

  it("picks up and drops with the keyboard, without touching playback", async () => {
    const onDragStart = vi.fn();
    render(
      <Harness>
        <DragList onDragStart={onDragStart} />
      </Harness>,
    );
    const handle = screen.getByText("Drag");
    tabTo(handle);
    pressSpace();
    await settle();
    expect(onDragStart).toHaveBeenCalledTimes(1);
    expect(handle.getAttribute("aria-pressed")).toBe("true");

    pressSpace();
    await settle();
    expect(handle.getAttribute("aria-pressed")).not.toBe("true");
    expect(mocks.pausePlayback).not.toHaveBeenCalled();
  });
});

describe("modified shortcuts", () => {
  it("work after clicking a button, but not in text fields", () => {
    render(
      <Harness>
        <button type="button">Next</button>
        <input aria-label="Filter" />
      </Harness>,
    );
    const button = screen.getByRole("button");
    clickWithMouse(button);
    fireEvent.keyDown(button, { key: "ArrowRight", ctrlKey: true });
    expect(mocks.nextTrack).toHaveBeenCalledTimes(1);
    fireEvent.keyDown(button, { key: "ArrowUp", ctrlKey: true });
    expect(mocks.setVolume).toHaveBeenCalledWith(0.55, { immediate: true });

    const input = screen.getByLabelText("Filter");
    clickWithMouse(input);
    fireEvent.keyDown(input, { key: "ArrowRight", ctrlKey: true });
    expect(mocks.nextTrack).toHaveBeenCalledTimes(1);
  });

  it("leave a keyboard-focused slider its arrow keys", () => {
    const onValueChange = vi.fn();
    render(
      <Harness>
        <AccessibleSlider
          className="volume"
          value={0.5}
          min={0}
          max={1}
          step={0.1}
          pageStep={0.2}
          ariaLabel="Volume"
          onValueChange={onValueChange}
        >
          {null}
        </AccessibleSlider>
      </Harness>,
    );
    const slider = screen.getByRole("slider");
    tabTo(slider);
    fireEvent.keyDown(slider, { key: "ArrowRight" });
    expect(onValueChange).toHaveBeenCalledWith(0.6);
    fireEvent.keyDown(slider, { key: "ArrowRight", ctrlKey: true });
    expect(mocks.nextTrack).not.toHaveBeenCalled();

    fireEvent.pointerDown(document.body);
    fireEvent.keyDown(slider, { key: "ArrowRight", ctrlKey: true });
    expect(mocks.nextTrack).toHaveBeenCalledTimes(1);
  });

  it("ignore the search shortcut in windows without a search dialog", () => {
    const { rerender } = render(<Harness search={false} />);
    fireEvent.keyDown(document.body, { key: "k", ctrlKey: true });
    expect(useUiStore.getState().isSearchOpen).toBe(false);
    rerender(<Harness />);
    fireEvent.keyDown(document.body, { key: "k", ctrlKey: true });
    expect(useUiStore.getState().isSearchOpen).toBe(true);
  });
});
