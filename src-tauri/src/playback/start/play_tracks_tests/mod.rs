#[cfg(unix)]
use super::OpenedFileLookup;
use super::{
    AppError, PlayTracksPlan, PlaybackQueue, apply_play_tracks_after_handoff, handoff_loaded_track,
    handoff_opened_tracks, load_prepared_open_audio_locked, replace_queue_for_play_tracks,
    resolve_opened_files, run_latest_prepare_and_apply_with_tickets, run_playback_blocking,
    validate_and_prepare_play_album, validate_and_prepare_play_tracks, validate_play_tracks,
};
use crate::audio::player::{AudioCommand, AudioPlayer, AudioPlayerInner, LoadId};
use crate::library::database::Database;
use crate::library::play_history::PlayHistoryWriter;
use crate::models::{Track, TrackEqOverride};
use crate::playback::queue::QueueState;
use crate::playback::transition::test_support::serialize_playback_transition_test;
use crate::playback::transition::{
    PlaybackTransitionTickets, playback_ipc_ingress_ticket, run_latest_transition_with_tickets,
};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

mod handoff;
mod open_files;
mod preparation;
mod transitions;

fn validate_prepare_and_apply_play_tracks<T, Prepared>(
    db: &Database,
    track_ids: &[String],
    start_index: usize,
    shuffle: bool,
    prepare: impl FnOnce(&str) -> Result<Prepared, String>,
    apply: impl FnOnce(PlayTracksPlan, Prepared) -> Result<T, AppError>,
) -> Result<T, AppError> {
    let plan = validate_play_tracks(db, track_ids, start_index, shuffle)?;
    let track_path = &plan.tracks[plan.start_index].file_path;
    let prepared = prepare(track_path).map_err(AppError::Other)?;
    apply(plan, prepared)
}

fn prepare_then_apply_play_tracks<T, Prepared>(
    db: &Database,
    track_ids: &[String],
    start_index: usize,
    shuffle: bool,
    prepare: impl FnOnce(&str) -> Result<Prepared, String>,
    apply: impl FnOnce(String, Prepared) -> Result<T, AppError>,
) -> Result<T, AppError> {
    let (_, path, prepared) =
        validate_and_prepare_play_tracks(db, track_ids, start_index, shuffle, prepare)?;
    apply(path, prepared)
}

fn sample_track(id: &str) -> Track {
    Track {
        id: id.to_string(),
        title: format!("Track {id}"),
        artist: "Test Artist".to_string(),
        album: "Test Album".to_string(),
        album_artist: "Test Artist".to_string(),
        genre: "Rock".to_string(),
        year: Some(2024),
        track_number: Some(1),
        disc_number: Some(1),
        duration_secs: 200.0,
        file_path: format!("/library/{id}.flac"),
        file_size: 2048,
        replaygain_track_gain: None,
        replaygain_track_peak: None,
        normalization_source: None,
        file_modified_unix: None,
        date_added: "2024-01-01T00:00:00Z".to_string(),
    }
}

fn database_with_tracks(ids: &[&str]) -> Database {
    let db = Database::open(":memory:").expect("in-memory database");
    for id in ids {
        db.upsert_track(&sample_track(id)).unwrap();
    }
    db
}
