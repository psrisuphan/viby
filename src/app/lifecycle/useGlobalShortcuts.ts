import { useEffect } from "react";
import { usePlaybackProgressStore } from "../../features/playback/playbackProgressStore";
import { usePlayerStore } from "../../features/playback/playerStore";
import {
  exitApp,
  nextTrack,
  pausePlayback,
  previousTrack,
  resumePlayback,
  seekTo,
  setVolume as setRustVolume,
} from "../../infrastructure/ipc/tauri";
import { isModalDialogOpen } from "../../shared/components/dialogManager";
import { runActionWithFeedback } from "../../shared/utils/actionFeedback";
import { useUiStore } from "../state/uiStore";
import { trackInputModality } from "./inputModality";
import {
  type GlobalShortcutCommand,
  getSeekTarget,
  isEditableTarget,
  resolveGlobalShortcut,
} from "./shortcuts";

// Controls that need Space and arrow keys for typing or choosing, however they got focus.
const KEY_OWNER_TARGETS = [
  "select",
  "textarea",
  "[contenteditable]:not([contenteditable='false'])",
  "[role='combobox']",
  "[role='listbox']",
  "[role='menu']",
  "[role='menuitem']",
  "[role='option']",
  "[role='searchbox']",
  "[role='spinbutton']",
  "[role='textbox']",
  // A dnd-kit handle being dragged: Space drops it.
  "[aria-roledescription='sortable'][aria-pressed='true']",
].join(",");

// Controls that keep Space only while the user is on them with the keyboard.
const ACTIVATABLE_TARGETS = [
  "a[href]",
  "button",
  "input",
  "summary",
  "[role='button']",
  "[role='checkbox']",
  "[role='link']",
  "[role='radio']",
  "[role='slider']",
  "[role='switch']",
  "[role='tab']",
].join(",");

const SLIDER_TARGETS = "[role='slider'],input[type='range']";
const SONG_ROW = "[data-song-index]";
const OPEN_MENU = "[role='menu'],[aria-haspopup][aria-expanded='true']";

type KeyOwner = "always" | "keyboard-focus" | "none";

function getKeyOwner(target: EventTarget | null): KeyOwner {
  if (!(target instanceof Element)) return "none";
  if (isEditableTarget(target)) return "always";
  if (target.matches(SONG_ROW)) return "none";
  const control = target.closest(`${KEY_OWNER_TARGETS},${ACTIVATABLE_TARGETS}`);
  if (!control) return "none";
  return control.matches(KEY_OWNER_TARGETS) ? "always" : "keyboard-focus";
}

function isPlainSpace(event: KeyboardEvent) {
  return (
    event.key === " " &&
    !event.ctrlKey &&
    !event.metaKey &&
    !event.altKey &&
    !event.shiftKey
  );
}

// While a modal is open, only these shortcuts stay active. Everything else is ignored so keys
// cannot reach background playback or navigation behind the dialog.
const MODAL_PASSTHROUGH_SHORTCUTS = new Set(["mod+q"]);

interface GlobalShortcutOptions {
  /** The mini and theater windows have no search dialog to open. */
  search?: boolean;
}

