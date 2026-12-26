import { X } from "lucide-react";
import Dropdown from "../../shared/components/Dropdown";
import type { PeqBand } from "../settings/settingsStore";
import { DragNumField } from "./EqNumericField";
import { GAIN_MAX, GAIN_MIN } from "./eqConstants";

const FREQ_MIN = 20;
const FREQ_MAX = 20000;
const Q_MIN = 0.1;
const Q_MAX = 10;
const FILTER_TYPE_OPTIONS = [
  { value: "0", label: "Peak" },
  { value: "1", label: "Low shelf" },
  { value: "2", label: "High shelf" },
  { value: "3", label: "Low pass" },
  { value: "4", label: "High pass" },
];
const gainless = (filterType: number) => filterType === 3 || filterType === 4;

export default function PeqBandRow({
  band,
  index,
  canRemove,
  onChange,
  onChangeEnd,
  onRemove,
}: {
  band: PeqBand;
  index: number;
  canRemove: boolean;
  onChange: (patch: Partial<PeqBand>) => void;
  onChangeEnd?: () => void;
  onRemove: () => void;
}) {
  const noGain = gainless(band.filterType);

  return (
    <div className={`hm-band${band.enabled ? "" : " is-bypassed"}`}>
      <input
        type="checkbox"
        checked={band.enabled}
        onChange={(e) => onChange({ enabled: e.target.checked })}
        aria-label={`Parametric EQ band ${index + 1} on`}
        title={
          band.enabled
            ? "This filter is on. Clear to skip it."
            : "This filter is skipped. Tick to turn it on."
        }
      />
      <Dropdown
        ariaLabel={`Filter type for band ${index + 1}`}
        value={String(band.filterType)}
        options={FILTER_TYPE_OPTIONS}
        disabled={!band.enabled}
        onChange={(value) =>
          onChange({ filterType: Number(value) as PeqBand["filterType"] })
        }
      />
      <DragNumField
        value={band.freq}
        min={FREQ_MIN}
        max={FREQ_MAX}
        ariaLabel={`Parametric EQ band ${index + 1} frequency`}
        valueSuffix="Hz"
        disabled={!band.enabled}
        onCommit={(v) => onChange({ freq: v })}
        onCommitEnd={onChangeEnd}
        logScale
        decimals={0}
      />
      <DragNumField
        value={noGain ? 0 : band.gain}
        min={GAIN_MIN}
        max={GAIN_MAX}
        ariaLabel={`Parametric EQ band ${index + 1} gain`}
        valueSuffix="dB"
        step={0.1}
        disabled={!band.enabled || noGain}
        onCommit={(v) => onChange({ gain: v })}
        resetValue={0}
      />
      <DragNumField
        value={band.q}
        min={Q_MIN}
        max={Q_MAX}
        ariaLabel={`Parametric EQ band ${index + 1} Q`}
        valueSuffix="Q"
        disabled={!band.enabled}
        onCommit={(v) => onChange({ q: v })}
        resetValue={1}
      />
      {canRemove && (
        <button
          type="button"
          className="hm-quiet"
          onClick={onRemove}
          aria-label={`Remove filter ${index + 1}`}
          title="Remove"
        >
          <X size={14} />
        </button>
      )}
    </div>
  );
}
