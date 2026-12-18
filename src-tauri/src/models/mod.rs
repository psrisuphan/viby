// =============================================================================
// models.rs — Shared data types for the entire Viby backend
// =============================================================================
//
// Think of this file like a TypeScript "types.ts" — it defines all the shapes
// of data that flow between modules. In Rust, we use `struct` instead of
// `interface`, and we "derive" traits (like auto-implementing interfaces)
// to get superpowers like JSON serialization.
//
// Key Rust concepts used here:
//   - `#[derive(...)]`  → auto-generates code. Serialize/Deserialize = JSON support
//   - `Option<T>`       → like TypeScript's `T | null` — the value might be missing
//   - `String`          → owned string (like JS string)
//   - `Vec<T>`          → like JavaScript `Array<T>`
//   - `pub`             → makes the field public (accessible from other modules)
// =============================================================================

use serde::{Deserialize, Serialize};

// -----------------------------------------------------------------------------
// Track — represents a single audio file in the library
// -----------------------------------------------------------------------------

/// A single track (song) in the music library.
/// This is the main data type that flows between the database, scanner, and frontend.
#[derive(Debug, Clone, Serialize, Deserialize, specta::Type)]
pub struct Track {
    /// Unique identifier (UUID v4)
    pub id: String,
    /// Song title — falls back to filename if missing from metadata
    pub title: String,
    /// Artist name — "Unknown Artist" if missing
    pub artist: String,
    /// Album name — "Unknown Album" if missing
    pub album: String,
    /// Album artist — often different from track artist on compilations
    pub album_artist: String,
    /// Genre tag — "Unknown" if missing
    pub genre: String,
    /// Release year — None if not specified in metadata
    pub year: Option<i32>,
    /// Track number within the album — None if not specified
    pub track_number: Option<u32>,
    /// Disc number for multi-disc albums — None if not specified
    pub disc_number: Option<u32>,
    /// Duration in seconds (fractional, e.g. 245.5)
    // Audio metadata is normalized to a finite, non-negative duration before IPC.
    #[specta(type = u32)]
    pub duration_secs: f64,
    /// Absolute path to the audio file on disk
    pub file_path: String,
    /// File size in bytes
    pub file_size: i64,
    /// ReplayGain/Sound Check gain in dB, either from tags or background analysis
    #[specta(optional)]
    pub replaygain_track_gain: Option<f32>,
    /// Track peak as a linear full-scale ratio, used to cap positive gain
    #[specta(optional)]
    pub replaygain_track_peak: Option<f32>,
    /// Where the normalization data came from: "tag", "analysis", or None
    #[serde(skip_serializing, skip_deserializing)]
    pub normalization_source: Option<String>,
    /// File modification timestamp used to detect changed files during scan
    #[serde(skip_serializing, skip_deserializing)]
    pub file_modified_unix: Option<i64>,
    /// ISO 8601 timestamp of when this track was added to the library
    pub date_added: String,
}

