import {
  Disc,
  FolderPlus,
  Home,
  ListMusic,
  ListPlus,
  Mic2,
  Music,
  PanelLeft,
  Pencil,
  Search,
  Settings,
  Trash2,
} from "lucide-react";
import { lazy, Suspense, useRef, useState } from "react";
import FolderManagementModal from "../../features/library/FolderManagementModal";
import { useLibraryStore } from "../../features/library/libraryStore";
import {
  clearIfSame,
  createSavedPlaylist,
  deleteSavedPlaylist,
} from "../../features/playlist/playlistMutations";
import RenamePlaylistDialog from "../../features/playlist/RenamePlaylistDialog";
import {
  addTracksToQueue,
  getPlaylistTracks,
} from "../../infrastructure/ipc/tauri";
import AccessibleDialog from "../../shared/components/AccessibleDialog";
import ConfirmDialog from "../../shared/components/ConfirmDialog";
import ContextMenu, {
  type ContextMenuItem,
} from "../../shared/components/ContextMenu";
import {
  type ContextMenuAnchor,
  getKeyboardContextMenuAnchor,
} from "../../shared/components/menuKeyboard";
import { useToastStore } from "../../shared/state/toastStore";
import type { Playlist } from "../../shared/types";
import { notifyActionFailure } from "../../shared/utils/actionFeedback";
import { getModifierLabel } from "../lifecycle/shortcuts";
import { useUiStore } from "../state/uiStore";

const SettingsModal = lazy(
  () => import("../../features/settings/SettingsModal"),
);

import CustomScrollbar from "../../shared/components/CustomScrollbar";
import Logo from "../../shared/components/Logo";
import "./Sidebar.css";

const LIBRARY_VIEWS = [
  { view: "songs", label: "Songs", icon: <Music size={20} /> },
  { view: "albums", label: "Albums", icon: <Disc size={20} /> },
  { view: "artists", label: "Artists", icon: <Mic2 size={20} /> },
] as const;

/** First visible character: keeps flags, joined emoji and Thai marks whole. */
function firstCharacter(name: string): string {
  const match = /^(?:\p{RI}{2}|\P{M}\p{M}*(?:\u200d\P{M}\p{M}*)*)/u.exec(
    name.trim(),
  );
  return match?.[0].toLocaleUpperCase() ?? "";
}

/** The label is hidden when collapsed, so it is also the name and tooltip. */
function NavItem({
  icon,
  label,
  isActive = false,
  children,
  ...buttonProps
}: React.ButtonHTMLAttributes<HTMLButtonElement> & {
  icon: React.ReactNode;
  label: string;
  isActive?: boolean;
}) {
  return (
    <button
      type="button"
      title={label}
      aria-label={label}
      aria-current={isActive ? "page" : undefined}
      {...buttonProps}
      className={`nav-item ${isActive ? "active" : ""}`}
    >
      {icon}
      <span className="nav-label truncate">{label}</span>
      {children}
    </button>
  );
}

