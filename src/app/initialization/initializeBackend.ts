import { readLegacyPlaybackPreferences } from "../../features/playback/playerPreferences";
import { useSettingsStore } from "../../features/settings/settingsStore";
import {
  analyzeMissingNormalization,
  getGpuAcceleration,
  initializePlaybackPreferences,
  setBackgroundAppEnabled,
  setDiagnosticsEnabled,
  setDiscordRpcEnabled,
  setDiscordRpcQualityEnabled,
  setEq,
  setPeq,
  setRendererSuspensionEnabled,
  setSoundCheckEnabled,
  setSoundCheckTargetLufs,
} from "../../infrastructure/ipc/tauri";
import { notifyActionFailure } from "../../shared/utils/actionFeedback";

export async function restoreBackendState() {
  const settings = useSettingsStore.getState();
  const failures: unknown[] = [];

  const reportFailure = async (label: string, operation: Promise<unknown>) => {
    try {
      await operation;
    } catch (error) {
      console.error(label, error);
      failures.push(error);
    }
  };

  await Promise.all([
    reportFailure(
      "Failed to restore playback preferences:",
      initializePlaybackPreferences(
        readLegacyPlaybackPreferences(settings.exponentialVolume),
      ),
    ),
    reportFailure(
      "Failed to sync background app mode on startup:",
      setBackgroundAppEnabled(settings.closeToTray),
    ),
    reportFailure(
      "Failed to sync background renderer suspension:",
      setRendererSuspensionEnabled(settings.rendererSuspensionEnabled),
    ),
    reportFailure(
      "Failed to sync diagnostics setting on startup:",
      setDiagnosticsEnabled(settings.diagnosticsEnabled),
    ),
    reportFailure(
      "Failed to sync Discord RPC setting on startup:",
      setDiscordRpcEnabled(settings.discordRpcEnabled),
    ),
    reportFailure(
      "Failed to sync Discord RPC quality setting on startup:",
      setDiscordRpcQualityEnabled(settings.discordRpcQualityEnabled),
    ),
    reportFailure(
      "Failed to sync Sound Check setting on startup:",
      setSoundCheckEnabled(settings.soundCheckEnabled),
    ),
    reportFailure(
      "Failed to sync Sound Check target on startup:",
      setSoundCheckTargetLufs(settings.soundCheckTargetLufs),
    ),
    reportFailure(
      "Failed to sync GPU acceleration setting:",
      getGpuAcceleration().then((enabled) => {
        const latest = useSettingsStore.getState();
        // Only apply the backend value if the user has not toggled GPU
        // acceleration while startup restore was in flight.
        if (latest.gpuAcceleration === settings.gpuAcceleration) {
          latest.setGpuAccelerationLocal(enabled);
        }
      }),
    ),
  ]);

  const analyzePromise = settings.soundCheckEnabled
    ? reportFailure(
        "Failed to start Sound Check analysis on startup:",
        analyzeMissingNormalization(),
      )
    : null;

  // Re-read settings immediately before the EQ restore push so changes made
  // during startup are not overwritten by the stale snapshot.
  const latestSettings = useSettingsStore.getState();
  if (latestSettings.eqMode === "parametric") {
    await reportFailure(
      "Failed to restore parametric EQ:",
      setPeq(
        latestSettings.eqEnabled,
        latestSettings.eqPreamp,
        latestSettings.peqBands.map((band) => ({
          enabled: band.enabled,
          filter_type: band.filterType,
          freq: band.freq,
          gain: band.gain,
          q: band.q,
        })),
      ),
    );
  } else {
    await reportFailure(
      "Failed to restore graphic EQ:",
      setEq(
        latestSettings.eqEnabled,
        latestSettings.eqPreamp,
        latestSettings.eqGains,
      ),
    );
  }

  if (analyzePromise) await analyzePromise;

  if (failures.length > 0) {
    notifyActionFailure(
      failures[0],
      failures.length === 1
        ? "A startup setting couldn't be restored."
        : `${failures.length} startup settings couldn't be restored.`,
    );
  }
}