impl Track {
    pub fn from_metadata(metadata: TrackMetadata, id: String, date_added: String) -> Self {
        Self {
            id,
            title: metadata.title,
            artist: metadata.artist,
            album: metadata.album,
            album_artist: metadata.album_artist,
            genre: metadata.genre,
            year: metadata.year,
            track_number: metadata.track_number,
            disc_number: metadata.disc_number,
            duration_secs: metadata.duration_secs,
            file_path: metadata.file_path,
            file_size: metadata.file_size,
            replaygain_track_gain: metadata.replaygain_track_gain,
            replaygain_track_peak: metadata.replaygain_track_peak,
            normalization_source: metadata.normalization_source,
            file_modified_unix: metadata.file_modified_unix,
            date_added,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, specta::Type)]
pub struct TrackEqOverride {
    pub track_id: String,
    pub enabled: bool,
    /// Finite signed, fractional decibels. The Specta `u32` override emits a
    /// plain TypeScript `number`; it does not restrict the serialized Rust value.
    #[specta(type = u32)]
    pub preamp_db: f32,
    /// Finite signed, fractional decibels; the Specta override only controls
    /// the generated TypeScript representation, not the Rust value's sign.
    #[specta(type = Vec<u32>)]
    pub gains: Vec<f32>,
    pub updated_at: String,
}

// -----------------------------------------------------------------------------
// Album — represents a group of tracks sharing the same album name + artist
// -----------------------------------------------------------------------------

/// An album in the music library, aggregated from track metadata.
/// Not stored directly in the database — computed from track data.
#[derive(Debug, Clone, Serialize, Deserialize, specta::Type)]
pub struct Album {
    /// Album name
    pub name: String,
    /// Primary artist for this album
    pub artist: String,
    /// Release year — None if not available
    pub year: Option<i32>,
    /// How many tracks belong to this album
    pub track_count: u32,
    /// ID of a track that has artwork — used to fetch album cover
    pub artwork_track_id: Option<String>,
}

// -----------------------------------------------------------------------------
// Artist — represents a unique artist in the library
// -----------------------------------------------------------------------------

/// An artist, aggregated from track metadata.
#[derive(Debug, Clone, Serialize, Deserialize, specta::Type)]
pub struct Artist {
    /// Artist name
    pub name: String,
    /// How many albums this artist has
    pub album_count: u32,
    /// Total track count across all albums
    pub track_count: u32,
}

// -----------------------------------------------------------------------------
// Playlist — a user-created collection of tracks
// -----------------------------------------------------------------------------

/// A user-created playlist.
#[derive(Debug, Clone, Serialize, Deserialize, specta::Type)]
pub struct Playlist {
    /// Unique identifier (UUID v4)
    pub id: String,
    /// User-chosen name for the playlist
    pub name: String,
    /// Number of tracks in this playlist
    pub track_count: u32,
    /// ISO 8601 timestamp of when the playlist was created
    pub created_at: String,
    /// ISO 8601 timestamp of last modification
    pub updated_at: String,
}

/// One occurrence of a track in a playlist.
#[derive(Debug, Clone, Serialize, Deserialize, specta::Type)]
pub struct PlaylistEntry {
    /// Stable ID of the playlist row, distinct from the track ID.
    pub id: String,
    pub track: Track,
    pub position: u32,
}

// -----------------------------------------------------------------------------
// PlaybackState — snapshot of what's currently playing and how
// -----------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, specta::Type)]
pub struct AudioPathStatus {
    pub source_sample_rate: Option<u32>,
    pub source_channels: Option<u32>,
    pub source_bits_per_sample: Option<u32>,
    pub output_sample_rate: Option<u32>,
    pub output_channels: Option<u32>,
    pub output_sample_format: Option<String>,
    pub dsp_enabled: bool,
    pub eq_mode: String,
    /// Signed decibel gain. The Specta override represents this as a
    /// TypeScript `number`; it does not make the Rust value unsigned.
    #[specta(type = u32)]
    pub app_gain: f32,
    pub resampling_active: bool,
    pub status: String,
    pub fallback_reason: Option<String>,
}

impl AudioPathStatus {
    pub fn idle() -> Self {
        Self {
            source_sample_rate: None,
            source_channels: None,
            source_bits_per_sample: None,
            output_sample_rate: None,
            output_channels: None,
            output_sample_format: None,
            dsp_enabled: false,
            eq_mode: "graphic".to_string(),
            app_gain: 1.0,
            resampling_active: false,
            status: "idle".to_string(),
            fallback_reason: None,
        }
    }
}

/// Current playback state — sent to the frontend so the UI can stay in sync.
#[derive(Debug, Clone, Serialize, Deserialize, specta::Type, tauri_specta::Event)]
#[tauri_specta(event_name = "playback-state")]
pub struct PlaybackState {
    /// Whether audio is currently playing (true) or paused/stopped (false)
    pub is_playing: bool,
    /// The track currently loaded — None if nothing is loaded
    pub current_track: Option<Track>,
    /// Current playback position in seconds
    #[specta(type = u32)]
    pub position_secs: f64,
    /// Total duration of the current track in seconds
    #[specta(type = u32)]
    pub duration_secs: f64,
    /// Identifies a continuous playback segment across track changes and seeks.
    #[serde(default)]
    pub progress_generation: u64,
    /// Orders progress snapshots within and across playback segments.
    #[serde(default)]
    pub progress_sequence: u64,
    /// Volume level from 0.0 (silent) to 1.0 (full volume)
    #[specta(type = u32)]
    pub volume: f32,
    /// Whether playback volume is muted.
    pub is_muted: bool,
    /// Last non-zero volume, used when unmuting.
    pub previous_volume: f32,
    /// Whether shuffle mode is enabled
    pub shuffle: bool,
    /// Repeat mode: "off", "one", or "all"
    pub repeat_mode: RepeatMode,
    /// Native sample rate of the current track in Hz
    #[specta(optional)]
    pub sample_rate: Option<u32>,
    /// Number of audio channels in the current track
    #[specta(optional)]
    pub channels: Option<u32>,
    /// Bit depth of the current track (bits per sample)
    #[specta(optional)]
    pub bits_per_sample: Option<u32>,
    /// Source/output/DSP path details used to report actual playback quality.
    pub audio_path: AudioPathStatus,
}

/// Lightweight progress update that avoids serializing the active track on every tick.
#[derive(Debug, Clone, Serialize, Deserialize, specta::Type, tauri_specta::Event)]
#[tauri_specta(event_name = "playback-progress")]
pub struct PlaybackProgressPayload {
    /// Finite, non-negative fractional seconds; expose as a non-null TS number.
    #[specta(type = u32)]
    pub position_secs: f64,
    /// Finite, non-negative fractional seconds; expose as a non-null TS number.
    #[specta(type = u32)]
    pub duration_secs: f64,
    pub generation: u64,
    pub sequence: u64,
}

#[cfg(test)]
mod playback_progress_tests {
    use super::{AudioPathStatus, PlaybackProgressPayload, PlaybackState, RepeatMode};

