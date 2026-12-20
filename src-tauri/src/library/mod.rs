// =============================================================================
// library/mod.rs — Module declarations for the library subsystem
// =============================================================================

/// Path identity policy shared by scanning, database reconciliation and pruning
pub(crate) mod path_identity;

/// File system scanner — finds audio files recursively
pub mod scanner;

/// Metadata extraction — reads tags from audio files using lofty
pub mod metadata;

/// SQLite database — stores the indexed music library
pub mod database;

/// Ordered, bounded background writes for noncritical playback history.
pub mod play_history;

/// Library scan service — discovery, admission, reconciliation, pruning
/// and the bounded runner behind the library scan commands.
pub(crate) mod scan;

/// Artwork service — selection, validated decode and resize shared by the
/// `viby-artwork` protocol, the track-artwork IPC command and native media.
pub mod artwork;
