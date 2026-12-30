import { getName, getVersion } from "@tauri-apps/api/app";
import {
  CheckCircle2,
  ChevronRight,
  CircleHelp,
  Copy,
  Cpu,
  Database,
  Download,
  HardDrive,
  Image,
  Info,
  Keyboard,
  MessageSquare,
  Palette,
  Settings,
  Sliders,
  Trash2,
  X,
} from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { getModifierLabel } from "../../app/lifecycle/shortcuts";
import {
  clearPlayHistory,
  clearWaveformCache,
  getDiagnosticsSnapshot,
  setVolume as setRustVolume,
} from "../../infrastructure/ipc/tauri";
import AccessibleDialog from "../../shared/components/AccessibleDialog";
import ConfirmDialog from "../../shared/components/ConfirmDialog";
import CustomScrollbar from "../../shared/components/CustomScrollbar";
import Logo from "../../shared/components/Logo";
import {
  getArtworkCacheSize,
  invalidateArtwork,
} from "../../shared/hooks/useArtwork";
import { useHistoryRevisionStore } from "../../shared/state/historyRevisionStore";
import { useToastStore } from "../../shared/state/toastStore";
import { notifyActionFailure } from "../../shared/utils/actionFeedback";
import { getPlatform } from "../../shared/utils/platform";
import EqualizerTab, { type EqualizerView } from "../equalizer/EqualizerTab";
import { usePlayerStore } from "../playback/playerStore";
import { forgetWaveforms } from "../playback/useWaveform";
import { useHistoryPreferences } from "./historyPreferences";
import { useSettingsStore } from "./settingsStore";
import ThemePicker from "./ThemePicker";
import "./SettingsModal.css";

export type SettingsTab =
  | "general"
  | "appearance"
  | "equalizer"
  | "storage"
  | "shortcuts"
  | "advanced"
  | "about";

interface NavItem {
  id: SettingsTab;
  label: string;
  icon: React.ReactNode;
}

const isLinux = getPlatform() === "linux";

const NAV_ITEMS: NavItem[] = [
  { id: "general", label: "General", icon: <Settings size={16} /> },
  { id: "appearance", label: "Appearance", icon: <Palette size={16} /> },
  { id: "equalizer", label: "Equalizer", icon: <Sliders size={16} /> },
  { id: "storage", label: "Storage", icon: <HardDrive size={16} /> },
  { id: "shortcuts", label: "Shortcuts", icon: <Keyboard size={16} /> },
  { id: "advanced", label: "Advanced", icon: <Cpu size={16} /> },
  { id: "about", label: "About", icon: <CircleHelp size={16} /> },
];

interface Props {
  isOpen: boolean;
  onClose: () => void;
  initialTab?: SettingsTab;
  initialEqualizerView?: EqualizerView;
}

interface SettingsSwitchProps {
  checked: boolean;
  onChange: (checked: boolean) => void;
  label: string;
  describedBy?: string;
  disabled?: boolean;
}

function SettingsSwitch({
  checked,
  onChange,
  label,
  describedBy,
  disabled = false,
}: SettingsSwitchProps) {
  return (
    <label className="settings-switch">
      <input
        type="checkbox"
        checked={checked}
        disabled={disabled}
        onChange={(event) => onChange(event.target.checked)}
        aria-label={label}
        aria-describedby={describedBy}
      />
      <span className="settings-switch-track">
        <span className="settings-switch-thumb" />
      </span>
    </label>
  );
}

