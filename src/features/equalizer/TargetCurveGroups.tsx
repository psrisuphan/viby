import { X } from "lucide-react";
import { Fragment } from "react";
import type { TargetCurve } from "../../shared/types";
import { getTargetColor } from "./EqGraph";
import {
  getTargetCurveGroup,
  isImportedTargetCurve,
  type TargetCurveGroup,
} from "./targetCurves";

const GROUPS: { key: TargetCurveGroup; label: string }[] = [
  { key: "ie", label: "Reference (IE):" },
  { key: "oe", label: "Preference (OE):" },
  { key: "other", label: "Other:" },
];

interface TargetCurveGroupsProps {
  targets: TargetCurve[];
  selectedTargets: string[];
  disabled: boolean;
  onToggle: (name: string) => void;
  onDelete: (name: string) => void;
}

export default function TargetCurveGroups({
  targets,
  selectedTargets,
  disabled,
  onToggle,
  onDelete,
}: TargetCurveGroupsProps) {
  const groups = GROUPS.map((group) => ({
    ...group,
    names: targets
      .map(({ name }) => name)
      .filter((name) => getTargetCurveGroup(name) === group.key),
  })).filter(({ names }) => names.length > 0);

  return groups.map(({ key, label, names }, index) => (
    <Fragment key={key}>
      {index > 0 && <div className="eq-target-vdivider" />}
      <div className="eq-target-group">
        <span className="eq-target-group-label">{label}</span>
        <div className="eq-target-group-buttons">
          {names.map((name) => (
            <div key={name} className="eq-target-btn-wrap">
              <button
                type="button"
                className={`eq-target-btn${selectedTargets.includes(name) ? ` is-selected ${getTargetColor(name).glowClass}` : ""}`}
                onClick={() => onToggle(name)}
                disabled={disabled}
              >
                {name}
              </button>
              {isImportedTargetCurve(name) && (
                <button
                  type="button"
                  className="eq-target-btn-delete"
                  onClick={() => onDelete(name)}
                  disabled={disabled}
                  title="Delete imported target curve"
                  aria-label={`Delete target curve ${name}`}
                >
                  <X size={10} />
                </button>
              )}
            </div>
          ))}
        </div>
      </div>
    </Fragment>
  ));
}
