import { useRef, useState } from "react";
import AccessibleSlider from "../../shared/components/AccessibleSlider";
import { NumField } from "./EqNumericField";
import { GAIN_MAX, GAIN_MIN } from "./eqConstants";
import { RESPONSE_FREQS, useEqResponse } from "./useEqResponse";
import "./GraphicEqEditor.css";

export const BAND_LABELS = [
  "32",
  "64",
  "125",
  "250",
  "500",
  "1k",
  "2k",
  "4k",
  "8k",
  "16k",
];

// The drawing is stretched to fit, so it uses simple units: 100 per band
// across, and 10 per dB down from +14 dB.
const WIDTH = BAND_LABELS.length * 100;
const RANGE_DB = 14;
const HEIGHT = RANGE_DB * 20;
const DB_LINES = [12, 6, 0, -6, -12];
const SNAP_DB = 0.3;

const bandX = (index: number) => 50 + index * 100;
const freqX = (freq: number) => 50 + 100 * Math.log2(freq / 32);
const dbY = (db: number) => (RANGE_DB - db) * 10;
const formatDb = (db: number) => `${db > 0 ? "+" : ""}${db.toFixed(1)} dB`;
const percentY = (db: number) => `${(dbY(db) / HEIGHT) * 100}%`;

/** A smooth line through every point that never overshoots between two. */
function linePath(gains: number[]): string {
  const y = gains.map(dbY);
  const rise = y.slice(1).map((value, i) => value - y[i]);
  const slope = y.map((_, i) => {
    const before = rise[i - 1];
    const after = rise[i];
    if (before === undefined || after === undefined || before * after <= 0)
      return 0;
    return (2 * before * after) / (before + after);
  });
  let path = `M0 ${y[0]}H${bandX(0)}`;
  for (let i = 0; i < rise.length; i++) {
    path += `C${bandX(i) + 33} ${y[i] + slope[i] / 3} ${bandX(i + 1) - 33} ${y[i + 1] - slope[i + 1] / 3} ${bandX(i + 1)} ${y[i + 1]}`;
  }
  return `${path}H${WIDTH}`;
}

function areaPath(responseDb: number[]): string {
  const points = responseDb.map(
    (db, i) => `L${freqX(RESPONSE_FREQS[i]).toFixed(1)} ${dbY(db).toFixed(1)}`,
  );
  return `M${freqX(20)} ${dbY(0)}${points.join("")}L${freqX(20000)} ${dbY(0)}Z`;
}

function BandPoint({
  value,
  label,
  disabled,
  onChange,
}: {
  value: number;
  label: string;
  disabled: boolean;
  onChange: (value: number) => void;
}) {
  const rangeRef = useRef<HTMLDivElement>(null);
  const [dragging, setDragging] = useState(false);
  const draggingRef = useRef(false);

  return (
    <AccessibleSlider
      className={`geq-point${dragging ? " is-dragging" : ""}`}
      orientation="vertical"
      value={value}
      min={GAIN_MIN}
      max={GAIN_MAX}
      step={0.1}
      pageStep={1.2}
      ariaLabel={label}
      ariaValueText={formatDb(value)}
      disabled={disabled}
      getPointerBounds={() => rangeRef.current?.getBoundingClientRect()}
      onInteractionChange={(active) => {
        draggingRef.current = active;
        setDragging(active);
      }}
      onValueChange={(next) =>
        onChange(draggingRef.current && Math.abs(next) < SNAP_DB ? 0 : next)
      }
      onDoubleClick={disabled ? undefined : () => onChange(0)}
      title="Drag to adjust, double-click to reset"
    >
      <div className="geq-range" ref={rangeRef} aria-hidden="true">
        <span
          className="geq-stem"
          style={{
            top: `${((GAIN_MAX - Math.max(value, 0)) / (GAIN_MAX - GAIN_MIN)) * 100}%`,
            height: `${(Math.abs(value) / (GAIN_MAX - GAIN_MIN)) * 100}%`,
          }}
        />
        <span
          className={`geq-dot${value > 9 ? " geq-dot--low-label" : ""}`}
          style={{
            top: `${((GAIN_MAX - value) / (GAIN_MAX - GAIN_MIN)) * 100}%`,
          }}
        >
          <span className="geq-dot-value">{formatDb(value)}</span>
        </span>
      </div>
    </AccessibleSlider>
  );
}

/** The ten graphic EQ bands as points to drag, with a box for exact values. */
export default function GraphicEqEditor({
  gains,
  disabled = false,
  labelSuffix,
  onChange,
}: {
  gains: number[];
  disabled?: boolean;
  /** Completes each point's name, e.g. "Hz track EQ gain". */
  labelSuffix: string;
  onChange: (index: number, value: number) => void;
}) {
  const plotRef = useRef<HTMLDivElement>(null);
  const values = BAND_LABELS.map((_, i) => gains[i] ?? 0);
  const { responseDb, error } = useEqResponse({
    mode: "graphic",
    gains: values,
  });

  return (
    <div className={`geq${disabled ? " is-disabled" : ""}`}>
      <div className="geq-scale" aria-hidden="true">
        {DB_LINES.map((db) => (
          <span key={db} style={{ top: percentY(db) }}>
            {db > 0 ? `+${db}` : db}
          </span>
        ))}
      </div>
      <div
        className="geq-plot"
        ref={plotRef}
        onKeyDownCapture={(event) => {
          // Up and down change a point; left and right move between points.
          const step = { ArrowLeft: -1, ArrowRight: 1 }[event.key];
          if (!step) return;
          event.preventDefault();
          event.stopPropagation();
          const points = Array.from(
            plotRef.current?.querySelectorAll<HTMLElement>("[role='slider']") ??
              [],
          );
          points[points.indexOf(event.target as HTMLElement) + step]?.focus();
        }}
      >
        <svg
          className="geq-drawing"
          viewBox={`0 0 ${WIDTH} ${HEIGHT}`}
          preserveAspectRatio="none"
          aria-hidden="true"
        >
          <rect className="geq-zone" x="400" width="400" height={HEIGHT} />
          {DB_LINES.map((db) => (
            <path
              key={db}
              className={`geq-line${db === 0 ? " geq-line--zero" : ""}`}
              d={`M0 ${dbY(db)}H${WIDTH}`}
            />
          ))}
          <path className="geq-area" d={areaPath(responseDb)} />
          <path className="geq-curve" d={linePath(values)} />
        </svg>
        {BAND_LABELS.map((label, i) => (
          <BandPoint
            key={label}
            value={values[i]}
            label={`${label} ${labelSuffix}`}
            disabled={disabled}
            onChange={(value) => onChange(i, value)}
          />
        ))}
      </div>
      <div className="geq-zones" aria-hidden="true">
        <span>Bass</span>
        <span>Vocals</span>
        <span>Treble</span>
      </div>
      <div className="geq-values">
        {BAND_LABELS.map((label, i) => (
          <div className="geq-value" key={label}>
            <NumField
              value={values[i]}
              min={GAIN_MIN}
              max={GAIN_MAX}
              decimals={1}
              ariaLabel={`${label} ${labelSuffix}, exact value in dB`}
              disabled={disabled}
              onCommit={(value) => onChange(i, value)}
            />
            <span>{label}</span>
          </div>
        ))}
      </div>
      {error && (
        <p className="geq-error" role="alert">
          {error}
        </p>
      )}
    </div>
  );
}