export default function SettingsModal({
  isOpen,
  onClose,
  initialTab = "general",
  initialEqualizerView = "page",
}: Props) {
  const [activeTab, setActiveTab] = useState<SettingsTab>(initialTab);
  const [artworkCacheSize, setArtworkCacheSize] = useState(0);
  const [clearedHistory, setClearedHistory] = useState(false);
  const [clearedArtwork, setClearedArtwork] = useState(false);
  const [pendingStorageClear, setPendingStorageClear] = useState<
    "history" | "all" | null
  >(null);
  const [equalizerView, setEqualizerView] = useState<EqualizerView>("page");
  const skipNextViewResetRef = useRef(false);
  const addToast = useToastStore((s) => s.addToast);
  const settingsBodyRef = useRef<HTMLDivElement>(null);

  const refreshStats = useCallback(() => {
    setArtworkCacheSize(getArtworkCacheSize());
  }, []);

  useEffect(() => {
    if (isOpen) {
      refreshStats();
      setClearedHistory(false);
      setClearedArtwork(false);
      skipNextViewResetRef.current = true;
      setActiveTab(initialTab);
      setEqualizerView(initialEqualizerView);
    }
  }, [initialEqualizerView, initialTab, isOpen, refreshStats]);

  useEffect(() => {
    if (skipNextViewResetRef.current) {
      skipNextViewResetRef.current = false;
      return;
    }
    setEqualizerView("page");
  }, [activeTab]);

  if (!isOpen) return null;

  const performClearHistory = async () => {
    try {
      await clearPlayHistory();
      useHistoryRevisionStore.getState().bumpHistoryRevision();
      setClearedHistory(true);
      addToast("Play history cleared", "success");
    } catch (error) {
      notifyActionFailure(error, "Couldn't clear play history.");
    }
  };

  const handleClearArtwork = async () => {
    try {
      await invalidateArtwork();
      setArtworkCacheSize(0);
      setClearedArtwork(true);
      addToast("Artwork cache cleared", "success");
    } catch (error) {
      notifyActionFailure(error, "Couldn't clear the artwork cache.");
    }
  };

  const handleClearWaveforms = async () => {
    try {
      await clearWaveformCache();
      forgetWaveforms();
      addToast("Waveform cache cleared", "success");
    } catch (error) {
      notifyActionFailure(error, "Couldn't clear the waveform cache.");
    }
  };

  const performClearAll = async () => {
    let historyCleared = false;
    let artworkCleared = false;
    try {
      await clearPlayHistory();
      // History is gone even if the artwork step below fails, so invalidate
      // history views immediately instead of waiting for the whole clear.
      historyCleared = true;
      useHistoryRevisionStore.getState().bumpHistoryRevision();
      setClearedHistory(true);
      await invalidateArtwork();
      setArtworkCacheSize(0);
      setClearedArtwork(true);
      artworkCleared = true;
      await clearWaveformCache();
      forgetWaveforms();
      addToast("All caches cleared", "success");
    } catch (error) {
      if (artworkCleared) {
        notifyActionFailure(
          error,
          "Play history and artwork cleared, but the waveform cache couldn't be cleared.",
        );
      } else if (historyCleared) {
        notifyActionFailure(
          error,
          "Play history cleared, but the artwork cache couldn't be cleared.",
        );
      } else {
        notifyActionFailure(error, "Couldn't clear the caches.");
      }
    }
  };

  const handleClearHistory = () => setPendingStorageClear("history");
  const handleClearAll = () => setPendingStorageClear("all");
  const confirmStorageClear = () => {
    const action = pendingStorageClear;
    setPendingStorageClear(null);
    if (action === "history") void performClearHistory();
    if (action === "all") void performClearAll();
  };

  const isMatchPage = activeTab === "equalizer" && equalizerView !== "page";

  return createPortal(
    <AccessibleDialog
      ariaLabel={isMatchPage ? "Match my headphones" : "Settings"}
      overlayClassName="modal-overlay"
      contentClassName={`settings-modal glass-panel-heavy${isMatchPage ? " settings-modal--match" : activeTab === "equalizer" ? " settings-modal--equalizer" : ""}`}
      onClose={onClose}
    >
      {!isMatchPage && (
        <aside className="settings-sidebar">
          <div className="settings-sidebar-title">Settings</div>
          <nav className="settings-nav">
            {NAV_ITEMS.map((item) => (
              <button
                type="button"
                key={item.id}
                className={`settings-nav-item${activeTab === item.id ? " active" : ""}`}
                onClick={() => setActiveTab(item.id)}
              >
                {item.icon}
                <span>{item.label}</span>
              </button>
            ))}
          </nav>
        </aside>
      )}

      {/* Content */}
      <div className="settings-content">
        {/* The matching views bring their own header. */}
        {!isMatchPage && (
          <div className="settings-content-header">
            <div className="settings-content-header-left">
              <h2>{NAV_ITEMS.find((i) => i.id === activeTab)?.label}</h2>
            </div>
            <button
              type="button"
              className="icon-btn settings-close"
              aria-label="Close settings"
              onClick={onClose}
              title="Close"
            >
              <X size={18} />
            </button>
          </div>
        )}

        <div className="settings-body-wrapper scrollbar-host">
          <div className="settings-body" ref={settingsBodyRef}>
            {activeTab === "general" && (
              <GeneralTab onOpenEqualizer={() => setActiveTab("equalizer")} />
            )}
            {activeTab === "appearance" && <AppearanceTab />}
            {activeTab === "equalizer" && (
              <EqualizerTab
                view={equalizerView}
                onViewChange={setEqualizerView}
                onClose={onClose}
              />
            )}
            {activeTab === "storage" && (
              <StorageTab
                artworkCacheSize={artworkCacheSize}
                clearedHistory={clearedHistory}
                clearedArtwork={clearedArtwork}
                onClearHistory={handleClearHistory}
                onClearArtwork={handleClearArtwork}
                onClearAll={handleClearAll}
                onClearWaveforms={handleClearWaveforms}
              />
            )}
            {activeTab === "shortcuts" && <ShortcutsTab />}
            {activeTab === "advanced" && <AdvancedTab />}
            {activeTab === "about" && <AboutTab />}
          </div>
          {!isMatchPage && <CustomScrollbar scrollRef={settingsBodyRef} />}
        </div>
      </div>
      {pendingStorageClear && (
        <ConfirmDialog
          title={
            pendingStorageClear === "history"
              ? "Clear play history?"
              : "Clear all stored data?"
          }
          description={
            pendingStorageClear === "history"
              ? "This permanently removes all listens and the play history used by Recently Played and Top Artists. This cannot be undone."
              : "This permanently removes all listens and play history and clears cached artwork and waveforms. This cannot be undone."
          }
          confirmLabel={
            pendingStorageClear === "history" ? "Clear history" : "Clear all"
          }
          onConfirm={confirmStorageClear}
          onCancel={() => setPendingStorageClear(null)}
        />
      )}
    </AccessibleDialog>,
    document.body,
  );
}

