import { useCallback, useEffect, useRef, useState } from "react";
import {
  deleteHeadphoneMeasurement,
  deleteTargetCurve,
  getHeadphoneMeasurements,
  getTargetCurves,
  importHeadphoneMeasurement,
  importTargetCurve,
  pickEqFilterFile,
  runAutoEqBackend,
  setEq,
  setPeq,
  type TargetCurve,
} from "../../infrastructure/ipc/tauri";
import { useToastStore } from "../../shared/state/toastStore";
import { notifyActionFailure } from "../../shared/utils/actionFeedback";
import {
  EQ_BAND_COUNT,
  type EqPreset,
  isHeadphoneMatchActive,
  type PeqBand,
  useSettingsStore,
  validatePeqSettings,
} from "../settings/settingsStore";
import { parseAutoEqFilters } from "./autoeq";
import { normalizeEqCurveAt1k } from "./curveMath";
import { round2 } from "./EqNumericField";

export type MatchOutcome = "matched" | "stale" | "failed";

type CurveListMutation = {
  seq: number;
  curve?: TargetCurve;
};

function mergeCurveListMutations(
  list: TargetCurve[],
  mutations: Map<string, CurveListMutation>,
  sinceSeq: number,
): TargetCurve[] {
  let merged = list;
  for (const [name, mutation] of mutations) {
    if (mutation.seq <= sinceSeq) continue;
    merged = mutation.curve
      ? [...merged.filter((c) => c.name !== name), mutation.curve]
      : merged.filter((c) => c.name !== name);
  }
  merged.sort((a, b) => a.name.localeCompare(b.name));
  return merged;
}

const toBackendBands = (bands: PeqBand[]) =>
  bands.map((b) => ({
    enabled: b.enabled,
    filter_type: b.filterType,
    freq: b.freq,
    gain: b.gain,
    q: b.q,
  }));

export type EqualizerEngine = ReturnType<typeof useEqualizerEngine>;

