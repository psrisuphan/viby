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
  type PeqBand,
  useSettingsStore,
  validatePeqSettings,
} from "../settings/settingsStore";
import { parseAutoEqFilters } from "./autoeq";
import { normalizeEqCurveAt1k } from "./curveMath";
import { round2 } from "./EqNumericField";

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
  } = useSettingsStore();

  const [saving, setSaving] = useState(false);
  const [autoEqRunning, setAutoEqRunning] = useState(false);
  const autoEqRequestIdRef = useRef(0);
  const autoEqPendingRef = useRef(false);
  const autoEqPendingKeyRef = useRef<string | null>(null);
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

  const toggleTarget = (name: string) => {
    setSelectedTargets((prev) =>
      prev.includes(name) ? prev.filter((t) => t !== name) : [...prev, name],
    );
  };

  const toggleMeasurement = (name: string) => {
    setSelectedMeasurements((prev) =>
      prev.includes(name) ? prev.filter((t) => t !== name) : [...prev, name],
    );
  };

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
    setSelectedMeasurements((prev) => [
      ...prev.filter((name) => name !== curve.name),
      curve.name,
    ]);
  };

  const handleImportMeasurement = async () => {
    try {
      const newCurve = await importHeadphoneMeasurement();
      if (!newCurve) return;
      addMeasurement(newCurve);
      useToastStore
        .getState()
        .addToast(
          `Imported headphone measurement: ${newCurve.name}`,
          "success",
        );
    } catch (err) {
      console.error(err);
      notifyActionFailure(err, "Failed to import curve");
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

  const handleImportTarget = async () => {
    try {
      const newCurve = await importTargetCurve();
      if (!newCurve) return;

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

      setSelectedTargets((prev) => [
        ...prev.filter((name) => name !== curveWithPoints.name),
        curveWithPoints.name,
      ]);
      useToastStore
        .getState()
        .addToast(`Imported target curve: ${newCurve.name}`, "success");
    } catch (err) {
      console.error(err);
      notifyActionFailure(err, "Failed to import target curve");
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

  const selectedTargetCurves = targets.filter((t) =>
    selectedTargets.includes(t.name),
  );
  const selectedMeasurementCurves = measurements.filter((m) =>
    selectedMeasurements.includes(m.name),
  );
  const selectedTargetCurve =
    selectedTargetCurves.length === 1 ? selectedTargetCurves[0] : undefined;
  const selectedMeasurementCurve =
    selectedMeasurementCurves.length === 1
      ? selectedMeasurementCurves[0]
      : undefined;
  // A10: selected*Curves above are the validated selection (selected names
  // intersected with the loaded curves). Names with no loaded curve — e.g.
  // a preset referencing a since-deleted file — are missing, not silently
  // dropped: AutoEQ surfaces them and proceeds with the validated curves.
  const missingMeasurementNames = selectedMeasurements.filter(
    (name) => !measurements.some((m) => m.name === name),
  );
  const missingTargetNames = selectedTargets.filter(
    (name) => !targets.some((t) => t.name === name),
  );
  const canAutoEq = Boolean(selectedTargetCurve && selectedMeasurementCurve);
  const autoEqInputKey = [
    selectedMeasurementCurve?.name ?? "",
    selectedTargetCurve?.name ?? "",
    autoEqConfig,
    autoEqSmooth,
    autoEqSteps,
    autoEqFilterCount,
    peqBands
      .map(
        (band) =>
          `${band.enabled}:${band.filterType}:${band.freq}:${band.gain}:${band.q}`,
      )
      .join(","),
    eqPreamp,
  ].join("\u0000");

  useEffect(() => {
    if (autoEqPendingKeyRef.current === autoEqInputKey) return;
    autoEqPendingKeyRef.current = null;
    autoEqRequestIdRef.current += 1;
    if (autoEqPendingRef.current) {
      autoEqPendingRef.current = false;
      setAutoEqRunning(false);
    }
  }, [autoEqInputKey]);

  useEffect(() => {
    return () => {
      autoEqRequestIdRef.current += 1;
    };
  }, []);

  const handleAutoEq = async () => {
    if (!selectedTargetCurve || !selectedMeasurementCurve) return;
    if (autoEqPendingRef.current) return;

    autoEqPendingRef.current = true;
    autoEqPendingKeyRef.current = autoEqInputKey;
    const requestId = ++autoEqRequestIdRef.current;
    const measurementCurve = selectedMeasurementCurve;
    const targetCurve = selectedTargetCurve;
    const requestConfig = autoEqConfig;
    const requestSmooth = autoEqSmooth;
    const requestSteps = autoEqSteps;
    const requestFilterCount = autoEqFilterCount;
    const requestBands = peqBands;
    const requestPreamp = eqPreamp;
    // Validated selection used for this request (A10): the single loaded
    // measurement/target at call time. Stale extra names in the persisted
    // selection (deleted files) stay in the store but are not part of the
    // request, so they must not invalidate the result.
    const validatedMeasurementNames = [measurementCurve.name];
    const validatedTargetNames = [targetCurve.name];
    const missingNames = [...missingMeasurementNames, ...missingTargetNames];
    if (missingNames.length > 0) {
      notifyActionFailure(
        new Error(
          `Selected curve(s) not found: ${missingNames.join(", ")}. AutoEQ will use the remaining selected curve(s).`,
        ),
        "AutoEQ selection is incomplete.",
      );
    }
    const isCurrent = () => {
      if (requestId !== autoEqRequestIdRef.current) return false;
      const settings = useSettingsStore.getState();
      return (
        validatedMeasurementNames.every((name) =>
          settings.selectedMeasurements.includes(name),
        ) &&
        validatedTargetNames.every((name) =>
          settings.selectedTargets.includes(name),
        ) &&
        settings.autoEqConfig === requestConfig &&
        settings.autoEqSmooth === requestSmooth &&
        settings.autoEqSteps === requestSteps &&
        settings.autoEqFilterCount === requestFilterCount &&
        settings.peqBands === requestBands &&
        settings.eqPreamp === requestPreamp
      );
    };
    setAutoEqRunning(true);

    try {
      const result = await runAutoEqBackend(
        measurementCurve,
        targetCurve,
        Array.from({ length: requestFilterCount }, () => ({
          enabled: true,
          filterType: 0 as const,
          freq: 1000,
          gain: 0,
          q: 1,
        })),
        {
          config: requestConfig,
          smooth: requestSmooth,
          steps: requestSteps,
        },
      );

      if (!isCurrent()) return;

      // AutoEQ bands and their compensating preamp must stay together.
      // Graphic shares the preamp, so discard both if it is active now.
      const latest = useSettingsStore.getState();
      if (latest.eqMode !== "parametric") return;
      const bands = setPeqBands(result.bands);
      setEqPreamp(result.preamp);
      try {
        await pushPeq({
          bands,
          preamp: result.preamp,
          enabled: latest.eqEnabled,
        });
      } catch {
        // A8: roll back to the pre-run bands/preamp (the last confirmed
        // settings; isCurrent already verified nothing else changed them)
        // if the store still holds this run's values. pushPeq already
        // reported the apply failure; don't claim success.
        const current = useSettingsStore.getState();
        if (current.peqBands === bands && current.eqPreamp === result.preamp) {
          useSettingsStore.setState({
            peqBands: requestBands,
            eqPreamp: requestPreamp,
          });
        }
        return;
      }

      useToastStore
        .getState()
        .addToast(
          `AutoEQ: Matched ${measurementCurve.name} to ${targetCurve.name}!`,
          "success",
        );
    } catch (err) {
      if (!isCurrent()) return;
      console.error(err);
      notifyActionFailure(err, "AutoEQ optimization failed.");
    } finally {
      if (requestId === autoEqRequestIdRef.current) {
        autoEqPendingRef.current = false;
        autoEqPendingKeyRef.current = null;
        setAutoEqRunning(false);
      }
    }
  };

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
    [eqEnabled, eqPreamp, eqGains],
  );

  const pushPeq = useCallback(
    (o?: Partial<{ enabled: boolean; preamp: number; bands: PeqBand[] }>) => {
      const bands = o?.bands ?? peqBands;
      const result = Promise.resolve(
        setPeq(
          o?.enabled ?? eqEnabled,
          o?.preamp ?? eqPreamp,
          bands.map((b) => ({
            enabled: b.enabled,
            filter_type: b.filterType,
            freq: b.freq,
            gain: b.gain,
            q: b.q,
          })),
        ),
      );
      result.catch((err) =>
        notifyActionFailure(err, "Couldn't apply EQ settings."),
      );
      return result;
    },
    [eqEnabled, eqPreamp, peqBands],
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

  const handlePreamp = (v: number) => {
    const r = round2(v);
    setEqPreamp(r);
    if (eqMode === "parametric") pushPeq({ preamp: r });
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

  const resetFlat = () => {
    if (eqMode === "parametric") {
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

  const isFlat =
    eqMode === "parametric"
      ? eqPreamp === 0 && peqBands.every((b) => b.gain === 0)
      : eqPreamp === 0 && eqGains.every((g) => g === 0);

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

  const disabled = !eqEnabled;
  const isPeq = eqMode === "parametric";
  const geqDisabled = !eqEnabled || isPeq;

  return {
    eqEnabled,
    eqMode,
    eqPreamp,
    eqGains,
    eqPresets,
    removeEqPreset,
    peqBands,
    selectedMeasurements,
    selectedTargets,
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
    selectedTargetCurves,
    selectedMeasurementCurves,
    missingMeasurementNames,
    missingTargetNames,
    canAutoEq,
    autoEqRunning,
    toggleTarget,
    toggleMeasurement,
    addMeasurement,
    handleImportMeasurement,
    handleDeleteMeasurement,
    handleImportTarget,
    handleDeleteTarget,
    handleAutoEq,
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
    isFlat,
    applyUserPreset,
    isActiveUserPreset,
    saving,
    draftName,
    setDraftName,
    startSave,
    cancelSave,
    confirmSave,
    disabled,
    isPeq,
    geqDisabled,
  };
}