// ── General tab ───────────────────────────────────────────────────────────────

interface GeneralTabProps {
  onOpenEqualizer: () => void;
}

function GeneralTab({ onOpenEqualizer }: GeneralTabProps) {
  const closeToTray = useSettingsStore((s) => s.closeToTray);
  const setCloseToTray = useSettingsStore((s) => s.setCloseToTray);
  const exponentialVolume = useSettingsStore((s) => s.exponentialVolume);
  const setExponentialVolume = useSettingsStore((s) => s.setExponentialVolume);
  const soundCheckEnabled = useSettingsStore((s) => s.soundCheckEnabled);
  const setSoundCheckEnabled = useSettingsStore((s) => s.setSoundCheckEnabled);
  const soundCheckTargetLufs = useSettingsStore((s) => s.soundCheckTargetLufs);
  const setSoundCheckTargetLufs = useSettingsStore(
    (s) => s.setSoundCheckTargetLufs,
  );
  const discordRpcEnabled = useSettingsStore((s) => s.discordRpcEnabled);
  const setDiscordRpcEnabled = useSettingsStore((s) => s.setDiscordRpcEnabled);
  const discordRpcQualityEnabled = useSettingsStore(
    (s) => s.discordRpcQualityEnabled,
  );
  const setDiscordRpcQualityEnabled = useSettingsStore(
    (s) => s.setDiscordRpcQualityEnabled,
  );

  return (
    <div className="settings-panel-list">
      <section className="settings-panel-group">
        <h3 className="settings-panel-title">Application</h3>
        <div className="settings-panel-controls">
          <div className="settings-select-row">
            <div>
              <div className="settings-select-label">When closing Viby</div>
              <div className="settings-control-desc">
                {closeToTray
                  ? "Viby continues playing from the system tray."
                  : "Viby stops playback and exits completely."}
              </div>
            </div>
            <div
              className="settings-segmented"
              role="group"
              aria-label="When closing Viby"
            >
              <button
                type="button"
                className={closeToTray ? "active" : ""}
                onClick={() => setCloseToTray(true)}
              >
                Background
              </button>
              <button
                type="button"
                className={!closeToTray ? "active" : ""}
                onClick={() => setCloseToTray(false)}
              >
                Close
              </button>
            </div>
          </div>
          <div className="settings-select-row">
            <div>
              <label className="settings-select-label settings-select-label--icon">
                <MessageSquare size={14} />
                Discord Rich Presence
              </label>
              <div className="settings-control-desc" id="discord-privacy">
                Shares your track, artist, album and playback status with
                Discord. For artwork and links, Viby sends the album name, track
                or album artist, and store country code to Apple’s iTunes Search
                API when needed.
              </div>
            </div>
            <SettingsSwitch
              checked={discordRpcEnabled}
              onChange={setDiscordRpcEnabled}
              label="Discord Rich Presence"
              describedBy="discord-privacy"
            />
          </div>
          {discordRpcEnabled && (
            <div className="settings-select-row">
              <div>
                <label className="settings-select-label">
                  Show playback quality
                </label>
                <div className="settings-control-desc">
                  Display audio quality in your Discord status (e.g. Lossless •
                  16-bit • 44.1 kHz).
                </div>
              </div>
              <SettingsSwitch
                checked={discordRpcQualityEnabled}
                onChange={setDiscordRpcQualityEnabled}
                label="Show playback quality"
              />
            </div>
          )}
        </div>
      </section>

      <section className="settings-panel-group">
        <h3 className="settings-panel-title">Playback</h3>
        <div className="settings-panel-controls">
          <div className="settings-select-row">
            <div>
              <label className="settings-select-label">Sound Check</label>
              <div className="settings-control-desc">
                Normalize volume across tracks without compression.
              </div>
            </div>
            <SettingsSwitch
              checked={soundCheckEnabled}
              onChange={setSoundCheckEnabled}
              label="Sound Check"
            />
          </div>
          {soundCheckEnabled && (
            <div className="settings-select-row">
              <label className="settings-select-label">Target loudness</label>
              <div
                className="settings-segmented"
                role="group"
                aria-label="Target loudness"
              >
                {[-24, -20, -16, -12, -8].map((value) => (
                  <button
                    key={value}
                    type="button"
                    className={soundCheckTargetLufs === value ? "active" : ""}
                    onClick={() => setSoundCheckTargetLufs(value)}
                  >
                    {value}
                  </button>
                ))}
              </div>
            </div>
          )}
          <div className="settings-select-row">
            <label className="settings-select-label">Volume slider curve</label>
            <div
              className="settings-segmented"
              role="group"
              aria-label="Volume slider curve"
            >
              {[
                { label: "Linear", exponential: false },
                { label: "Natural", exponential: true },
              ].map((option) => (
                <button
                  key={option.label}
                  type="button"
                  className={
                    exponentialVolume === option.exponential ? "active" : ""
                  }
                  onClick={() => {
                    // Preserve loudness: rebase the display volumes to the
                    // new curve (same backend amplitudes) before flipping
                    // the setting, then send the rebased display volume so
                    // the backend amplitude does not jump.
                    const displayVolume = usePlayerStore
                      .getState()
                      .rebaseVolumeForCurve(
                        exponentialVolume,
                        option.exponential,
                      );
                    setExponentialVolume(option.exponential);
                    setRustVolume(displayVolume, { immediate: true }).catch(
                      (err) => {
                        notifyActionFailure(
                          err,
                          "Couldn't apply the volume slider curve.",
                        );
                        console.error("Failed to set volume on backend:", err);
                      },
                    );
                  }}
                >
                  {option.label}
                </button>
              ))}
            </div>
          </div>
          <button
            className="settings-navigation-row"
            type="button"
            onClick={onOpenEqualizer}
          >
            <span className="settings-select-label">Equalizer</span>
            <span className="settings-navigation-action">
              Open
              <ChevronRight size={14} />
            </span>
          </button>
        </div>
      </section>
    </div>
  );
}

