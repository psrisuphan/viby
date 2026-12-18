//! Propagate updated library metadata into live player and queue snapshots.

use std::collections::HashMap;

use tauri::{AppHandle, Manager};

use crate::audio::player::{AudioPlayer, PlayerTrackReferenceSnapshot};
use crate::error::AppError;
use crate::library::database::{Database, DuplicateAliasMerge};
use crate::models::{QueuePayload, Track};

use super::controls::emit_current_playback_state;
use super::events::emit_queue_payload_changed;
use super::queue::{PlaybackQueue, QueueState, QueueTrackReferenceSnapshot};
use super::transition::lock_playback_transition;

/// What a metadata refresh changed, so the caller decides which events to emit.
struct MetadataRefresh {
    player_changed: bool,
    queue_payload: Option<QueuePayload>,
}

impl MetadataRefresh {
    fn unchanged() -> Self {
        Self {
            player_changed: false,
            queue_payload: None,
        }
    }

    /// Combine an earlier live-state change with a later reconciliation so the
    /// UI receives one publication describing the final state.
    fn combine(self, later: Self) -> Self {
        Self {
            player_changed: self.player_changed || later.player_changed,
            queue_payload: later.queue_payload.or(self.queue_payload),
        }
    }
}

#[derive(Default)]
struct PlaybackRekeySnapshot {
    player: PlayerTrackReferenceSnapshot,
    queue: QueueTrackReferenceSnapshot,
}

fn queue_payload_if_changed(queue: &PlaybackQueue, changed: bool) -> Option<QueuePayload> {
    changed.then(|| super::events::queue_changed_payload(queue))
}

fn publish_metadata_refresh(
    app: &AppHandle,
    player: &AudioPlayer,
    queue: &QueueState,
    refresh: MetadataRefresh,
) {
    let queue_changed = refresh.queue_payload.is_some();
    if let Some(payload) = refresh.queue_payload {
        emit_queue_payload_changed(app, &payload);
    }
    if refresh.player_changed || queue_changed {
        emit_current_playback_state(app, player, queue);
    }
}

/// Re-reads the rows for tracks held by the player or queue and applies them to both.
/// Kept free of Tauri handles so tests can drive rows written by a rescan through this path.
fn refresh_playback_metadata_from_database(
    db: &Database,
    player: &AudioPlayer,
    queue: &QueueState,
) -> Result<MetadataRefresh, AppError> {
    let mut track_ids = player.metadata_track_ids();
    {
        let q = queue
            .0
            .lock()
            .map_err(|error| AppError::Other(error.to_string()))?;
        track_ids.extend(q.get_tracks().iter().map(|track| track.id.clone()));
    }
    track_ids.sort_unstable();
    track_ids.dedup();
    if track_ids.is_empty() {
        return Ok(MetadataRefresh::unchanged());
    }

    let tracks = db
        .get_tracks_by_ids(&track_ids)
        .map_err(AppError::from)?
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();

    let queue_payload = {
        let mut q = queue
            .0
            .lock()
            .map_err(|error| AppError::Other(error.to_string()))?;
        let changed = q.refresh_track_metadata(&tracks);
        queue_payload_if_changed(&q, changed)
    };
    let player_changed = player.refresh_track_metadata(&tracks);
    Ok(MetadataRefresh {
        player_changed,
        queue_payload,
    })
}

fn refresh_playback_metadata_with_publish(
    db: &Database,
    player: &AudioPlayer,
    queue: &QueueState,
    publish: impl FnOnce(MetadataRefresh),
) -> Result<(), AppError> {
    let _transition = lock_playback_transition()?;
    let refresh = refresh_playback_metadata_from_database(db, player, queue)?;
    publish(refresh);
    Ok(())
}

pub(crate) fn refresh_playback_metadata(
    app: &AppHandle,
    player: &AudioPlayer,
    queue: &QueueState,
    db: &Database,
) -> Result<(), AppError> {
    refresh_playback_metadata_with_publish(db, player, queue, |refresh| {
        publish_metadata_refresh(app, player, queue, refresh)
    })
}

fn rekey_playback_tracks_from_replacements(
    player: &AudioPlayer,
    queue: &QueueState,
    replacements: &HashMap<String, Track>,
) -> Result<(MetadataRefresh, PlaybackRekeySnapshot), AppError> {
    if replacements.is_empty() {
        return Ok((
            MetadataRefresh::unchanged(),
            PlaybackRekeySnapshot::default(),
        ));
    }

    let (player_changed, player_snapshot) =
        player.replace_track_references_with_snapshot(replacements);
    let queue_update = {
        let q = queue
            .0
            .lock()
            .map_err(|error| AppError::Other(error.to_string()));
        q.map(|mut q| {
            let (changed, snapshot) = q.replace_track_references_with_snapshot(replacements);
            let payload = queue_payload_if_changed(&q, changed);
            (payload, snapshot)
        })
    };
    let (queue_payload, queue_snapshot) = match queue_update {
        Ok(update) => update,
        Err(error) => {
            player.restore_track_references(&player_snapshot);
            return Err(error);
        }
    };
    Ok((
        MetadataRefresh {
            player_changed,
            queue_payload,
        },
        PlaybackRekeySnapshot {
            player: player_snapshot,
            queue: queue_snapshot,
        },
    ))
}

fn restore_playback_tracks(
    player: &AudioPlayer,
    queue: &QueueState,
    snapshot: &PlaybackRekeySnapshot,
) -> Result<MetadataRefresh, AppError> {
    let player_changed = player.restore_track_references(&snapshot.player);
    let queue_payload = {
        let mut q = queue
            .0
            .lock()
            .map_err(|error| AppError::Other(error.to_string()))?;
        let changed = q.restore_track_references(&snapshot.queue);
        queue_payload_if_changed(&q, changed)
    };
    Ok(MetadataRefresh {
        player_changed,
        queue_payload,
    })
}

fn committed_replacements(replacements: &HashMap<String, Track>) -> HashMap<String, Track> {
    let mut committed = replacements.clone();
    for track in replacements.values() {
        committed.insert(track.id.clone(), track.clone());
    }
    committed
}

fn reconcile_playback_tracks_after_commit_locked(
    player: &AudioPlayer,
    queue: &QueueState,
    replacements: &HashMap<String, Track>,
) -> Result<MetadataRefresh, AppError> {
    if replacements.is_empty() {
        return Ok(MetadataRefresh::unchanged());
    }
    let committed = committed_replacements(replacements);
    let (refresh, _snapshot) = rekey_playback_tracks_from_replacements(player, queue, &committed)?;
    Ok(refresh)
}

/// Re-reconcile live player and queue references under the playback transition
/// lock after a duplicate merge commits. Any playback action that slipped into
/// the rekey/commit window may have installed a pre-commit duplicate row or a
/// survivor row with pre-merge metadata.
#[cfg(test)]
fn reconcile_playback_tracks_after_commit(
    player: &AudioPlayer,
    queue: &QueueState,
    replacements: &HashMap<String, Track>,
) -> Result<MetadataRefresh, AppError> {
    let _transition = lock_playback_transition()?;
    reconcile_playback_tracks_after_commit_locked(player, queue, replacements)
}

