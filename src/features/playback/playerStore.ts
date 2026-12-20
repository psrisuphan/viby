// ============================================
// Viby — Player Store (Zustand)
// Manages playback state, volume, progress
// ============================================

import { create } from "zustand";
import type {
  AudioPathStatus,
  PlaybackState,
  RepeatMode,
  Track,
} from "../../shared/types";
import { useSettingsStore } from "../settings/settingsStore";
import {
  backendToDisplayVolume,
  displayToBackendVolume,
} from "./playerPreferences";

interface PlayerState {
  // Playback state
  isPlaying: boolean;
  currentTrack: Track | null;

  // Quality parameters
  sampleRate?: number;
  channels?: number;
  bitsPerSample?: number;
  audioPath?: AudioPathStatus;

  // Controls mirrored from the backend playback snapshot
  volume: number;
  isMuted: boolean;
  previousVolume: number;
  shuffle: boolean;
  repeatMode: RepeatMode;

  // Actions
  setIsPlaying: (playing: boolean) => void;
  setCurrentTrack: (track: Track | null) => void;
  setPlaybackSnapshot: (snapshot: PlaybackState) => void;
  rebaseVolumeForCurve: (
    previousExponentialVolume: boolean,
    nextExponentialVolume: boolean,
  ) => number;
}

function sameTrack(previous: Track | null, next: Track | null): boolean {
  if (previous === next) return true;
  if (!previous || !next || previous.id !== next.id) return false;

  const previousFields = previous as unknown as Record<string, unknown>;
  const nextFields = next as unknown as Record<string, unknown>;
  const keys = new Set([
    ...Object.keys(previousFields),
    ...Object.keys(nextFields),
  ]);
  return [...keys].every((key) =>
    Object.is(previousFields[key], nextFields[key]),
  );
}

export const usePlayerStore = create<PlayerState>()((set, get) => ({
  isPlaying: false,
  currentTrack: null,
  volume: 1.0,
  isMuted: false,
  previousVolume: 1.0,
  shuffle: false,
  repeatMode: "off",
  sampleRate: undefined,
  channels: undefined,
  bitsPerSample: undefined,
  audioPath: undefined,

  setIsPlaying: (playing) => set({ isPlaying: playing }),
  setCurrentTrack: (track) => {
    const previousTrack = get().currentTrack;
    set({
      currentTrack: sameTrack(previousTrack, track) ? previousTrack : track,
    });
  },
  setPlaybackSnapshot: ({
    is_playing,
    current_track,
    volume,
    is_muted,
    previous_volume,
    shuffle,
    repeat_mode,
    sample_rate,
    channels,
    bits_per_sample,
    audio_path,
  }) => {
    const previousTrack = get().currentTrack;
    const { exponentialVolume } = useSettingsStore.getState();
    const displayVol = backendToDisplayVolume(volume, exponentialVolume);
    const normalizedPreviousVolume = previous_volume ?? volume;
    const displayPreviousVolume = backendToDisplayVolume(
      normalizedPreviousVolume,
      exponentialVolume,
    );
    set({
      isPlaying: is_playing,
      currentTrack: sameTrack(previousTrack, current_track)
        ? previousTrack
        : current_track,
      volume: displayVol,
      isMuted: is_muted,
      previousVolume: displayPreviousVolume,
      shuffle,
      repeatMode: repeat_mode,
      sampleRate: sample_rate ?? undefined,
      channels: channels ?? undefined,
      bitsPerSample: bits_per_sample ?? undefined,
      audioPath: audio_path,
    });
  },
  // Re-express the current display volumes under a new slider curve while
  // preserving the backend amplitudes (loudness). Muted playback stays at a
  // backend amplitude of 0; its previous volume is converted separately so
  // unmuting restores the same loudness. Returns the new display volume to
  // send to the backend once the curve setting has been flipped.
  rebaseVolumeForCurve: (previousExponentialVolume, nextExponentialVolume) => {
    const { volume, isMuted, previousVolume } = get();
    const backendVolume = isMuted
      ? 0
      : displayToBackendVolume(volume, previousExponentialVolume);
    const backendPreviousVolume = displayToBackendVolume(
      previousVolume,
      previousExponentialVolume,
    );
    const displayVolume = backendToDisplayVolume(
      backendVolume,
      nextExponentialVolume,
    );
    const displayPreviousVolume = backendToDisplayVolume(
      backendPreviousVolume,
      nextExponentialVolume,
    );
    set({ volume: displayVolume, previousVolume: displayPreviousVolume });
    return displayVolume;
  },
}));