function AdvancedTab() {
  const gpuAcceleration = useSettingsStore((s) => s.gpuAcceleration);
  const setGpuAcceleration = useSettingsStore((s) => s.setGpuAcceleration);
  const reduceVisualEffects = useSettingsStore((s) => s.reduceVisualEffects);
  const setReduceVisualEffects = useSettingsStore(
    (s) => s.setReduceVisualEffects,
  );
  const rendererSuspensionEnabled = useSettingsStore(
    (s) => s.rendererSuspensionEnabled,
  );
  const setRendererSuspensionEnabled = useSettingsStore(
    (s) => s.setRendererSuspensionEnabled,
  );
  const diagnosticsEnabled = useSettingsStore((s) => s.diagnosticsEnabled);
  const setDiagnosticsEnabled = useSettingsStore(
    (s) => s.setDiagnosticsEnabled,
  );
  const initialGpuAcceleration = useRef(gpuAcceleration);
  const [restartRequired, setRestartRequired] = useState(false);

  const handleCopyDiagnostics = async () => {
    try {
      const snapshot = await getDiagnosticsSnapshot();
      await navigator.clipboard.writeText(JSON.stringify(snapshot, null, 2));
      useToastStore
        .getState()
        .addToast("Diagnostics snapshot copied", "success");
    } catch (error) {
      notifyActionFailure(error, "Couldn't copy the diagnostics snapshot.");
    }
  };

  const handleDownloadDiagnostics = async () => {
    try {
      const snapshot = await getDiagnosticsSnapshot();
      const blob = new Blob([JSON.stringify(snapshot, null, 2)], {
        type: "application/json",
      });
      const url = URL.createObjectURL(blob);
      const link = document.createElement("a");
      link.href = url;
      link.download = "viby-diagnostics.json";
      document.body.appendChild(link);
      link.click();
      link.remove();
      URL.revokeObjectURL(url);
      useToastStore
        .getState()
        .addToast("Diagnostics snapshot downloaded", "success");
    } catch (error) {
      notifyActionFailure(error, "Couldn't download the diagnostics snapshot.");
    }
  };

  return (
    <div className="settings-panel-list">
      <section className="settings-panel-group">
        <h3 className="settings-panel-title">Rendering</h3>
        <div className="settings-panel-controls">
          <div className="settings-select-row">
            <div>
              <div className="settings-select-label">Reduce visual effects</div>
              <div className="settings-control-desc">
                Uses opaque surfaces and disables animation and blur.
              </div>
            </div>
            <SettingsSwitch
              checked={reduceVisualEffects}
              onChange={setReduceVisualEffects}
              label="Reduce visual effects"
            />
          </div>
          <div className="settings-select-row">
            <div>
              <div className="settings-select-label">GPU acceleration</div>
              <div className="settings-control-desc">
                Disable only when troubleshooting rendering issues.
              </div>
            </div>
            <SettingsSwitch
              checked={gpuAcceleration}
              onChange={(enabled) => {
                void setGpuAcceleration(enabled).then((succeeded) => {
                  if (!succeeded) return;
                  setRestartRequired(
                    enabled !== initialGpuAcceleration.current,
                  );
                  useToastStore
                    .getState()
                    .addToast(
                      "GPU acceleration updated. Restart the app to apply changes.",
                      "success",
                    );
                });
              }}
              label="GPU acceleration"
            />
          </div>
          {isLinux && (
            <div className="settings-select-row">
              <div>
                <div className="settings-select-label">
                  Suspend renderer in background
                </div>
                <div className="settings-control-desc">
                  Releases WebKit memory while Viby is hidden. The interface
                  reloads when reopened.
                </div>
              </div>
              <SettingsSwitch
                checked={rendererSuspensionEnabled}
                onChange={setRendererSuspensionEnabled}
                label="Suspend renderer in background"
              />
            </div>
          )}
        </div>
        {restartRequired && (
          <p className="settings-panel-note settings-panel-note--restart">
            Restart Viby to apply this change.
          </p>
        )}
      </section>

      <section className="settings-panel-group">
        <h3 className="settings-panel-title">Diagnostics</h3>
        <div className="settings-panel-controls">
          <div className="settings-select-row">
            <div>
              <div className="settings-select-label">Record diagnostics</div>
              <div className="settings-control-desc" id="diagnostics-privacy">
                Off by default. Records event kinds, timings, and counts — never
                track titles, file paths, or search queries. Nothing is sent:
                the recording stays on this device.
              </div>
            </div>
            <SettingsSwitch
              checked={diagnosticsEnabled}
              onChange={setDiagnosticsEnabled}
              label="Record diagnostics"
              describedBy="diagnostics-privacy"
            />
          </div>
          <div className="settings-diagnostics-actions">
            <p
              className="settings-control-desc settings-diagnostics-hint"
              id="diagnostics-export-hint"
            >
              {diagnosticsEnabled
                ? "Copy or download the recording to share it yourself, for example in a bug report. Turning recording off clears it."
                : "Turn on Record diagnostics to copy or download a recording."}
            </p>
            <button
              type="button"
              className="btn-diagnostics-export"
              disabled={!diagnosticsEnabled}
              aria-describedby="diagnostics-export-hint"
              onClick={() => void handleCopyDiagnostics()}
            >
              <Copy size={14} /> Copy diagnostics JSON
            </button>
            <button
              type="button"
              className="btn-diagnostics-export"
              disabled={!diagnosticsEnabled}
              aria-describedby="diagnostics-export-hint"
              onClick={() => void handleDownloadDiagnostics()}
            >
              <Download size={14} /> Download diagnostics JSON
            </button>
          </div>
        </div>
      </section>
    </div>
  );
}

