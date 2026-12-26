import type { MatchCurves } from "./matchCurves";
import { RESPONSE_FREQS } from "./useEqResponse";
import "./MatchGraph.css";

const WIDTH = 1000;
const HEIGHT = 280;
const ZONES = [
  { label: "Bass", from: 20, to: 250 },
  { label: "Vocals", from: 250, to: 4000 },
  { label: "Treble", from: 4000, to: 20_000 },
];

interface MatchGraphProps {
  curves: MatchCurves;
  /** Show how far each curve is from the target instead of the curves. */
  difference: boolean;
  /** Which curve to bring forward; the other one fades. */
  emphasis?: "before" | "after";
  /** Words instead of decibels on the side. */
  plain?: boolean;
  error?: string | null;
}

export default function MatchGraph({
  curves,
  difference,
  emphasis,
  plain = false,
  error,
}: MatchGraphProps) {
  const { before, target, after } = curves;
  // Some targets, like Harman in-ear, plunge above 16 kHz where nobody would
  // follow them. In the simple view that would look like a failed match.
  const topFreq = plain ? 16_000 : 20_000;
  const freqX = (freq: number) =>
    (Math.log(Math.min(freq, topFreq) / 20) / Math.log(topFreq / 20)) * WIDTH;
  const relative = difference && target !== null && before !== null;
  const range = relative ? 10 : 14;
  const lines = [12, 6, 0, -6, -12].filter((db) => Math.abs(db) < range);
  const y = (db: number) => ((range - db) / (range * 2)) * HEIGHT;
  const path = (values: number[]) =>
    values
      .filter((_, i) => RESPONSE_FREQS[i] <= topFreq)
      .map((db, i) => {
        const shown = relative ? db - target[i] : db;
        // Steep edges can be far off the scale; keep the numbers sane.
        const clipped = Math.max(-60, Math.min(60, shown));
        return `${i === 0 ? "M" : "L"}${freqX(RESPONSE_FREQS[i]).toFixed(1)} ${y(clipped).toFixed(1)}`;
      })
      .join("");
  const curveClass = (name: "before" | "after") =>
    `mg-curve mg-curve--${name}${emphasis && emphasis !== name ? " is-faded" : ""}${emphasis === name ? " is-strong" : ""}`;

  return (
    <div className="mg">
      <div className="mg-scale" aria-hidden="true">
        {plain ? (
          <>
            <span className="mg-word mg-word--top">Too loud</span>
            <span className="mg-word mg-word--bottom">Too quiet</span>
          </>
        ) : (
          lines.map((db) => (
            <span key={db} style={{ top: `${(y(db) / HEIGHT) * 100}%` }}>
              {db > 0 ? `+${db}` : db}
            </span>
          ))
        )}
      </div>
      <svg
        className="mg-drawing"
        viewBox={`0 0 ${WIDTH} ${HEIGHT}`}
        preserveAspectRatio="none"
        role="img"
        aria-label={
          relative
            ? "How far your headphones are from the sound you chose"
            : "Loudness from bass to treble"
        }
      >
        <rect
          className="mg-zone"
          x={freqX(250)}
          width={freqX(4000) - freqX(250)}
          height={HEIGHT}
        />
        {!plain &&
          lines.map((db) => (
            <path key={db} className="mg-line" d={`M0 ${y(db)}H${WIDTH}`} />
          ))}
        {before && <path className={curveClass("before")} d={path(before)} />}
        {target && (
          <path className="mg-curve mg-curve--target" d={path(target)} />
        )}
        {after && <path className={curveClass("after")} d={path(after)} />}
      </svg>
      <div className="mg-zones" aria-hidden="true">
        {ZONES.map(({ label, from, to }) => (
          <span
            key={label}
            style={{ width: `${((freqX(to) - freqX(from)) / WIDTH) * 100}%` }}
          >
            {label}
          </span>
        ))}
      </div>
      {error && (
        <p className="mg-error" role="alert">
          {error}
        </p>
      )}
    </div>
  );
}

export function MatchLegend({
  curves,
  targetLabel = "Target",
}: {
  curves: MatchCurves;
  targetLabel?: string;
}) {
  const items = [
    curves.before && { name: "before", label: "Before" },
    curves.after && {
      name: "after",
      label: curves.before ? "After" : "Equalizer",
    },
    curves.target && { name: "target", label: targetLabel },
  ].filter((item) => !!item);
  return (
    <div className="mg-legend">
      {items.map(({ name, label }) => (
        <span key={name}>
          <svg viewBox="0 0 24 8" aria-hidden="true">
            <path className={`mg-curve mg-curve--${name}`} d="M0 4H24" />
          </svg>
          {label}
        </span>
      ))}
    </div>
  );
}
