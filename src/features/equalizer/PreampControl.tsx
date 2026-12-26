import EqHorizontalGainSlider from "./EqHorizontalGainSlider";
import { NumField } from "./EqNumericField";
import { GAIN_MAX, GAIN_MIN } from "./eqConstants";

export default function PreampControl({
  value,
  label,
  disabled = false,
  onChange,
}: {
  value: number;
  /** Names the slider; the box adds "exact value in dB". */
  label: string;
  disabled?: boolean;
  onChange: (value: number) => void;
}) {
  return (
    <div className="eq-preamp">
      <span className="eq-preamp-label">Preamp</span>
      <EqHorizontalGainSlider
        value={value}
        min={GAIN_MIN}
        max={GAIN_MAX}
        label={label}
        disabled={disabled}
        onChange={onChange}
      />
      <NumField
        value={value}
        min={GAIN_MIN}
        max={GAIN_MAX}
        decimals={1}
        ariaLabel={`${label}, exact value in dB`}
        disabled={disabled}
        onCommit={onChange}
      />
      <span className="eq-preamp-unit">dB</span>
    </div>
  );
}