function AboutTab() {
  const [appInfo, setAppInfo] = useState({ name: "Viby", version: "" });

  useEffect(() => {
    Promise.all([getName(), getVersion()])
      .then(([name, version]) => setAppInfo({ name, version }))
      .catch((error) =>
        console.error("Failed to load app information:", error),
      );
  }, []);

  return (
    <div className="settings-panel-list">
      <section className="settings-panel-group">
        <h3 className="settings-panel-title">Application</h3>
        <div className="settings-about settings-about--detailed">
          <div className="settings-about-identity">
            <div className="settings-about-logo-wrap">
              <Logo className="settings-about-logo" aria-hidden="true" />
            </div>
            <div className="settings-about-heading">
              <div className="settings-about-name">{appInfo.name}</div>
              <div className="settings-about-tagline">
                Viby is beyond your player.
              </div>
              {appInfo.version && (
                <div className="settings-about-version">
                  Version {appInfo.version}
                </div>
              )}
            </div>
          </div>
          <div className="settings-about-desc">
            A lightweight, local-first music player with a responsive interface
            and a high-performance Rust audio engine.
          </div>
        </div>
      </section>

      <section className="settings-panel-group">
        <h3 className="settings-panel-title">Details</h3>
        <div className="settings-panel-content">
          <h4 className="settings-panel-content-title">
            Built For Your Library
          </h4>
          <p className="settings-about-copy">
            Viby provides gapless playback, quick library indexing, flexible
            equalizers, and a customizable interface across macOS, Windows, and
            Linux.
          </p>
          <h4 className="settings-panel-content-title">Technology</h4>
          <div className="settings-about-stack">
            Tauri 2 · React · TypeScript · Rust · SQLite
          </div>
          <div className="settings-info-row">
            <Info size={14} className="text-tertiary" />
            <span>
              Playback and library searches work offline. Enabling Discord Rich
              Presence shares listening activity with Discord and uses Apple’s
              iTunes Search API for album covers and links. If you download EQ
              measurements, Viby gets the PEQHUB database from GitHub and stores
              it on this device for offline use.
            </span>
          </div>
          <h4 className="settings-panel-content-title settings-panel-content-title--subtle">
            License
          </h4>
          <div className="settings-license-box">
            <div className="settings-info-row settings-info-row--license">
              <Info size={14} className="text-tertiary" />
              <span>
                Viby is licensed under GPL-3.0-only. The full license text is
                included in the project root `LICENSE` file.
              </span>
            </div>
          </div>
        </div>
      </section>
    </div>
  );
}