export function useEqualizerEngine() {
  const {
    eqEnabled,
    setEqEnabled,
    eqMode,
    setEqMode,
    eqPreamp,
    setEqPreamp,
    eqGains,
    setEqGains,
    eqPresets,
    addEqPreset,
    removeEqPreset,
    peqBands,
    setPeqBand,
    setPeqBands,
    addPeqBand,
    removePeqBand,
    sortPeqBands,
    selectedMeasurements,
    setSelectedMeasurements,
    selectedTargets,
    setSelectedTargets,
    autoEqConfig,
    setAutoEqConfig,
    autoEqSmooth,
    setAutoEqSmooth,
    autoEqSteps,
    setAutoEqSteps,
    autoEqFilterCount,
    setAutoEqFilterCount,
    headphoneMatch,
  } = useSettingsStore();

  const [saving, setSaving] = useState(false);
  const [autoEqRunning, setAutoEqRunning] = useState(false);
  const [matchError, setMatchError] = useState<string | null>(null);
  // The run in progress. `isCurrent` turns false once anything it depends on
  // changes, so its result is dropped instead of overwriting newer settings.
  const pendingMatchRef = useRef<{ isCurrent: () => boolean } | null>(null);
  // "before" plays the same preamp without any filters, so the comparison
  // isn't just a loudness change. It is never saved.
  const [listening, setListening] = useState<"before" | "after">("after");
  const listeningRef = useRef(listening);
  const markListening = useCallback((value: "before" | "after") => {
    listeningRef.current = value;
    setListening(value);
  }, []);
  const [draftName, setDraftName] = useState("");
  const [targets, setTargets] = useState<TargetCurve[]>([]);
  const [measurements, setMeasurements] = useState<TargetCurve[]>([]);
  const [targetCurveLoadError, setTargetCurveLoadError] = useState<
    string | null
  >(null);
  const [measurementCurveLoadError, setMeasurementCurveLoadError] = useState<
    string | null
  >(null);
  const curveLoadError = targetCurveLoadError ?? measurementCurveLoadError;

  // A9: per-list load revisions supersede other loads only. Imports and
  // deletes used to bump the revision too, discarding an in-flight load
  // wholesale (its items vanished until a manual reload). They now record
  // a sequenced mutation instead: a load merges mutations sequenced after
  // it started (upserts applied, deletions dropped so a deleted item
  // cannot resurrect) and then clears the log, since any later load
  // re-reads disk after those mutations completed.
  const targetListRevisionRef = useRef(0);
  const measurementListRevisionRef = useRef(0);
  const targetMutationSeqRef = useRef(0);
  const measurementMutationSeqRef = useRef(0);
  const targetMutationsRef = useRef(new Map<string, CurveListMutation>());
  const measurementMutationsRef = useRef(new Map<string, CurveListMutation>());

  const loadTargetCurves = useCallback(async () => {
    const revision = ++targetListRevisionRef.current;
    const mutationSeqAtStart = targetMutationSeqRef.current;
    try {
      const res = await getTargetCurves();
      if (revision !== targetListRevisionRef.current) return;
      const normalized = res.map((c) => ({
        name: c.name,
        points: normalizeEqCurveAt1k(c.points),
      }));
      setTargets(
        mergeCurveListMutations(
          normalized,
          targetMutationsRef.current,
          mutationSeqAtStart,
        ),
      );
      targetMutationsRef.current.clear();
      setTargetCurveLoadError(null);
    } catch (err) {
      if (revision !== targetListRevisionRef.current) return;
      console.error("Failed to load target curves:", err);
      setTargetCurveLoadError("Couldn't load target curves.");
      notifyActionFailure(err, "Couldn't load target curves.");
    }
  }, []);

  const loadHeadphoneMeasurements = useCallback(async () => {
    const revision = ++measurementListRevisionRef.current;
    const mutationSeqAtStart = measurementMutationSeqRef.current;
    try {
      const res = await getHeadphoneMeasurements();
      if (revision !== measurementListRevisionRef.current) return;
      const normalized = res.map((c) => ({
        name: c.name,
        points: normalizeEqCurveAt1k(c.points),
      }));
      setMeasurements(
        mergeCurveListMutations(
          normalized,
          measurementMutationsRef.current,
          mutationSeqAtStart,
        ),
      );
      measurementMutationsRef.current.clear();
      setMeasurementCurveLoadError(null);
    } catch (err) {
      if (revision !== measurementListRevisionRef.current) return;
      console.error("Failed to load headphone measurements:", err);
      setMeasurementCurveLoadError("Couldn't load headphone measurements.");
      notifyActionFailure(err, "Couldn't load headphone measurements.");
    }
  }, []);

  const reloadCurves = useCallback(async () => {
    await Promise.all([loadTargetCurves(), loadHeadphoneMeasurements()]);
  }, [loadTargetCurves, loadHeadphoneMeasurements]);

  useEffect(() => {
    void reloadCurves();
  }, [reloadCurves]);

  // A match uses one headphone and one target, so choosing replaces.
  const selectTarget = (name: string | null) =>
    setSelectedTargets(name ? [name] : []);
  const selectMeasurement = (name: string | null) =>
    setSelectedMeasurements(name ? [name] : []);

  const addMeasurement = (newCurve: TargetCurve) => {
    const curve: TargetCurve = {
      name: newCurve.name,
      points: normalizeEqCurveAt1k(newCurve.points),
    };
    measurementMutationsRef.current.set(curve.name, {
      seq: ++measurementMutationSeqRef.current,
      curve,
    });
    setMeasurements((prev) => {
      const next = [...prev.filter((t) => t.name !== curve.name), curve];
      next.sort((a, b) => a.name.localeCompare(b.name));
      return next;
    });
    setSelectedMeasurements([curve.name]);
  };

  const handleImportMeasurement = async (): Promise<boolean> => {
    try {
      const newCurve = await importHeadphoneMeasurement();
      if (!newCurve) return false;
      addMeasurement(newCurve);
      return true;
    } catch (err) {
      console.error(err);
      notifyActionFailure(err, "Failed to import curve");
      return false;
    }
  };

  const handleDeleteMeasurement = async (name: string) => {
    try {
      await deleteHeadphoneMeasurement(name);
      measurementMutationsRef.current.set(name, {
        seq: ++measurementMutationSeqRef.current,
      });
      setMeasurements((prev) => prev.filter((t) => t.name !== name));
      setSelectedMeasurements((prev) => prev.filter((t) => t !== name));
      useToastStore
        .getState()
        .addToast(`Deleted headphone measurement: ${name}`, "success");
    } catch (err) {
      console.error(err);
      notifyActionFailure(err, "Failed to delete curve");
    }
  };

  const handleImportTarget = async (): Promise<boolean> => {
    try {
      const newCurve = await importTargetCurve();
      if (!newCurve) return false;

      const points = normalizeEqCurveAt1k(newCurve.points);

      const curveWithPoints: TargetCurve = {
        name: newCurve.name,
        points,
      };

      targetMutationsRef.current.set(curveWithPoints.name, {
        seq: ++targetMutationSeqRef.current,
        curve: curveWithPoints,
      });

      setTargets((prev) => {
        const next = [
          ...prev.filter((t) => t.name !== curveWithPoints.name),
          curveWithPoints,
        ];
        next.sort((a, b) => a.name.localeCompare(b.name));
        return next;
      });

      setSelectedTargets([curveWithPoints.name]);
      return true;
    } catch (err) {
      console.error(err);
      notifyActionFailure(err, "Failed to import target curve");
      return false;
    }
  };

  const handleDeleteTarget = async (name: string) => {
    try {
      await deleteTargetCurve(name);
      targetMutationsRef.current.set(name, {
        seq: ++targetMutationSeqRef.current,
      });
      setTargets((prev) => prev.filter((t) => t.name !== name));
      setSelectedTargets((prev) => prev.filter((t) => t !== name));
      useToastStore
        .getState()
        .addToast(`Deleted target curve: ${name}`, "success");
    } catch (err) {
      console.error(err);
      notifyActionFailure(err, "Failed to delete target curve");
    }
  };

  // Older settings and presets can hold several names. The most recently
  // chosen one that still exists wins.
  const lastSelected = (names: string[], curves: TargetCurve[]) =>
    names
      .map((name) => curves.find((curve) => curve.name === name))
      .filter((curve) => curve !== undefined)
      .pop();
  const selectedTargetCurve = lastSelected(selectedTargets, targets);
  const selectedMeasurementCurve = lastSelected(
    selectedMeasurements,
    measurements,
  );
  // A10: the curves above are the validated selection. Names with no loaded curve — e.g.
  // a preset referencing a since-deleted file — are missing, not silently
  // dropped: AutoEQ surfaces them and proceeds with the validated curves.
  const missingMeasurementNames = selectedMeasurements.filter(
    (name) => !measurements.some((m) => m.name === name),
  );
  const missingTargetNames = selectedTargets.filter(
    (name) => !targets.some((t) => t.name === name),
  );
  const canAutoEq = Boolean(selectedTargetCurve && selectedMeasurementCurve);

  const cancelPendingMatch = () => {
    pendingMatchRef.current = null;
    setAutoEqRunning(false);
  };

  // Runs after every render: free the button as soon as the run is outdated.
  useEffect(() => {
    if (pendingMatchRef.current && !pendingMatchRef.current.isCurrent()) {
      cancelPendingMatch();
    }
  });

  useEffect(() => {
    return () => {
      pendingMatchRef.current = null;
    };
  }, []);

  /**
   * Fit the filters for one headphone and one target, and select both. The
   * curves are arguments because a selection made in the same event is not in
   * this render's state yet.
   */
  const matchHeadphones = async (
    measurementCurve = selectedMeasurementCurve,
    targetCurve = selectedTargetCurve,
  ): Promise<MatchOutcome> => {
    if (!targetCurve || !measurementCurve) return "failed";
    if (pendingMatchRef.current) return "stale";

    const missingNames = [
      ...missingMeasurementNames,
      ...missingTargetNames,
    ].filter(
      (name) => name !== measurementCurve.name && name !== targetCurve.name,
    );
    if (missingNames.length > 0) {
      notifyActionFailure(
        new Error(
          `Selected curve(s) not found: ${missingNames.join(", ")}. AutoEQ will use the remaining selected curve(s).`,
        ),
        "AutoEQ selection is incomplete.",
      );
    }

    setSelectedMeasurements([measurementCurve.name]);
    setSelectedTargets([targetCurve.name]);
    const request = useSettingsStore.getState();
    const pending = {
      isCurrent: () => {
        const now = useSettingsStore.getState();
        return (
          pendingMatchRef.current === pending &&
          now.selectedMeasurements === request.selectedMeasurements &&
          now.selectedTargets === request.selectedTargets &&
          now.autoEqConfig === request.autoEqConfig &&
          now.autoEqSmooth === request.autoEqSmooth &&
          now.autoEqSteps === request.autoEqSteps &&
          now.autoEqFilterCount === request.autoEqFilterCount &&
          now.eqMode === request.eqMode &&
          now.peqBands === request.peqBands &&
          now.eqPreamp === request.eqPreamp
        );
      },
    };
    pendingMatchRef.current = pending;
    setAutoEqRunning(true);
    setMatchError(null);

    try {
      const result = await runAutoEqBackend(
        measurementCurve,
        targetCurve,
        Array.from({ length: request.autoEqFilterCount }, () => ({
          enabled: true,
          filterType: 0 as const,
          freq: 1000,
          gain: 0,
          q: 1,
        })),
        {
          config: request.autoEqConfig,
          smooth: request.autoEqSmooth,
          steps: request.autoEqSteps,
        },
      );
      if (!pending.isCurrent()) return "stale";

      // Trying another sound keeps the first snapshot, so Undo always goes
      // back to what was playing before any match.
      const previous =
        request.headphoneMatch && isHeadphoneMatchActive(request)
          ? request.headphoneMatch.previous
          : {
              eqMode: request.eqMode,
              eqPreamp: request.eqPreamp,
              peqBands: request.peqBands,
            };
      // The filters and the preamp that stops them clipping stay together.
      const bands = setPeqBands(result.bands);
      useSettingsStore.setState({
        eqMode: "parametric",
        eqPreamp: result.preamp,
        headphoneMatch: {
          measurement: measurementCurve.name,
          target: targetCurve.name,
          preamp: result.preamp,
          bands,
          previous,
        },
      });
      // From here on the store holds the result, so the run is settled.
      cancelPendingMatch();
      try {
        await pushPeq({
          bands,
          preamp: result.preamp,
          enabled: useSettingsStore.getState().eqEnabled,
        });
      } catch {
        // A8: roll back to the settings the backend still plays, unless
        // something newer replaced this result. pushPeq already reported it.
        const current = useSettingsStore.getState();
        if (current.peqBands === bands && current.eqPreamp === result.preamp) {
          useSettingsStore.setState({
            eqMode: request.eqMode,
            peqBands: request.peqBands,
            eqPreamp: request.eqPreamp,
            headphoneMatch: request.headphoneMatch,
          });
        }
        setMatchError("Viby couldn't apply the result. Try again.");
        return "failed";
      }
      return "matched";
    } catch (err) {
      if (!pending.isCurrent()) return "stale";
      console.error(err);
      setMatchError("The match didn't work. Try again, or pick another sound.");
      return "failed";
    } finally {
      if (pendingMatchRef.current === pending) cancelPendingMatch();
    }
  };

  /** Go back to the equalizer that was playing before the match. */
  const undoMatch = () => {
    const match = useSettingsStore.getState().headphoneMatch;
    if (!match) return;
    const { eqMode: mode, eqPreamp: preamp, peqBands: bands } = match.previous;
    useSettingsStore.setState({
      eqMode: mode,
      eqPreamp: preamp,
      peqBands: bands,
      headphoneMatch: null,
    });
    if (mode === "parametric") void pushPeq({ preamp, bands });
    else void pushGeq({ preamp });
  };

  const listenTo = (value: "before" | "after") => {
    if (value === listeningRef.current) return;
    if (value === "after") {
      void pushPeq();
      return;
    }
    if (!eqEnabled || eqMode !== "parametric") return;
    markListening("before");
    setPeq(
      true,
      eqPreamp,
      toBackendBands(peqBands.map((band) => ({ ...band, enabled: false }))),
    ).catch((err) => {
      markListening("after");
      notifyActionFailure(err, "Couldn't play the original sound.");
    });
  };

  // Leaving the equalizer while "Before" plays must bring the filters back.
  useEffect(() => {
    return () => {
      if (listeningRef.current !== "before") return;
      const state = useSettingsStore.getState();
      setPeq(
        state.eqEnabled,
        state.eqPreamp,
        toBackendBands(state.peqBands),
      ).catch((err) => notifyActionFailure(err, "Couldn't apply EQ settings."));
    };
  }, []);

  const handleImportEq = async () => {
    try {
      const selected = await pickEqFilterFile();
      if (!selected) return;
      const parsed = parseAutoEqFilters(selected.content);

      const unsupported = [...new Set(parsed.unsupportedTypes)].join(", ");
      if (parsed.bands.length === 0) {
        if (unsupported) {
          throw new Error(
            `Viby can't play these filter types: ${unsupported}.`,
          );
        }
        throw new Error("No valid filters found in the file.");
      }

      // A8: validate the full imported set before mutating the store, so
      // a rejected import cannot persist invalid bands across a restart.
      const validationError = validatePeqSettings(parsed.preamp, parsed.bands);
      if (validationError) {
        throw new Error(validationError);
      }

      const confirmed = useSettingsStore.getState();
      const confirmedBands = confirmed.peqBands;
      const confirmedPreamp = confirmed.eqPreamp;
      const confirmedMode = confirmed.eqMode;
      const bands = setPeqBands(parsed.bands);
      setEqPreamp(parsed.preamp);
      try {
        await pushPeq({
          bands,
          preamp: parsed.preamp,
          enabled: useSettingsStore.getState().eqEnabled,
        });
      } catch {
        // Roll back to the confirmed settings if the store still holds
        // this import's values. pushPeq already reported the failure;
        // don't claim success.
        const current = useSettingsStore.getState();
        if (current.peqBands === bands && current.eqPreamp === parsed.preamp) {
          useSettingsStore.setState({
            peqBands: confirmedBands,
            eqPreamp: confirmedPreamp,
            eqMode: confirmedMode,
          });
        }
        return;
      }

      const skipped = parsed.unsupportedTypes.length;
      if (skipped > 0) {
        notifyActionFailure(
          new Error(
            `Imported ${parsed.bands.length} from ${selected.name}, but left out ${skipped} that Viby can't play: ${unsupported}. The result won't match the file.`,
          ),
          "Some EQ filters weren't imported.",
        );
        return;
      }
      useToastStore
        .getState()
        .addToast(
          `Imported ${parsed.bands.length} filters from ${selected.name}!`,
          "success",
        );
    } catch (err) {
      console.error(err);
      notifyActionFailure(err, "Failed to import EQ filters");
    }
  };

  const pushGeq = useCallback(
    (o?: Partial<{ enabled: boolean; preamp: number; gains: number[] }>) => {
      markListening("after");
      const result = Promise.resolve(
        setEq(
          o?.enabled ?? eqEnabled,
          o?.preamp ?? eqPreamp,
          o?.gains ?? eqGains,
        ),
      );
      // Fire-and-forget callers (drag/slider) rely on this catch; discrete
      // callers awaiting the returned promise still see the rejection.
      result.catch((err) =>
        notifyActionFailure(err, "Couldn't apply EQ settings."),
      );
      return result;
    },
    [eqEnabled, eqPreamp, eqGains, markListening],
  );

  const pushPeq = useCallback(
    (o?: Partial<{ enabled: boolean; preamp: number; bands: PeqBand[] }>) => {
      markListening("after");
      // The backend plays whichever equalizer was sent last, so editing the
      // filters while the graphic one plays switches the mode with it.
      if (useSettingsStore.getState().eqMode !== "parametric") {
        setEqMode("parametric");
      }
      const result = Promise.resolve(
        setPeq(
          o?.enabled ?? eqEnabled,
          o?.preamp ?? eqPreamp,
          toBackendBands(o?.bands ?? peqBands),
        ),
      );
      result.catch((err) =>
        notifyActionFailure(err, "Couldn't apply EQ settings."),
      );
      return result;
    },
    [eqEnabled, eqPreamp, peqBands, markListening, setEqMode],
  );

  const handleModeChange = (mode: "graphic" | "parametric") => {
    setEqMode(mode);
    if (mode === "parametric") {
      pushPeq({ enabled: eqEnabled });
    } else {
      pushGeq({ enabled: eqEnabled });
    }
  };

  const handleEnabled = (v: boolean) => {
    setEqEnabled(v);
    if (eqMode === "parametric") pushPeq({ enabled: v });
    else pushGeq({ enabled: v });
  };

  const handlePreamp = (v: number, mode = eqMode) => {
    const r = round2(v);
    setEqPreamp(r);
    if (mode === "parametric") pushPeq({ preamp: r });
    else pushGeq({ preamp: r });
  };

  const handleBand = (index: number, value: number) => {
    const next = eqGains.slice();
    next[index] = round2(value);
    setEqGains(next);
    pushGeq({ gains: next });
  };

  const handlePeqBand = (index: number, patch: Partial<PeqBand>) => {
    const next = setPeqBand(index, patch);
    pushPeq({ bands: next });
  };

  const handlePeqSort = () => {
    const next = sortPeqBands();
    pushPeq({ bands: next });
  };

  const handlePeqAdd = () => {
    const next = addPeqBand();
    pushPeq({ bands: next });
  };

  const handlePeqRemove = (index: number) => {
    const next = removePeqBand(index);
    pushPeq({ bands: next });
  };

  const resetFlat = (mode = eqMode) => {
    if (mode === "parametric") {
      const next = setPeqBands(peqBands.map((b) => ({ ...b, gain: 0 })));
      setEqPreamp(0);
      pushPeq({ preamp: 0, bands: next });
    } else {
      const gains = Array(EQ_BAND_COUNT).fill(0);
      setEqGains(gains);
      setEqPreamp(0);
      pushGeq({ gains, preamp: 0 });
    }
  };

  const applyUserPreset = (p: EqPreset) => {
    setEqPreamp(p.preamp);
    setEqGains(p.gains.slice());
    setEqMode("graphic");
    pushGeq({ preamp: p.preamp, gains: p.gains });
  };

  const isActiveUserPreset = (p: EqPreset) =>
    eqMode === "graphic" &&
    Math.abs(p.preamp - eqPreamp) < 0.05 &&
    p.gains.every((g, i) => Math.abs((eqGains[i] ?? 0) - g) < 0.05);

  const startSave = () => {
    setDraftName("");
    setSaving(true);
  };
  const cancelSave = () => {
    setSaving(false);
    setDraftName("");
  };
  const confirmSave = () => {
    const name = draftName.trim();
    if (!name) return;
    addEqPreset({ name, preamp: eqPreamp, gains: eqGains.slice() });
    setSaving(false);
    setDraftName("");
  };

  const isMatched = isHeadphoneMatchActive({
    eqMode,
    eqPreamp,
    peqBands,
    headphoneMatch,
  });

  return {
    eqEnabled,
    eqMode,
    eqPreamp,
    eqGains,
    eqPresets,
    removeEqPreset,
    peqBands,
    autoEqConfig,
    setAutoEqConfig,
    autoEqSmooth,
    setAutoEqSmooth,
    autoEqSteps,
    setAutoEqSteps,
    autoEqFilterCount,
    setAutoEqFilterCount,
    targets,
    measurements,
    loadHeadphoneMeasurements,
    loadTargetCurves,
    curveLoadError,
    reloadCurves,
    selectedTargetCurve,
    selectedMeasurementCurve,
    missingMeasurementNames,
    missingTargetNames,
    canAutoEq,
    autoEqRunning,
    selectTarget,
    selectMeasurement,
    addMeasurement,
    handleImportMeasurement,
    handleDeleteMeasurement,
    handleImportTarget,
    handleDeleteTarget,
    matchHeadphones,
    undoMatch,
    matchError,
    headphoneMatch,
    isMatched,
    listening,
    listenTo,
    handleImportEq,
    handleModeChange,
    handleEnabled,
    handlePreamp,
    handleBand,
    handlePeqBand,
    handlePeqSort,
    handlePeqAdd,
    handlePeqRemove,
    resetFlat,
    applyUserPreset,
    isActiveUserPreset,
    saving,
    draftName,
    setDraftName,
    startSave,
    cancelSave,
    confirmSave,
  };
}
