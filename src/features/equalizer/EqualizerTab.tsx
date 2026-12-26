import { Check, ChevronLeft, X } from "lucide-react";
import Dropdown from "../../shared/components/Dropdown";
import GraphicEqEditor from "./GraphicEqEditor";
import MatchAdvanced from "./MatchAdvanced";
import MatchGraph from "./MatchGraph";
import MatchSimple from "./MatchSimple";
import { getMatchCurves } from "./matchCurves";
import PreampControl from "./PreampControl";
import { getSoundLabel } from "./soundStyles";
import { useEqResponse } from "./useEqResponse";
import { type EqualizerEngine, useEqualizerEngine } from "./useEqualizerEngine";

// Re-exported for the browser-test fixture that checks modifier-key ownership.
export { DragNumField } from "./EqNumericField";

import "./EqualizerTab.css";
import "./HeadphoneMatch.css";

/** The equalizer page itself, or one of the two headphone matching views. */
export type EqualizerView = "page" | "simple" | "advanced";

interface EqualizerTabProps {
  view?: EqualizerView;
  onViewChange?: (view: EqualizerView) => void;
  onClose?: () => void;
}

export default function EqualizerTab({
  view = "page",
  onViewChange = () => {},
  onClose,
}: EqualizerTabProps) {
  const engine = useEqualizerEngine();
  const show = (next: EqualizerView) => {
    engine.listenTo("after");
    onViewChange(next);
  };

  if (view === "page") {
    return (
      <div className="settings-section-list eq-page">
        <EqualizerPage engine={engine} onOpen={show} />
      </div>
    );
  }

  return (
    <div className="hm">
      <header className="hm-top">
        <button
          type="button"
          className="hm-quiet"
          aria-label="Back to Equalizer"
          onClick={() => show("page")}
        >
          <ChevronLeft size={20} />
        </button>
        <h1>Match my headphones</h1>
        <fieldset className="hm-segments" aria-label="View">
          <button
            type="button"
            aria-pressed={view === "simple"}
            onClick={() => show("simple")}
          >
            Simple
          </button>
          <button
            type="button"
            aria-pressed={view === "advanced"}
            onClick={() => show("advanced")}
          >
            Advanced
          </button>
        </fieldset>
        <EqualizerSwitch engine={engine} />
        {onClose && (
          <button
            type="button"
            className="icon-btn settings-close"
            aria-label="Close settings"
            title="Close"
            onClick={onClose}
          >
            <X size={18} />
          </button>
        )}
      </header>
      {view === "simple" ? (
        <MatchSimple engine={engine} onDone={() => show("page")} />
      ) : (
        <MatchAdvanced engine={engine} />
      )}
    </div>
  );
}

function EqualizerSwitch({ engine }: { engine: EqualizerEngine }) {
  return (
    <label className="eq-switch">
      <span>Equalizer {engine.eqEnabled ? "on" : "off"}</span>
      <input
        type="checkbox"
        aria-label="Equalizer"
        checked={engine.eqEnabled}
        onChange={(event) => engine.handleEnabled(event.target.checked)}
      />
      <span className="eq-switch-track">
        <span className="eq-switch-thumb" />
      </span>
    </label>
  );
}

