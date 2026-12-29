import { create } from "zustand";
import { persist } from "zustand/middleware";
import {
  analyzeMissingNormalization,
  setBackgroundAppEnabled,
  setDiagnosticsEnabled as setDiagnosticsEnabledBackend,
  setDiscordRpcEnabled,
  setDiscordRpcQualityEnabled,
  setGpuAcceleration as setGpuAccelerationBackend,
  setRendererSuspensionEnabled,
  setSoundCheckEnabled as setSoundCheckEnabledBackend,
  setSoundCheckTargetLufs as setSoundCheckTargetLufsBackend,
} from "../../infrastructure/ipc/tauri";
import { SETTINGS_STORAGE_KEY } from "../../infrastructure/storage/storageKeys";
import { notifyActionFailure } from "../../shared/utils/actionFeedback";
import { getPlatform } from "../../shared/utils/platform";

export { SETTINGS_STORAGE_KEY };

export const EQ_BAND_COUNT = 10;
export const PEQ_BAND_COUNT = 20;
const DEFAULT_GPU_ACCELERATION = getPlatform() !== "linux";
const DEFAULT_RENDERER_SUSPENSION = getPlatform() === "linux";
const AUTOEQ_C_DEFAULT_SMOOTH: AutoEqSmooth = "none";
const AUTOEQ_C_DEFAULT_STEPS = 3000;
const PRE_AUTOEQ_C_DEFAULT_SMOOTH: AutoEqSmooth = "ie";
const PRE_AUTOEQ_C_DEFAULT_STEPS = 100;
const SETTINGS_VERSION = 1;

export interface EqPreset {
  name: string;
  preamp: number;
  gains: number[];
}

export interface PeqPreset {
  name: string;
  preamp: number;
  bands: PeqBand[];
  selectedMeasurements?: string[];
  selectedTargets?: string[];
}

// filter_type: 0=Peaking, 1=LowShelf, 2=HighShelf, 3=LowPass, 4=HighPass
export interface PeqBand {
  enabled: boolean;
  filterType: 0 | 1 | 2 | 3 | 4;
  freq: number; // Hz, 20–20000
  gain: number; // dB, -12 to +12 (ignored for LP/HP)
  q: number; // 0.1–10
}

/**
 * The last successful headphone match. It still describes what is playing only
 * while the filters and preamp are unchanged (see `isHeadphoneMatchActive`).
 */
export interface HeadphoneMatch {
  measurement: string;
  target: string;
  preamp: number;
  bands: PeqBand[];
  /** What was playing before the first match, for Undo. */
  previous: {
    eqMode: "graphic" | "parametric";
    eqPreamp: number;
    peqBands: PeqBand[];
  };
}

export type AutoEqConfig = "standard" | "precise";
export type AutoEqSmooth = "ie" | "oe" | "none";

/**
 * Mirrors the backend `validate_peq` rules (commands/playback.rs): preamp
 * and per-band gain within ±12 dB, freq 20–20000 Hz, q 0.1–10, filter type
 * 0–4, at most PEQ_BAND_COUNT bands. Returns an error message, or null when
 * the full set is valid. Discrete paths (EQ import, preset load) validate
 * with this before mutating/persisting the store (A7/A8).
 */
export function validatePeqSettings(
  preamp: number,
  bands: PeqBand[],
): string | null {
  if (!Number.isFinite(preamp) || preamp < -12 || preamp > 12) {
    return "preamp must be a finite value between -12 and 12 dB";
  }
  if (!Array.isArray(bands)) {
    return "invalid parametric EQ band";
  }
  if (bands.length > PEQ_BAND_COUNT) {
    return `at most ${PEQ_BAND_COUNT} parametric EQ bands are allowed`;
  }
  const invalid = bands.some(
    (band) =>
      !band ||
      !Number.isInteger(band.filterType) ||
      band.filterType < 0 ||
      band.filterType > 4 ||
      !Number.isFinite(band.freq) ||
      band.freq < 20 ||
      band.freq > 20_000 ||
      !Number.isFinite(band.gain) ||
      band.gain < -12 ||
      band.gain > 12 ||
      !Number.isFinite(band.q) ||
      band.q < 0.1 ||
      band.q > 10,
  );
  return invalid ? "invalid parametric EQ band" : null;
}