export function useGlobalShortcuts({
  search = true,
}: GlobalShortcutOptions = {}) {
  useEffect(() => {
    const modality = trackInputModality();
    let isSpaceTaken = false;

    const togglePlayPause = () => {
      const { isPlaying, currentTrack } = usePlayerStore.getState();
      if (!currentTrack) return;
      void runActionWithFeedback(
        () => (isPlaying ? pausePlayback() : resumePlayback()),
        { failureMessage: "Couldn't change playback state." },
      );
    };

    const isShortcutBlocked = (
      event: KeyboardEvent,
      command: GlobalShortcutCommand,
    ) => {
      if (document.querySelector(OPEN_MENU)) return true;
      return [event.target, document.activeElement].some((target) => {
        const owner = getKeyOwner(target);
        if (owner !== "keyboard-focus") return owner === "always";
        const element = target as Element;
        if (!modality.isKeyboardFocused(element)) return false;
        return (
          command.type === "playPause" ||
          element.closest(SLIDER_TARGETS) !== null
        );
      });
    };

    // Controls and song rows act on Space before a bubbling listener could stop them, so Space is
    // taken from them on the way down. Anything else may still handle it first.
    const handleSpaceCapture = (event: KeyboardEvent) => {
      if (event.key !== " ") return;
      if (event.repeat) {
        if (!isSpaceTaken) return;
        event.preventDefault();
        event.stopPropagation();
        return;
      }
      isSpaceTaken = false;
      const target = event.target;
      if (
        !isPlainSpace(event) ||
        event.isComposing ||
        isModalDialogOpen() ||
        !(target instanceof Element) ||
        !(
          getKeyOwner(target) === "keyboard-focus" || target.matches(SONG_ROW)
        ) ||
        isShortcutBlocked(event, { type: "playPause" })
      )
        return;

      isSpaceTaken = true;
      event.preventDefault();
      event.stopPropagation();
      togglePlayPause();
    };

    // Buttons click on keyup, which some engines do even when keydown was prevented.
    const handleSpaceKeyUp = (event: KeyboardEvent) => {
      if (event.key !== " " || !isSpaceTaken) return;
      isSpaceTaken = false;
      event.preventDefault();
      event.stopPropagation();
    };
    const handleBlur = () => {
      isSpaceTaken = false;
    };

    const handleGlobalKeys = (event: KeyboardEvent) => {
      const isMac = navigator.userAgent.toLowerCase().includes("mac");
      const isModKey = isMac ? event.metaKey : event.ctrlKey;
      const shortcut = `${isModKey ? "mod+" : ""}${event.key.toLowerCase()}`;
      if (
        event.defaultPrevented ||
        (isModalDialogOpen() && !MODAL_PASSTHROUGH_SHORTCUTS.has(shortcut))
      )
        return;

      const command = resolveGlobalShortcut(event, isMac);
      if (!command) return;

      if (command.type === "toggleSearch" && !search) return;
      if (
        command.type !== "toggleSearch" &&
        command.type !== "quit" &&
        isShortcutBlocked(event, command)
      )
        return;

      event.preventDefault();
      switch (command.type) {
        case "toggleSearch": {
          const { isSearchOpen, setSearchOpen } = useUiStore.getState();
          setSearchOpen(!isSearchOpen);
          break;
        }
        case "quit":
          void runActionWithFeedback(() => exitApp(), {
            failureMessage: "Couldn't close Viby.",
          });
          break;
        case "playPause":
          if (event.repeat) break;
          isSpaceTaken = true;
          togglePlayPause();
          break;
        case "nextTrack":
          void runActionWithFeedback(() => nextTrack(true), {
            failureMessage: "Couldn't go to the next track.",
          });
          break;
        case "previousOrRestart": {
          const { positionSecs } = usePlaybackProgressStore.getState();
          if (positionSecs > 3) {
            void runActionWithFeedback(() => seekTo(0), {
              failureMessage: "Couldn't seek to the start of the track.",
            });
          } else {
            void runActionWithFeedback(() => previousTrack(true), {
              failureMessage: "Couldn't go to the previous track.",
            });
          }
          break;
        }
        case "seek": {
          const { currentTrack } = usePlayerStore.getState();
          const { positionSecs, durationSecs } =
            usePlaybackProgressStore.getState();
          if (!currentTrack) break;
          const target = getSeekTarget(
            positionSecs,
            durationSecs,
            command.direction,
          );
          void runActionWithFeedback(() => seekTo(target), {
            failureMessage: "Couldn't seek to that position.",
          });
          break;
        }
        case "volume": {
          const { volume } = usePlayerStore.getState();
          const newVolume = Math.max(
            0,
            Math.min(1, volume + command.direction * 0.05),
          );
          void runActionWithFeedback(
            () => setRustVolume(newVolume, { immediate: true }),
            {
              failureMessage: "Couldn't change volume.",
            },
          );
          break;
        }
      }
    };

    window.addEventListener("keydown", handleSpaceCapture, true);
    window.addEventListener("keyup", handleSpaceKeyUp, true);
    window.addEventListener("blur", handleBlur);
    window.addEventListener("keydown", handleGlobalKeys);
    return () => {
      modality.dispose();
      window.removeEventListener("keydown", handleSpaceCapture, true);
      window.removeEventListener("keyup", handleSpaceKeyUp, true);
      window.removeEventListener("blur", handleBlur);
      window.removeEventListener("keydown", handleGlobalKeys);
    };
  }, [search]);
}
