//! Playback queue reads and edits, including lookup of requested library IDs.

use tauri::AppHandle;

use crate::error::AppError;
use crate::library::database::Database;
use crate::models::{QueuePayload, Track};

use super::events::{emit_queue_payload_changed, queue_changed_payload};
use super::queue::{PlaybackQueue, QueueState};
use super::transition::{
    lock_playback_transition, request_playback_transition, run_latest_transition,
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

fn mutate_queue_with_resolved<T>(
    queue: &QueueState,
    resolve: impl FnOnce() -> Result<T, AppError>,
    apply: impl FnOnce(&mut PlaybackQueue, T),
) -> Result<QueuePayload, AppError> {
    let _transition = lock_playback_transition()?;
    let resolved = resolve()?;
    let (_, payload) = mutate_queue(queue, |q| apply(q, resolved))?;
    Ok(payload)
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
    let payload = mutate_queue_with_resolved(
        queue,
        || resolve_queue_track(db, &track_id),
        |q, track| q.add(track),
    )?;
    emit_queue_payload_changed(app, &payload);
    Ok(())
}

pub(crate) fn add_to_queue_next(
    app: &AppHandle,
    track_id: String,
    queue: &QueueState,
    db: &Database,
) -> Result<(), AppError> {
    let payload = mutate_queue_with_resolved(
        queue,
        || resolve_queue_track(db, &track_id),
        |q, track| q.add_next(track),
    )?;
    emit_queue_payload_changed(app, &payload);
    Ok(())
}

pub(crate) fn add_tracks_to_queue(
    app: &AppHandle,
    track_ids: Vec<String>,
    queue: &QueueState,
    db: &Database,
) -> Result<(), AppError> {
    let payload = mutate_queue_with_resolved(
        queue,
        || resolve_queue_tracks(db, &track_ids),
        |q, tracks| q.add_many(tracks),
    )?;
    emit_queue_payload_changed(app, &payload);
    Ok(())
}

pub(crate) fn add_tracks_to_queue_next(
    app: &AppHandle,
    track_ids: Vec<String>,
    queue: &QueueState,
    db: &Database,
) -> Result<(), AppError> {
    let payload = mutate_queue_with_resolved(
        queue,
        || resolve_queue_tracks(db, &track_ids),
        |q, tracks| q.add_many_next(tracks),
    )?;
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
    let ticket = request_playback_transition();
    let _ = run_latest_transition(ticket, || {
        let (_, payload) = mutate_queue(queue, PlaybackQueue::clear_keeping_current)?;
        emit_queue_payload_changed(app, &payload);
        Ok(())
    })?;
    Ok(())
}

pub(crate) fn clear_up_next(app: &AppHandle, queue: &QueueState) -> Result<(), AppError> {
    let ticket = request_playback_transition();
    let _ = run_latest_transition(ticket, || {
        let (_, payload) = mutate_queue(queue, PlaybackQueue::clear_up_next)?;
        emit_queue_payload_changed(app, &payload);
        Ok(())
    })?;
    Ok(())
}

pub(crate) fn clear_history(app: &AppHandle, queue: &QueueState) -> Result<(), AppError> {
    let ticket = request_playback_transition();
    let _ = run_latest_transition(ticket, || {
        let (_, payload) = mutate_queue(queue, PlaybackQueue::clear_history)?;
        emit_queue_payload_changed(app, &payload);
        Ok(())
    })?;
    Ok(())
}

#[cfg(test)]
mod queue_id_tests {
    use super::{AppError, mutate_queue_with_resolved, resolve_queue_track, resolve_queue_tracks};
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
    #[test]
    fn queue_add_resolves_under_transition_lock_before_commit_reconcile() {
        use crate::audio::player::AudioPlayer;
        use crate::library::path_identity::CanonicalTargetCache;
        use crate::playback::metadata_refresh::reconcile_playback_tracks_after_commit_for_tests;
        use crate::playback::preferences::PlaybackPreferencesStore;
        use crate::playback::queue::{PlaybackQueue, QueueState};
        use std::sync::{Mutex, mpsc};
        use std::thread;
        use std::time::Duration;

        let directory =
            std::env::temp_dir().join(format!("viby-queue-add-lock-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(directory.join("nested")).expect("create temp directory");
        let directory = directory.canonicalize().expect("canonical temp directory");
        let target = directory.join("song.wav");
        std::fs::write(&target, b"audio fixture").expect("write fixture");
        let alias_path = directory.join("nested").join("..").join("song.wav");

        let db = Database::open(":memory:").expect("open library database");
        let mut survivor = sample_track("survivor", &target.to_string_lossy());
        survivor.date_added = "2024-01-01T00:00:00Z".to_string();
        let mut duplicate = sample_track("duplicate", &alias_path.to_string_lossy());
        duplicate.date_added = "2024-02-01T00:00:00Z".to_string();
        duplicate.replaygain_track_gain = Some(-5.0);
        duplicate.replaygain_track_peak = Some(0.8);
        duplicate.normalization_source = Some("replaygain".to_string());
        duplicate.file_modified_unix = Some(20);
        db.upsert_track(&survivor).expect("seed survivor");
        db.upsert_track(&duplicate).expect("seed duplicate");
        let mut cache = CanonicalTargetCache::default();
        let plan = db
            .plan_duplicate_alias_reconciliation(&mut cache)
            .expect("plan reconciliation");
        let replacements = plan.replacements();
        let merged = replacements
            .get(&duplicate.id)
            .expect("duplicate replacement")
            .clone();
        assert_eq!(merged.id, survivor.id);
        assert_eq!(merged.normalization_source.as_deref(), Some("replaygain"));

        let prefs_path = std::env::temp_dir().join(format!(
            "viby-queue-add-lock-prefs-{}.json",
            uuid::Uuid::new_v4()
        ));
        let preferences = PlaybackPreferencesStore::open(&prefs_path);
        let (player, _commands) = AudioPlayer::new_without_audio_thread(&preferences);
        let queue = QueueState(Mutex::new(PlaybackQueue::new()));

        let (resolved_tx, resolved_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let queue_ref = &queue;
        let db_ref = &db;
        let duplicate_id = duplicate.id.clone();
        let duplicate_id_ref = &duplicate_id;
        let player_ref = &player;
        let replacements_ref = &replacements;
        thread::scope(|scope| {
            let add = scope.spawn(move || {
                mutate_queue_with_resolved(
                    queue_ref,
                    || {
                        let track = resolve_queue_track(db_ref, duplicate_id_ref)?;
                        resolved_tx.send(()).expect("signal resolved track");
                        release_rx
                            .recv_timeout(Duration::from_secs(5))
                            .expect("wait for merge commit");
                        Ok(track)
                    },
                    |queue, track| queue.add(track),
                )
                .expect("add stale duplicate")
            });
            resolved_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("add resolved duplicate while holding transition lock");
            db.apply_duplicate_alias_reconciliation(&plan)
                .expect("commit merge");
            assert!(
                db.get_track(&duplicate.id)
                    .expect("read duplicate")
                    .is_none()
            );
            let reconcile = scope.spawn(move || {
                reconcile_playback_tracks_after_commit_for_tests(
                    player_ref,
                    queue_ref,
                    replacements_ref,
                )
                .expect("post-commit reconcile")
            });
            release_tx.send(()).expect("release queue add");
            let payload = add.join().expect("add join");
            assert_eq!(payload.tracks.len(), 1);
            assert_eq!(payload.tracks[0].id, "duplicate");
            reconcile.join().expect("reconcile join");
        });

        let tracks = queue.0.lock().expect("queue lock").get_tracks().to_vec();
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].id, "survivor");
        assert_eq!(
            tracks[0].normalization_source.as_deref(),
            Some("replaygain")
        );
        assert_eq!(tracks[0].replaygain_track_gain, Some(-5.0));

        drop(db);
        let _ = std::fs::remove_file(prefs_path);
        std::fs::remove_dir_all(directory).expect("remove temp directory");
    }
}