#[cfg(test)]
pub(crate) fn reconcile_playback_tracks_after_commit_for_tests(
    player: &AudioPlayer,
    queue: &QueueState,
    replacements: &HashMap<String, Track>,
) -> Result<(), AppError> {
    reconcile_playback_tracks_after_commit(player, queue, replacements).map(|_| ())
}

#[cfg(test)]
fn reconcile_committed_playback_tracks_with_publish(
    player: &AudioPlayer,
    queue: &QueueState,
    replacements: &HashMap<String, Track>,
    publish: impl FnOnce(MetadataRefresh),
) -> Result<(), AppError> {
    if replacements.is_empty() {
        return Ok(());
    }
    // Keep the transition lock through publication so a concurrent playback
    // action cannot emit a newer queue payload that this reconciliation then
    // overwrites with stale track data.
    let _transition = lock_playback_transition()?;
    let refresh = reconcile_playback_tracks_after_commit_locked(player, queue, replacements)?;
    publish(refresh);
    Ok(())
}

#[cfg(test)]
pub(crate) fn reconcile_committed_playback_tracks_for_tests(
    player: &AudioPlayer,
    queue: &QueueState,
    replacements: &HashMap<String, Track>,
    publish: impl FnOnce(),
) -> Result<(), AppError> {
    reconcile_committed_playback_tracks_with_publish(player, queue, replacements, |_| publish())
}

/// Runs the whole alias merge transition under one playback transition lock:
/// history alias publication, provisional rekey, database merge commit,
/// post-commit reconciliation and publication. Playback actions therefore
/// either finish before history aliases are published or observe the committed
/// merged state or rolled-back aliases, never the half-merged window.
fn apply_playback_alias_merge_with_install<T>(
    playback: Option<(&AudioPlayer, &QueueState)>,
    replacements: &HashMap<String, Track>,
    install_aliases: impl FnOnce() -> Result<(), AppError>,
    publish: impl Fn(MetadataRefresh),
    on_failure: impl FnOnce(),
    commit: impl FnOnce() -> Result<(T, HashMap<String, Track>), AppError>,
) -> Result<T, AppError> {
    let _transition = match lock_playback_transition() {
        Ok(transition) => transition,
        Err(error) => {
            on_failure();
            return Err(error);
        }
    };
    if let Err(error) = install_aliases() {
        on_failure();
        return Err(error);
    }
    let Some((player, queue)) = playback.filter(|_| !replacements.is_empty()) else {
        return match commit() {
            Ok((value, _)) => Ok(value),
            Err(error) => {
                on_failure();
                Err(error)
            }
        };
    };
    let (rekey_refresh, snapshot) =
        match rekey_playback_tracks_from_replacements(player, queue, replacements) {
            Ok(rekey) => rekey,
            Err(error) => {
                on_failure();
                return Err(error);
            }
        };
    match commit() {
        Ok((value, committed_replacements)) => {
            let refresh = match reconcile_playback_tracks_after_commit_locked(
                player,
                queue,
                &committed_replacements,
            ) {
                Ok(reconcile) => rekey_refresh.combine(reconcile),
                Err(error) => {
                    eprintln!(
                        "[LibraryScan] Failed to reconcile playback references after alias commit: {error}"
                    );
                    rekey_refresh
                }
            };
            publish(refresh);
            Ok(value)
        }
        Err(error) => {
            // Roll back downstream aliases before dropping the transition lock
            // so no play can observe a failed merge as still redirected.
            on_failure();
            let refresh = match restore_playback_tracks(player, queue, &snapshot) {
                Ok(restored) => rekey_refresh.combine(restored),
                Err(restore_error) => {
                    eprintln!("[Playback] Failed to roll back track alias rekey: {restore_error}");
                    rekey_refresh
                }
            };
            publish(refresh);
            Err(error)
        }
    }
}

#[cfg(test)]
fn apply_playback_alias_merge<T>(
    player: &AudioPlayer,
    queue: &QueueState,
    replacements: &HashMap<String, Track>,
    publish: impl Fn(MetadataRefresh),
    on_failure: impl FnOnce(),
    commit: impl FnOnce() -> Result<(T, HashMap<String, Track>), AppError>,
) -> Result<T, AppError> {
    apply_playback_alias_merge_with_install(
        Some((player, queue)),
        replacements,
        || Ok(()),
        publish,
        on_failure,
        commit,
    )
}

#[cfg(test)]
pub(crate) fn apply_playback_alias_merge_for_tests<T>(
    player: &AudioPlayer,
    queue: &QueueState,
    replacements: &HashMap<String, Track>,
    commit: impl FnOnce() -> Result<T, AppError>,
) -> Result<T, AppError> {
    apply_playback_alias_merge(
        player,
        queue,
        replacements,
        |_| {},
        || {},
        || commit().map(|value| (value, HashMap::new())),
    )
}

#[cfg(test)]
pub(crate) fn apply_playback_alias_merge_with_install_for_tests<T>(
    player: &AudioPlayer,
    queue: &QueueState,
    replacements: &HashMap<String, Track>,
    install_aliases: impl FnOnce() -> Result<(), AppError>,
    on_failure: impl FnOnce(),
    commit: impl FnOnce() -> Result<(T, HashMap<String, Track>), AppError>,
) -> Result<T, AppError> {
    apply_playback_alias_merge_with_install(
        Some((player, queue)),
        replacements,
        install_aliases,
        |_| {},
        on_failure,
        commit,
    )
}

/// Publish history track aliases, re-key live player and queue references to
/// the survivor's merged records, run the database merge commit, reconcile the
/// live references with the committed rows, and publish all changes while
/// holding the transition lock. Alias installation itself happens under the
/// same lock so a failed merge can roll it back before playback observes it.
pub(crate) fn rekey_playback_track_aliases_with_commit(
    app: &AppHandle,
    replacements: &HashMap<String, Track>,
    install_aliases: impl FnOnce() -> Result<(), AppError>,
    on_failure: impl FnOnce(),
    commit: impl FnOnce() -> Result<DuplicateAliasMerge, AppError>,
) -> Result<usize, AppError> {
    let player = app.try_state::<AudioPlayer>();
    let queue = app.try_state::<QueueState>();
    let playback = match (player.as_ref(), queue.as_ref()) {
        (Some(player), Some(queue)) => Some((player.inner(), queue.inner())),
        _ => None,
    };
    apply_playback_alias_merge_with_install(
        playback,
        replacements,
        install_aliases,
        |refresh| {
            if let Some((player, queue)) = playback {
                publish_metadata_refresh(app, player, queue, refresh);
            }
        },
        on_failure,
        || {
            let DuplicateAliasMerge {
                removed_tracks,
                replacements,
            } = commit()?;
            Ok((removed_tracks, replacements))
        },
    )
}

