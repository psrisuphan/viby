// Backend-owned IPC types come from the generated Rust contract.
export type {
  Album,
  AppError,
  Artist,
  ArtworkPayload,
  AudioPathStatus,
  AutoEqBand,
  AutoEqConfigKind,
  AutoEqOptions,
  AutoEqResult,
  AutoEqSmoothKind,
  AutoEqTargetCurve,
  BackgroundAppStatus,
  BoundedCurvePoints,
  DiagnosticEvent,
  DiagnosticsSnapshot,
  EqResponseRequest,
  ImportedTextFile,
  NativeWindowTheme,
  NormalizationAnalysisStatus,
  NormalizationProgress,
  PeqBandParam,
  PlaybackProgressPayload,
  PlaybackState,
  Playlist,
  QueuePayload,
  QueuePositionPayload,
  RepeatMode,
  ScanIssue,
  ScanPayload,
  ScanProgress,
  ScanRootOutcome,
  ScanRootStatus,
  ScanStatus,
  SearchResults,
  TargetCurve,
  TopArtist,
  Track,
  TrackEqOverride,
} from "../generated/bindings";

/** Library view options used by the frontend only. */
export type LibraryView = "songs" | "albums" | "artists" | "genres";

/** Sidebar navigation items used by the frontend only. */
export type SidebarSection =
  "home" | "library" | "albums" | "artists" | "songs" | "genres" | "playlist";