// ── Appearance tab ────────────────────────────────────────────────────────────

function AppearanceTab() {
  const showTitlebarEq = useSettingsStore((s) => s.showTitlebarEq);
  const setShowTitlebarEq = useSettingsStore((s) => s.setShowTitlebarEq);
  const showTitlebarName = useSettingsStore((s) => s.showTitlebarName);
  const setShowTitlebarName = useSettingsStore((s) => s.setShowTitlebarName);

  return (
    <div className="settings-panel-list">
      <section className="settings-panel-group">
        <h3 className="settings-panel-title">Window</h3>
        <div className="settings-panel-controls settings-group">
          <div className="settings-select-row">
            <label className="settings-select-label">Titlebar app name</label>
            <SettingsSwitch
              checked={showTitlebarName}
              onChange={setShowTitlebarName}
              label="Titlebar app name"
            />
          </div>

          <div
            className={`settings-select-row settings-sub-row ${!showTitlebarName ? "disabled" : ""}`}
          >
            <label className="settings-select-label">
              Titlebar music visualizer
            </label>
            <SettingsSwitch
              checked={showTitlebarEq}
              onChange={setShowTitlebarEq}
              label="Titlebar music visualizer"
              disabled={!showTitlebarName}
            />
          </div>
        </div>
      </section>

      <section className="settings-panel-group">
        <h3 className="settings-panel-title">Theme</h3>
        <ThemePicker />
      </section>
    </div>
  );
}

