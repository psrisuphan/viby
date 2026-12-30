// =============================================================================
// commands/mod.rs — Module declarations for Tauri command handlers
// =============================================================================

/// App-level commands for window state and integration settings.
pub mod app;

/// Playback commands — play, pause, seek, volume, etc.
pub mod playback;

/// Target-curve and headphone-measurement commands.
pub mod curves;

pub(crate) mod registry;
pub(crate) mod worker;

/// Library commands — scan folders, search tracks, get albums/artists
pub mod library;

/// Playlist commands — create, delete, add/remove tracks
pub mod playlist;
pub(crate) mod waveform;
