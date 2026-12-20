import { beforeEach, describe, expect, it } from "vitest";
import type { PlaybackState, Track } from "../../shared/types";
import { useSettingsStore } from "../settings/settingsStore";
import { usePlaybackProgressStore } from "./playbackProgressStore";
import { displayToBackendVolume } from "./playerPreferences";
import { usePlayerStore } from "./playerStore";

function track(title: string): Track {
  return {
    id: "track-1",
    title,
    artist: "Artist",
    album: "Album",
    album_artist: "Artist",
    genre: "",
    year: null,
    track_number: null,
    disc_number: null,
    duration_secs: 180,
    file_path: "/music/track.flac",
    file_size: 1024,
    date_added: "2026-01-01T00:00:00Z",
  };
}

describe("playerStore playback snapshots", () => {
  beforeEach(() => {
    useSettingsStore.setState({ exponentialVolume: false });
    usePlaybackProgressStore.setState({
      positionSecs: 12,
      durationSecs: 180,
      generation: 0,
      sequence: 0,
    });
    usePlayerStore.setState({
      isPlaying: false,
      currentTrack: track("Old title"),
      volume: 0.5,
      isMuted: false,
      previousVolume: 0.5,
      shuffle: false,
      repeatMode: "off",
    });
  });

  it("uses backend controls and refreshes metadata for the same current track ID", () => {
    const updatedTrack = track("Edited title");
    const snapshot: PlaybackState = {
      is_playing: true,
      current_track: updatedTrack,
      position_secs: 42,
      duration_secs: 180,
      progress_generation: 1,
      progress_sequence: 1,
      volume: 0,
      is_muted: true,
      previous_volume: 0.64,
      shuffle: true,
      repeat_mode: "all",
      audio_path: {
        source_sample_rate: null,
        source_channels: null,
        source_bits_per_sample: null,
        output_sample_rate: null,
        output_channels: null,
        output_sample_format: null,
        dsp_enabled: false,
        eq_mode: "flat",
        app_gain: 0,
        resampling_active: false,
        status: "idle",
        fallback_reason: null,
      },
    };

    usePlayerStore.getState().setPlaybackSnapshot(snapshot);

    const state = usePlayerStore.getState();
    expect(state.currentTrack).toBe(updatedTrack);
    expect(state.volume).toBe(0);
    expect(state.isMuted).toBe(true);
    expect(state.previousVolume).toBe(0.64);
    expect(state.shuffle).toBe(true);
    expect(state.repeatMode).toBe("all");
  });

  it("refreshes metadata through setCurrentTrack without resetting same-track progress", () => {
    const updatedTrack = track("Edited title");
    usePlayerStore.getState().setCurrentTrack(updatedTrack);

    expect(usePlayerStore.getState().currentTrack).toBe(updatedTrack);
    expect(usePlaybackProgressStore.getState().positionSecs).toBe(12);
  });

  it("keeps the current track reference when a snapshot has unchanged metadata", () => {
    const previousTrack = usePlayerStore.getState().currentTrack;
    usePlayerStore.getState().setPlaybackSnapshot({
      is_playing: false,
      current_track: track("Old title"),
      position_secs: 13,
      duration_secs: 180,
      progress_generation: 1,
      progress_sequence: 2,
      volume: 0.5,
      is_muted: false,
      previous_volume: 0.5,
      shuffle: false,
      repeat_mode: "off",
      audio_path: {
        source_sample_rate: null,
        source_channels: null,
        source_bits_per_sample: null,
        output_sample_rate: null,
        output_channels: null,
        output_sample_format: null,
        dsp_enabled: false,
        eq_mode: "flat",
        app_gain: 0,
        resampling_active: false,
        status: "idle",
        fallback_reason: null,
      },
    });

    expect(usePlayerStore.getState().currentTrack).toBe(previousTrack);
  });
});

