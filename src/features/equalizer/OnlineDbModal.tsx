// Copyright (c) 2026 Bukutsu
// SPDX-License-Identifier: GPL-3.0-only

import { Download, Loader2, Plus, Search, Trash2, X } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import type { TargetCurve } from "../../infrastructure/ipc/tauri";
import AccessibleDialog from "../../shared/components/AccessibleDialog";
import ConfirmDialog from "../../shared/components/ConfirmDialog";
import CustomScrollbar from "../../shared/components/CustomScrollbar";
import { useToastStore } from "../../shared/state/toastStore";
import type { OnlineDevice } from "./onlineDb";
import { MAX_RESULTS, useHeadphoneDatabase } from "./useHeadphoneDatabase";
// This window shares the search dialog's layout, and may open before Search.
import "../search/SearchModal.css";
import "./OnlineDbModal.css";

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
  const {
    downloaded,
    isDownloading,
    progress,
    devices,
    loadingDevices,
    importingId,
    download,
    clear,
    importDevice,
    search,
  } = useHeadphoneDatabase(isOpen);
  const [searchQuery, setSearchQuery] = useState("");
  const [isClearCacheConfirmOpen, setIsClearCacheConfirmOpen] = useState(false);
  const listRef = useRef<HTMLDivElement>(null);
  const inputRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (isOpen && downloaded) {
      // Focus input on mount/download complete
      setTimeout(() => inputRef.current?.focus(), 50);
    }
  }, [isOpen, downloaded]);

  if (!isOpen) return null;

  const handleClearCache = async () => {
    setIsClearCacheConfirmOpen(false);
    if (await clear()) setSearchQuery("");
  };

  const handleImport = async (device: OnlineDevice) => {
    const curve = await importDevice(device);
    if (!curve) return;
    onMeasurementAdded(curve);
    useToastStore
      .getState()
      .addToast(`Imported ${device.brand} ${device.name}`, "success");
  };

  const filteredDevices = search(searchQuery);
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
                onClick={download}
              >
                <Download size={16} />
                <span>Download Database</span>
              </button>
            )}
          </div>
        ) : loadingDevices ? (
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
                  Type above to search over {devices.length} headphone and IEM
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
