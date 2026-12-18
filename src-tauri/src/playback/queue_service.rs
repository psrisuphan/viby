//! Playback queue reads and edits, including lookup of requested library IDs.

use tauri::AppHandle;

use crate::error::AppError;
use crate::library::database::Database;
use crate::models::{QueuePayload, Track};

use super::events::{emit_queue_payload_changed, queue_changed_payload};
use super::queue::{PlaybackQueue, QueueState};
use super::transition::{
    PLAYBACK_TRANSITION_TICKETS, lock_playback_transition, run_latest_transition,
};

fn mutate_queue<R>(
    queue: &QueueState,
    update: impl FnOnce(&mut PlaybackQueue) -> R,
) -> Result<(R, QueuePayload), AppError> {
    let mut queue = queue
        .0
        .lock()
        .map_err(|error| AppError::Other(error.to_string()))?;
    let result = update(&mut queue);
    let payload = queue_changed_payload(&queue);
    Ok((result, payload))
}

pub(super) fn resolve_queue_track(db: &Database, track_id: &str) -> Result<Track, AppError> {
    db.get_track(track_id)?
        .ok_or_else(|| AppError::NotFound(format!("Track '{}' not found in library", track_id)))
}

pub(super) fn resolve_queue_tracks(
    db: &Database,
    track_ids: &[String],
) -> Result<Vec<Track>, AppError> {
    db.get_tracks_by_ids(track_ids)?
        .into_iter()
        .zip(track_ids)
        .map(|(track, track_id)| {
            track.ok_or_else(|| {
                AppError::NotFound(format!("Track '{}' not found in library", track_id))
            })
        })
        .collect()
}

pub(crate) fn get_queue(queue: &QueueState) -> Result<QueuePayload, AppError> {
    let q = queue.0.lock().map_err(|e| AppError::Other(e.to_string()))?;
    Ok(queue_changed_payload(&q))
}

pub(crate) fn add_to_queue(
    app: &AppHandle,
    track_id: String,
    queue: &QueueState,
    db: &Database,
) -> Result<(), AppError> {
    let track = resolve_queue_track(db, &track_id)?;
    let _transition = lock_playback_transition()?;
    let (_, payload) = mutate_queue(queue, |q| q.add(track))?;
    emit_queue_payload_changed(app, &payload);
    Ok(())
}

pub(crate) fn add_to_queue_next(
    app: &AppHandle,
    track_id: String,
    queue: &QueueState,
    db: &Database,
) -> Result<(), AppError> {
    let track = resolve_queue_track(db, &track_id)?;
    let _transition = lock_playback_transition()?;
    let (_, payload) = mutate_queue(queue, |q| q.add_next(track))?;
    emit_queue_payload_changed(app, &payload);
    Ok(())
}

pub(crate) fn add_tracks_to_queue(
    app: &AppHandle,
    track_ids: Vec<String>,
    queue: &QueueState,
    db: &Database,
) -> Result<(), AppError> {
    let tracks = resolve_queue_tracks(db, &track_ids)?;
    let _transition = lock_playback_transition()?;
    let (_, payload) = mutate_queue(queue, |q| q.add_many(tracks))?;
    emit_queue_payload_changed(app, &payload);
    Ok(())
}

pub(crate) fn add_tracks_to_queue_next(
    app: &AppHandle,
    track_ids: Vec<String>,
    queue: &QueueState,
    db: &Database,
) -> Result<(), AppError> {
    let tracks = resolve_queue_tracks(db, &track_ids)?;
    let _transition = lock_playback_transition()?;
    let (_, payload) = mutate_queue(queue, |q| q.add_many_next(tracks))?;
    emit_queue_payload_changed(app, &payload);
    Ok(())
}

pub(crate) fn remove_from_queue(
    app: &AppHandle,
    index: usize,
    queue: &QueueState,
) -> Result<(), AppError> {
    let _transition = lock_playback_transition()?;
    let (_, payload) = mutate_queue(queue, |q| q.remove(index))?;
    emit_queue_payload_changed(app, &payload);
    Ok(())
}

pub(crate) fn reorder_queue(
    app: &AppHandle,
    from: usize,
    to: usize,
    queue: &QueueState,
) -> Result<(), AppError> {
    let _transition = lock_playback_transition()?;
    let (_, payload) = mutate_queue(queue, |q| q.move_item(from, to))?;
    emit_queue_payload_changed(app, &payload);
    Ok(())
}

pub(crate) fn clear_all(app: &AppHandle, queue: &QueueState) -> Result<(), AppError> {
    let ticket = PLAYBACK_TRANSITION_TICKETS.issue_queue_edit();
    let _ = run_latest_transition(ticket, || {
        let (_, payload) = mutate_queue(queue, PlaybackQueue::clear_keeping_current)?;
        emit_queue_payload_changed(app, &payload);
        Ok(())
    })?;
    Ok(())
}

pub(crate) fn clear_up_next(app: &AppHandle, queue: &QueueState) -> Result<(), AppError> {
    let ticket = PLAYBACK_TRANSITION_TICKETS.issue_queue_edit();
    let _ = run_latest_transition(ticket, || {
        let (_, payload) = mutate_queue(queue, PlaybackQueue::clear_up_next)?;
        emit_queue_payload_changed(app, &payload);
        Ok(())
    })?;
    Ok(())
}

pub(crate) fn clear_history(app: &AppHandle, queue: &QueueState) -> Result<(), AppError> {
    let ticket = PLAYBACK_TRANSITION_TICKETS.issue_queue_edit();
    let _ = run_latest_transition(ticket, || {
        let (_, payload) = mutate_queue(queue, PlaybackQueue::clear_history)?;
        emit_queue_payload_changed(app, &payload);
        Ok(())
    })?;
    Ok(())
}

#[cfg(test)]
mod queue_id_tests {
    use super::{AppError, resolve_queue_track, resolve_queue_tracks};
    use crate::library::database::Database;
    use crate::models::Track;

    fn sample_track(id: &str, file_path: &str) -> Track {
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
            file_path: file_path.to_string(),
            file_size: 2048,
            replaygain_track_gain: None,
            replaygain_track_peak: None,
            normalization_source: None,
            file_modified_unix: None,
            date_added: "2024-01-01T00:00:00Z".to_string(),
        }
    }

    #[test]
    fn resolves_requested_ids_from_the_database_in_order() {
        let db = Database::open(":memory:").expect("in-memory database");
        db.upsert_track(&sample_track("a", "/library/a.flac"))
            .unwrap();
        db.upsert_track(&sample_track("b", "/library/b.flac"))
            .unwrap();

        let single = resolve_queue_track(&db, "a").expect("single ID exists");
        assert_eq!(single.file_path, "/library/a.flac");

        let tracks = resolve_queue_tracks(&db, &["b".into(), "a".into(), "b".into()])
            .expect("all IDs exist");

        assert_eq!(
            tracks
                .iter()
                .map(|track| track.id.as_str())
                .collect::<Vec<_>>(),
            ["b", "a", "b"]
        );
        assert_eq!(tracks[0].file_path, "/library/b.flac");
    }

    #[test]
    fn unknown_track_id_returns_a_clear_not_found_error() {
        let db = Database::open(":memory:").expect("in-memory database");

        let error = resolve_queue_track(&db, "missing").unwrap_err();

        assert!(matches!(
            error,
            AppError::NotFound(message) if message == "Track 'missing' not found in library"
        ));
    }
}
