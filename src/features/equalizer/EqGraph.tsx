import { useEffect, useRef, useState } from "react";
import { calculateEqResponseBackend } from "../../infrastructure/ipc/tauri";
import { usePlayerStore } from "../playback/playerStore";
import { type PeqBand } from "../settings/settingsStore";
import { interpolateEqCurveDb } from "./curveMath";
import "./EqGraph.css";

// ── Graph constants ────────────────────────────────────────────────────────
const N = 360; // sample points along log-freq axis
const F_LO = 20,
  F_HI = 20000;
const LOG_LO = Math.log10(F_LO),
  LOG_HI = Math.log10(F_HI);
const DB_RANGE = 15; // ± dB displayed; controls go ±12, 3 dB headroom

const PAD = { l: 34, r: 24, t: 12, b: 28 };

const FREQ_TICKS = [20, 50, 100, 200, 500, 1000, 2000, 5000, 10000, 20000];
const FREQ_LABELS: [number, string][] = [
  [20, "20"],
  [100, "100"],
  [500, "500"],
  [1000, "1k"],
  [5000, "5k"],
  [20000, "20k"],
];
const DB_TICKS = [-12, -6, 0, 6, 12];
const GEQ_FREQS = [
  32, 64, 125, 250, 500, 1000, 2000, 4000, 8000, 16000,
] as const;
const RESPONSE_FREQS = Array.from({ length: N }, (_, i) =>
  Math.pow(10, LOG_LO + (i / (N - 1)) * (LOG_HI - LOG_LO)),
);

// Convert log-freq → canvas X and dB → canvas Y within the plot area.
function fToX(f: number, plotW: number) {
  return PAD.l + ((Math.log10(f) - LOG_LO) / (LOG_HI - LOG_LO)) * plotW;
}
function dbToY(db: number, plotH: number) {
  const clamped = Math.max(-DB_RANGE, Math.min(DB_RANGE, db));
  return PAD.t + (1 - (clamped + DB_RANGE) / (2 * DB_RANGE)) * plotH;
}

export interface TargetCurve {
  name: string;
  points: [number, number][];
}

export function getTargetColor(name: string): {
  color: string;
  glowClass: string;
} {
  const norm = name.toLowerCase();
  if (norm.includes("ie 2019") || norm.includes("harman ie")) {
    return { color: "hsl(280, 60%, 55%)", glowClass: "tg-glow-purple" };
  }
  if (norm.includes("preference 2025") || norm.includes("ief")) {
    return { color: "hsl(55, 65%, 50%)", glowClass: "tg-glow-yellow" };
  }
  if (norm.includes("oe 2018") || norm.includes("harman oe")) {
    return { color: "hsl(195, 75%, 50%)", glowClass: "tg-glow-cyan" };
  }
  if (norm.includes("diamond") || norm.includes("peqdb")) {
    return { color: "hsl(340, 75%, 55%)", glowClass: "tg-glow-rose" };
  }
  return { color: "hsl(145, 60%, 50%)", glowClass: "tg-glow-green" };
}

// ── Props ──────────────────────────────────────────────────────────────────
type EqGraphProps =
  | {
      mode: "graphic";
      enabled: boolean;
      preamp: number;
      gains: number[];
      targetCurves?: TargetCurve[];
    }
  | {
      mode: "parametric";
      enabled: boolean;
      preamp: number;
      bands: PeqBand[];
      targetCurves?: TargetCurve[];
      measurementCurves?: TargetCurve[];
    };

// ── Drawing ────────────────────────────────────────────────────────────────
function responseAt(responseDb: number[], freq: number): number {
  if (responseDb.length !== RESPONSE_FREQS.length) return 0;
  if (freq <= RESPONSE_FREQS[0]) return responseDb[0] ?? 0;
  if (freq >= RESPONSE_FREQS[RESPONSE_FREQS.length - 1])
    return responseDb[responseDb.length - 1] ?? 0;

  let low = 0;
  let high = RESPONSE_FREQS.length - 1;
  while (low <= high) {
    const mid = (low + high) >> 1;
    if (RESPONSE_FREQS[mid] === freq) return responseDb[mid] ?? 0;
    if (RESPONSE_FREQS[mid] < freq) low = mid + 1;
    else high = mid - 1;
  }

  const f0 = RESPONSE_FREQS[low - 1];
  const f1 = RESPONSE_FREQS[low];
  const db0 = responseDb[low - 1] ?? 0;
  const db1 = responseDb[low] ?? db0;
  const t =
    (Math.log10(freq) - Math.log10(f0)) / (Math.log10(f1) - Math.log10(f0));
  return db0 + t * (db1 - db0);
}

