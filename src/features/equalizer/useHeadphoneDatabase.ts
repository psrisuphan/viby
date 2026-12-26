import { useCallback, useEffect, useRef, useState } from "react";
import {
  addHeadphoneMeasurement,
  type TargetCurve,
} from "../../infrastructure/ipc/tauri";
import { useToastStore } from "../../shared/state/toastStore";
import { notifyActionFailure } from "../../shared/utils/actionFeedback";
import {
  clearCachedDatabase,
  downloadDatabase,
  fetchManifest,
  isDatabaseDownloaded,
  loadDeviceCurvePoints,
  type OnlineDevice,
} from "./onlineDb";

export const MAX_RESULTS = 50;

/** The name a measurement from the database is saved under. */
export const getDeviceCurveName = (device: OnlineDevice) =>
  `${device.brand} ${device.name} (${device.source})`;

/** True when every word typed appears somewhere in the text. */
export function matchesSearch(text: string, query: string): boolean {
  const lower = text.toLowerCase();
  return query
    .toLowerCase()
    .split(/\s+/)
    .every((word) => lower.includes(word));
}

/**
 * The downloadable list of headphone measurements. Closing whatever shows it
 * (`active` false, or unmounting) stops a running download.
 */
export function useHeadphoneDatabase(active: boolean) {
  // null until the first check finishes.
  const [downloaded, setDownloaded] = useState<boolean | null>(null);
  const [isDownloading, setIsDownloading] = useState(false);
  const [progress, setProgress] = useState(0);
  const [devices, setDevices] = useState<OnlineDevice[]>([]);
  const [loadingDevices, setLoadingDevices] = useState(false);
  const [loadFailed, setLoadFailed] = useState(false);
  const [importingId, setImportingId] = useState<string | null>(null);
  const downloadRef = useRef<AbortController | null>(null);
  // Changes on every load and on close, so late results are dropped.
  const loadIdRef = useRef(0);

  const loadDevices = useCallback(async (): Promise<boolean> => {
    const id = ++loadIdRef.current;
    setLoadingDevices(true);
    setLoadFailed(false);
    try {
      const list = await fetchManifest();
      if (id !== loadIdRef.current) return false;
      setDevices(list);
      return true;
    } catch (err) {
      if (id !== loadIdRef.current) return false;
      console.error("Failed to load search manifest:", err);
      setLoadFailed(true);
      notifyActionFailure(err, "Failed to load search manifest");
      return false;
    } finally {
      if (id === loadIdRef.current) setLoadingDevices(false);
    }
  }, []);

  useEffect(() => {
    if (!active) return;
    let open = true;
    void isDatabaseDownloaded().then((isDownloaded) => {
      if (!open) return;
      setDownloaded(isDownloaded);
      if (isDownloaded) void loadDevices();
    });
    return () => {
      open = false;
      loadIdRef.current += 1;
      downloadRef.current?.abort();
      downloadRef.current = null;
      setIsDownloading(false);
      setLoadingDevices(false);
    };
  }, [active, loadDevices]);

  const download = async () => {
    downloadRef.current?.abort();
    const controller = new AbortController();
    downloadRef.current = controller;
    const { signal } = controller;
    setIsDownloading(true);
    setProgress(0);
    try {
      await downloadDatabase(
        (percent) => {
          if (!signal.aborted) setProgress(percent);
        },
        { signal },
      );
      if (signal.aborted) return;
      setDownloaded(true);
      if (!(await loadDevices()) || signal.aborted) return;
      useToastStore
        .getState()
        .addToast("Database downloaded successfully", "success");
    } catch (err) {
      if (signal.aborted) return;
      console.error(err);
      notifyActionFailure(err, "Failed to download database");
    } finally {
      if (downloadRef.current === controller) {
        downloadRef.current = null;
        setIsDownloading(false);
      }
    }
  };

  const clear = async (): Promise<boolean> => {
    try {
      await clearCachedDatabase();
      setDownloaded(false);
      setDevices([]);
      useToastStore
        .getState()
        .addToast("Cache cleared successfully", "success");
      return true;
    } catch (err) {
      console.error(err);
      notifyActionFailure(err, "Failed to clear cache");
      return false;
    }
  };

  /** Save one measurement to Viby. Null when it failed (already reported). */
  const importDevice = async (
    device: OnlineDevice,
  ): Promise<TargetCurve | null> => {
    setImportingId(device.id);
    try {
      const points = await loadDeviceCurvePoints(device.id);
      return await addHeadphoneMeasurement(getDeviceCurveName(device), points);
    } catch (err) {
      console.error(err);
      notifyActionFailure(err, "Failed to import curve");
      return null;
    } finally {
      setImportingId(null);
    }
  };

  const search = (query: string): OnlineDevice[] =>
    query.trim() === ""
      ? []
      : devices.filter((device) =>
          matchesSearch(
            `${device.brand} ${device.name} ${device.source}`,
            query.trim(),
          ),
        );

  return {
    downloaded,
    isDownloading,
    progress,
    devices,
    loadingDevices,
    loadFailed,
    retry: loadDevices,
    importingId,
    download,
    clear,
    importDevice,
    search,
  };
}
