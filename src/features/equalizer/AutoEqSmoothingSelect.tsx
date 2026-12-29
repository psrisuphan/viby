import Dropdown from "../../shared/components/Dropdown";
import type { AutoEqSmooth } from "../settings/settingsStore";
import type { EqualizerEngine } from "./useEqualizerEngine";

const SMOOTHING_OPTIONS = [
  { value: "none", label: "Off" },
  { value: "ie", label: "In-ear" },
  { value: "oe", label: "Over-ear" },
];

export default function AutoEqSmoothingSelect({
  engine,
}: {
  engine: EqualizerEngine;
}) {
  return (
    <Dropdown
      ariaLabel="Smoothing"
      value={engine.autoEqSmooth}
      options={SMOOTHING_OPTIONS}
      disabled={engine.autoEqConfig === "precise" || engine.autoEqRunning}
      onChange={(value) => engine.setAutoEqSmooth(value as AutoEqSmooth)}
    />
  );
}
