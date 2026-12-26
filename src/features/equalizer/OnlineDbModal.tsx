// Copyright (c) 2026 Bukutsu
// SPDX-License-Identifier: GPL-3.0-only

import { Download, Loader2, Plus, Search, Trash2, X } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import {
  addHeadphoneMeasurement,
  type TargetCurve,
} from "../../infrastructure/ipc/tauri";
import AccessibleDialog from "../../shared/components/AccessibleDialog";
import ConfirmDialog from "../../shared/components/ConfirmDialog";
import CustomScrollbar from "../../shared/components/CustomScrollbar";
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
// This window shares the search dialog's layout, and may open before Search.
import "../search/SearchModal.css";
import "./OnlineDbModal.css";

const MAX_RESULTS = 50;

interface Props {
  isOpen: boolean;
  onClose: () => void;
  onMeasurementAdded: (curve: TargetCurve) => void;
}

export default function OnlineDbModal({
  isOpen,
  onClose,
  onMeasurementAdded,
}: Props) {
  const [downloaded, setDownloaded] = useState(false);
  const [isDownloading, setIsDownloading] = useState(false);
  const [progress, setProgress] = useState(0);
  const [manifest, setManifest] = useState<OnlineDevice[]>([]);
  const [loadingManifest, setLoadingManifest] = useState(false);
  const [searchQuery, setSearchQuery] = useState("");
  const [importingId, setImportingId] = useState<string | null>(null);
  const [isClearCacheConfirmOpen, setIsClearCacheConfirmOpen] = useState(false);
  const listRef = useRef<HTMLDivElement>(null);
  const inputRef = useRef<HTMLInputElement>(null);
  const downloadAbortRef = useRef<AbortController | null>(null);
  const downloadRequestIdRef = useRef(0);
  const manifestRequestIdRef = useRef(0);
  const isMountedRef = useRef(true);
  const isOpenRef = useRef(isOpen);
  isOpenRef.current = isOpen;

  useEffect(() => {
    isMountedRef.current = true;
    return () => {
      isMountedRef.current = false;
    };
  }, []);

  useEffect(() => {
    if (!isOpen) {
      downloadRequestIdRef.current += 1;
      downloadAbortRef.current?.abort();
      downloadAbortRef.current = null;
      manifestRequestIdRef.current += 1;
      setIsDownloading(false);
      setLoadingManifest(false);
      return;
    }
    return () => {
      downloadAbortRef.current?.abort();
      downloadAbortRef.current = null;
      manifestRequestIdRef.current += 1;
    };
  }, [isOpen]);

  const loadManifest = useCallback(async (): Promise<boolean> => {
    const requestId = ++manifestRequestIdRef.current;
    setLoadingManifest(true);
    try {
      const devices = await fetchManifest();
      if (
        requestId !== manifestRequestIdRef.current ||
        !(isMountedRef.current && isOpenRef.current)
      )
        return false;
      setManifest(devices);
      return true;
    } catch (err) {
      if (
        requestId !== manifestRequestIdRef.current ||
        !(isMountedRef.current && isOpenRef.current)
      )
        return false;
      console.error("Failed to load search manifest:", err);
      notifyActionFailure(err, "Failed to load search manifest");
      return false;
    } finally {
      if (requestId === manifestRequestIdRef.current) {
        setLoadingManifest(false);
      }
    }
  }, []);

  const checkDatabase = useCallback(async () => {
    const isDbDownloaded = await isDatabaseDownloaded();
    if (!(isMountedRef.current && isOpenRef.current)) return;
    setDownloaded(isDbDownloaded);
    if (isDbDownloaded) {
      void loadManifest();
    }
  }, [loadManifest]);

  useEffect(() => {
    if (isOpen) {
      void checkDatabase();
    }
  }, [isOpen, checkDatabase]);

  useEffect(() => {
    if (isOpen && downloaded) {
      // Focus input on mount/download complete
      setTimeout(() => inputRef.current?.focus(), 50);
    }
  }, [isOpen, downloaded]);

  if (!isOpen) return null;

  const handleDownload = async () => {
    downloadAbortRef.current?.abort();
    const controller = new AbortController();
    downloadAbortRef.current = controller;
    const requestId = ++downloadRequestIdRef.current;
    setIsDownloading(true);
    setProgress(0);
    try {
      await downloadDatabase(
        (percent) => {
          if (
            requestId === downloadRequestIdRef.current &&
            !controller.signal.aborted
          ) {
            setProgress(percent);
          }
        },
        { signal: controller.signal },
      );
      if (
        controller.signal.aborted ||
        requestId !== downloadRequestIdRef.current
      )
        return;
      setDownloaded(true);
      const manifestLoaded = await loadManifest();
      if (
        controller.signal.aborted ||
        requestId !== downloadRequestIdRef.current ||
        !(isMountedRef.current && isOpenRef.current)
      ) {
        return;
      }
      if (!manifestLoaded) return;
      useToastStore
        .getState()
        .addToast("Database downloaded successfully", "success");
    } catch (err) {
      if (
        controller.signal.aborted ||
        requestId !== downloadRequestIdRef.current
      ) {
        return;
      }
      console.error(err);
      notifyActionFailure(err, "Failed to download database");
    } finally {
      if (requestId === downloadRequestIdRef.current) {
        if (downloadAbortRef.current === controller) {
          downloadAbortRef.current = null;
        }
        setIsDownloading(false);
      }
    }
  };

  const handleClearCache = async () => {
    setIsClearCacheConfirmOpen(false);
    try {
      await clearCachedDatabase();
      setDownloaded(false);
      setManifest([]);
      setSearchQuery("");
      useToastStore
        .getState()
        .addToast("Cache cleared successfully", "success");
    } catch (err) {
      console.error(err);
      notifyActionFailure(err, "Failed to clear cache");
    }
  };

  const handleImport = async (dev: OnlineDevice) => {
    setImportingId(dev.id);
    try {
      const points = await loadDeviceCurvePoints(dev.id);
      const name = `${dev.brand} ${dev.name} (${dev.source})`;
      onMeasurementAdded(await addHeadphoneMeasurement(name, points));
      useToastStore
        .getState()
        .addToast(`Imported ${dev.brand} ${dev.name}`, "success");
    } catch (err) {
      console.error(err);
      notifyActionFailure(err, "Failed to import curve");
    } finally {
      setImportingId(null);
    }
  };

  const searchTokens = searchQuery
    .trim()
    .toLowerCase()
    .split(/\s+/)
    .filter(Boolean);
  const filteredDevices =
    searchTokens.length === 0
      ? []
      : manifest.filter((dev) => {
          const full = `${dev.brand} ${dev.name} ${dev.source}`.toLowerCase();
          return searchTokens.every((token) => full.includes(token));
        });

  const displayDevices = filteredDevices.slice(0, MAX_RESULTS);

  return (
    <AccessibleDialog
      ariaLabel="Online measurements database"
      overlayClassName="modal-overlay animate-fade-in"
      contentClassName="search-modal animate-scale-in glass-panel-heavy"
      onClose={onClose}
    >
      <div className="search-header">
        <Search size={20} className="search-icon" />
        {!downloaded ? (
          <>
            <span
              style={{
                flex: 1,
                fontSize: "var(--font-size-md)",
                fontWeight: 500,
                color: "var(--text-primary)",
              }}
            >
              Online Measurements Database
            </span>
            <button
              type="button"
              className="icon-btn"
              aria-label="Close online measurements database"
              onClick={onClose}
            >
              <X size={20} />
            </button>
          </>
        ) : (
          <>
            <input
              ref={inputRef}
              type="text"
              placeholder="Search brand, model, or source..."
              className="search-input"
              value={searchQuery}
              onChange={(e) => setSearchQuery(e.target.value)}
            />
            <button
              type="button"
              className="online-db-clear-cache-btn"
              aria-label="Clear cached database"
              onClick={() => setIsClearCacheConfirmOpen(true)}
              title="Clear Cached Database"
              style={{ marginRight: "var(--space-sm)" }}
            >
              <Trash2 size={16} />
            </button>
            <button
              type="button"
              className="icon-btn"
              aria-label="Close online measurements database"
              onClick={onClose}
            >
              <X size={20} />
            </button>
          </>
        )}
      </div>

      <div className="search-results-wrapper scrollbar-host">
        {!downloaded ? (
          <div className="online-db-setup">
            <p className="online-db-desc">
              Download the PEQHUB Squig-Rank database to search and import
              thousands of headphone and IEM measurements offline. The download
              size is approximately 16MB.
            </p>
            {isDownloading ? (
              <div className="online-db-download-progress">
                <div className="online-db-progress-bar-container">
                  <div
                    className="online-db-progress-bar"
                    style={{ width: `${progress * 100}%` }}
                  />
                </div>
                <span className="online-db-progress-text">
                  Downloading... {Math.round(progress * 100)}%
                </span>
              </div>
            ) : (
              <button
                type="button"
                className="online-db-download-btn"
                onClick={handleDownload}
              >
                <Download size={16} />
                <span>Download Database</span>
              </button>
            )}
          </div>
        ) : loadingManifest ? (
          <div className="empty-state">
            <Loader2 className="animate-spin" size={24} />
            <p>Loading database manifest...</p>
          </div>
        ) : (
          <div className="search-results" ref={listRef}>
            {searchQuery.trim() === "" ? (
              <div
                className="empty-state"
                style={{ padding: "var(--space-xxl) 0" }}
              >
                <p>
                  Type above to search over {manifest.length} headphone and IEM
                  curves
                </p>
              </div>
            ) : displayDevices.length === 0 ? (
              <div
                className="empty-state"
                style={{ padding: "var(--space-xxl) 0" }}
              >
                <p>No matching measurements found</p>
              </div>
            ) : (
              <div className="search-sections">
                <div
                  className="search-section"
                  style={{ marginTop: "var(--space-sm)" }}
                >
                  <h3>Devices</h3>
                  {filteredDevices.length > MAX_RESULTS && (
                    <p className="online-db-more" role="status">
                      Showing {MAX_RESULTS} of {filteredDevices.length} matches.
                      Type more to narrow the list.
                    </p>
                  )}
                  <div className="search-list">
                    {displayDevices.map((dev) => (
                      <div
                        key={dev.id}
                        className="search-item"
                        style={{ cursor: "default" }}
                      >
                        <div className="search-item-info">
                          <div className="search-item-title truncate">
                            {dev.brand} {dev.name}
                          </div>
                          <div className="search-item-subtitle truncate">
                            {dev.source}
                            {dev.price ? ` • $${dev.price}` : ""}
                          </div>
                        </div>
                        <button
                          type="button"
                          className="online-device-import-btn"
                          onClick={() => handleImport(dev)}
                          disabled={importingId !== null}
                        >
                          {importingId === dev.id ? (
                            <Loader2 className="animate-spin" size={14} />
                          ) : (
                            <Plus size={14} />
                          )}
                          <span>Import</span>
                        </button>
                      </div>
                    ))}
                  </div>
                </div>
              </div>
            )}
            <CustomScrollbar scrollRef={listRef} />
          </div>
        )}
      </div>
      {isClearCacheConfirmOpen && (
        <ConfirmDialog
          title="Delete cached database?"
          description="This removes the downloaded online measurements database (about 16 MB). You can download it again later."
          confirmLabel="Delete cache"
          onConfirm={handleClearCache}
          onCancel={() => setIsClearCacheConfirmOpen(false)}
        />
      )}
    </AccessibleDialog>
  );
}