// ── Storage tab ───────────────────────────────────────────────────────────────

interface StorageTabProps {
  artworkCacheSize: number;
  clearedHistory: boolean;
  clearedArtwork: boolean;
  onClearHistory: () => void;
  onClearArtwork: () => void;
  onClearAll: () => void;
  onClearWaveforms: () => void;
}

function StorageTab({
  artworkCacheSize,
  clearedHistory,
  clearedArtwork,
  onClearHistory,
  onClearArtwork,
  onClearAll,
  onClearWaveforms,
}: StorageTabProps) {
  const { preferences, busy, save, error, load } = useHistoryPreferences();
  const [recording, privateSession] = preferences ?? [false, false];
  return (
    <div className="settings-panel-list">
      <section className="settings-panel-group">
        <h3 className="settings-panel-title">Listening history</h3>
        <div className="settings-select-row">
          <div>
            <div className="settings-select-label">
              Record listening history
            </div>
            <div className="settings-control-desc" id="history-description">
              Save song details, local start time, time listened and how each
              listen ended on this device until you clear history, even after
              removing a song. Turning recording off keeps past history.
              Recording resumes with the next song when enabled.
            </div>
          </div>
          <SettingsSwitch
            label="Record listening history"
            describedBy="history-description"
            checked={recording}
            disabled={!preferences || busy}
            onChange={(value) => void save(value, privateSession)}
          />
        </div>
        <div className="settings-select-row">
          <div>
            <div className="settings-select-label">Private Session</div>
            <div className="settings-control-desc" id="private-description">
              Pause both recent plays and listening history until you turn this
              off or quit Viby. Discord and system media controls are separate.
            </div>
          </div>
          <SettingsSwitch
            label="Private Session"
            describedBy="private-description"
            checked={privateSession}
            disabled={!preferences || busy}
            onChange={(value) => void save(recording, value)}
          />
        </div>
        {error && (
          <div role="alert">
            {error}
            {!preferences && (
              <button type="button" onClick={() => void load()}>
                Retry
              </button>
            )}
          </div>
        )}
      </section>
      <section className="settings-panel-group">
        <h3 className="settings-panel-title">Stored Data</h3>
        <div className="storage-panel">
          <div className="cache-item">
            <div className="cache-item-icon">
              <Database size={18} />
            </div>
            <div className="cache-item-info">
              <div className="cache-item-name">Play history</div>
              <div className="cache-item-desc">
                Powers Recently Played and Top Artists.
              </div>
              <div className="cache-item-badge">
                All listens · Up to 5,000 recent starts
              </div>
            </div>
            <div className="cache-item-action">
              {clearedHistory ? (
                <button type="button" className="btn-cache-clear" disabled>
                  <CheckCircle2 size={16} /> Cleared
                </button>
              ) : (
                <button
                  type="button"
                  className="btn-cache-clear"
                  onClick={onClearHistory}
                >
                  <Trash2 size={14} /> Clear
                </button>
              )}
            </div>
          </div>

          <div className="cache-item">
            <div className="cache-item-icon">
              <Image size={18} />
            </div>
            <div className="cache-item-info">
              <div className="cache-item-name">Artwork cache</div>
              <div className="cache-item-desc">
                Keeps decoded artwork ready for faster display.
              </div>
              <div className="cache-item-badge cache-item-badge--session">
                Session · {artworkCacheSize} cached entries
              </div>
            </div>
            <div className="cache-item-action">
              {clearedArtwork ? (
                <div className="cache-cleared-indicator">
                  <CheckCircle2 size={16} /> Cleared
                </div>
              ) : (
                <button
                  type="button"
                  className="btn-cache-clear"
                  onClick={onClearArtwork}
                  disabled={artworkCacheSize === 0}
                >
                  <Trash2 size={14} /> Clear
                </button>
              )}
            </div>
          </div>

          <div className="cache-item">
            <div className="cache-item-icon">
              <HardDrive size={18} />
            </div>
            <div className="cache-item-info">
              <div className="cache-item-name">Waveform cache</div>
              <div className="cache-item-desc">
                Saved song shapes and bass, mid and treble levels. Viby rebuilds
                them as needed.
              </div>
            </div>
            <div className="cache-item-action">
              <button
                type="button"
                className="btn-cache-clear"
                aria-label="Clear waveform cache"
                onClick={onClearWaveforms}
              >
                <Trash2 size={14} /> Clear
              </button>
            </div>
          </div>

          <div className="cache-clear-all-row">
            <button
              type="button"
              className="btn-cache-clear-all"
              onClick={onClearAll}
            >
              <Trash2 size={15} />
              Clear all
            </button>
          </div>
        </div>
        <p className="settings-panel-note">
          Clearing stored data does not affect your library or playlists.
        </p>
      </section>
    </div>
  );
}

