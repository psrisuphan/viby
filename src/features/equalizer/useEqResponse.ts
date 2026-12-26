import { useEffect, useState } from "react";
import { calculateEqResponseBackend } from "../../infrastructure/ipc/tauri";
import { usePlayerStore } from "../playback/playerStore";
import type { PeqBand } from "../settings/settingsStore";

const POINTS = 360;

/** Evenly spaced on a log scale from 20 Hz to 20 kHz. */
export const RESPONSE_FREQS = Array.from(
  { length: POINTS },
  (_, i) => 20 * 1000 ** (i / (POINTS - 1)),
);

type Equalizer =
  | { mode: "graphic"; gains: number[] }
  | { mode: "parametric"; bands: PeqBand[] };

/**
 * What the playback engine's filters do at `RESPONSE_FREQS`, in dB. Leaves out
 * the preamp, which only changes the overall loudness, and shows the shape
 * even while the equalizer is off.
 */
export function useEqResponse(equalizer: Equalizer) {
  const [responseDb, setResponseDb] = useState<number[]>(() =>
    Array(POINTS).fill(0),
  );
  const [error, setError] = useState<string | null>(null);
  // S11: the filters depend on the sample rate of the current track.
  const sampleRate = usePlayerStore((s) => s.sampleRate);
  const key = JSON.stringify(equalizer);

  useEffect(() => {
    let latest = true;
    const request: Equalizer = JSON.parse(key);
    calculateEqResponseBackend({
      mode: request.mode,
      enabled: true,
      preamp: 0,
      sampleRate,
      frequencies: RESPONSE_FREQS,
      ...(request.mode === "graphic"
        ? { gains: request.gains }
        : {
            bands: request.bands.map((b) => ({
              enabled: b.enabled,
              filter_type: b.filterType,
              freq: b.freq,
              gain: b.gain,
              q: b.q,
            })),
          }),
    })
      .then((values) => {
        if (!latest) return;
        if (values.length !== POINTS) throw new Error("Incomplete response");
        setResponseDb(values);
        setError(null);
      })
      .catch((err) => {
        if (!latest) return;
        console.error("Failed to calculate EQ response:", err);
        // The last good curve stays on screen.
        setError("Couldn't update the graph.");
      });
    return () => {
      latest = false;
    };
  }, [key, sampleRate]);

  return { responseDb, error };
}
