import "./CrashScreen.css";

interface CrashScreenProps {
  title: string;
  description: string;
  /** Fills the window instead of the surrounding content area. */
  fullWindow?: boolean;
  onRetry?: () => void;
  onReload?: () => void;
}

/** Shown when rendering fails, so it must not depend on any app state. */
export default function CrashScreen({
  title,
  description,
  fullWindow = false,
  onRetry,
  onReload = () => window.location.reload(),
}: CrashScreenProps) {
  // The titlebar is gone with the rest of the app, so the window stays movable.
  const dragRegion = fullWindow || undefined;

  return (
    <div
      className={`crash-screen${fullWindow ? " crash-screen--window" : ""}`}
      role="alert"
      data-tauri-drag-region={dragRegion}
    >
      <h2 data-tauri-drag-region={dragRegion}>{title}</h2>
      <p data-tauri-drag-region={dragRegion}>{description}</p>
      <div className="crash-screen-actions" data-tauri-no-drag>
        {onRetry && (
          <button type="button" className="btn btn-primary" onClick={onRetry}>
            Try again
          </button>
        )}
        <button
          type="button"
          className={`btn ${onRetry ? "btn-ghost" : "btn-primary"}`}
          onClick={onReload}
        >
          Reload
        </button>
      </div>
    </div>
  );
}