    #[test]
    fn versioned_progress_payload_is_smaller_than_playback_snapshot() {
        let progress = PlaybackProgressPayload {
            position_secs: 42.0,
            duration_secs: 240.0,
            generation: 7,
            sequence: 1234,
        };
        let state = PlaybackState {
            is_playing: true,
            current_track: None,
            position_secs: 42.0,
            duration_secs: 240.0,
            progress_generation: 7,
            progress_sequence: 1234,
            volume: 1.0,
            is_muted: false,
            previous_volume: 1.0,
            shuffle: false,
            repeat_mode: RepeatMode::Off,
            sample_rate: None,
            channels: None,
            bits_per_sample: None,
            audio_path: AudioPathStatus::idle(),
        };
        let progress_json = serde_json::to_vec(&progress).expect("progress json");
        let state_json = serde_json::to_vec(&state).expect("state json");

        assert!(progress_json.len() < state_json.len());
        println!(
            "versioned playback-progress payload: {} bytes; playback-state without track: {} bytes",
            progress_json.len(),
            state_json.len()
        );
    }
}

// -----------------------------------------------------------------------------
// SearchResults — returned from the search command
// -----------------------------------------------------------------------------

/// Search results containing matching tracks, albums, and artists.
#[derive(Debug, Clone, Serialize, Deserialize, specta::Type)]
pub struct SearchResults {
    pub tracks: Vec<Track>,
    pub albums: Vec<Album>,
    pub artists: Vec<Artist>,
}

// -----------------------------------------------------------------------------
// TrackMetadata — raw metadata extracted from an audio file
// -----------------------------------------------------------------------------

/// Raw metadata extracted from an audio file by lofty.
/// This is an intermediate type — we convert it into a Track when storing in the DB.
/// (Not sent to the frontend directly, so no Serialize/Deserialize needed,
///  but we include them anyway for flexibility.)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackMetadata {
    /// Song title
    pub title: String,
    /// Artist name
    pub artist: String,
    /// Album name
    pub album: String,
    /// Album artist (may differ from artist on compilations)
    pub album_artist: String,
    /// Genre
    pub genre: String,
    /// Release year
    pub year: Option<i32>,
    /// Track number
    pub track_number: Option<u32>,
    /// Disc number
    pub disc_number: Option<u32>,
    /// Duration in seconds
    pub duration_secs: f64,
    /// Absolute file path
    pub file_path: String,
    /// File size in bytes
    pub file_size: i64,
    /// ReplayGain/Sound Check gain in dB, if present in tags
    pub replaygain_track_gain: Option<f32>,
    /// ReplayGain/Sound Check peak as a linear full-scale ratio, if present in tags
    pub replaygain_track_peak: Option<f32>,
    /// Where the normalization data came from: "tag" or None
    pub normalization_source: Option<String>,
    /// File modification timestamp used to detect changed files during scan
    pub file_modified_unix: Option<i64>,
    /// Embedded album artwork as raw bytes (e.g., JPEG/PNG data)
    /// None if the file has no embedded artwork
    pub artwork: Option<Vec<u8>>,
}

// -----------------------------------------------------------------------------
// RepeatMode — enum for repeat behavior
// -----------------------------------------------------------------------------

/// Repeat mode for the playback queue.
/// In Rust, enums are like TypeScript's discriminated unions — each variant
/// is a distinct state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "lowercase")]
pub enum RepeatMode {
    /// No repeat — stop at end of queue
    Off,
    /// Repeat the current track forever
    One,
    /// Repeat the entire queue when it reaches the end
    All,
}

impl RepeatMode {
    /// Convert a string (from the frontend) into a RepeatMode.
    /// Defaults to Off for unrecognized strings.
    pub fn from_str(s: &str) -> Self {
        match s.to_lowercase().as_str() {
            "one" => RepeatMode::One,
            "all" => RepeatMode::All,
            _ => RepeatMode::Off,
        }
    }

