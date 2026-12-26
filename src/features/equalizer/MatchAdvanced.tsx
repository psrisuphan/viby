import { useState } from "react";
import type { TargetCurve } from "../../infrastructure/ipc/tauri";
import ConfirmDialog from "../../shared/components/ConfirmDialog";
import Dropdown from "../../shared/components/Dropdown";
import { PEQ_BAND_COUNT } from "../settings/settingsStore";
import { DragNumField } from "./EqNumericField";
import MatchGraph, { MatchLegend } from "./MatchGraph";
import { getMatchCurves } from "./matchCurves";
import OnlineDbModal from "./OnlineDbModal";
import PeqBandRow from "./PeqBandRow";
import PeqPresetControls from "./PeqPresetControls";
import PreampControl from "./PreampControl";
import { getSoundKind } from "./soundStyles";
import { isImportedTargetCurve } from "./targetCurves";
import { useEqResponse } from "./useEqResponse";
import type { EqualizerEngine } from "./useEqualizerEngine";

const DETAIL_OPTIONS = [
  { value: "standard", label: "Standard" },
  { value: "precise", label: "Precise" },
];
const SMOOTHING_OPTIONS = [
  { value: "none", label: "Off" },
  { value: "ie", label: "In-ear" },
  { value: "oe", label: "Over-ear" },
];
const TARGET_GROUPS = [
  { kind: "ie", label: "In-ear" },
  { kind: "oe", label: "Over-ear" },
  { kind: "other", label: "Other" },
];

function getMatchHint(
  engine: EqualizerEngine,
  headphone?: TargetCurve,
  target?: TargetCurve,
) {
  if (engine.matchError) return engine.matchError;
  if (!headphone && !target) return "Choose a headphone and a target.";
  if (!headphone) return "Choose a headphone.";
  if (!target) return "Choose a target.";
  if (!engine.eqEnabled)
    return "The equalizer is off, so you won't hear changes yet.";
  return "Replaces the filters on the left.";
}

