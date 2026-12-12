const LAST_AUTO_SCAN_KEY = "viby-last-auto-scan";

export function readAutoScanTimestamp(): string | null {
  return localStorage.getItem(LAST_AUTO_SCAN_KEY);
}

export function writeAutoScanTimestamp(timestamp: number): void {
  localStorage.setItem(LAST_AUTO_SCAN_KEY, String(timestamp));
}