function EqualizerPage({
  engine,
  onOpen,
}: {
  engine: EqualizerEngine;
  onOpen: (view: EqualizerView) => void;
}) {
  const { eqMode, eqEnabled, headphoneMatch, isMatched } = engine;
  const isGraphic = eqMode === "graphic";

  return (
    <>
      <section className="eq-hero">
        <div>
          <h3>
            {isMatched ? "Your headphones are matched" : "Match my headphones"}
          </h3>
          <p>
            {isMatched && headphoneMatch
              ? `${headphoneMatch.measurement}, ${getSoundLabel(headphoneMatch.target)} sound.`
              : "Tell Viby which headphones you use, and it sets the equalizer for you."}
          </p>
        </div>
        <button
          type="button"
          className="hm-main"
          onClick={() => onOpen("simple")}
        >
          {isMatched ? "Listen or change" : "Get started"}
        </button>
      </section>

      <div className="eq-page-row">
        <span className="hm-dim">Or adjust it yourself</span>
        <fieldset className="hm-segments" aria-label="Equalizer type">
          <button
            type="button"
            aria-pressed={isGraphic}
            onClick={() => {
              if (!isGraphic) engine.handleModeChange("graphic");
            }}
          >
            Graphic
          </button>
          <button
            type="button"
            aria-pressed={!isGraphic}
            onClick={() => {
              if (isGraphic) engine.handleModeChange("parametric");
            }}
          >
            Parametric
          </button>
        </fieldset>
        <span className="hm-push" />
        <EqualizerSwitch engine={engine} />
      </div>

      {isGraphic ? (
        <>
          <GraphicPresets engine={engine} />
          <GraphicEqEditor
            gains={engine.eqGains}
            labelSuffix="hertz graphic EQ gain"
            disabled={!eqEnabled}
            onChange={engine.handleBand}
          />
          <div className="eq-page-row">
            <PreampControl
              value={engine.eqPreamp}
              label="Graphic EQ preamp gain"
              disabled={!eqEnabled}
              onChange={(value) => engine.handlePreamp(value)}
            />
            <span className="hm-dim eq-page-hint">
              Double-click a point to reset it. Shading shows the real effect.
            </span>
            <button
              type="button"
              className="hm-quiet"
              disabled={!eqEnabled}
              onClick={() => engine.resetFlat("graphic")}
            >
              Reset all
            </button>
          </div>
        </>
      ) : (
        <ParametricSummary engine={engine} onEdit={() => onOpen("advanced")} />
      )}
    </>
  );
}

function ParametricSummary({
  engine,
  onEdit,
}: {
  engine: EqualizerEngine;
  onEdit: () => void;
}) {
  const { responseDb, error } = useEqResponse({
    mode: "parametric",
    bands: engine.peqBands,
  });
  const active = engine.peqBands.filter((band) => band.enabled).length;
  return (
    <>
      <div className={`eq-summary${engine.eqEnabled ? "" : " is-off"}`}>
        <MatchGraph
          curves={getMatchCurves(undefined, undefined, responseDb)}
          difference={false}
          emphasis="after"
          error={error}
        />
      </div>
      <div className="eq-page-row">
        <span className="hm-dim">
          {active} {active === 1 ? "filter" : "filters"} on
        </span>
        <span className="hm-push" />
        <button type="button" className="hm-quiet" onClick={onEdit}>
          Edit filters
        </button>
      </div>
    </>
  );
}

function GraphicPresets({ engine }: { engine: EqualizerEngine }) {
  const { eqPresets, eqEnabled } = engine;
  const active = eqPresets.find(engine.isActiveUserPreset);

  if (engine.saving) {
    return (
      <div className="eq-page-row">
        <input
          className="eq-save-input"
          type="text"
          autoFocus
          aria-label="Preset name"
          placeholder="Preset name…"
          value={engine.draftName}
          maxLength={24}
          onChange={(event) => engine.setDraftName(event.target.value)}
          onKeyDown={(event) => {
            if (event.key === "Enter") engine.confirmSave();
            if (event.key === "Escape") {
              event.preventDefault();
              engine.cancelSave();
            }
          }}
        />
        <button
          type="button"
          className="hm-quiet"
          disabled={!engine.draftName.trim()}
          onClick={engine.confirmSave}
        >
          <Check size={15} />
          Save
        </button>
        <button type="button" className="hm-quiet" onClick={engine.cancelSave}>
          Cancel
        </button>
      </div>
    );
  }

  return (
    <div className="eq-page-row">
      <Dropdown
        className="eq-preset-dropdown"
        ariaLabel="Preset"
        value={active?.name ?? ""}
        options={eqPresets.map(({ name }) => ({ value: name, label: name }))}
        placeholder={eqPresets.length > 0 ? "Presets" : "No presets yet"}
        disabled={!eqEnabled || eqPresets.length === 0}
        onChange={(name) => {
          const preset = eqPresets.find((item) => item.name === name);
          if (preset) engine.applyUserPreset(preset);
        }}
      />
      <button
        type="button"
        className="hm-quiet"
        disabled={!eqEnabled}
        onClick={engine.startSave}
      >
        Save current
      </button>
      {active && (
        <button
          type="button"
          className="hm-quiet"
          onClick={() => engine.removeEqPreset(active.name)}
        >
          Delete preset
        </button>
      )}
    </div>
  );
}