    /// Convert a RepeatMode into a string (to send to the frontend).
    pub fn as_str(&self) -> &'static str {
        match self {
            RepeatMode::Off => "off",
            RepeatMode::One => "one",
            RepeatMode::All => "all",
        }
    }
}

// -----------------------------------------------------------------------------
// QueuePayload — sent to the frontend to sync the queue state
// -----------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, specta::Type)]
pub struct QueuePayload {
    pub tracks: Vec<Track>,
    pub current_index: Option<usize>,
    /// Backend queue revision for ordering events and snapshots.
    pub revision: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, specta::Type)]
pub struct QueuePositionPayload {
    pub current_index: Option<usize>,
    /// Backend queue revision for ordering cursor events and snapshots.
    pub revision: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, specta::Type, tauri_specta::Event)]
#[serde(transparent)]
#[tauri_specta(event_name = "queue-changed")]
pub struct QueueChanged(pub QueuePayload);

#[derive(Debug, Clone, Serialize, Deserialize, specta::Type, tauri_specta::Event)]
#[serde(transparent)]
#[tauri_specta(event_name = "queue-position-changed")]
pub struct QueuePositionChanged(pub QueuePositionPayload);

#[derive(Debug, Clone, Serialize, Deserialize, specta::Type, tauri_specta::Event)]
#[serde(transparent)]
#[tauri_specta(event_name = "frontend-visibility-changed")]
pub struct FrontendVisibilityChanged(pub bool);

#[derive(Debug, Clone, Copy, Serialize, Deserialize, specta::Type, tauri_specta::Event)]
#[serde(transparent)]
#[tauri_specta(event_name = "artwork-cache-invalidated")]
pub struct ArtworkCacheInvalidated(pub u64);

// -----------------------------------------------------------------------------
// TopArtist — an artist ranked by play count from play history
// -----------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, specta::Type)]
pub struct TopArtist {
    pub name: String,
    pub play_count: i64,
    /// ID of any track by this artist — used to fetch artwork
    pub artwork_track_id: Option<String>,
    /// Album and album_artist of the representative track — used as the
    /// frontend artwork cache key so ArtistCards reuse existing album entries.
    pub artwork_album: Option<String>,
    pub artwork_album_artist: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "lowercase")]
pub enum ScanStatus {
    Scanning,
    Processing,
    Complete,
    Error,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "lowercase")]
pub enum ScanRootStatus {
    #[default]
    Complete,
    Partial,
    Error,
    Aborted,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct ScanIssue {
    pub path: String,
    pub error: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct ScanRootOutcome {
    pub path: String,
    pub status: ScanRootStatus,
    pub discovered_files: usize,
    pub skipped_files: usize,
    pub protected_empty_subtrees: usize,
    pub pruning_skipped: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct ScanPayload {
    pub total_files: usize,
    pub processed_files: usize,
    pub current_file: String,
    pub status: ScanStatus,
    pub new_tracks: usize,
    pub changed_tracks: usize,
    pub removed_tracks: usize,
    // Additive fields are optional in the generated TypeScript contract so
    // payloads from producers that predate them still type-check.
    #[serde(default)]
    pub skipped_files: usize,
    #[serde(default)]
    pub failed_folders: usize,
    #[serde(default)]
    pub partial_success: bool,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub error_details_truncated: bool,
    #[serde(default)]
    pub root_outcomes_truncated: bool,
    #[serde(default)]
    pub root_outcomes: Vec<ScanRootOutcome>,
    #[serde(default)]
    pub folder_errors: Vec<ScanIssue>,
    #[serde(default)]
    pub file_errors: Vec<ScanIssue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_tracks: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize, specta::Type, tauri_specta::Event)]
#[serde(transparent)]
#[tauri_specta(event_name = "scan-progress")]
pub struct ScanProgress(pub ScanPayload);

#[derive(Debug, Clone, Serialize, Deserialize, specta::Type, tauri_specta::Event)]
#[serde(transparent)]
#[tauri_specta(event_name = "scan-complete")]
pub struct ScanComplete(pub ScanPayload);

#[derive(Debug, Clone, Serialize, Deserialize, specta::Type, tauri_specta::Event)]
#[tauri_specta(event_name = "normalization-progress")]
pub struct NormalizationProgress {
    pub analyzed: usize,
    pub total: usize,
    pub skipped: usize,
    pub failed: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, specta::Type)]
pub struct NormalizationAnalysisStatus {
    pub started: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}