const DEFAULT_PEQ_BANDS: PeqBand[] = [
  { enabled: true, filterType: 1, freq: 100, gain: 0, q: 0.707 },
  { enabled: true, filterType: 0, freq: 200, gain: 0, q: 1.0 },
  { enabled: true, filterType: 0, freq: 500, gain: 0, q: 1.0 },
  { enabled: true, filterType: 0, freq: 1000, gain: 0, q: 1.0 },
  { enabled: true, filterType: 0, freq: 2000, gain: 0, q: 1.0 },
  { enabled: true, filterType: 0, freq: 4000, gain: 0, q: 1.0 },
  { enabled: true, filterType: 0, freq: 8000, gain: 0, q: 1.0 },
  { enabled: true, filterType: 0, freq: 12000, gain: 0, q: 1.0 },
  { enabled: true, filterType: 0, freq: 16000, gain: 0, q: 1.0 },
  { enabled: true, filterType: 2, freq: 18000, gain: 0, q: 0.707 },
];

export function isHeadphoneMatchActive(
  state: Pick<
    SettingsState,
    "eqMode" | "eqPreamp" | "peqBands" | "headphoneMatch"
  >,
): boolean {
  const match = state.headphoneMatch;
  return (
    !!match &&
    state.eqMode === "parametric" &&
    state.eqPreamp === match.preamp &&
    JSON.stringify(state.peqBands) === JSON.stringify(match.bands)
  );
}

interface SettingsState {
  closeToTray: boolean;
  setCloseToTray: (value: boolean) => Promise<boolean>;
  miniPlayerAlwaysOnTop: boolean;
  setMiniPlayerAlwaysOnTop: (value: boolean) => void;
  gpuAcceleration: boolean;
  setGpuAccelerationLocal: (value: boolean) => void;
  setGpuAcceleration: (value: boolean) => Promise<boolean>;
  exponentialVolume: boolean;
  setExponentialVolume: (value: boolean) => void;
  soundCheckEnabled: boolean;
  setSoundCheckEnabled: (value: boolean) => Promise<boolean>;
  soundCheckTargetLufs: number;
  setSoundCheckTargetLufs: (value: number) => Promise<boolean>;
  discordRpcEnabled: boolean;
  setDiscordRpcEnabled: (value: boolean) => Promise<boolean>;
  discordRpcQualityEnabled: boolean;
  setDiscordRpcQualityEnabled: (value: boolean) => Promise<boolean>;
  showTitlebarEq: boolean;
  setShowTitlebarEq: (value: boolean) => void;
  showTitlebarName: boolean;
  setShowTitlebarName: (value: boolean) => void;
  reduceVisualEffects: boolean;
  setReduceVisualEffects: (value: boolean) => void;
  rendererSuspensionEnabled: boolean;
  setRendererSuspensionEnabled: (value: boolean) => Promise<boolean>;
  diagnosticsEnabled: boolean;
  setDiagnosticsEnabled: (value: boolean) => Promise<boolean>;

  // Equalizer (shared)
  eqEnabled: boolean;
  setEqEnabled: (value: boolean) => void;
  eqMode: "graphic" | "parametric";
  setEqMode: (mode: "graphic" | "parametric") => void;

  // Graphic EQ
  eqPreamp: number;
  setEqPreamp: (value: number) => void;
  eqGains: number[];
  setEqGains: (value: number[]) => void;
  eqPresets: EqPreset[];
  addEqPreset: (preset: EqPreset) => void;
  removeEqPreset: (name: string) => void;

