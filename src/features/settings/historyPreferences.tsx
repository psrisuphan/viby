import { useEffect } from "react";
import { create } from "zustand";
import {
  configureHistory,
  historyPreferences,
} from "../../infrastructure/ipc/tauri";

interface HistoryState {
  preferences?: [
    recording: boolean,
    privateSession: boolean,
    disclosed: boolean,
  ];
  busy: boolean;
  error?: string;
  load: () => Promise<void>;
  save: (recording: boolean, privateSession: boolean) => Promise<void>;
}

const useHistory = create<HistoryState>((set, get) => ({
  busy: false,
  async load() {
    if (get().busy || get().preferences) return;
    set({ busy: true, error: undefined });
    try {
      set({ preferences: await historyPreferences() });
    } catch {
      set({ error: "Couldn't load listening history settings." });
    } finally {
      set({ busy: false });
    }
  },
  async save(recording, privateSession) {
    if (get().busy) return;
    set({ busy: true, error: undefined });
    try {
      await configureHistory(recording, privateSession);
      set({ preferences: [recording, privateSession, true] });
    } catch {
      set({
        error:
          "Couldn't save this change. Your previous history settings still apply.",
      });
    } finally {
      set({ busy: false });
    }
  },
}));

export function useHistoryPreferences() {
  const state = useHistory();
  const { load } = state;
  useEffect(() => {
    void load();
  }, [load]);
  return state;
}

export function HistoryNotice() {
  const { preferences, busy, error, save, load } = useHistoryPreferences();
  if (!preferences)
    return error ? (
      <div className="app-status-banner" role="alert">
        {error}
        <button
          type="button"
          className="app-status-dismiss"
          onClick={() => void load()}
        >
          Retry
        </button>
      </div>
    ) : null;
  const [recording, privateSession, disclosed] = preferences;
  if (disclosed && !privateSession) return null;
  return (
    <div className="app-status-banner app-status-banner--notice">
      <span className="app-status-message" role="status">
        {privateSession
          ? "Private Session is on. Listening history is paused until you end it or quit Viby."
          : "Listening history is on. Viby now saves song details, local start time, time listened and how each listen ended on this device until you clear history in Settings → Storage."}
        {error && <span role="alert"> {error}</span>}
      </span>
      {privateSession ? (
        <button
          type="button"
          className="app-status-dismiss"
          disabled={busy}
          onClick={() => void save(recording, false)}
        >
          End session
        </button>
      ) : (
        <>
          <button
            type="button"
            className="app-status-dismiss"
            disabled={busy}
            onClick={() => void save(false, false)}
          >
            Turn off
          </button>
          <button
            type="button"
            className="app-status-dismiss"
            disabled={busy}
            onClick={() => void save(true, false)}
          >
            Keep on
          </button>
        </>
      )}
    </div>
  );
}