export default function Sidebar() {
  const activeSection = useUiStore((s) => s.activeSection);
  const setActiveSection = useUiStore((s) => s.setActiveSection);
  const activeLibraryView = useUiStore((s) => s.activeLibraryView);
  const setActiveLibraryView = useUiStore((s) => s.setActiveLibraryView);
  const activePlaylist = useUiStore((s) => s.activePlaylist);
  const setActivePlaylist = useUiStore((s) => s.setActivePlaylist);
  const isSidebarCollapsed = useUiStore((s) => s.isSidebarCollapsed);
  const toggleSidebar = useUiStore((s) => s.toggleSidebar);
  const setSearchOpen = useUiStore((s) => s.setSearchOpen);
  const isSettingsOpen = useUiStore((s) => s.isSettingsOpen);
  const settingsInitialTab = useUiStore((s) => s.settingsInitialTab);
  const openSettings = useUiStore((s) => s.openSettings);
  const closeSettings = useUiStore((s) => s.closeSettings);
  const isFolderManagementOpen = useUiStore((s) => s.isFolderManagementOpen);
  const openFolderManagement = useUiStore((s) => s.openFolderManagement);
  const closeFolderManagement = useUiStore((s) => s.closeFolderManagement);

  const isScanning = useLibraryStore((s) => s.isScanning);
  const playlists = useLibraryStore((s) => s.playlists);
  const addToast = useToastStore((s) => s.addToast);

  const [isCreateModalOpen, setCreateModalOpen] = useState(false);
  const [newPlaylistName, setNewPlaylistName] = useState("");

  const [menuPos, setMenuPos] = useState<ContextMenuAnchor | null>(null);
  const [contextPlaylist, setContextPlaylist] = useState<Playlist | null>(null);
  const [deleteTarget, setDeleteTarget] = useState<Playlist | null>(null);
  const [renameTarget, setRenameTarget] = useState<Playlist | null>(null);
  const [isToggleHovered, setIsToggleHovered] = useState(false);
  const addMusicLabel = isScanning ? "Scanning..." : "Add Music";
  const searchShortcut = `${getModifierLabel(navigator.userAgent)}+K`;
  const sidebarScrollRef = useRef<HTMLDivElement>(null);

  const handleCreatePlaylist = async (
    e: React.SyntheticEvent<HTMLFormElement>,
  ) => {
    e.preventDefault();
    if (!newPlaylistName.trim()) return;

    try {
      await createSavedPlaylist(newPlaylistName.trim());
      setCreateModalOpen(false);
      setNewPlaylistName("");
    } catch (error) {
      notifyActionFailure(error, "Couldn't create the playlist.");
      console.error("Failed to create playlist:", error);
    }
  };

  const openPlaylistMenu = (playlist: Playlist, anchor: ContextMenuAnchor) => {
    setContextPlaylist(playlist);
    setMenuPos(anchor);
  };

  const handleAddToQueue = async () => {
    if (!contextPlaylist) return;
    try {
      const tracks = await getPlaylistTracks(contextPlaylist.id);
      if (tracks.length === 0) return;

      await addTracksToQueue(tracks.map(({ id }) => id));
      addToast(`Added ${tracks.length} tracks to queue`, "success");
    } catch (err) {
      notifyActionFailure(err, "Couldn't add this playlist to the queue.");
      console.error("Failed to fetch playlist tracks:", err);
    }
    setMenuPos(null);
  };

  const handleDeletePlaylist = async () => {
    if (deleteTarget && (await deleteSavedPlaylist(deleteTarget))) {
      setDeleteTarget((target) => clearIfSame(target, deleteTarget));
    }
  };

  const menuItems: ContextMenuItem[] = [
    {
      label: "Add to Queue",
      icon: <ListPlus size={14} />,
      onClick: handleAddToQueue,
    },
    {
      label: "Rename Playlist...",
      icon: <Pencil size={14} />,
      onClick: () => {
        setRenameTarget(contextPlaylist);
        setMenuPos(null);
      },
    },
    {
      label: "Delete Playlist",
      icon: <Trash2 size={14} />,
      isDanger: true,
      onClick: () => {
        if (contextPlaylist) setDeleteTarget(contextPlaylist);
        setMenuPos(null);
      },
    },
  ];

  return (
    <aside
      className={`sidebar ${isSidebarCollapsed ? "collapsed" : ""}`}
      data-tauri-no-drag
    >
      <div className="sidebar-header">
        {!isSidebarCollapsed && (
          <div className="sidebar-brand" aria-label="Viby">
            <Logo className="sidebar-brand-logo" aria-hidden="true" />
            <span className="sidebar-app-name">VIBY</span>
          </div>
        )}
        <button
          type="button"
          className="icon-btn sidebar-toggle-btn"
          onClick={toggleSidebar}
          onMouseEnter={() => setIsToggleHovered(true)}
          onMouseLeave={() => setIsToggleHovered(false)}
          title={isSidebarCollapsed ? "Expand Sidebar" : "Collapse Sidebar"}
          aria-label={
            isSidebarCollapsed ? "Expand Sidebar" : "Collapse Sidebar"
          }
          aria-expanded={!isSidebarCollapsed}
        >
          <span
            className={`sidebar-toggle-icon sidebar-toggle-logo-wrap ${
              isSidebarCollapsed && !isToggleHovered ? "is-visible" : ""
            }`}
            aria-hidden="true"
          >
            <Logo className="sidebar-toggle-logo" />
          </span>
          <span
            className={`sidebar-toggle-icon sidebar-toggle-menu-wrap ${
              !isSidebarCollapsed || isToggleHovered ? "is-visible" : ""
            }`}
            aria-hidden="true"
          >
            <PanelLeft size={20} />
          </span>
        </button>
      </div>
      <div className="sidebar-scroll-wrapper scrollbar-host">
        <div className="sidebar-scroll" ref={sidebarScrollRef}>
          <nav className="sidebar-nav">
            <div className="nav-section">
              <NavItem
                icon={<Home size={20} />}
                label="Home"
                isActive={activeSection === "home"}
                onClick={() => setActiveSection("home")}
              />
              <NavItem
                icon={<Search size={20} />}
                label="Search"
                title={`Search all songs, albums, and artists (${searchShortcut})`}
                aria-haspopup="dialog"
                aria-keyshortcuts="Meta+K Control+K"
                onClick={() => setSearchOpen(true)}
              >
                <span className="nav-shortcut">{searchShortcut}</span>
              </NavItem>
            </div>

            <div className="nav-section">
              <div className="section-header">
                <h3 className="section-title">Library</h3>
              </div>
              {LIBRARY_VIEWS.map(({ view, label, icon }) => (
                <NavItem
                  key={view}
                  icon={icon}
                  label={label}
                  isActive={
                    activeSection === "library" && activeLibraryView === view
                  }
                  onClick={() => {
                    setActiveSection("library");
                    setActiveLibraryView(view);
                  }}
                />
              ))}
            </div>

            <div className="nav-section">
              <div className="section-header">
                <h3 className="section-title">Playlists</h3>
                <button
                  type="button"
                  className="icon-btn section-action"
                  onClick={() => setCreateModalOpen(true)}
                  title="New Playlist"
                  aria-label="New Playlist"
                >
                  <FolderPlus size={16} />
                </button>
              </div>

              {playlists.map((playlist) => (
                <NavItem
                  key={playlist.id}
                  icon={
                    <>
                      <ListMusic size={20} className="nav-playlist-icon" />
                      <span className="nav-initial" aria-hidden="true">
                        {firstCharacter(playlist.name)}
                      </span>
                    </>
                  }
                  label={playlist.name}
                  isActive={
                    activeSection === "playlist" &&
                    activePlaylist?.id === playlist.id
                  }
                  onClick={() => {
                    setActiveSection("playlist");
                    setActivePlaylist(playlist);
                  }}
                  onContextMenu={(e) => {
                    e.preventDefault();
                    openPlaylistMenu(playlist, {
                      x: e.clientX,
                      y: e.clientY,
                      returnFocusTo: e.currentTarget,
                    });
                  }}
                  onKeyDown={(e) => {
                    const anchor = getKeyboardContextMenuAnchor(e);
                    if (anchor) openPlaylistMenu(playlist, anchor);
                  }}
                />
              ))}
            </div>
          </nav>
        </div>
        <CustomScrollbar scrollRef={sidebarScrollRef} />
      </div>

      <div className="sidebar-footer" data-tauri-no-drag>
        <button
          className="sidebar-action-btn"
          type="button"
          onClick={openFolderManagement}
          disabled={isScanning}
          title={addMusicLabel}
          aria-label={addMusicLabel}
        >
          <FolderPlus size={18} />
          <span>{addMusicLabel}</span>
        </button>
        <button
          className="icon-btn sidebar-settings-btn"
          type="button"
          title="Settings"
          aria-label="Settings"
          data-tauri-no-drag
          onClick={() => openSettings()}
        >
          <Settings size={20} />
        </button>
      </div>

      {/* Simple Create Playlist Modal */}
      {isCreateModalOpen && (
        <AccessibleDialog
          ariaLabel="Create a playlist"
          overlayClassName="modal-overlay"
          contentClassName="modal-content glass-panel-heavy create-playlist-modal"
          noDrag
          onClose={() => setCreateModalOpen(false)}
        >
          <h2 style={{ marginBottom: "var(--space-lg)" }}>New Playlist</h2>
          <form onSubmit={handleCreatePlaylist}>
            <input
              type="text"
              value={newPlaylistName}
              onChange={(e) => setNewPlaylistName(e.target.value)}
              placeholder="Playlist name"
              autoFocus
              className="search-input"
              style={{ width: "100%", marginBottom: "var(--space-lg)" }}
            />
            <div
              style={{
                display: "flex",
                justifyContent: "flex-end",
                gap: "var(--space-md)",
              }}
            >
              <button
                type="button"
                className="btn btn-ghost"
                onClick={() => setCreateModalOpen(false)}
              >
                Cancel
              </button>
              <button
                type="submit"
                className="btn btn-primary"
                disabled={!newPlaylistName.trim()}
              >
                Create
              </button>
            </div>
          </form>
        </AccessibleDialog>
      )}

      <FolderManagementModal
        isOpen={isFolderManagementOpen}
        onClose={closeFolderManagement}
      />

      {isSettingsOpen && (
        <Suspense fallback={null}>
          <SettingsModal
            isOpen
            initialTab={settingsInitialTab}
            onClose={closeSettings}
          />
        </Suspense>
      )}

      {/* Context Menu */}
      {menuPos && (
        <ContextMenu
          items={menuItems}
          x={menuPos.x}
          y={menuPos.y}
          returnFocusTo={menuPos.returnFocusTo}
          ariaLabel="Playlist actions"
          onClose={() => setMenuPos(null)}
        />
      )}

      {renameTarget && (
        <RenamePlaylistDialog
          playlist={renameTarget}
          onClose={() => setRenameTarget(null)}
        />
      )}

      {/* Delete Confirmation Modal */}
      {deleteTarget && (
        <ConfirmDialog
          title="Delete Playlist?"
          description={`Are you sure you want to delete “${deleteTarget.name}”? This action cannot be undone.`}
          confirmLabel="Delete"
          onConfirm={handleDeletePlaylist}
          onCancel={() => setDeleteTarget(null)}
        />
      )}
    </aside>
  );
}
