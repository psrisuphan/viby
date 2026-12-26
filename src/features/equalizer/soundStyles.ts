import {
  getTargetCurveGroup,
  isImportedTargetCurve,
  type TargetCurveGroup,
} from "./targetCurves";

export type HeadphoneKind = "ie" | "oe";

interface SoundStyle {
  /** What the guided view calls this target. */
  label: string;
  description: string;
  kind: HeadphoneKind;
  /** Bass, vocals and treble out of 5, read from the bundled curves. */
  meters: [number, number, number];
}

const SOUND_STYLES: Record<string, SoundStyle> = {
  "Harman IE 2019": {
    label: "Balanced",
    description: "A bit of everything.",
    kind: "ie",
    meters: [3, 3, 3],
  },
  "IEF Preference 2025": {
    label: "Warm",
    description: "Full bass, soft treble.",
    kind: "ie",
    meters: [4, 4, 1],
  },
  HiFiEndgame: {
    label: "Lively",
    description: "Full bass, crisp treble.",
    kind: "ie",
    meters: [4, 3, 4],
  },
  "PEQdB Diamond β": {
    label: "Bright",
    description: "The most treble.",
    kind: "ie",
    meters: [3, 3, 5],
  },
  "Harman OE 2018": {
    label: "Balanced",
    description: "A bit of everything.",
    kind: "oe",
    meters: [2, 3, 3],
  },
};

const DEFAULT_SOUND: Record<HeadphoneKind, string> = {
  ie: "Harman IE 2019",
  oe: "Harman OE 2018",
};

export const getSoundStyle = (target: string): SoundStyle | undefined =>
  isImportedTargetCurve(target) ? undefined : SOUND_STYLES[target];

export const getSoundLabel = (target: string) =>
  getSoundStyle(target)?.label ?? target;

/** The kind a target is made for, or "other" when its name doesn't say. */
export const getSoundKind = (target: string): TargetCurveGroup =>
  getSoundStyle(target)?.kind ?? getTargetCurveGroup(target);

/**
 * Targets that suit one kind of headphone, starting with the ones Viby has.
 * The user's own `chosen` target stays listed even if its name says otherwise.
 */
export function getSoundsFor(
  kind: HeadphoneKind,
  targets: string[],
  chosen?: string,
): string[] {
  const order = Object.keys(SOUND_STYLES);
  const rank = (name: string) =>
    getSoundStyle(name) ? order.indexOf(name) : order.length;
  return targets
    .filter(
      (name) =>
        [kind, "other"].includes(getSoundKind(name)) ||
        (name === chosen && isImportedTargetCurve(name)),
    )
    .sort((a, b) => rank(a) - rank(b) || a.localeCompare(b));
}

export function getDefaultSound(
  kind: HeadphoneKind,
  targets: string[],
): string | undefined {
  return targets.includes(DEFAULT_SOUND[kind])
    ? DEFAULT_SOUND[kind]
    : getSoundsFor(kind, targets)[0];
}
