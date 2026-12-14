// Improvements in one file cannot offset a new violation in another.
export function compareDiagnostics(diagnostics, budgets) {
  let allowedTotal = 0;
  for (const limits of Object.values(budgets)) {
    for (const limit of Object.values(limits)) {
      if (!Number.isSafeInteger(limit) || limit < 0) {
        throw new Error("Invalid Biome diagnostic budget");
      }
      allowedTotal += limit;
    }
  }

  const counts = new Map();
  for (const { location, category } of diagnostics) {
    const path = location?.path;
    if (typeof path !== "string" || !path) {
      throw new Error("Biome diagnostic missing file path");
    }
    const file = path.replaceAll("\\", "/").replace(/^\.\//, "");
    const byRule = counts.get(file) ?? new Map();
    byRule.set(category, (byRule.get(category) ?? 0) + 1);
    counts.set(file, byRule);
  }

  const regressions = [];
  for (const [file, rules] of counts) {
    for (const [category, actual] of rules) {
      const allowed = budgets[file]?.[category] ?? 0;
      if (actual > allowed)
        regressions.push({ file, category, actual, allowed });
    }
  }
  return { regressions, allowedTotal };
}