describe("playerStore volume curve rebasing", () => {
  beforeEach(() => {
    useSettingsStore.setState({ exponentialVolume: true });
    usePlayerStore.setState({
      volume: 0.5,
      isMuted: false,
      previousVolume: 0.5,
    });
  });

  it("rebases Natural 50% to Linear 0.125 without changing loudness", () => {
    const displayVolume = usePlayerStore
      .getState()
      .rebaseVolumeForCurve(true, false);

    expect(displayVolume).toBe(0.125);
    const state = usePlayerStore.getState();
    expect(state.volume).toBe(0.125);
    expect(state.previousVolume).toBe(0.125);
    // The rebased display volume maps back to the original backend amplitude.
    expect(displayToBackendVolume(displayVolume, false)).toBe(0.125);
  });

  it("rebases Linear 0.125 to Natural 50% without changing loudness", () => {
    useSettingsStore.setState({ exponentialVolume: false });
    usePlayerStore.setState({ volume: 0.125, previousVolume: 0.125 });

    const displayVolume = usePlayerStore
      .getState()
      .rebaseVolumeForCurve(false, true);

    expect(displayVolume).toBeCloseTo(0.5);
    expect(usePlayerStore.getState().volume).toBeCloseTo(0.5);
    expect(usePlayerStore.getState().previousVolume).toBeCloseTo(0.5);
    expect(displayToBackendVolume(displayVolume, true)).toBeCloseTo(0.125);
  });

  it("keeps muted playback at zero and converts previousVolume to the new curve", () => {
    usePlayerStore.setState({ volume: 0, isMuted: true, previousVolume: 0.8 });

    const displayVolume = usePlayerStore
      .getState()
      .rebaseVolumeForCurve(true, false);

    expect(displayVolume).toBe(0);
    const state = usePlayerStore.getState();
    expect(state.volume).toBe(0);
    expect(state.isMuted).toBe(true);
    expect(state.previousVolume).toBeCloseTo(0.512);
    // Unmuting under Linear restores the original backend amplitude.
    expect(displayToBackendVolume(state.previousVolume, false)).toBeCloseTo(
      0.512,
    );
  });

  it("keeps a zero previous volume at zero when muted", () => {
    usePlayerStore.setState({ volume: 0, isMuted: true, previousVolume: 0 });

    const displayVolume = usePlayerStore
      .getState()
      .rebaseVolumeForCurve(true, false);

    expect(displayVolume).toBe(0);
    expect(usePlayerStore.getState().previousVolume).toBe(0);
  });

  it("leaves the endpoints unchanged under either curve", () => {
    usePlayerStore.setState({ volume: 1, previousVolume: 1 });
    expect(usePlayerStore.getState().rebaseVolumeForCurve(true, false)).toBe(1);

    usePlayerStore.setState({ volume: 0, previousVolume: 0 });
    expect(usePlayerStore.getState().rebaseVolumeForCurve(false, true)).toBe(0);
    expect(usePlayerStore.getState().previousVolume).toBe(0);
  });

  it("re-derives the rebased display volume from a backend snapshot after the curve flips", () => {
    // Simulate the SettingsModal ordering: rebase, flip the setting, then a
    // snapshot carrying the preserved backend amplitude arrives.
    const displayVolume = usePlayerStore
      .getState()
      .rebaseVolumeForCurve(true, false);
    useSettingsStore.setState({ exponentialVolume: false });

    usePlayerStore.getState().setPlaybackSnapshot({
      is_playing: false,
      current_track: null,
      position_secs: 0,
      duration_secs: 0,
      progress_generation: 0,
      progress_sequence: 0,
      volume: 0.125,
      is_muted: false,
      previous_volume: 0.125,
      shuffle: false,
      repeat_mode: "off",
      audio_path: {
        source_sample_rate: null,
        source_channels: null,
        source_bits_per_sample: null,
        output_sample_rate: null,
        output_channels: null,
        output_sample_format: null,
        dsp_enabled: false,
        eq_mode: "flat",
        app_gain: 0,
        resampling_active: false,
        status: "idle",
        fallback_reason: null,
      },
    });

    expect(displayVolume).toBe(0.125);
    expect(usePlayerStore.getState().volume).toBe(displayVolume);
    expect(usePlayerStore.getState().previousVolume).toBe(displayVolume);
  });

  it("converts snapshot backend amplitudes with the Natural curve", () => {
    usePlayerStore.getState().setPlaybackSnapshot({
      is_playing: false,
      current_track: null,
      position_secs: 0,
      duration_secs: 0,
      progress_generation: 0,
      progress_sequence: 0,
      volume: 0.125,
      is_muted: false,
      previous_volume: 0.512,
      shuffle: false,
      repeat_mode: "off",
      audio_path: {
        source_sample_rate: null,
        source_channels: null,
        source_bits_per_sample: null,
        output_sample_rate: null,
        output_channels: null,
        output_sample_format: null,
        dsp_enabled: false,
        eq_mode: "flat",
        app_gain: 0,
        resampling_active: false,
        status: "idle",
        fallback_reason: null,
      },
    });

    expect(usePlayerStore.getState().volume).toBeCloseTo(0.5);
    expect(usePlayerStore.getState().previousVolume).toBeCloseTo(0.8);
  });
});
