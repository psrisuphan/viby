mod concurrency;
mod failure;
mod refresh;
mod rekey;

use super::apply_playback_alias_merge_with_install;
use super::test_support;
use super::test_support::{
    reconcile_committed_playback_tracks_with_publish, reconcile_playback_tracks_after_commit,
    refresh_playback_metadata_from_database,
};
use super::{
    refresh_playback_metadata_with_publish, rekey_playback_tracks_from_replacements,
    restore_playback_tracks,
};
use crate::audio::player::AudioPlayer;
use crate::library::database::Database;
use crate::models::Track;
use crate::playback::preferences::PlaybackPreferencesStore;
use crate::playback::queue::{PlaybackQueue, QueueState};
use std::sync::Mutex;

fn track(id: &str, title: &str) -> Track {
    Track {
        id: id.to_string(),
        title: title.to_string(),
        artist: "Artist".to_string(),
        album: "Album".to_string(),
        album_artist: "Artist".to_string(),
        genre: "Genre".to_string(),
        year: Some(2024),
        track_number: Some(1),
        disc_number: Some(1),
        duration_secs: 180.0,
        file_path: format!("/music/{id}.mp3"),
        file_size: 1024,
        replaygain_track_gain: None,
        replaygain_track_peak: None,
        normalization_source: None,
        file_modified_unix: None,
        date_added: "2024-01-01T00:00:00Z".to_string(),
    }
}