function draw(
  canvas: HTMLCanvasElement,
  props: EqGraphProps,
  responseDb: number[],
) {
  const dpr = window.devicePixelRatio || 1;
  const W = canvas.offsetWidth,
    H = canvas.offsetHeight;
  if (W === 0 || H === 0) return;

  canvas.width = W * dpr;
  canvas.height = H * dpr;
  const ctx = canvas.getContext("2d")!;
  ctx.scale(dpr, dpr);

  const plotW = W - PAD.l - PAD.r;
  const plotH = H - PAD.t - PAD.b;
  const zeroY = dbToY(0, plotH);

  const styles = getComputedStyle(document.documentElement);
  const accent =
    styles.getPropertyValue("--accent").trim() || "hsl(125,75%,70%)";
  const accentRgb =
    styles.getPropertyValue("--accent-rgb").trim() || "121, 236, 131";

  // ── Background ──────────────────────────────────────────────────────────
  ctx.clearRect(0, 0, W, H);

  // ── Grid lines (horizontal = dB, vertical = freq) ───────────────────────
  ctx.lineWidth = 1;
  DB_TICKS.forEach((db) => {
    const y = dbToY(db, plotH);
    ctx.beginPath();
    ctx.moveTo(PAD.l, y);
    ctx.lineTo(W - PAD.r, y);
    ctx.strokeStyle =
      db === 0 ? "rgba(255,255,255,0.18)" : "rgba(255,255,255,0.055)";
    ctx.stroke();
  });

  FREQ_TICKS.forEach((f) => {
    const x = fToX(f, plotW);
    ctx.beginPath();
    ctx.moveTo(x, PAD.t);
    ctx.lineTo(x, H - PAD.b);
    ctx.strokeStyle = "rgba(255,255,255,0.05)";
    ctx.stroke();
  });

  // ── Labels ───────────────────────────────────────────────────────────────
  const labelFontSize = getComputedStyle(canvas).fontSize || "12px";
  ctx.font = `${labelFontSize} system-ui, sans-serif`;
  ctx.textBaseline = "middle";
  ctx.textAlign = "right";
  ctx.fillStyle = "rgba(255,255,255,0.28)";
  DB_TICKS.forEach((db) => {
    if (db === 0) return;
    const y = dbToY(db, plotH);
    ctx.fillText((db > 0 ? "+" : "") + db, PAD.l - 4, y);
  });
  ctx.fillStyle = "rgba(255,255,255,0.38)";
  ctx.fillText("0", PAD.l - 4, zeroY);

  ctx.textBaseline = "top";
  ctx.textAlign = "center";
  ctx.fillStyle = "rgba(255,255,255,0.28)";
  FREQ_LABELS.forEach(([f, label]) => {
    ctx.fillText(label, fToX(f, plotW), H - PAD.b + 5);
  });

  let markerFreqs: number[] = [];

  if (props.mode === "graphic") {
    markerFreqs = [...GEQ_FREQS];
  } else {
    markerFreqs = props.bands.filter((b) => b.enabled).map((b) => b.freq);
  }

  const hasMeasurement =
    props.mode === "parametric" &&
    props.measurementCurves &&
    props.measurementCurves.length > 0;
  const eqAt1k =
    props.enabled && hasMeasurement ? responseAt(responseDb, 1000) : 0;

  // ── Sample the response curve ────────────────────────────────────────────
  const pts: { x: number; y: number }[] = [];
  for (let i = 0; i < N; i++) {
    const f = RESPONSE_FREQS[i];
    let measurementDb = 0;
    if (props.mode === "parametric" && props.measurementCurves) {
      props.measurementCurves.forEach((curve) => {
        measurementDb += interpolateEqCurveDb(curve.points, f);
      });
    }
    const eqDb = responseDb[i] ?? 0;
    const db = eqDb - eqAt1k + measurementDb;
    pts.push({ x: fToX(f, plotW), y: dbToY(db, plotH) });
  }

  // ── Filled area between curve and 0 dB line ──────────────────────────────
  // Two separate gradient fills: boost region (above 0) and cut region (below 0).
  const fillAbove = ctx.createLinearGradient(0, PAD.t, 0, zeroY);
  fillAbove.addColorStop(0, `rgba(${accentRgb},0.22)`);
  fillAbove.addColorStop(1, `rgba(${accentRgb},0.02)`);

  const fillBelow = ctx.createLinearGradient(0, zeroY, 0, H - PAD.b);
  fillBelow.addColorStop(0, `rgba(${accentRgb},0.02)`);
  fillBelow.addColorStop(1, `rgba(${accentRgb},0.12)`);

  // Draw the closed path (curve + baseline) and fill with both gradients.
  // Using two semi-transparent fills with different gradients gives a nice dual-tone look.
  ctx.save();
  ctx.beginPath();
  ctx.moveTo(pts[0].x, pts[0].y);
  for (let i = 1; i < pts.length; i++) ctx.lineTo(pts[i].x, pts[i].y);
  ctx.lineTo(pts[pts.length - 1].x, zeroY);
  ctx.lineTo(pts[0].x, zeroY);
  ctx.closePath();
  ctx.fillStyle = fillAbove;
  ctx.fill();
  ctx.fillStyle = fillBelow;
  ctx.fill();
  ctx.restore();

  // ── Curve line ───────────────────────────────────────────────────────────
  ctx.save();
  ctx.beginPath();
  ctx.moveTo(pts[0].x, pts[0].y);
  for (let i = 1; i < pts.length; i++) ctx.lineTo(pts[i].x, pts[i].y);

  ctx.lineWidth = 1.75;
  ctx.strokeStyle = accent;
  ctx.shadowColor = accent;
  ctx.shadowBlur = 7;
  ctx.stroke();
  // Second pass without shadow for crisp top edge.
  ctx.shadowBlur = 0;
  ctx.lineWidth = 1.25;
  ctx.strokeStyle = "rgba(255,255,255,0.55)";
  ctx.stroke();
  ctx.restore();

  // ── Band markers ──────────────────────────────────────────────────────────
  // GEQ: solid dots at each center frequency. PEQ: small diamonds.
  const isDotted = props.mode === "parametric";
  ctx.save();
  markerFreqs.forEach((freq) => {
    if (freq < F_LO || freq > F_HI) return;
    const x = fToX(freq, plotW);
    let measurementDb = 0;
    if (props.mode === "parametric" && props.measurementCurves) {
      props.measurementCurves.forEach((curve) => {
        measurementDb += interpolateEqCurveDb(curve.points, freq);
      });
    }
    const eqDb = responseAt(responseDb, freq);
    const db = eqDb - eqAt1k + measurementDb;
    const y = dbToY(db, plotH);

    ctx.shadowColor = accent;
    ctx.shadowBlur = 6;

    if (isDotted) {
      // Diamond
      const s = 4;
      ctx.beginPath();
      ctx.moveTo(x, y - s);
      ctx.lineTo(x + s, y);
      ctx.lineTo(x, y + s);
      ctx.lineTo(x - s, y);
      ctx.closePath();
      ctx.fillStyle = accent;
      ctx.fill();
    } else {
      ctx.beginPath();
      ctx.arc(x, y, 3, 0, Math.PI * 2);
      ctx.fillStyle = accent;
      ctx.fill();
    }
  });
  ctx.restore();

  // ── Target curves overlay ────────────────────────────────────────────────
  if (props.targetCurves && props.targetCurves.length > 0) {
    props.targetCurves.forEach((curve) => {
      const { color } = getTargetColor(curve.name);
      ctx.save();
      ctx.setLineDash([4, 4]);
      ctx.lineWidth = 1.5;
      ctx.strokeStyle = color;
      ctx.beginPath();
      for (let i = 0; i < N; i++) {
        const f = Math.pow(10, LOG_LO + (i / (N - 1)) * (LOG_HI - LOG_LO));
        const db = interpolateEqCurveDb(curve.points, f);
        const x = fToX(f, plotW);
        const y = dbToY(db, plotH);
        if (i === 0) ctx.moveTo(x, y);
        else ctx.lineTo(x, y);
      }
      ctx.stroke();
      ctx.restore();
    });
  }

  // ── Measurement curves overlay ───────────────────────────────────────────
  if (
    props.mode === "parametric" &&
    props.measurementCurves &&
    props.measurementCurves.length > 0
  ) {
    props.measurementCurves.forEach((curve) => {
      const color = "hsl(28, 90%, 60%)"; // Warm orange/amber for headphone measurements
      ctx.save();
      ctx.lineWidth = 1.5;
      ctx.strokeStyle = color;
      ctx.beginPath();
      for (let i = 0; i < N; i++) {
        const f = Math.pow(10, LOG_LO + (i / (N - 1)) * (LOG_HI - LOG_LO));
        const db = interpolateEqCurveDb(curve.points, f);
        const x = fToX(f, plotW);
        const y = dbToY(db, plotH);
        if (i === 0) ctx.moveTo(x, y);
        else ctx.lineTo(x, y);
      }
      ctx.stroke();
      ctx.restore();
    });
  }

  // ── Disabled overlay ────────────────────────────────────────────────────
  if (!props.enabled) {
    ctx.fillStyle = "rgba(0,0,0,0.35)";
    ctx.fillRect(0, 0, W, H);
  }
}

