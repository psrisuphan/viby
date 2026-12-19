use super::*;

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
        rekey_playback_tracks_from_replacements(&player, &queue, &replacements).expect("prekey");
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