/** Every setting on one screen. */
export default function MatchAdvanced({ engine }: { engine: EqualizerEngine }) {
  const {
    peqBands,
    measurements,
    targets,
    selectedMeasurementCurve: headphone,
    selectedTargetCurve: target,
    autoEqConfig,
    autoEqRunning,
  } = engine;
  const [showDifference, setShowDifference] = useState(true);
  const [isSearching, setIsSearching] = useState(false);
  const [pendingDelete, setPendingDelete] = useState<{
    kind: "measurement" | "target";
    name: string;
  } | null>(null);
  const { responseDb, error } = useEqResponse({
    mode: "parametric",
    bands: peqBands,
  });
  const curves = getMatchCurves(headphone, target, responseDb);
  const canCompare = !!headphone && !!target;
  const isPrecise = autoEqConfig === "precise";
  const isFull = peqBands.length >= PEQ_BAND_COUNT;

  const confirmDelete = () => {
    if (!pendingDelete) return;
    if (pendingDelete.kind === "measurement")
      void engine.handleDeleteMeasurement(pendingDelete.name);
    else void engine.handleDeleteTarget(pendingDelete.name);
    setPendingDelete(null);
  };

  return (
    <div className="hm-advanced">
      <div className="hm-bar">
        <PeqPresetControls />
        <span className="hm-push" />
        <button
          type="button"
          className="hm-quiet"
          onClick={engine.handleImportEq}
          title="Import filters from an EQ settings file (.txt)"
        >
          Import EQ
        </button>
        <button
          type="button"
          className="hm-quiet"
          onClick={() => engine.resetFlat("parametric")}
        >
          Reset gains
        </button>
      </div>

      <div className="hm-columns">
        <section className="hm-filters" aria-label="Filters">
          <PreampControl
            value={engine.eqPreamp}
            label="Parametric EQ preamp gain"
            onChange={(value) => engine.handlePreamp(value, "parametric")}
          />
          <div className="hm-band hm-band--head" aria-hidden="true">
            <span>On</span>
            <span>Type</span>
            <span>Hz</span>
            <span>dB</span>
            <span>Q</span>
          </div>
          <div className="hm-bands">
            {peqBands.map((band, i) => (
              <PeqBandRow
                // Rows have no identity of their own; sorting waits for the
                // end of an edit.
                // biome-ignore lint/suspicious/noArrayIndexKey: see above
                key={i}
                band={band}
                index={i}
                canRemove={peqBands.length > 1}
                onChange={(patch) => engine.handlePeqBand(i, patch)}
                onChangeEnd={engine.handlePeqSort}
                onRemove={() => engine.handlePeqRemove(i)}
              />
            ))}
            {isFull ? (
              <p className="hm-dim">
                {PEQ_BAND_COUNT} filters is the most Viby can use.
              </p>
            ) : (
              <button
                type="button"
                className="hm-link"
                onClick={engine.handlePeqAdd}
              >
                Add a filter
              </button>
            )}
          </div>
          {engine.eqMode === "graphic" && (
            <p className="hm-note" role="status">
              The graphic equalizer is in use now. Changing a filter here
              switches to these.
            </p>
          )}
        </section>

        <section className="hm-match" aria-label="Match">
          <div className="hm-graph-head">
            <MatchLegend curves={curves} />
            <fieldset className="hm-segments" aria-label="Graph">
              <button
                type="button"
                aria-pressed={showDifference && canCompare}
                disabled={!canCompare}
                onClick={() => setShowDifference(true)}
              >
                Difference
              </button>
              <button
                type="button"
                aria-pressed={!showDifference || !canCompare}
                onClick={() => setShowDifference(false)}
              >
                Full curves
              </button>
            </fieldset>
          </div>
          <MatchGraph
            curves={curves}
            difference={showDifference}
            emphasis={headphone ? undefined : "after"}
            error={error}
          />

          {engine.curveLoadError && (
            <p className="hm-alert" role="alert">
              {engine.curveLoadError}
              <button
                type="button"
                className="hm-quiet"
                onClick={() => void engine.reloadCurves()}
              >
                Retry
              </button>
            </p>
          )}

          <div className="hm-sources">
            <h3>Headphone</h3>
            <Dropdown
              ariaLabel="Headphone"
              value={headphone?.name ?? ""}
              options={measurements.map(({ name }) => ({
                value: name,
                label: name,
              }))}
              placeholder="Choose one"
              onChange={engine.selectMeasurement}
            />
            <span>
              <button
                type="button"
                className="hm-quiet"
                onClick={() => setIsSearching(true)}
                title="Search the headphone list"
              >
                Search
              </button>
              <button
                type="button"
                className="hm-quiet"
                onClick={() => void engine.handleImportMeasurement()}
                aria-label="Import a headphone measurement"
                title="Import a measurement file (.txt or .csv)"
              >
                Import
              </button>
              <button
                type="button"
                className="hm-quiet"
                disabled={!headphone}
                onClick={() =>
                  headphone &&
                  setPendingDelete({
                    kind: "measurement",
                    name: headphone.name,
                  })
                }
                aria-label="Delete this headphone measurement"
              >
                Delete
              </button>
            </span>
            <h3>Target</h3>
            <Dropdown
              ariaLabel="Target"
              value={target?.name ?? ""}
              options={TARGET_GROUPS.flatMap(({ kind, label }) =>
                targets
                  .filter(({ name }) => getSoundKind(name) === kind)
                  .map(({ name }) => ({
                    value: name,
                    label: name,
                    group: label,
                  })),
              )}
              placeholder="Choose one"
              onChange={engine.selectTarget}
            />
            <span>
              <button
                type="button"
                className="hm-quiet"
                onClick={() => void engine.handleImportTarget()}
                aria-label="Import a target"
                title="Import a target file (.txt)"
              >
                Import
              </button>
              <button
                type="button"
                className="hm-quiet"
                disabled={!target || !isImportedTargetCurve(target.name)}
                onClick={() =>
                  target &&
                  setPendingDelete({ kind: "target", name: target.name })
                }
                aria-label="Delete this target"
                title={
                  target && !isImportedTargetCurve(target.name)
                    ? "This target comes with Viby"
                    : undefined
                }
              >
                Delete
              </button>
            </span>
          </div>

          <div className="hm-settings">
            <div>
              <b>Filters</b>
              <DragNumField
                value={engine.autoEqFilterCount}
                min={1}
                max={PEQ_BAND_COUNT}
                ariaLabel="Number of filters"
                valueSuffix="filters"
                onCommit={(value) =>
                  engine.setAutoEqFilterCount(Math.round(value))
                }
                decimals={0}
              />
              <small>1 to 10. More gets closer.</small>
            </div>
            <div>
              <b>Detail</b>
              <Dropdown
                ariaLabel="Detail"
                value={autoEqConfig}
                options={DETAIL_OPTIONS}
                onChange={(value) =>
                  engine.setAutoEqConfig(value as typeof autoEqConfig)
                }
              />
              <small>Precise follows every small peak.</small>
            </div>
            <div>
              <b>Smoothing</b>
              <Dropdown
                ariaLabel="Smoothing"
                value={engine.autoEqSmooth}
                options={SMOOTHING_OPTIONS}
                disabled={isPrecise}
                onChange={(value) =>
                  engine.setAutoEqSmooth(value as typeof engine.autoEqSmooth)
                }
              />
              <small>
                {isPrecise
                  ? "Not used with Precise."
                  : "Evens out narrow treble peaks."}
              </small>
            </div>
            <div>
              <b>Steps</b>
              <DragNumField
                value={engine.autoEqSteps}
                min={1}
                max={10_000}
                ariaLabel="Steps"
                valueSuffix="steps"
                onCommit={(value) => engine.setAutoEqSteps(Math.round(value))}
                decimals={0}
              />
              <small>Up to 10,000. More takes longer.</small>
            </div>
          </div>

          <div className="hm-go">
            <p
              className={engine.matchError ? "hm-error" : "hm-dim"}
              role="status"
            >
              {getMatchHint(engine, headphone, target)}
            </p>
            <button
              type="button"
              className="hm-main"
              disabled={!engine.canAutoEq || autoEqRunning}
              onClick={() => void engine.matchHeadphones()}
            >
              {autoEqRunning ? "Matching…" : "Match"}
            </button>
          </div>
        </section>
      </div>

      <OnlineDbModal
        isOpen={isSearching}
        onClose={() => setIsSearching(false)}
        onMeasurementAdded={engine.addMeasurement}
      />
      {pendingDelete && (
        <ConfirmDialog
          title={
            pendingDelete.kind === "measurement"
              ? "Delete measurement?"
              : "Delete target curve?"
          }
          description={`Delete “${pendingDelete.name}” from disk? This cannot be undone.`}
          confirmLabel={
            pendingDelete.kind === "measurement"
              ? "Delete measurement"
              : "Delete curve"
          }
          onConfirm={confirmDelete}
          onCancel={() => setPendingDelete(null)}
        />
      )}
    </div>
  );
}