#[cfg(test)]
mod metadata_refresh_tests {
    use super::{
        reconcile_committed_playback_tracks_with_publish, reconcile_playback_tracks_after_commit,
        refresh_playback_metadata_from_database, refresh_playback_metadata_with_publish,
        rekey_playback_tracks_from_replacements, restore_playback_tracks,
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

    #[test]
    fn reconciled_alias_rows_replace_live_player_and_queue_references() {
        use std::collections::HashMap;

        let survivor = track("survivor", "Survivor title");
        let duplicate = track("duplicate", "Duplicate title");
        let prefs_path =
            std::env::temp_dir().join(format!("viby-alias-rekey-{}.json", uuid::Uuid::new_v4()));
        let preferences = PlaybackPreferencesStore::open(&prefs_path);
        let (player, _commands) = AudioPlayer::new_without_audio_thread(&preferences);
        player.seed_current_track_for_tests(duplicate.clone(), 12.0);
        player.seed_queued_track_for_tests(duplicate.clone());
        let queue = QueueState(Mutex::new(PlaybackQueue::new()));
        queue.0.lock().expect("queue lock").add(duplicate.clone());

        let replacements = HashMap::from([(duplicate.id.clone(), survivor.clone())]);
        let (refresh, _snapshot) =
            rekey_playback_tracks_from_replacements(&player, &queue, &replacements).expect("rekey");
        assert!(refresh.player_changed);
        let payload = refresh.queue_payload.expect("queue changed");
        assert_eq!(payload.tracks[0].id, "survivor");
        assert_eq!(payload.tracks[0].title, "Survivor title");
        let snapshot = player.get_state();
        let current = snapshot.current_track.expect("current track");
        assert_eq!(current.id, "survivor");
        assert_eq!(current.title, "Survivor title");
        assert_eq!(snapshot.position_secs, 12.0);
        assert_eq!(
            player.track_paths_for_tests(),
            (
                Some(survivor.file_path.clone()),
                Some(survivor.file_path.clone())
            )
        );
        let _ = std::fs::remove_file(prefs_path);
    }

    #[test]
    fn rekey_rollback_restores_player_and_queue_references() {
        use std::collections::HashMap;

        let survivor = track("survivor", "Survivor title");
        let duplicate = track("duplicate", "Duplicate title");
        let prefs_path =
            std::env::temp_dir().join(format!("viby-alias-rollback-{}.json", uuid::Uuid::new_v4()));
        let preferences = PlaybackPreferencesStore::open(&prefs_path);
        let (player, _commands) = AudioPlayer::new_without_audio_thread(&preferences);
        player.seed_current_track_for_tests(duplicate.clone(), 12.0);
        player.seed_queued_track_for_tests(duplicate.clone());
        let queue = QueueState(Mutex::new(PlaybackQueue::new()));
        queue.0.lock().expect("queue lock").add(duplicate.clone());

        let replacements = HashMap::from([(duplicate.id.clone(), survivor)]);
        let (_refresh, snapshot) =
            rekey_playback_tracks_from_replacements(&player, &queue, &replacements).expect("rekey");
        let restored = restore_playback_tracks(&player, &queue, &snapshot).expect("restore");
        assert!(restored.player_changed);
        let payload = restored.queue_payload.expect("queue restored");
        assert_eq!(payload.tracks[0].id, "duplicate");
        assert_eq!(payload.tracks[0].title, "Duplicate title");
        let state = player.get_state();
        assert_eq!(state.current_track.expect("current track").id, "duplicate");
        assert_eq!(
            player.track_paths_for_tests(),
            (
                Some(duplicate.file_path.clone()),
                Some(duplicate.file_path.clone())
            )
        );
        let _ = std::fs::remove_file(prefs_path);
    }

    #[test]
    fn concurrent_play_during_rekey_merge_window_is_reconciled_after_commit() {
        use crate::library::path_identity::CanonicalTargetCache;
        use crate::playback::transition::{
            lock_playback_transition, serialize_playback_transition_test,
        };
        use std::sync::mpsc;
        use std::thread;
        use std::time::Duration;

        let _serial = serialize_playback_transition_test();

        let directory =
            std::env::temp_dir().join(format!("viby-concurrent-rekey-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(directory.join("nested")).expect("create temp directory");
        let directory = directory.canonicalize().expect("canonical temp directory");
        let target = directory.join("song.wav");
        std::fs::write(&target, b"audio fixture").expect("write fixture");
        let alias_path = directory.join("nested").join("..").join("song.wav");

        let db = Database::open(":memory:").expect("open library database");
        let mut survivor = track("survivor", "Survivor title");
        survivor.file_path = target.to_string_lossy().into_owned();
        survivor.date_added = "2024-01-01T00:00:00Z".to_string();
        let mut duplicate = track("duplicate", "Duplicate title");
        duplicate.file_path = alias_path.to_string_lossy().into_owned();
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
            "viby-concurrent-rekey-prefs-{}.json",
            uuid::Uuid::new_v4()
        ));
        let preferences = PlaybackPreferencesStore::open(&prefs_path);
        let (player, _commands) = AudioPlayer::new_without_audio_thread(&preferences);
        player.seed_current_track_for_tests(duplicate.clone(), 12.0);
        let queue = QueueState(Mutex::new(PlaybackQueue::new()));
        queue.0.lock().expect("queue lock").add(duplicate.clone());

        let (_refresh, _snapshot) =
            rekey_playback_tracks_from_replacements(&player, &queue, &replacements)
                .expect("pre-commit rekey");
        assert_eq!(
            player.get_state().current_track.expect("current").id,
            survivor.id
        );
        assert_eq!(
            player
                .get_state()
                .current_track
                .expect("current")
                .replaygain_track_gain,
            Some(-5.0)
        );

        // Analysis updates the duplicate after the plan snapshot was built but
        // before the merge transaction commits the fresh metadata.
        db.update_track_normalization(&duplicate.id, -8.5, 0.75, "analysis")
            .expect("update normalization after plan");

        // Simulate play_track/play_tracks preparing the duplicate row from the
        // pre-commit database, holding the transition lock while the merge
        // commits, and installing the prepared duplicate afterward.
        let (prepared_tx, prepared_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let (installed_tx, installed_rx) = mpsc::channel();
        let merge_result = thread::scope(|scope| {
            let duplicate_id = duplicate.id.clone();
            let db_ref = &db;
            let player_ref = &player;
            let queue_ref = &queue;
            let play = scope.spawn(move || {
                let _transition = lock_playback_transition().expect("transition lock");
                let duplicate_row = db_ref
                    .get_track(&duplicate_id)
                    .expect("read duplicate")
                    .expect("duplicate still exists before commit");
                prepared_tx.send(()).expect("signal prepared play");
                release_rx
                    .recv_timeout(Duration::from_secs(5))
                    .expect("wait for merge commit");
                player_ref.seed_current_track_for_tests(duplicate_row.clone(), 0.0);
                let mut q = queue_ref.0.lock().expect("queue lock");
                q.play_now(duplicate_row);
                installed_tx.send(()).expect("signal installed play");
            });
            prepared_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("play prepared duplicate row");
            let merge_result = db
                .apply_duplicate_alias_reconciliation(&plan)
                .expect("commit merge");
            release_tx.send(()).expect("release play");
            installed_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("play installed duplicate row");
            play.join().expect("play thread join");
            merge_result
        });

        assert!(
            db.get_track(&duplicate.id)
                .expect("read duplicate")
                .is_none()
        );
        assert_eq!(
            player.get_state().current_track.expect("current").id,
            duplicate.id
        );

        let refresh =
            reconcile_playback_tracks_after_commit(&player, &queue, &merge_result.replacements)
                .expect("post-commit reconcile");
        assert!(refresh.player_changed);
        let current = player.get_state().current_track.expect("current");
        assert_eq!(current.id, survivor.id);
        assert_eq!(current.normalization_source.as_deref(), Some("analysis"));
        assert_eq!(current.replaygain_track_gain, Some(-8.5));
        assert_eq!(current.replaygain_track_peak, Some(0.75));
        let q = queue.0.lock().expect("queue lock");
        assert_eq!(q.len(), 2);
        assert!(q.get_tracks().iter().all(|track| {
            track.id == survivor.id
                && track.normalization_source.as_deref() == Some("analysis")
                && track.replaygain_track_gain == Some(-8.5)
                && track.replaygain_track_peak == Some(0.75)
        }));

        drop(q);
        drop(db);
        let _ = std::fs::remove_file(prefs_path);
        std::fs::remove_dir_all(directory).expect("remove temp directory");
    }

    #[test]
    fn rollback_preserves_legitimate_survivor_playback_during_rekey_window() {
        use std::collections::HashMap;

        let survivor = track("survivor", "Survivor title");
        let duplicate = track("duplicate", "Duplicate title");
        let prefs_path = std::env::temp_dir().join(format!(
            "viby-survivor-rollback-{}.json",
            uuid::Uuid::new_v4()
        ));
        let preferences = PlaybackPreferencesStore::open(&prefs_path);
        let (player, _commands) = AudioPlayer::new_without_audio_thread(&preferences);
        player.seed_current_track_for_tests(duplicate.clone(), 12.0);
        let queue = QueueState(Mutex::new(PlaybackQueue::new()));
        queue.0.lock().expect("queue lock").add(duplicate.clone());

        let replacements = HashMap::from([(duplicate.id.clone(), survivor.clone())]);
        let (_refresh, snapshot) =
            rekey_playback_tracks_from_replacements(&player, &queue, &replacements)
                .expect("prekey");
        assert_eq!(
            player.get_state().current_track.expect("current").id,
            survivor.id
        );

        // A legitimate user action during the window plays the survivor and
        // replaces the queue with that play_tracks result.
        player
            .load_track(&survivor.file_path, survivor.clone())
            .expect("play survivor");
        queue
            .0
            .lock()
            .expect("queue lock")
            .replace(vec![survivor.clone()]);

        let restored = restore_playback_tracks(&player, &queue, &snapshot).expect("rollback");
        assert!(!restored.player_changed);
        assert!(restored.queue_payload.is_none());
        let current = player.get_state().current_track.expect("current");
        assert_eq!(current.id, survivor.id);
        assert_eq!(
            queue
                .0
                .lock()
                .expect("queue lock")
                .get_tracks()
                .iter()
                .map(|track| track.id.as_str())
                .collect::<Vec<_>>(),
            vec!["survivor"]
        );

        let _ = std::fs::remove_file(prefs_path);
    }

    #[test]
    fn queue_reorder_and_removal_during_rekey_window_restore_by_entry_identity() {
        use std::collections::HashMap;

        let survivor = track("survivor", "Survivor title");
        let duplicate = track("duplicate", "Duplicate title");
        let other = track("other", "Other title");
        let replacements = HashMap::from([(duplicate.id.clone(), survivor.clone())]);
        let prefs_path = std::env::temp_dir().join(format!(
            "viby-queue-window-rollback-{}.json",
            uuid::Uuid::new_v4()
        ));
        let preferences = PlaybackPreferencesStore::open(&prefs_path);
        let (player, _commands) = AudioPlayer::new_without_audio_thread(&preferences);

        let reordered = QueueState(Mutex::new(PlaybackQueue::new()));
        {
            let mut q = reordered.0.lock().expect("queue lock");
            q.add(other.clone());
            q.add(duplicate.clone());
        }
        let (_refresh, snapshot) =
            rekey_playback_tracks_from_replacements(&player, &reordered, &replacements)
                .expect("prekey reordered queue");
        reordered.0.lock().expect("queue lock").move_item(1, 0);
        restore_playback_tracks(&player, &reordered, &snapshot).expect("rollback reorder");
        assert_eq!(
            reordered
                .0
                .lock()
                .expect("queue lock")
                .get_tracks()
                .iter()
                .map(|track| track.id.as_str())
                .collect::<Vec<_>>(),
            vec!["duplicate", "other"]
        );

        let shifted = QueueState(Mutex::new(PlaybackQueue::new()));
        {
            let mut q = shifted.0.lock().expect("queue lock");
            q.add(other.clone());
            q.add(duplicate.clone());
        }
        let (_refresh, snapshot) =
            rekey_playback_tracks_from_replacements(&player, &shifted, &replacements)
                .expect("prekey shifted queue");
        shifted.0.lock().expect("queue lock").remove(0);
        restore_playback_tracks(&player, &shifted, &snapshot).expect("rollback removal");
        assert_eq!(
            shifted
                .0
                .lock()
                .expect("queue lock")
                .get_tracks()
                .iter()
                .map(|track| track.id.as_str())
                .collect::<Vec<_>>(),
            vec!["duplicate"]
        );

        let removed = QueueState(Mutex::new(PlaybackQueue::new()));
        {
            let mut q = removed.0.lock().expect("queue lock");
            q.add(other.clone());
            q.add(duplicate.clone());
        }
        let (_refresh, snapshot) =
            rekey_playback_tracks_from_replacements(&player, &removed, &replacements)
                .expect("prekey removed queue");
        removed.0.lock().expect("queue lock").remove(1);
        restore_playback_tracks(&player, &removed, &snapshot).expect("rollback removed entry");
        assert_eq!(
            removed
                .0
                .lock()
                .expect("queue lock")
                .get_tracks()
                .iter()
                .map(|track| track.id.as_str())
                .collect::<Vec<_>>(),
            vec!["other"]
        );

        let _ = std::fs::remove_file(prefs_path);
    }

    #[cfg(unix)]
    #[test]
    fn reconciled_alias_rekey_uses_merged_plan_metadata_before_database_commit() {
        use crate::library::path_identity::CanonicalTargetCache;
        use std::os::unix::fs::symlink;

        let directory =
            std::env::temp_dir().join(format!("viby-metadata-plan-rekey-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&directory).expect("create temp directory");
        let directory = directory.canonicalize().expect("canonical temp directory");
        let target = directory.join("survivor.wav");
        let alias = directory.join("duplicate.wav");
        std::fs::write(&target, b"audio fixture").expect("write target fixture");
        symlink(&target, &alias).expect("create alias symlink");

        let db = Database::open(":memory:").expect("open library database");
        let mut survivor = track("survivor", "Survivor title");
        survivor.file_path = target.to_string_lossy().into_owned();
        survivor.date_added = "2024-02-01T00:00:00Z".to_string();
        survivor.file_modified_unix = Some(10);
        let mut duplicate = track("duplicate", "Duplicate title");
        duplicate.file_path = alias.to_string_lossy().into_owned();
        duplicate.date_added = "2024-01-01T00:00:00Z".to_string();
        duplicate.replaygain_track_gain = Some(-7.5);
        duplicate.replaygain_track_peak = Some(0.9);
        duplicate.normalization_source = Some("replaygain".to_string());
        duplicate.file_modified_unix = Some(20);
        db.upsert_track(&survivor).expect("seed survivor");
        db.upsert_track(&duplicate).expect("seed duplicate");

        let prefs_path =
            std::env::temp_dir().join(format!("viby-plan-rekey-{}.json", uuid::Uuid::new_v4()));
        let preferences = PlaybackPreferencesStore::open(&prefs_path);
        let (player, _commands) = AudioPlayer::new_without_audio_thread(&preferences);
        player.seed_current_track_for_tests(duplicate.clone(), 7.0);
        let queue = QueueState(Mutex::new(PlaybackQueue::new()));
        queue.0.lock().expect("queue lock").add(duplicate.clone());

        let mut cache = CanonicalTargetCache::default();
        let plan = db
            .plan_duplicate_alias_reconciliation(&mut cache)
            .expect("plan reconciliation");
        let replacements = plan.replacements();
        // The database still holds the pre-merge survivor row here.
        let stored_before = db.get_track("survivor").expect("read survivor").unwrap();
        assert_eq!(stored_before.normalization_source, None);

        let (refresh, _snapshot) =
            rekey_playback_tracks_from_replacements(&player, &queue, &replacements).expect("rekey");
        let payload = refresh.queue_payload.expect("queue changed");
        let rekeyed = &payload.tracks[0];
        assert_eq!(rekeyed.id, "survivor");
        assert_eq!(rekeyed.file_path, survivor.file_path);
        assert_eq!(rekeyed.date_added, "2024-01-01T00:00:00Z");
        assert_eq!(rekeyed.file_modified_unix, Some(20));
        assert_eq!(rekeyed.replaygain_track_gain, Some(-7.5));
        assert_eq!(rekeyed.replaygain_track_peak, Some(0.9));
        assert_eq!(rekeyed.normalization_source.as_deref(), Some("replaygain"));

        let snapshot = player.get_state();
        let current = snapshot.current_track.expect("current track");
        assert_eq!(current.id, "survivor");
        assert_eq!(current.normalization_source.as_deref(), Some("replaygain"));
        assert_eq!(current.replaygain_track_gain, Some(-7.5));
        assert_eq!(
            player.track_paths_for_tests().0.as_deref(),
            Some(survivor.file_path.as_str())
        );

        drop(db);
        let _ = std::fs::remove_file(prefs_path);
        std::fs::remove_dir_all(directory).expect("remove temp directory");
    }

    #[test]
    fn rescan_rows_reach_the_playback_snapshot_without_resetting_progress() {
        let base =
            std::env::temp_dir().join(format!("viby-metadata-refresh-{}", uuid::Uuid::new_v4()));
        let db_path = base.with_extension("db");
        let prefs_path = base.with_extension("json");
        let db = Database::open(&db_path).expect("open library database");
        let original = track("t1", "Old title");
        db.upsert_track(&original).expect("seed library row");

        let preferences = PlaybackPreferencesStore::open(&prefs_path);
        let (player, _commands) = AudioPlayer::new_without_audio_thread(&preferences);
        player.seed_current_track_for_tests(original.clone(), 42.0);
        let queue = QueueState(Mutex::new(PlaybackQueue::new()));
        queue.0.lock().expect("queue lock").add(original);
        let before_revision = queue.0.lock().expect("queue lock").revision();

        // A rescan writes the corrected row through the same batch path the scan uses.
        db.upsert_tracks_batch(&[track("t1", "New title")])
            .expect("rescan writes library row");

        let refresh =
            refresh_playback_metadata_from_database(&db, &player, &queue).expect("refresh");
        assert!(refresh.player_changed);
        let payload = refresh
            .queue_payload
            .expect("queue payload after metadata change");
        assert_eq!(payload.tracks[0].title, "New title");
        assert!(
            payload.revision > before_revision,
            "metadata refresh payloads must advance the queue state revision"
        );

        let snapshot = player.get_state();
        let current = snapshot.current_track.expect("current track in snapshot");
        assert_eq!(current.title, "New title");
        assert_eq!(snapshot.position_secs, 42.0);

        let again = refresh_playback_metadata_from_database(&db, &player, &queue).expect("refresh");
        assert!(!again.player_changed);
        assert!(again.queue_payload.is_none());

        drop(db);
        for path in [
            db_path.clone(),
            db_path.with_extension("db-wal"),
            db_path.with_extension("db-shm"),
            prefs_path,
        ] {
            let _ = std::fs::remove_file(path);
        }
    }
    #[test]
    fn post_commit_reconcile_publishes_while_holding_transition_lock() {
        use crate::playback::transition::{
            lock_playback_transition, playback_transition_is_locked,
            serialize_playback_transition_test,
        };
        use std::collections::HashMap;
        use std::sync::mpsc;
        use std::thread;
        use std::time::Duration;

        let _serial = serialize_playback_transition_test();

        let survivor = track("survivor", "Survivor title");
        let duplicate = track("duplicate", "Duplicate title");
        let prefs_path = std::env::temp_dir().join(format!(
            "viby-reconcile-publish-{}.json",
            uuid::Uuid::new_v4()
        ));
        let preferences = PlaybackPreferencesStore::open(&prefs_path);
        let (player, _commands) = AudioPlayer::new_without_audio_thread(&preferences);
        let queue = QueueState(Mutex::new(PlaybackQueue::new()));
        queue.0.lock().expect("queue lock").add(duplicate.clone());
        let replacements = HashMap::from([(duplicate.id.clone(), survivor)]);

        let (publish_started_tx, publish_started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let (acquired_tx, acquired_rx) = mpsc::channel();
        let player_ref = &player;
        let queue_ref = &queue;
        let replacements_ref = &replacements;
        thread::scope(|scope| {
            let reconcile = scope.spawn(move || {
                reconcile_committed_playback_tracks_with_publish(
                    player_ref,
                    queue_ref,
                    replacements_ref,
                    |refresh| {
                        assert!(playback_transition_is_locked());
                        assert!(refresh.player_changed || refresh.queue_payload.is_some());
                        publish_started_tx.send(()).expect("signal publish");
                        release_rx
                            .recv_timeout(Duration::from_secs(5))
                            .expect("wait for publish release");
                    },
                )
                .expect("reconcile publish");
            });
            publish_started_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("reconcile reached publication");
            assert!(playback_transition_is_locked());
            let (competitor_started_tx, competitor_started_rx) = mpsc::channel();
            let competitor = scope.spawn(move || {
                competitor_started_tx
                    .send(())
                    .expect("signal competitor attempt");
                let _transition = lock_playback_transition().expect("transition lock");
                acquired_tx.send(()).expect("signal competitor lock");
            });
            competitor_started_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("competitor attempted lock while publication was paused");
            release_tx.send(()).expect("release publish");
            acquired_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("competitor acquires lock after publication");
            reconcile.join().expect("reconcile join");
            competitor.join().expect("competitor join");
        });

        let payload = queue.0.lock().expect("queue lock").get_tracks().to_vec();
        assert_eq!(payload.len(), 1);
        assert_eq!(payload[0].id, "survivor");
        let _ = std::fs::remove_file(prefs_path);
    }
    #[test]
    fn metadata_refresh_reads_and_applies_under_transition_lock() {
        use crate::library::path_identity::CanonicalTargetCache;
        use crate::playback::transition::{
            lock_playback_transition, playback_transition_is_locked,
            serialize_playback_transition_test,
        };
        use std::sync::mpsc;
        use std::thread;
        use std::time::Duration;

        let _serial = serialize_playback_transition_test();

        let directory =
            std::env::temp_dir().join(format!("viby-refresh-lock-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(directory.join("nested")).expect("create temp directory");
        let directory = directory.canonicalize().expect("canonical temp directory");
        let target = directory.join("song.wav");
        std::fs::write(&target, b"audio fixture").expect("write fixture");
        let alias_path = directory.join("nested").join("..").join("song.wav");

        let db = Database::open(":memory:").expect("open library database");
        let mut survivor = track("survivor", "Survivor title");
        survivor.file_path = target.to_string_lossy().into_owned();
        survivor.date_added = "2024-01-01T00:00:00Z".to_string();
        let mut duplicate = track("duplicate", "Duplicate title");
        duplicate.file_path = alias_path.to_string_lossy().into_owned();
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

        let prefs_path = std::env::temp_dir().join(format!(
            "viby-refresh-lock-prefs-{}.json",
            uuid::Uuid::new_v4()
        ));
        let preferences = PlaybackPreferencesStore::open(&prefs_path);
        let (player, _commands) = AudioPlayer::new_without_audio_thread(&preferences);
        player.seed_current_track_for_tests(duplicate.clone(), 12.0);
        let queue = QueueState(Mutex::new(PlaybackQueue::new()));
        queue.0.lock().expect("queue lock").add(duplicate);

        let (rekeyed_tx, rekeyed_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let (refresh_started_tx, refresh_started_rx) = mpsc::channel();
        let (refresh_done_tx, refresh_done_rx) = mpsc::channel();
        let (rekey_done_tx, rekey_done_rx) = mpsc::channel();
        let player_ref = &player;
        let queue_ref = &queue;
        let db_ref = &db;
        let replacements_ref = &replacements;
        let plan_ref = &plan;
        thread::scope(|scope| {
            let rekey = scope.spawn(move || {
                let _transition = lock_playback_transition().expect("transition lock");
                let (refresh, _snapshot) = rekey_playback_tracks_from_replacements(
                    player_ref,
                    queue_ref,
                    replacements_ref,
                )
                .expect("pre-commit rekey");
                assert!(refresh.player_changed);
                rekeyed_tx.send(()).expect("signal rekey");
                release_rx
                    .recv_timeout(Duration::from_secs(5))
                    .expect("wait for database commit");
                db_ref
                    .apply_duplicate_alias_reconciliation(plan_ref)
                    .expect("commit merge");
                rekey_done_tx.send(()).expect("signal rekey completion");
            });
            rekeyed_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("rekey completed");
            let refresh = scope.spawn(move || {
                refresh_started_tx.send(()).expect("signal refresh start");
                refresh_playback_metadata_with_publish(db_ref, player_ref, queue_ref, |refresh| {
                    assert!(playback_transition_is_locked());
                    assert!(!refresh.player_changed);
                    assert!(refresh.queue_payload.is_none());
                    refresh_done_tx.send(()).expect("signal refresh done");
                })
                .expect("metadata refresh");
            });
            refresh_started_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("refresh started");
            assert!(playback_transition_is_locked());
            release_tx.send(()).expect("release database commit");
            rekey_done_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("rekey finished");
            refresh_done_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("refresh completed after commit");
            refresh.join().expect("refresh join");
            rekey.join().expect("rekey join");
        });

        let current = player.get_state().current_track.expect("current track");
        assert_eq!(current.id, "survivor");
        assert_eq!(current.normalization_source.as_deref(), Some("replaygain"));
        assert_eq!(current.replaygain_track_gain, Some(-5.0));
        let tracks = queue.0.lock().expect("queue lock").get_tracks().to_vec();
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].id, "survivor");
        assert_eq!(
            tracks[0].normalization_source.as_deref(),
            Some("replaygain")
        );

        drop(db);
        let _ = std::fs::remove_file(prefs_path);
        std::fs::remove_dir_all(directory).expect("remove temp directory");
    }
    #[test]
    fn alias_merge_holds_transition_lock_through_commit_and_reconcile() {
        use crate::playback::transition::{
            lock_playback_transition, playback_transition_is_locked,
            serialize_playback_transition_test,
        };
        use std::collections::HashMap;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::mpsc;
        use std::thread;
        use std::time::Duration;

        let _serial = serialize_playback_transition_test();
        let duplicate = track("duplicate", "Duplicate title");
        let survivor = track("survivor", "Merged title");
        let replacements = HashMap::from([(duplicate.id.clone(), survivor.clone())]);
        let prefs_path = std::env::temp_dir().join(format!(
            "viby-alias-merge-lock-{}.json",
            uuid::Uuid::new_v4()
        ));
        let preferences = PlaybackPreferencesStore::open(&prefs_path);
        let (player, _commands) = AudioPlayer::new_without_audio_thread(&preferences);
        player.seed_current_track_for_tests(duplicate.clone(), 5.0);
        let queue = QueueState(Mutex::new(PlaybackQueue::new()));
        queue.0.lock().expect("queue lock").add(duplicate.clone());

        let (commit_entered_tx, commit_entered_rx) = mpsc::channel();
        let (release_commit_tx, release_commit_rx) = mpsc::channel();
        let (merge_done_tx, merge_done_rx) = mpsc::channel();
        let published = AtomicUsize::new(0);
        thread::scope(|scope| {
            let player_ref = &player;
            let queue_ref = &queue;
            let replacements_ref = &replacements;
            let published_ref = &published;
            let duplicate_id = duplicate.id.clone();
            let fresh_survivor = Track {
                title: "Fresh merged title".to_string(),
                ..survivor.clone()
            };
            let merge = scope.spawn(move || {
                let fresh_replacements = HashMap::from([(duplicate_id, fresh_survivor)]);
                let result = super::apply_playback_alias_merge(
                    player_ref,
                    queue_ref,
                    replacements_ref,
                    |_| {
                        assert!(playback_transition_is_locked());
                        published_ref.fetch_add(1, Ordering::SeqCst);
                    },
                    || {},
                    || {
                        assert!(playback_transition_is_locked());
                        assert_eq!(
                            published_ref.load(Ordering::SeqCst),
                            0,
                            "uncommitted rekey state must not be published before commit"
                        );
                        commit_entered_tx.send(()).expect("signal commit");
                        release_commit_rx
                            .recv_timeout(Duration::from_secs(5))
                            .expect("wait for commit release");
                        Ok::<_, crate::error::AppError>((7usize, fresh_replacements))
                    },
                );
                merge_done_tx.send(result).expect("signal merge done");
            });
            commit_entered_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("merge reached commit while holding lock");
            assert!(playback_transition_is_locked());
            assert_eq!(
                queue.0.lock().expect("queue lock").get_tracks()[0].id,
                "survivor"
            );
            let (acquired_tx, acquired_rx) = mpsc::channel();
            let (competitor_started_tx, competitor_started_rx) = mpsc::channel();
            let competitor = scope.spawn(move || {
                competitor_started_tx
                    .send(())
                    .expect("signal competitor attempt");
                let _transition = lock_playback_transition().expect("competitor lock");
                acquired_tx.send(()).expect("signal competitor lock");
            });
            competitor_started_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("competitor attempted lock during merge commit");
            release_commit_tx.send(()).expect("release commit");
            let result = merge_done_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("merge completes")
                .expect("merge succeeds");
            assert_eq!(result, 7);
            acquired_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("competitor runs after full merge transition");
            merge.join().expect("merge join");
            competitor.join().expect("competitor join");
        });

        assert!(published.load(Ordering::SeqCst) >= 1);
        let current = player.get_state().current_track.expect("current track");
        assert_eq!(current.id, survivor.id);
        assert_eq!(current.title, "Fresh merged title");
        let tracks = queue.0.lock().expect("queue lock").get_tracks().to_vec();
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].id, survivor.id);
        assert_eq!(tracks[0].title, "Fresh merged title");
        let _ = std::fs::remove_file(prefs_path);
    }

    #[test]
    fn poisoned_transition_lock_failure_runs_rollback_without_rekeying() {
        use crate::error::AppError;
        use crate::playback::transition::{
            serialize_playback_transition_test, with_poisoned_playback_transition_lock_for_test,
        };
        use std::collections::HashMap;
        use std::sync::atomic::{AtomicBool, Ordering};

        let _serial = serialize_playback_transition_test();
        let duplicate = track("duplicate", "Duplicate title");
        let survivor = track("survivor", "Survivor title");
        let prefs_path = std::env::temp_dir().join(format!(
            "viby-alias-merge-poisoned-{}.json",
            uuid::Uuid::new_v4()
        ));
        let preferences = PlaybackPreferencesStore::open(&prefs_path);
        let (player, _commands) = AudioPlayer::new_without_audio_thread(&preferences);
        player.seed_current_track_for_tests(duplicate.clone(), 5.0);
        let queue = QueueState(Mutex::new(PlaybackQueue::new()));
        queue.0.lock().expect("queue lock").add(duplicate.clone());
        let replacements = HashMap::from([(duplicate.id.clone(), survivor)]);

        let rolled_back = AtomicBool::new(false);
        let committed = AtomicBool::new(false);
        let failed = with_poisoned_playback_transition_lock_for_test(|| {
            super::apply_playback_alias_merge::<()>(
                &player,
                &queue,
                &replacements,
                |_| panic!("failed merge must not publish"),
                || rolled_back.store(true, Ordering::SeqCst),
                || {
                    committed.store(true, Ordering::SeqCst);
                    Ok::<_, AppError>(((), HashMap::new()))
                },
            )
        });
        assert!(failed.is_err());
        assert!(rolled_back.load(Ordering::SeqCst));
        assert!(!committed.load(Ordering::SeqCst));
        let current = player.get_state().current_track.expect("current track");
        assert_eq!(current.id, duplicate.id);
        assert_eq!(current.title, duplicate.title);
        let tracks = queue.0.lock().expect("queue lock").get_tracks().to_vec();
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].id, duplicate.id);
        let _ = std::fs::remove_file(prefs_path);
    }

    #[test]
    fn rollback_after_seek_restores_duplicate_track_references() {
        use std::collections::HashMap;

        let survivor = track("survivor", "Survivor title");
        let duplicate = track("duplicate", "Duplicate title");
        let prefs_path = std::env::temp_dir().join(format!(
            "viby-alias-seek-rollback-{}.json",
            uuid::Uuid::new_v4()
        ));
        let preferences = PlaybackPreferencesStore::open(&prefs_path);
        let (player, _commands) = AudioPlayer::new_without_audio_thread(&preferences);
        player.seed_current_track_for_tests(duplicate.clone(), 12.0);
        player.seed_queued_track_for_tests(duplicate.clone());
        let queue = QueueState(Mutex::new(PlaybackQueue::new()));
        queue.0.lock().expect("queue lock").add(duplicate.clone());

        let replacements = HashMap::from([(duplicate.id.clone(), survivor.clone())]);
        let (_refresh, snapshot) =
            rekey_playback_tracks_from_replacements(&player, &queue, &replacements).expect("rekey");
        assert_eq!(
            player.get_state().current_track.expect("current").id,
            survivor.id
        );

        player.record_seek_progress_for_tests(42.0);
        let restored = restore_playback_tracks(&player, &queue, &snapshot).expect("rollback");
        assert!(restored.player_changed);
        let payload = restored.queue_payload.expect("queue restored");
        assert_eq!(payload.tracks[0].id, "duplicate");
        assert_eq!(payload.tracks[0].title, "Duplicate title");
        let state = player.get_state();
        let current = state.current_track.expect("current track");
        assert_eq!(current.id, "duplicate");
        assert_eq!(current.title, "Duplicate title");
        assert_eq!(state.position_secs, 42.0);
        assert_eq!(
            player.track_paths_for_tests(),
            (
                Some(duplicate.file_path.clone()),
                Some(duplicate.file_path.clone())
            )
        );
        let _ = std::fs::remove_file(prefs_path);
    }

    #[test]
    fn failed_alias_merge_runs_rollback_under_lock_and_publishes_only_final_state() {
        use crate::error::AppError;
        use crate::playback::transition::{
            playback_transition_is_locked, serialize_playback_transition_test,
        };
        use std::collections::HashMap;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        let _serial = serialize_playback_transition_test();
        let duplicate = track("duplicate", "Duplicate title");
        let survivor = track("survivor", "Survivor title");
        let prefs_path = std::env::temp_dir().join(format!(
            "viby-alias-merge-failure-{}.json",
            uuid::Uuid::new_v4()
        ));
        let preferences = PlaybackPreferencesStore::open(&prefs_path);
        let (player, _commands) = AudioPlayer::new_without_audio_thread(&preferences);
        player.seed_current_track_for_tests(duplicate.clone(), 5.0);
        let queue = QueueState(Mutex::new(PlaybackQueue::new()));
        queue.0.lock().expect("queue lock").add(duplicate.clone());
        let replacements = HashMap::from([(duplicate.id.clone(), survivor)]);

        let published = AtomicUsize::new(0);
        let rolled_back = AtomicBool::new(false);
        let result = super::apply_playback_alias_merge(
            &player,
            &queue,
            &replacements,
            |refresh| {
                assert!(playback_transition_is_locked());
                assert!(rolled_back.load(Ordering::SeqCst));
                assert!(refresh.player_changed || refresh.queue_payload.is_some());
                let state = player.get_state();
                assert_eq!(state.current_track.expect("current track").id, duplicate.id);
                let queue_tracks = queue.0.lock().expect("queue lock").get_tracks().to_vec();
                assert_eq!(queue_tracks.len(), 1);
                assert_eq!(queue_tracks[0].id, duplicate.id);
                published.fetch_add(1, Ordering::SeqCst);
            },
            || {
                assert!(playback_transition_is_locked());
                rolled_back.store(true, Ordering::SeqCst);
            },
            || {
                assert!(playback_transition_is_locked());
                assert_eq!(
                    published.load(Ordering::SeqCst),
                    0,
                    "provisional rekey state must not be published before commit fails"
                );
                Err::<((), HashMap<String, Track>), _>(AppError::Other(
                    "injected merge failure".to_string(),
                ))
            },
        );
        assert!(result.is_err());
        assert!(rolled_back.load(Ordering::SeqCst));
        assert_eq!(published.load(Ordering::SeqCst), 1);
        let state = player.get_state();
        assert_eq!(state.current_track.expect("current").id, duplicate.id);
        let queue_tracks = queue.0.lock().expect("queue lock").get_tracks().to_vec();
        assert_eq!(queue_tracks.len(), 1);
        assert_eq!(queue_tracks[0].id, duplicate.id);
        let _ = std::fs::remove_file(prefs_path);
    }

    #[test]
    fn failed_alias_merge_blocks_play_until_history_aliases_roll_back() {
        use crate::error::AppError;
        use crate::library::play_history::{PlayHistoryShutdownOutcome, PlayHistoryWriter};
        use crate::playback::transition::{
            lock_playback_transition, playback_transition_is_locked,
            serialize_playback_transition_test,
        };
        use std::collections::HashMap;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::mpsc;
        use std::thread;
        use std::time::Duration;

        let _serial = serialize_playback_transition_test();
        let duplicate = track("duplicate", "Duplicate title");
        let survivor = track("survivor", "Survivor title");
        let replacements = HashMap::from([(duplicate.id.clone(), survivor.clone())]);
        let db = Database::open(":memory:").expect("open library database");
        db.upsert_track(&duplicate).expect("seed duplicate");
        db.upsert_track(&survivor).expect("seed survivor");
        let writer = Arc::new(PlayHistoryWriter::new(db.clone()).expect("start history writer"));
        let prefs_path = std::env::temp_dir().join(format!(
            "viby-alias-history-barrier-{}.json",
            uuid::Uuid::new_v4()
        ));
        let preferences = PlaybackPreferencesStore::open(&prefs_path);
        let (player, _commands) = AudioPlayer::new_without_audio_thread(&preferences);
        player.seed_current_track_for_tests(duplicate.clone(), 5.0);
        let queue = QueueState(Mutex::new(PlaybackQueue::new()));
        queue.0.lock().expect("queue lock").add(duplicate.clone());

        let aliases = HashMap::from([(duplicate.id.clone(), survivor.id.clone())]);
        let alias_keys = vec![duplicate.id.clone()];
        let (install_done_tx, install_done_rx) = mpsc::channel();
        let (release_install_tx, release_install_rx) = mpsc::channel();
        let (play_started_tx, play_started_rx) = mpsc::channel();
        let (play_done_tx, play_done_rx) = mpsc::channel();
        let rolled_back = Arc::new(AtomicBool::new(false));
        let played_after_rollback = Arc::new(AtomicBool::new(false));
        let outcome = thread::scope(|scope| {
            let player_ref = &player;
            let queue_ref = &queue;
            let replacements_ref = &replacements;
            let install_writer = Arc::clone(&writer);
            let rollback_writer = Arc::clone(&writer);
            let rolled_back_merge = Arc::clone(&rolled_back);
            let merge = scope.spawn(move || {
                super::apply_playback_alias_merge_with_install::<()>(
                    Some((player_ref, queue_ref)),
                    replacements_ref,
                    move || {
                        assert!(playback_transition_is_locked());
                        install_writer
                            .install_track_aliases(&aliases)
                            .expect("install history aliases");
                        install_done_tx.send(()).expect("signal alias installation");
                        release_install_rx
                            .recv_timeout(Duration::from_secs(5))
                            .expect("wait for commit failure");
                        Ok(())
                    },
                    |_| {
                        assert!(playback_transition_is_locked());
                    },
                    move || {
                        assert!(playback_transition_is_locked());
                        rollback_writer
                            .remove_track_aliases(&alias_keys)
                            .expect("roll back history aliases");
                        rolled_back_merge.store(true, Ordering::SeqCst);
                    },
                    || {
                        assert!(playback_transition_is_locked());
                        Err::<((), HashMap<String, Track>), _>(AppError::Other(
                            "injected merge failure".to_string(),
                        ))
                    },
                )
            });

            install_done_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("aliases installed");
            assert!(playback_transition_is_locked());

            let play_writer = Arc::clone(&writer);
            let played_after_rollback_play = Arc::clone(&played_after_rollback);
            let rolled_back_play = Arc::clone(&rolled_back);
            let play = scope.spawn(move || {
                play_started_tx.send(()).expect("signal play attempt");
                let _transition = lock_playback_transition().expect("transition lock");
                assert!(rolled_back_play.load(Ordering::SeqCst));
                play_writer
                    .try_record_play("duplicate", "play_track")
                    .expect("record play");
                played_after_rollback_play.store(true, Ordering::SeqCst);
                play_done_tx.send(()).expect("signal play recorded");
            });
            play_started_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("play attempted");
            assert!(
                play_done_rx
                    .recv_timeout(Duration::from_millis(100))
                    .is_err(),
                "playback must wait for the merge outcome before recording history"
            );

            release_install_tx
                .send(())
                .expect("release alias installation");
            play_done_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("play completes after rollback");
            play.join().expect("play join");
            merge.join().expect("merge join")
        });

        assert!(outcome.is_err());
        assert!(rolled_back.load(Ordering::SeqCst));
        assert!(played_after_rollback.load(Ordering::SeqCst));
        assert_eq!(
            writer.shutdown(),
            PlayHistoryShutdownOutcome::Completed {
                persisted_records: 1,
                failed_records: 0,
            }
        );
        let entries = db.play_history_entries_for_test().expect("play history");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].0, duplicate.id);
        let _ = std::fs::remove_file(prefs_path);
    }
}
