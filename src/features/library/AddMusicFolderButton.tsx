import { FolderPlus } from "lucide-react";
import { useUiStore } from "../../app/state/uiStore";
import { useLibraryStore } from "./libraryStore";

/** Call to action for views that are empty because the library is. */
export default function AddMusicFolderButton() {
  const openFolderManagement = useUiStore((s) => s.openFolderManagement);
  const isScanning = useLibraryStore((s) => s.isScanning);

  return (
    <button
      type="button"
      className="btn btn-primary"
      onClick={openFolderManagement}
      disabled={isScanning}
    >
      {/* .empty-state fades its icons; this one belongs to the button. */}
      <FolderPlus size={18} style={{ opacity: 1 }} />
      {isScanning ? "Scanning..." : "Add Music Folder"}
    </button>
  );
}
