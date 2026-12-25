export type TargetCurveGroup = "ie" | "oe" | "other";

/**
 * Groups of the curves compiled into the backend (EMBEDDED_CURVES in
 * src-tauri/src/audio/embedded_curves.rs). The backend always resolves these
 * names to its own data, so any other name belongs to a user-imported file.
 */
export const BUNDLED_TARGET_CURVES: ReadonlyMap<string, TargetCurveGroup> =
  new Map([
    ["Harman IE 2019", "ie"],
    ["Harman OE 2018", "oe"],
    ["HiFiEndgame", "ie"],
    ["IEF Preference 2025", "ie"],
    ["PEQdB Diamond β", "other"],
  ]);

/** Matches a whole token, so "Diffuse Field" is not "IE". */
const hasToken = (name: string, token: string) =>
  new RegExp(`(^|\\P{L})${token}(\\P{L}|$)`, "iu").test(name);

export function getTargetCurveGroup(name: string): TargetCurveGroup {
  const bundledGroup = BUNDLED_TARGET_CURVES.get(name);
  if (bundledGroup) return bundledGroup;
  // Imported curves only have their name to go by.
  if (hasToken(name, "ie")) return "ie";
  if (hasToken(name, "oe")) return "oe";
  return "other";
}

export function isImportedTargetCurve(name: string): boolean {
  return !BUNDLED_TARGET_CURVES.has(name);
}