// ── Shortcuts tab ─────────────────────────────────────────────────────────────

function ShortcutsTab() {
  const modKey = getModifierLabel(navigator.userAgent);

  const shortcutGroups = [
    {
      category: "Application",
      shortcuts: [
        { action: "Quit app", keys: [modKey, "Q"] },
        { action: "Close active modal", keys: ["Esc"] },
      ],
    },
    {
      category: "Playback",
      shortcuts: [
        { action: "Play / Pause", keys: ["Space"] },
        { action: "Seek backward 5 seconds", keys: [modKey, "Shift", "←"] },
        { action: "Seek forward 5 seconds", keys: [modKey, "Shift", "→"] },
        { action: "Next track", keys: [modKey, "→"] },
        { action: "Restart / previous track", keys: [modKey, "←"] },
        { action: "Volume up", keys: [modKey, "↑"] },
        { action: "Volume down", keys: [modKey, "↓"] },
      ],
    },
    {
      category: "Navigation",
      shortcuts: [
        {
          action: "Search all songs, albums, and artists",
          keys: [modKey, "K"],
        },
        {
          action: "Filter the current Songs, Albums, or Artists list",
          keys: ["/"],
        },
      ],
    },
  ];

  return (
    <div className="shortcuts-groups">
      {shortcutGroups.map((group) => (
        <section className="settings-panel-group" key={group.category}>
          <h3 className="settings-panel-title">{group.category}</h3>
          <div className="shortcuts-group">
            {group.shortcuts.map((shortcut) => (
              <div className="shortcut-row" key={shortcut.action}>
                <span className="shortcut-action">{shortcut.action}</span>
                <span className="shortcut-keys">
                  {shortcut.keys.map((key, index) => (
                    <span
                      className="shortcut-key-part"
                      key={`${shortcut.action}-${key}`}
                    >
                      {index > 0 && (
                        <span className="shortcut-key-plus">+</span>
                      )}
                      <kbd className="shortcuts-key-cap">{key}</kbd>
                    </span>
                  ))}
                </span>
              </div>
            ))}
          </div>
        </section>
      ))}
    </div>
  );
}
