use super::*;

#[test]
fn rescan_rows_reach_the_playback_snapshot_without_resetting_progress() {
    let base = std::env::temp_dir().join(format!("viby-metadata-refresh-{}", uuid::Uuid::new_v4()));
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

    let refresh = refresh_playback_metadata_from_database(&db, &player, &queue).expect("refresh");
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
    use crate::playback::transition::lock_playback_transition;
    use crate::playback::transition::test_support::{
        playback_transition_is_locked, serialize_playback_transition_test,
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
fn metadata_refresh_reads_rows_without_holding_transition_lock() {
    use crate::library::database::test_support::set_before_track_read_hook_for_test;
    use crate::playback::transition::test_support::{
        playback_transition_is_locked, serialize_playback_transition_test,
    };
    use std::cell::Cell;
    use std::rc::Rc;

    let _serial = serialize_playback_transition_test();
    let db = Database::open(":memory:").expect("open library database");
    let original = track("t1", "Old title");
    db.upsert_track(&original).expect("seed library row");
    let prefs_path = std::env::temp_dir().join(format!(
        "viby-refresh-read-lock-{}.json",
        uuid::Uuid::new_v4()
    ));
    let preferences = PlaybackPreferencesStore::open(&prefs_path);
    let (player, _commands) = AudioPlayer::new_without_audio_thread(&preferences);
    player.seed_current_track_for_tests(original.clone(), 12.0);
    let queue = QueueState(Mutex::new(PlaybackQueue::new()));
    queue.0.lock().expect("queue lock").add(original);

    let read_under_lock = Rc::new(Cell::new(None));
    let observed = Rc::clone(&read_under_lock);
    set_before_track_read_hook_for_test(Box::new(move || {
        observed.set(Some(playback_transition_is_locked()));
    }));
    let published_under_lock = Rc::new(Cell::new(None));
    let observed_publish = Rc::clone(&published_under_lock);
    refresh_playback_metadata_with_publish(&db, &player, &queue, |_| {
        observed_publish.set(Some(playback_transition_is_locked()));
    })
    .expect("metadata refresh");

    assert_eq!(
        read_under_lock.get(),
        Some(false),
        "metadata rows must be read before the transition lock is taken"
    );
    assert_eq!(
        published_under_lock.get(),
        Some(true),
        "metadata publication must stay serialized under the transition lock"
    );
    let _ = std::fs::remove_file(prefs_path);
}

#[test]
fn metadata_refresh_retries_instead_of_applying_stale_rows_after_track_update() {
    use crate::library::database::test_support::set_after_track_read_hook_for_test;
    use crate::playback::transition::test_support::serialize_playback_transition_test;
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;

    let _serial = serialize_playback_transition_test();
    let db = Database::open(":memory:").expect("open library database");
    let original = track("t1", "Old title");
    db.upsert_track(&original).expect("seed library row");
    let prefs_path = std::env::temp_dir().join(format!(
        "viby-refresh-stale-read-{}.json",
        uuid::Uuid::new_v4()
    ));
    let preferences = PlaybackPreferencesStore::open(&prefs_path);
    let (player, _commands) = AudioPlayer::new_without_audio_thread(&preferences);
    player.seed_current_track_for_tests(original.clone(), 12.0);
    let queue = QueueState(Mutex::new(PlaybackQueue::new()));
    queue.0.lock().expect("queue lock").add(original.clone());

    let (read_tx, read_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let db_ref = &db;
    let player_ref = &player;
    let queue_ref = &queue;
    thread::scope(|scope| {
        let refresh = scope.spawn(move || {
            set_after_track_read_hook_for_test(Box::new(move || {
                read_tx.send(()).expect("signal stale row loaded");
                release_rx
                    .recv_timeout(Duration::from_secs(5))
                    .expect("wait for track update");
            }));
            refresh_playback_metadata_with_publish(db_ref, player_ref, queue_ref, |_| {})
                .expect("metadata refresh")
        });
        read_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("first metadata read completed");
        db.update_track_normalization(&original, -8.5, 0.75, "analysis")
            .expect("update track row");
        release_tx.send(()).expect("release stale read");
        refresh.join().expect("refresh join");
    });

    let current = player.get_state().current_track.expect("current track");
    assert_eq!(current.replaygain_track_gain, Some(-8.5));
    assert_eq!(current.replaygain_track_peak, Some(0.75));
    assert_eq!(current.normalization_source.as_deref(), Some("analysis"));
    let queued = queue.0.lock().expect("queue lock").get_tracks().to_vec();
    assert_eq!(queued[0].replaygain_track_gain, Some(-8.5));
    assert_eq!(queued[0].normalization_source.as_deref(), Some("analysis"));
    let _ = std::fs::remove_file(prefs_path);
}

#[test]
fn metadata_refresh_publishes_after_rekey_commit_under_transition_lock() {
    use crate::library::path_identity::CanonicalTargetCache;
    use crate::playback::transition::lock_playback_transition;
    use crate::playback::transition::test_support::{
        playback_transition_is_locked, serialize_playback_transition_test,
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
            let (refresh, _snapshot) =
                rekey_playback_tracks_from_replacements(player_ref, queue_ref, replacements_ref)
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
