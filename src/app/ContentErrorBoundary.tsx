import type { ReactNode } from "react";
import CrashScreen from "../shared/components/CrashScreen";
import ErrorBoundary from "../shared/components/ErrorBoundary";
import { useUiStore } from "./state/uiStore";

/** Keeps the sidebar and player usable when the current view breaks. */
export default function ContentErrorBoundary({
  children,
}: {
  children: ReactNode;
}) {
  const location = useUiStore((s) =>
    JSON.stringify([
      s.activeSection,
      s.activeLibraryView,
      s.selectedAlbum && [s.selectedAlbum.name, s.selectedAlbum.artist],
      s.selectedArtist?.name,
      s.activePlaylist?.id,
    ]),
  );

  return (
    <ErrorBoundary
      area="the main content"
      resetKey={location}
      fallback={(retry) => (
        <CrashScreen
          title="This view couldn't be shown"
          description="Something went wrong here. You can open another view, try again, or reload Viby."
          onRetry={retry}
        />
      )}
    >
      {children}
    </ErrorBoundary>
  );
}