  // Parametric EQ
  peqBands: PeqBand[];
  setPeqBand: (index: number, patch: Partial<PeqBand>) => PeqBand[];
  setPeqBands: (bands: PeqBand[]) => PeqBand[];
  addPeqBand: () => PeqBand[];
  removePeqBand: (index: number) => PeqBand[];
  sortPeqBands: () => PeqBand[];

  // PEQ Presets
  peqPresets: PeqPreset[];
  selectedPeqPresetName: string;
  setSelectedPeqPresetName: (name: string) => void;
  addPeqPreset: (preset: PeqPreset) => void;
  removePeqPreset: (name: string) => void;

  // Headphone measurements selection
  selectedMeasurements: string[];
  setSelectedMeasurements: (
    value: string[] | ((prev: string[]) => string[]),
  ) => void;

  // Target curves selection
  selectedTargets: string[];
  setSelectedTargets: (
    value: string[] | ((prev: string[]) => string[]),
  ) => void;

  // AutoEQ optimizer
  autoEqConfig: AutoEqConfig;
  setAutoEqConfig: (value: AutoEqConfig) => void;
  autoEqSmooth: AutoEqSmooth;
  setAutoEqSmooth: (value: AutoEqSmooth) => void;
  autoEqSteps: number;
  setAutoEqSteps: (value: number) => void;
  autoEqFilterCount: number;
  headphoneMatch: HeadphoneMatch | null;
  setAutoEqFilterCount: (value: number) => void;
}

type BackendSettingKey =
  | "closeToTray"
  | "gpuAcceleration"
  | "soundCheckEnabled"
  | "soundCheckTargetLufs"
  | "discordRpcEnabled"
  | "discordRpcQualityEnabled"
  | "rendererSuspensionEnabled"
  | "diagnosticsEnabled";

interface PendingBackendWrite {
  version: number;
  confirmedValue: unknown;
  chain: Promise<boolean> | null;
}

function sortPeqBandsByFreq(bands: PeqBand[]): PeqBand[] {
  return [...bands].sort((a, b) => a.freq - b.freq);
}

