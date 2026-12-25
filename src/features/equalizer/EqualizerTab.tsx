import {
  Bookmark,
  Check,
  FlaskConical,
  Plus,
  RotateCcw,
  Search,
  SlidersHorizontal,
  Wand2,
  X,
} from "lucide-react";
import { useRef, useState } from "react";
import ConfirmDialog from "../../shared/components/ConfirmDialog";
import CustomScrollbar from "../../shared/components/CustomScrollbar";
import Dropdown from "../../shared/components/Dropdown";
import EqGainSlider from "./EqGainSlider";
import EqGraph, { getTargetColor } from "./EqGraph";
import EqHorizontalGainSlider from "./EqHorizontalGainSlider";
import { DragNumField, NumField } from "./EqNumericField";
import { GAIN_MAX, GAIN_MIN } from "./eqConstants";
import OnlineDbModal from "./OnlineDbModal";
import PeqBandRow from "./PeqBandRow";
import { useEqualizerEngine } from "./useEqualizerEngine";

// Re-exported for the browser-test fixture that checks modifier-key ownership.
export { DragNumField } from "./EqNumericField";

import "./EqualizerTab.css";

const BAND_LABELS = [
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

const DB_MARKS = [12, 9, 6, 3, 0, -3, -6, -9, -12];

const AUTO_EQ_CONFIG_OPTIONS = [
  { value: "standard", label: "Standard" },
  { value: "precise", label: "Precise" },
];
const AUTO_EQ_SMOOTH_OPTIONS = [
  { value: "ie", label: "IE" },
  { value: "oe", label: "OE" },
  { value: "none", label: "None" },
];

interface EqualizerTabProps {
  isExpanded?: boolean;
  onToggleExpand?: () => void;
}

export default function EqualizerTab({
  isExpanded = false,
  onToggleExpand,
}: EqualizerTabProps) {
  const {
    eqEnabled,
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
    curveLoadError,
    reloadCurves,
    selectedTargetCurves,
    selectedMeasurementCurves,
    canAutoEq,
    autoEqRunning,
    toggleTarget,
    toggleMeasurement,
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
  } = useEqualizerEngine();

  const [isOnlineDbOpen, setIsOnlineDbOpen] = useState(false);
  const [pendingCurveDelete, setPendingCurveDelete] = useState<{
    kind: "measurement" | "target";
    name: string;
  } | null>(null);
  const peqBandListRef = useRef<HTMLDivElement>(null);
  const measurementsListRef = useRef<HTMLDivElement>(null);
  const targetSelectorRef = useRef<HTMLDivElement>(null);
  const autoEqBarRef = useRef<HTMLDivElement>(null);

  const confirmCurveDelete = () => {
    const pending = pendingCurveDelete;
    setPendingCurveDelete(null);
    if (!pending) return;
    if (pending.kind === "measurement")
      void handleDeleteMeasurement(pending.name);
    else void handleDeleteTarget(pending.name);
  };

  const showPeqWorkspace = isPeq && isExpanded;

  return (
    <div
      className={`settings-section-list${showPeqWorkspace ? " settings-section-list--peq" : ""}`}
    >
      {/* Master toggle — hidden in PEQ full-page mode */}
      {!showPeqWorkspace && (
        <div className="eq-header">
          <div className="eq-header-icon">
            <SlidersHorizontal size={18} />
          </div>
          <div className="eq-header-text">
            <div className="eq-header-title">Equalizer</div>
            <div className="eq-header-sub">
              Shape the sound with a 10-band equalizer.
            </div>
          </div>
          <label className="eq-switch">
            <input
              type="checkbox"
              checked={eqEnabled}
              onChange={(e) => handleEnabled(e.target.checked)}
            />
            <span className="eq-switch-track">
              <span className="eq-switch-thumb" />
            </span>
          </label>
        </div>
      )}

      {/* EQ Mode Toggle Row */}
      {!showPeqWorkspace && (
        <div className="eq-mode-row">
          <div className="eq-mode-selector">
            <button
              type="button"
              className={`eq-mode-btn${!isPeq ? " active" : ""}`}
              onClick={() => handleModeChange("graphic")}
              disabled={disabled}
            >
              Graphic EQ
            </button>
            <button
              type="button"
              className={`eq-mode-btn${isPeq ? " active" : ""}`}
              onClick={() => handleModeChange("parametric")}
              disabled={disabled}
            >
              Parametric EQ
            </button>
          </div>

          {isPeq && (
            <button
              type="button"
              className="eq-peq-config-btn"
              onClick={onToggleExpand}
              disabled={disabled}
              title="Configure Parametric EQ filters and view response graph"
            >
              <FlaskConical size={14} />
              <span>Configure PEQ</span>
            </button>
          )}
        </div>
      )}

      {showPeqWorkspace ? (
        <div className="eq-peq-workspace">
          {/* ── LEFT: filter list ── */}
          <div className="eq-peq-left">
            <div className="eq-peq-left-header">
              <div
                className="eq-peq-left-header-left"
                style={{ display: "flex", alignItems: "center", gap: "0.6rem" }}
              >
                <span
                  className="eq-peq-panel-label"
                  style={{ marginRight: "0.2rem" }}
                >
                  Filters
                </span>
                {/* Master EQ toggle inside workspace */}
                <label
                  className="eq-switch eq-switch--mini"
                  title={eqEnabled ? "Disable equalizer" : "Enable equalizer"}
                >
                  <input
                    type="checkbox"
                    checked={eqEnabled}
                    onChange={(e) => handleEnabled(e.target.checked)}
                  />
                  <span className="eq-switch-track">
                    <span className="eq-switch-thumb" />
                  </span>
                </label>
              </div>
              <div className="eq-peq-header-actions">
                <button
                  type="button"
                  className="eq-pill"
                  disabled={disabled}
                  onClick={handleImportEq}
                  title="Import EQ settings from an AutoEQ filter settings file (.txt)"
                >
                  <Plus size={12} /> Import EQ
                </button>
                <button
                  type="button"
                  className="eq-pill"
                  disabled={disabled || isFlat}
                  onClick={resetFlat}
                >
                  <RotateCcw size={12} /> Reset gains
                </button>
              </div>
            </div>

            {/* Preamp horizontal slider row */}
            <div className="eq-peq-preamp-row">
              <span className="eq-peq-preamp-row-label">Pre-amp</span>
              <EqHorizontalGainSlider
                value={eqPreamp}
                min={GAIN_MIN}
                max={GAIN_MAX}
                label="Parametric EQ preamp gain"
                disabled={disabled}
                onChange={handlePreamp}
              />
              <div className="eq-peq-preamp-val-wrap">
                <DragNumField
                  value={eqPreamp}
                  min={GAIN_MIN}
                  max={GAIN_MAX}
                  ariaLabel="Parametric EQ preamp value"
                  valueSuffix="dB"
                  step={0.1}
                  disabled={disabled}
                  onCommit={handlePreamp}
                  resetValue={0}
                  className="eq-num--accent"
                />
                <span className="eq-peq-unit">dB</span>
              </div>
            </div>

            <div className="eq-peq-list-header">
              <span className="eq-peq-list-hdr-band">Band</span>
              <span className="eq-peq-list-hdr-type">Type</span>
              <span className="eq-peq-list-hdr-freq">Freq (Hz)</span>
              <span className="eq-peq-list-hdr-gain">Gain (dB)</span>
              <span className="eq-peq-list-hdr-q">Q</span>
              <span className="eq-peq-list-hdr-bypass">Bypass</span>
              <span className="eq-peq-list-hdr-remove" />
            </div>

            <div className="eq-peq-band-list-wrapper scrollbar-host">
              <div className="eq-peq-band-list" ref={peqBandListRef}>
                {peqBands.map((band, i) => (
                  <PeqBandRow
                    key={i}
                    band={band}
                    index={i}
                    disabled={disabled}
                    canRemove={peqBands.length > 1}
                    onChange={(patch) => handlePeqBand(i, patch)}
                    onChangeEnd={handlePeqSort}
                    onRemove={() => handlePeqRemove(i)}
                  />
                ))}

                {/* Row-sized Plus symbol button for adding filters */}
                <button
                  type="button"
                  className="eq-band-row-add"
                  disabled={disabled}
                  onClick={handlePeqAdd}
                  title="Add new filter band"
                >
                  <Plus size={16} />
                </button>
              </div>
              <CustomScrollbar scrollRef={peqBandListRef} />
            </div>

            {/* ── Headphone Measurements Management (Bottom Left) ── */}
            <div className="eq-peq-measurements-manager">
              <div
                className="eq-peq-measurements-manager-header"
                style={{ gap: "var(--space-xs)" }}
              >
                <span
                  className="eq-peq-panel-label"
                  style={{ marginRight: "auto" }}
                >
                  Headphone Measurements
                </span>
                <button
                  type="button"
                  className="eq-pill eq-pill--save"
                  onClick={() => setIsOnlineDbOpen(true)}
                  disabled={disabled}
                  title="Search and import measurements online"
                  style={{ flexShrink: 0 }}
                >
                  <Search size={12} />
                  <span>Online</span>
                </button>
                <button
                  type="button"
                  className="eq-pill eq-pill--save"
                  onClick={handleImportMeasurement}
                  disabled={disabled}
                  title="Import headphone frequency response curve (.txt or .csv)"
                  style={{ flexShrink: 0 }}
                >
                  <Plus size={12} />
                  <span>Import</span>
                </button>
              </div>

              {curveLoadError && (
                <div className="eq-curve-load-error" role="alert">
                  <span>{curveLoadError}</span>
                  <button
                    type="button"
                    className="eq-pill"
                    onClick={() => void reloadCurves()}
                  >
                    Retry
                  </button>
                </div>
              )}

              <div className="eq-peq-measurements-list-wrapper scrollbar-host">
                <div
                  className="eq-peq-measurements-list"
                  ref={measurementsListRef}
                >
                  {measurements.length === 0 ? (
                    <span className="eq-empty">No measurements loaded.</span>
                  ) : (
                    measurements.map((m) => {
                      const isSel = selectedMeasurements.includes(m.name);
                      const color = "hsl(28, 90%, 60%)"; // Warm orange/amber for headphone measurements
                      return (
                        <div
                          key={m.name}
                          className={`eq-measurement-manager-row${isSel ? " active" : ""}`}
                        >
                          <button
                            type="button"
                            className="eq-measurement-manager-toggle"
                            onClick={() => toggleMeasurement(m.name)}
                            disabled={disabled}
                          >
                            <span
                              className="eq-measurement-manager-dot"
                              style={{ background: color }}
                            />
                            <span
                              className="eq-measurement-manager-name"
                              title={m.name}
                            >
                              {m.name}
                            </span>
                          </button>
                          <button
                            type="button"
                            className="eq-measurement-manager-delete-btn"
                            onClick={() =>
                              setPendingCurveDelete({
                                kind: "measurement",
                                name: m.name,
                              })
                            }
                            disabled={disabled}
                            title="Delete headphone measurement"
                          >
                            <X size={12} />
                          </button>
                        </div>
                      );
                    })
                  )}
                </div>
                <CustomScrollbar scrollRef={measurementsListRef} />
              </div>
            </div>
          </div>

          {/* ── DIVIDER ── */}
          <div className="eq-peq-vsplit" />

          {/* ── RIGHT: graph ── */}
          <div className="eq-peq-right">
            <div className="eq-peq-right-top">
              <span className="eq-peq-panel-label">Frequency Response</span>
            </div>
            <div className="eq-peq-graph-wrap">
              <EqGraph
                mode="parametric"
                enabled={eqEnabled}
                preamp={eqPreamp}
                bands={peqBands}
                targetCurves={selectedTargetCurves}
                measurementCurves={selectedMeasurementCurves}
              />
            </div>

            {/* Target Curve Selection Bar */}
            <div className="eq-target-selector-wrapper scrollbar-host">
              <div
                className="eq-target-selector-bar"
                ref={targetSelectorRef}
                onWheel={(e) => {
                  e.currentTarget.scrollLeft += e.deltaY;
                }}
              >
                {targets.length === 0 && (
                  <span className="eq-empty eq-empty--targets">
                    No target curves loaded.
                  </span>
                )}

                {/* IE Target curves group */}
                {targets.some((t) => t.name.toLowerCase().includes("ie")) && (
                  <div className="eq-target-group">
                    <span className="eq-target-group-label">
                      Reference (IE):
                    </span>
                    <div className="eq-target-group-buttons">
                      {targets
                        .filter((t) => t.name.toLowerCase().includes("ie"))
                        .map((t) => {
                          const isSel = selectedTargets.includes(t.name);
                          const { glowClass } = getTargetColor(t.name);
                          return (
                            <button
                              type="button"
                              key={t.name}
                              className={`eq-target-btn${isSel ? ` is-selected ${glowClass}` : ""}`}
                              onClick={() => toggleTarget(t.name)}
                              disabled={disabled}
                            >
                              {t.name}
                            </button>
                          );
                        })}
                    </div>
                  </div>
                )}

                {/* Vertical Divider */}
                {targets.some((t) => t.name.toLowerCase().includes("ie")) &&
                  targets.some((t) => t.name.toLowerCase().includes("oe")) && (
                    <div className="eq-target-vdivider" />
                  )}

                {/* OE Target curves group */}
                {targets.some((t) => t.name.toLowerCase().includes("oe")) && (
                  <div className="eq-target-group">
                    <span className="eq-target-group-label">
                      Preference (OE):
                    </span>
                    <div className="eq-target-group-buttons">
                      {targets
                        .filter((t) => t.name.toLowerCase().includes("oe"))
                        .map((t) => {
                          const isSel = selectedTargets.includes(t.name);
                          const { glowClass } = getTargetColor(t.name);
                          return (
                            <button
                              type="button"
                              key={t.name}
                              className={`eq-target-btn${isSel ? ` is-selected ${glowClass}` : ""}`}
                              onClick={() => toggleTarget(t.name)}
                              disabled={disabled}
                            >
                              {t.name}
                            </button>
                          );
                        })}
                    </div>
                  </div>
                )}

                {/* Other/Custom Target curves group */}
                {targets.some(
                  (t) =>
                    !t.name.toLowerCase().includes("ie") &&
                    !t.name.toLowerCase().includes("oe"),
                ) && (
                  <>
                    {(targets.some((t) =>
                      t.name.toLowerCase().includes("ie"),
                    ) ||
                      targets.some((t) =>
                        t.name.toLowerCase().includes("oe"),
                      )) && <div className="eq-target-vdivider" />}
                    <div className="eq-target-group">
                      <span className="eq-target-group-label">Other:</span>
                      <div className="eq-target-group-buttons">
                        {targets
                          .filter(
                            (t) =>
                              !t.name.toLowerCase().includes("ie") &&
                              !t.name.toLowerCase().includes("oe"),
                          )
                          .map((t) => {
                            const isSel = selectedTargets.includes(t.name);
                            const { glowClass } = getTargetColor(t.name);
                            return (
                              <div
                                key={t.name}
                                className="eq-target-btn-wrap"
                                style={{
                                  display: "inline-flex",
                                  alignItems: "center",
                                  gap: "2px",
                                }}
                              >
                                <button
                                  type="button"
                                  className={`eq-target-btn${isSel ? ` is-selected ${glowClass}` : ""}`}
                                  onClick={() => toggleTarget(t.name)}
                                  disabled={disabled}
                                >
                                  {t.name}
                                </button>
                                <button
                                  type="button"
                                  className="eq-target-btn-delete"
                                  onClick={() =>
                                    setPendingCurveDelete({
                                      kind: "target",
                                      name: t.name,
                                    })
                                  }
                                  disabled={disabled}
                                  title="Delete custom target curve"
                                  style={{
                                    background: "transparent",
                                    border: "none",
                                    color: "var(--text-tertiary)",
                                    cursor: "pointer",
                                    padding: "4px",
                                    display: "flex",
                                    alignItems: "center",
                                    borderRadius: "4px",
                                  }}
                                  onMouseEnter={(e) =>
                                    (e.currentTarget.style.color =
                                      "var(--danger)")
                                  }
                                  onMouseLeave={(e) =>
                                    (e.currentTarget.style.color =
                                      "var(--text-tertiary)")
                                  }
                                >
                                  <X size={10} />
                                </button>
                              </div>
                            );
                          })}
                      </div>
                    </div>
                  </>
                )}

                {/* Vertical Divider for Import */}
                {targets.length > 0 && <div className="eq-target-vdivider" />}

                {/* Import Button */}
                <button
                  type="button"
                  className="eq-target-btn eq-target-btn--import"
                  onClick={handleImportTarget}
                  disabled={disabled}
                  title="Import custom target curve (.txt)"
                >
                  <Plus size={11} />
                  <span>Import Target</span>
                </button>
              </div>
              <CustomScrollbar
                scrollRef={targetSelectorRef}
                orientation="horizontal"
              />
            </div>

            {/* AutoEQ Options and Actions Bar */}
            <div className="eq-right-autoeq-wrapper scrollbar-host">
              <div
                className="eq-right-autoeq-bar"
                ref={autoEqBarRef}
                onWheel={(e) => {
                  e.currentTarget.scrollLeft += e.deltaY;
                }}
              >
                <button
                  type="button"
                  className="eq-pill eq-pill--autoeq"
                  disabled={!canAutoEq || autoEqRunning}
                  onClick={handleAutoEq}
                  title={
                    autoEqRunning
                      ? "AutoEQ is running..."
                      : !canAutoEq
                        ? "Select exactly one Reference Curve and one Headphone Measurement to run AutoEQ"
                        : eqEnabled
                          ? "Automatically fit parametric EQ bands to the target curve"
                          : "Generate AutoEQ filters (equalizer is currently off)"
                  }
                >
                  <Wand2 size={12} /> AutoEQ
                </button>

                <div className="eq-right-autoeq-settings">
                  <div className="eq-autoeq-field-group">
                    <span className="eq-autoeq-label">Config</span>
                    <Dropdown
                      ariaLabel="AutoEQ config"
                      value={autoEqConfig}
                      options={AUTO_EQ_CONFIG_OPTIONS}
                      disabled={disabled}
                      onChange={(value) =>
                        setAutoEqConfig(value as typeof autoEqConfig)
                      }
                      className="eq-autoeq-dropdown"
                    />
                  </div>
                  <div className="eq-autoeq-field-group">
                    <span className="eq-autoeq-label">Smooth</span>
                    <Dropdown
                      ariaLabel="AutoEQ smooth"
                      value={autoEqSmooth}
                      options={AUTO_EQ_SMOOTH_OPTIONS}
                      disabled={disabled || autoEqConfig === "precise"}
                      onChange={(value) =>
                        setAutoEqSmooth(value as typeof autoEqSmooth)
                      }
                      className="eq-autoeq-dropdown"
                    />
                  </div>
                  <div className="eq-autoeq-field-group">
                    <span
                      className="eq-autoeq-label"
                      title="Number of parametric bands to fit (1-10)"
                    >
                      Bands
                    </span>
                    <DragNumField
                      value={autoEqFilterCount}
                      min={1}
                      max={10}
                      ariaLabel="AutoEQ parametric band count"
                      valueSuffix="bands"
                      disabled={disabled}
                      onCommit={(value) =>
                        setAutoEqFilterCount(Math.round(value))
                      }
                      decimals={0}
                      className="eq-autoeq-field-val eq-autoeq-field-val--count"
                    />
                  </div>
                  <div className="eq-autoeq-field-group">
                    <span
                      className="eq-autoeq-label"
                      title="Optimizer iterations (1-10000)"
                    >
                      Steps
                    </span>
                    <DragNumField
                      value={autoEqSteps}
                      min={1}
                      max={10000}
                      ariaLabel="AutoEQ optimizer iterations"
                      valueSuffix="iterations"
                      disabled={disabled}
                      onCommit={(value) => setAutoEqSteps(Math.round(value))}
                      decimals={0}
                      className="eq-autoeq-field-val eq-autoeq-field-val--steps"
                    />
                  </div>
                </div>
              </div>
              <CustomScrollbar
                scrollRef={autoEqBarRef}
                orientation="horizontal"
              />
            </div>
          </div>
        </div>
      ) : (
        <>
          {/* GEQ: sliders only, no graph */}
          <div
            className={`eq-board${geqDisabled ? " eq-board--disabled" : ""}`}
          >
            <div className="eq-band eq-band--preamp">
              <NumField
                className="eq-num--accent"
                value={eqPreamp}
                min={GAIN_MIN}
                max={GAIN_MAX}
                disabled={geqDisabled}
                onCommit={handlePreamp}
              />
              <EqGainSlider
                value={eqPreamp}
                min={GAIN_MIN}
                max={GAIN_MAX}
                label="Graphic EQ preamp gain"
                accent
                disabled={geqDisabled}
                onChange={handlePreamp}
              />
              <div className="eq-band-label eq-band-label--accent">Pre</div>
            </div>
            <div className="eq-board-divider" />
            <div className="eq-db-scale" aria-hidden="true">
              {DB_MARKS.map((mark) => (
                <span className={mark === 0 ? "is-zero" : ""} key={mark}>
                  <i />
                  {mark === 12
                    ? "+12 dB"
                    : mark === 0
                      ? "0 dB"
                      : mark === -12
                        ? "-12 dB"
                        : ""}
                </span>
              ))}
            </div>
            {BAND_LABELS.map((label, i) => (
              <div className="eq-band" key={label}>
                <NumField
                  value={eqGains[i] ?? 0}
                  min={GAIN_MIN}
                  max={GAIN_MAX}
                  disabled={geqDisabled}
                  onCommit={(v) => handleBand(i, v)}
                />
                <EqGainSlider
                  value={eqGains[i] ?? 0}
                  min={GAIN_MIN}
                  max={GAIN_MAX}
                  label={`${label} hertz graphic EQ gain`}
                  disabled={geqDisabled}
                  onChange={(v) => handleBand(i, v)}
                />
                <div className="eq-band-label">{label}</div>
              </div>
            ))}
          </div>

          <div className="eq-actions">
            <button
              type="button"
              className="eq-pill"
              disabled={geqDisabled || isFlat}
              onClick={resetFlat}
            >
              <RotateCcw size={12} /> Reset to flat
            </button>
          </div>

          {/* Presets */}
          <div className="eq-preset-group">
            <div className="eq-preset-head">
              <span>My Presets</span>
              {!saving && (
                <button
                  type="button"
                  className="eq-pill eq-pill--save"
                  disabled={geqDisabled}
                  onClick={startSave}
                >
                  <Plus size={12} /> Save current
                </button>
              )}
            </div>

            {saving && (
              <div className="eq-save-row">
                <Bookmark size={14} className="eq-save-icon" />
                <input
                  className="eq-save-input"
                  type="text"
                  autoFocus
                  placeholder="Preset name…"
                  value={draftName}
                  maxLength={24}
                  onChange={(e) => setDraftName(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === "Enter") confirmSave();
                    if (e.key === "Escape") {
                      e.preventDefault();
                      cancelSave();
                    }
                  }}
                />
                <button
                  type="button"
                  className="eq-save-btn eq-save-btn--ok"
                  onClick={confirmSave}
                  disabled={!draftName.trim()}
                  title="Save"
                >
                  <Check size={14} />
                </button>
                <button
                  type="button"
                  className="eq-save-btn"
                  onClick={cancelSave}
                  title="Cancel"
                >
                  <X size={14} />
                </button>
              </div>
            )}

            <div className="eq-presets">
              {eqPresets.length === 0 && !saving && (
                <span className="eq-empty">
                  Save your current pre-amp and gains as a reusable preset.
                </span>
              )}
              {eqPresets.map((p) => (
                <div
                  key={p.name}
                  className={`eq-userpill${isActiveUserPreset(p) ? " eq-userpill--active" : ""}${geqDisabled ? " is-disabled" : ""}`}
                >
                  <button
                    type="button"
                    className="eq-userpill-apply"
                    disabled={geqDisabled}
                    onClick={() => applyUserPreset(p)}
                  >
                    {p.name}
                  </button>
                  <button
                    type="button"
                    className="eq-userpill-del"
                    disabled={geqDisabled}
                    title="Delete preset"
                    onClick={() => removeEqPreset(p.name)}
                  >
                    <X size={12} />
                  </button>
                </div>
              ))}
            </div>
          </div>
        </>
      )}
      <OnlineDbModal
        isOpen={isOnlineDbOpen}
        onClose={() => setIsOnlineDbOpen(false)}
        onMeasurementAdded={loadHeadphoneMeasurements}
      />
      {pendingCurveDelete && (
        <ConfirmDialog
          title={
            pendingCurveDelete.kind === "measurement"
              ? "Delete measurement?"
              : "Delete target curve?"
          }
          description={`Delete “${pendingCurveDelete.name}” from disk? This cannot be undone.`}
          confirmLabel={
            pendingCurveDelete.kind === "measurement"
              ? "Delete measurement"
              : "Delete curve"
          }
          onConfirm={confirmCurveDelete}
          onCancel={() => setPendingCurveDelete(null)}
        />
      )}
    </div>
  );
}
