import { create } from "zustand";
import { persist } from "zustand/middleware";
import {
  analyzeMissingNormalization,
  setBackgroundAppEnabled,
  setDiscordRpcEnabled,
  setDiscordRpcQualityEnabled,
  setGpuAcceleration as setGpuAccelerationBackend,
  setRendererSuspensionEnabled,
  setSoundCheckEnabled as setSoundCheckEnabledBackend,
  setSoundCheckTargetLufs as setSoundCheckTargetLufsBackend,
} from "../../infrastructure/ipc/tauri";
import { getPlatform } from "../../shared/utils/platform";

export const EQ_BAND_COUNT = 10;
export const PEQ_BAND_COUNT = 10;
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

export type AutoEqConfig = "standard" | "precise";
export type AutoEqSmooth = "ie" | "oe" | "none";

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

interface SettingsState {
  closeToTray: boolean;
  setCloseToTray: (value: boolean) => void;
  miniPlayerAlwaysOnTop: boolean;
  setMiniPlayerAlwaysOnTop: (value: boolean) => void;
  gpuAcceleration: boolean;
  setGpuAccelerationLocal: (value: boolean) => void;
  setGpuAcceleration: (value: boolean) => void;
  exponentialVolume: boolean;
  setExponentialVolume: (value: boolean) => void;
  soundCheckEnabled: boolean;
  setSoundCheckEnabled: (value: boolean) => void;
  soundCheckTargetLufs: number;
  setSoundCheckTargetLufs: (value: number) => void;
  discordRpcEnabled: boolean;
  setDiscordRpcEnabled: (value: boolean) => void;
  discordRpcQualityEnabled: boolean;
  setDiscordRpcQualityEnabled: (value: boolean) => void;
  showTitlebarEq: boolean;
  setShowTitlebarEq: (value: boolean) => void;
  showTitlebarName: boolean;
  setShowTitlebarName: (value: boolean) => void;
  reduceVisualEffects: boolean;
  setReduceVisualEffects: (value: boolean) => void;
  rendererSuspensionEnabled: boolean;
  setRendererSuspensionEnabled: (value: boolean) => void;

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
  setPeqBand: (index: number, patch: Partial<PeqBand>) => void;
  setPeqBands: (bands: PeqBand[]) => void;
  addPeqBand: () => void;
  removePeqBand: (index: number) => void;
  sortPeqBands: () => void;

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
  setAutoEqFilterCount: (value: number) => void;
}

export const useSettingsStore = create<SettingsState>()(
  persist(
    (set) => ({
      closeToTray: true,
      setCloseToTray: (value) => {
        set({ closeToTray: value });
        setBackgroundAppEnabled(value).catch((err) =>
          console.error("Failed to set background app mode on backend:", err),
        );
      },
      miniPlayerAlwaysOnTop: true,
      setMiniPlayerAlwaysOnTop: (value) =>
        set({ miniPlayerAlwaysOnTop: value }),
      gpuAcceleration: DEFAULT_GPU_ACCELERATION,
      setGpuAccelerationLocal: (value) => set({ gpuAcceleration: value }),
      setGpuAcceleration: (value) => {
        set({ gpuAcceleration: value });
        setGpuAccelerationBackend(value).catch((err) =>
          console.error("Failed to set GPU acceleration on backend:", err),
        );
      },
      exponentialVolume: false,
      setExponentialVolume: (value) => set({ exponentialVolume: value }),
      soundCheckEnabled: false,
      setSoundCheckEnabled: (value) => {
        set({ soundCheckEnabled: value });
        setSoundCheckEnabledBackend(value).catch((err) =>
          console.error("Failed to set Sound Check on backend:", err),
        );
        if (value) {
          analyzeMissingNormalization().catch((err) =>
            console.error("Failed to start Sound Check analysis:", err),
          );
        }
      },
      soundCheckTargetLufs: -16,
      setSoundCheckTargetLufs: (value) => {
        set({ soundCheckTargetLufs: value });
        setSoundCheckTargetLufsBackend(value).catch((err) =>
          console.error("Failed to set Sound Check target on backend:", err),
        );
      },
      discordRpcEnabled: false,
      setDiscordRpcEnabled: (value) => {
        set({ discordRpcEnabled: value });
        setDiscordRpcEnabled(value).catch((err) =>
          console.error("Failed to set Discord RPC enabled on backend:", err),
        );
      },
      discordRpcQualityEnabled: false,
      setDiscordRpcQualityEnabled: (value) => {
        set({ discordRpcQualityEnabled: value });
        setDiscordRpcQualityEnabled(value).catch((err) =>
          console.error("Failed to set Discord RPC quality on backend:", err),
        );
      },
      showTitlebarEq: true,
      setShowTitlebarEq: (value) => set({ showTitlebarEq: value }),
      showTitlebarName: true,
      setShowTitlebarName: (value) => set({ showTitlebarName: value }),
      reduceVisualEffects: false,
      setReduceVisualEffects: (value) => set({ reduceVisualEffects: value }),
      rendererSuspensionEnabled: DEFAULT_RENDERER_SUSPENSION,
      setRendererSuspensionEnabled: (value) => {
        set({ rendererSuspensionEnabled: value });
        setRendererSuspensionEnabled(value).catch((err) =>
          console.error("Failed to set background renderer suspension:", err),
        );
      },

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
      setPeqBand: (index, patch) =>
        set((s) => {
          const next = s.peqBands.slice();
          next[index] = { ...next[index], ...patch };
          return { peqBands: next };
        }),
      setPeqBands: (bands) =>
        set({ peqBands: [...bands].sort((a, b) => a.freq - b.freq) }),
      addPeqBand: () =>
        set((s) => ({
          peqBands: [
            ...s.peqBands,
            {
              enabled: true,
              filterType: 0 as const,
              freq: 1000,
              gain: 0,
              q: 1.0,
            },
          ].sort((a, b) => a.freq - b.freq),
        })),
      removePeqBand: (index) =>
        set((s) => ({
          peqBands: s.peqBands.filter((_, i) => i !== index),
        })),
      sortPeqBands: () =>
        set((s) => ({
          peqBands: [...s.peqBands].sort((a, b) => a.freq - b.freq),
        })),

      peqPresets: [],
      selectedPeqPresetName: "",
      setSelectedPeqPresetName: (name) => set({ selectedPeqPresetName: name }),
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
            typeof value === "function" ? value(s.selectedMeasurements) : value,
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
      setAutoEqFilterCount: (value) =>
        set({
          autoEqFilterCount: Math.max(1, Math.min(10, Math.round(value))),
        }),
    }),
    {
      name: "viby-settings",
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