export const useSettingsStore = create<SettingsState>()(
  persist(
    (set, get) => {
      const pendingWrites: Partial<
        Record<BackendSettingKey, PendingBackendWrite>
      > = {};

      /**
       * Apply a backend-owned setting optimistically, serialize writes per key,
       * and roll back plus notify when the latest write fails. A stale failure
       * cannot clobber a newer request for the same setting.
       */
      const applyBackendSetting = <K extends BackendSettingKey>(
        key: K,
        value: SettingsState[K],
        write: () => Promise<unknown>,
        failureMessage: string,
      ): Promise<boolean> => {
        const existing = pendingWrites[key];
        const pending = existing ?? {
          version: 0,
          confirmedValue: get()[key],
          chain: null,
        };
        pendingWrites[key] = pending;
        const requestVersion = pending.version + 1;
        pending.version = requestVersion;
        set({ [key]: value } as Pick<SettingsState, K>);

        const runWrite = async (): Promise<boolean> => {
          try {
            await write();
            pending.confirmedValue = value;
            return requestVersion === pending.version;
          } catch (error) {
            if (requestVersion === pending.version) {
              set({
                [key]: pending.confirmedValue,
              } as Pick<SettingsState, K>);
              notifyActionFailure(error, failureMessage);
            }
            return false;
          }
        };

        const promise = pending.chain
          ? pending.chain.then(() => runWrite())
          : runWrite();
        pending.chain = promise;
        void promise.then(() => {
          if (pendingWrites[key] === pending && pending.chain === promise) {
            delete pendingWrites[key];
          }
        });
        return promise;
      };

      return {
        closeToTray: true,
        setCloseToTray: (value) =>
          applyBackendSetting(
            "closeToTray",
            value,
            () => setBackgroundAppEnabled(value),
            "Could not change background app mode.",
          ),
        miniPlayerAlwaysOnTop: true,
        setMiniPlayerAlwaysOnTop: (value) =>
          set({ miniPlayerAlwaysOnTop: value }),
        gpuAcceleration: DEFAULT_GPU_ACCELERATION,
        setGpuAccelerationLocal: (value) => set({ gpuAcceleration: value }),
        setGpuAcceleration: (value) =>
          applyBackendSetting(
            "gpuAcceleration",
            value,
            () => setGpuAccelerationBackend(value),
            "Could not change GPU acceleration.",
          ),
        exponentialVolume: false,
        setExponentialVolume: (value) => set({ exponentialVolume: value }),
        soundCheckEnabled: false,
        setSoundCheckEnabled: (value) => {
          const write = applyBackendSetting(
            "soundCheckEnabled",
            value,
            () => setSoundCheckEnabledBackend(value),
            "Could not change Sound Check.",
          );
          if (value) {
            // applyBackendSetting resolves false when the backend write
            // failed (and rolled back) or a newer request superseded this
            // one (e.g. a rapid enable followed by disable). Only start
            // analysis for a confirmed, still-current enable.
            void write.then((applied) => {
              if (!applied || !get().soundCheckEnabled) return;
              analyzeMissingNormalization().catch((err) =>
                console.error("Failed to start Sound Check analysis:", err),
              );
            });
          }
          return write;
        },
        soundCheckTargetLufs: -16,
        setSoundCheckTargetLufs: (value) =>
          applyBackendSetting(
            "soundCheckTargetLufs",
            value,
            () => setSoundCheckTargetLufsBackend(value),
            "Could not change the Sound Check target.",
          ),
        discordRpcEnabled: false,
        setDiscordRpcEnabled: (value) =>
          applyBackendSetting(
            "discordRpcEnabled",
            value,
            () => setDiscordRpcEnabled(value),
            "Could not change Discord Rich Presence.",
          ),
        discordRpcQualityEnabled: false,
        setDiscordRpcQualityEnabled: (value) =>
          applyBackendSetting(
            "discordRpcQualityEnabled",
            value,
            () => setDiscordRpcQualityEnabled(value),
            "Could not change Discord Rich Presence quality.",
          ),
        showTitlebarEq: true,
        setShowTitlebarEq: (value) => set({ showTitlebarEq: value }),
        showTitlebarName: true,
        setShowTitlebarName: (value) => set({ showTitlebarName: value }),
        reduceVisualEffects: false,
        setReduceVisualEffects: (value) => set({ reduceVisualEffects: value }),
        rendererSuspensionEnabled: DEFAULT_RENDERER_SUSPENSION,
        setRendererSuspensionEnabled: (value) =>
          applyBackendSetting(
            "rendererSuspensionEnabled",
            value,
            () => setRendererSuspensionEnabled(value),
            "Could not change background renderer suspension.",
          ),
        diagnosticsEnabled: false,
        setDiagnosticsEnabled: (value) =>
          applyBackendSetting(
            "diagnosticsEnabled",
            value,
            () => setDiagnosticsEnabledBackend(value),
            "Could not change diagnostics recording.",
          ),

        eqEnabled: false,
        setEqEnabled: (value) => set({ eqEnabled: value }),
        eqMode: "graphic",
        setEqMode: (mode) => set({ eqMode: mode }),

        eqPreamp: 0,
        setEqPreamp: (value) => set({ eqPreamp: value }),
        eqGains: Array(EQ_BAND_COUNT).fill(0),
        setEqGains: (value) => set({ eqGains: value }),
        eqPresets: [],
        addEqPreset: (preset) =>
          set((s) => ({
            eqPresets: [
              ...s.eqPresets.filter((p) => p.name !== preset.name),
              preset,
            ],
          })),
        removeEqPreset: (name) =>
          set((s) => ({
            eqPresets: s.eqPresets.filter((p) => p.name !== name),
          })),

        peqBands: DEFAULT_PEQ_BANDS,
        setPeqBand: (index, patch) => {
          const next = get().peqBands.slice();
          next[index] = { ...next[index], ...patch };
          set({ peqBands: next });
          return next;
        },
        setPeqBands: (bands) => {
          // A7: cap at the backend limit. AutoEQ results are generated at
          // the requested count (already ≤10); import/preset paths reject
          // over-limit sets before reaching this setter. Persisted legacy
          // state over the limit is left untouched here so turning EQ off
          // still pushes to the backend (which accepts disabled pushes).
          const next = sortPeqBandsByFreq(bands).slice(0, PEQ_BAND_COUNT);
          set({ peqBands: next });
          return next;
        },
        addPeqBand: () => {
          if (get().peqBands.length >= PEQ_BAND_COUNT) {
            return get().peqBands;
          }
          const next = sortPeqBandsByFreq([
            ...get().peqBands,
            {
              enabled: true,
              filterType: 0 as const,
              freq: 1000,
              gain: 0,
              q: 1.0,
            },
          ]);
          set({ peqBands: next });
          return next;
        },
        removePeqBand: (index) => {
          const next = get().peqBands.filter((_, i) => i !== index);
          set({ peqBands: next });
          return next;
        },
        sortPeqBands: () => {
          const next = sortPeqBandsByFreq(get().peqBands);
          set({ peqBands: next });
          return next;
        },

        peqPresets: [],
        selectedPeqPresetName: "",
        setSelectedPeqPresetName: (name) =>
          set({ selectedPeqPresetName: name }),
        addPeqPreset: (preset) =>
          set((s) => ({
            peqPresets: [
              ...s.peqPresets.filter((p) => p.name !== preset.name),
              preset,
            ],
            selectedPeqPresetName: preset.name,
          })),
        removePeqPreset: (name) =>
          set((s) => ({
            peqPresets: s.peqPresets.filter((p) => p.name !== name),
            selectedPeqPresetName:
              s.selectedPeqPresetName === name ? "" : s.selectedPeqPresetName,
          })),

        selectedMeasurements: [],
        setSelectedMeasurements: (value) =>
          set((s) => ({
            selectedMeasurements:
              typeof value === "function"
                ? value(s.selectedMeasurements)
                : value,
          })),

        selectedTargets: [],
        setSelectedTargets: (value) =>
          set((s) => ({
            selectedTargets:
              typeof value === "function" ? value(s.selectedTargets) : value,
          })),

        autoEqConfig: "standard",
        setAutoEqConfig: (value) => set({ autoEqConfig: value }),
        autoEqSmooth: AUTOEQ_C_DEFAULT_SMOOTH,
        setAutoEqSmooth: (value) => set({ autoEqSmooth: value }),
        autoEqSteps: AUTOEQ_C_DEFAULT_STEPS,
        setAutoEqSteps: (value) =>
          set({ autoEqSteps: Math.max(1, Math.min(10000, Math.round(value))) }),
        autoEqFilterCount: 10,
        headphoneMatch: null,
        setAutoEqFilterCount: (value) =>
          set({
            autoEqFilterCount: Math.max(
              1,
              Math.min(PEQ_BAND_COUNT, Math.round(value)),
            ),
          }),
      };
    },
    {
      name: SETTINGS_STORAGE_KEY,
      version: SETTINGS_VERSION,
      migrate: (persistedState) => {
        const state = persistedState as Partial<SettingsState>;
        return {
          ...state,
          autoEqSmooth:
            state.autoEqSmooth === PRE_AUTOEQ_C_DEFAULT_SMOOTH
              ? AUTOEQ_C_DEFAULT_SMOOTH
              : state.autoEqSmooth,
          autoEqSteps:
            state.autoEqSteps === PRE_AUTOEQ_C_DEFAULT_STEPS
              ? AUTOEQ_C_DEFAULT_STEPS
              : state.autoEqSteps,
        };
      },
    },
  ),
);
