import { useEffect, useState } from "react";
import type { Waveform } from "../../generated/bindings";
import { getWaveform } from "../../infrastructure/ipc/tauri";
import type { Track } from "../../shared/types";
import { useLibraryStore } from "../library/libraryStore";

// Keep only mounted requests queued. Dropping a virtual row before its turn
// prevents a fast scroll through thousands of songs from scheduling decodes.
type Request = { track: Track; receive: (value: Waveform) => void };
const waiting = new Set<Request>();
let running = false;
let thumbnails = new WeakMap<Track, Waveform>();
let epoch = 0;

export function forgetWaveforms() {
  epoch++;
  thumbnails = new WeakMap();
  waiting.clear();
}

async function drain() {
  if (running) return;
  running = true;
  try {
    for (const request of waiting) {
      const revision = epoch;
      const { track } = request;
      try {
        const data =
          thumbnails.get(track) ?? (await getWaveform(track.id, true));
        if (revision === epoch && data?.peaks.length) {
          thumbnails.set(track, data);
          if (waiting.has(request)) request.receive(data);
        }
      } catch {
        // Leave the row empty for unreadable tracks.
      }
      waiting.delete(request);
    }
  } finally {
    running = false;
  }
}

export function useThumbnail(track: Track, paused: boolean) {
  const [result, setResult] = useState<{ track: Track; data: Waveform }>();
  useEffect(() => {
    if (paused) return;
    const revision = epoch;
    const request = {
      track,
      receive: (data: Waveform) => setResult({ track, data }),
    };
    const timer = window.setTimeout(() => {
      if (revision !== epoch) return;
      waiting.add(request);
      void drain();
    }, 100);
    return () => {
      window.clearTimeout(timer);
      waiting.delete(request);
    };
  }, [track, paused]);
  return result?.track === track ? result.data.peaks : undefined;
}

export function useWaveform(track: Track | null) {
  const [result, setResult] = useState<{ track: Track; data: Waveform }>();
  useEffect(() => {
    if (!track) return;
    let live = true;
    let sequence = 0;
    const load = async (revision: number) => {
      if (epoch !== revision) return;
      const job = ++sequence;
      try {
        const data = await getWaveform(track.id);
        if (live && sequence === job && epoch === revision)
          setResult(data?.peaks.length ? { track, data } : undefined);
      } catch {
        // An unreadable replacement file must not keep the previous shape.
        if (live && sequence === job) setResult(undefined);
      }
    };
    // Coalesce quick skips. A scan can change a file without changing the
    // playing track's ID or tags, so recheck its fingerprint on refresh.
    const revision = epoch;
    const timer = window.setTimeout(() => void load(revision), 60);
    const unsubscribe = useLibraryStore.subscribe((next, prev) => {
      if (next.tracks !== prev.tracks) {
        window.clearTimeout(timer);
        void load(epoch);
      }
    });
    return () => {
      unsubscribe();
      window.clearTimeout(timer);
      live = false;
    };
  }, [track]);
  return result?.track === track ? result.data : undefined;
}

// Use the absolute media clock on every read, including backward seeks.
export function levelsAt(data: Waveform, seconds: number) {
  const index = Math.floor((seconds * 1000) / data.window_ms) * 3;
  if (index < 0 || index + 2 >= data.levels.length || !Number.isFinite(index))
    return null;
  return {
    low: data.levels[index] / 255,
    mid: data.levels[index + 1] / 255,
    high: data.levels[index + 2] / 255,
  };
}