// ── Component ──────────────────────────────────────────────────────────────
export default function EqGraph(props: EqGraphProps) {
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const propsRef = useRef(props);
  const responseRef = useRef<number[]>(Array.from({ length: N }, () => 0));
  const requestSeq = useRef(0);
  const hasSuccessfulResponseRef = useRef(false);
  const [responseDb, setResponseDb] = useState<number[]>(responseRef.current);
  const [responseError, setResponseError] = useState(false);
  // S11: the DSP uses the signal's actual sample rate, so the graph must
  // calculate at the current track's rate (backend falls back to 48 kHz
  // only when this is undefined).
  const sampleRate = usePlayerStore((s) => s.sampleRate);
  propsRef.current = props;
  responseRef.current = responseDb;

  const responseKey = JSON.stringify({
    enabled: props.enabled,
    preamp: props.preamp,
    mode: props.mode,
    sampleRate: sampleRate ?? null,
    values:
      props.mode === "graphic"
        ? props.gains
        : props.bands.map((b) => [
            b.enabled,
            b.filterType,
            b.freq,
            b.gain,
            b.q,
          ]),
  });

  useEffect(() => {
    const seq = ++requestSeq.current;

    calculateEqResponseBackend({
      mode: props.mode,
      enabled: props.enabled,
      preamp: props.preamp,
      sampleRate,
      frequencies: RESPONSE_FREQS,
      ...(props.mode === "graphic"
        ? { gains: props.gains }
        : {
            bands: props.bands.map((b) => ({
              enabled: b.enabled,
              filter_type: b.filterType,
              freq: b.freq,
              gain: b.gain,
              q: b.q,
            })),
          }),
    })
      .then((values) => {
        if (seq !== requestSeq.current) return;
        if (values.length === N) {
          hasSuccessfulResponseRef.current = true;
          setResponseDb(values);
          setResponseError(false);
        } else {
          // Keep the last good response instead of flattening to zero.
          setResponseError(true);
        }
      })
      .catch((error) => {
        console.error("Failed to calculate EQ response:", error);
        if (seq === requestSeq.current) {
          // Keep the last good response; on first load this stays at the
          // initial flat zeros, with the error indicator below explaining it.
          setResponseError(true);
        }
      });
  }, [responseKey, sampleRate]);

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;

    const redraw = () => draw(canvas, propsRef.current, responseRef.current);
    redraw();

    const ro = new ResizeObserver(redraw);
    ro.observe(canvas);
    return () => ro.disconnect();
    // Re-run the effect whenever any prop changes so the graph stays in sync.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [
    props.enabled,
    props.preamp,
    props.mode,
    responseDb,
    props.targetCurves?.map((c) => c.name).join(","),
    props.mode === "parametric"
      ? props.measurementCurves?.map((c) => c.name).join(",")
      : undefined,
    ...(props.mode === "graphic"
      ? props.gains
      : props.bands.flatMap((b) => [
          b.enabled ? 1 : 0,
          b.filterType,
          b.freq,
          b.gain,
          b.q,
        ])),
  ]);

  return (
    <div className="eq-graph-wrap">
      <canvas ref={canvasRef} className="eq-graph-canvas" />
      {responseError && (
        <div className="eq-graph-error" role="alert">
          {hasSuccessfulResponseRef.current
            ? "Couldn't update EQ response — showing previous curve."
            : "Couldn't calculate EQ response."}
        </div>
      )}
    </div>
  );
}
