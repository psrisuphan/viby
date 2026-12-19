use super::*;

#[test]
fn concurrent_play_during_rekey_merge_window_is_reconciled_after_commit() {
    use crate::library::path_identity::CanonicalTargetCache;
    use crate::playback::transition::lock_playback_transition;
    use crate::playback::transition::test_support::serialize_playback_transition_test;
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
fn alias_merge_holds_transition_lock_through_commit_and_reconcile() {
    use crate::playback::transition::lock_playback_transition;
    use crate::playback::transition::test_support::{
        playback_transition_is_locked, serialize_playback_transition_test,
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
            let result = super::test_support::apply_playback_alias_merge(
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
