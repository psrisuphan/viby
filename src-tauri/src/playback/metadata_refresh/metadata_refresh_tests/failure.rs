use super::*;

#[test]
fn poisoned_transition_lock_failure_runs_rollback_without_rekeying() {
    use crate::error::AppError;
    use crate::playback::transition::test_support::{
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
        super::test_support::apply_playback_alias_merge::<()>(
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
fn failed_alias_merge_runs_rollback_under_lock_and_publishes_only_final_state() {
    use crate::error::AppError;
    use crate::playback::transition::test_support::{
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
    let result = super::test_support::apply_playback_alias_merge(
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
    use crate::playback::transition::lock_playback_transition;
    use crate::playback::transition::test_support::{
        playback_transition_is_locked, serialize_playback_transition_test,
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
