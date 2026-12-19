use super::*;

#[test]
fn gapless_promotion_waits_for_failed_alias_merge_rollback() {
    assert_promotion_waits_for_alias_merge(false);
}

#[test]
fn gapless_promotion_waits_for_successful_alias_merge_reconcile() {
    assert_promotion_waits_for_alias_merge(true);
}

#[test]
fn gapless_promotion_records_history_before_failed_alias_merge_rollback() {
    use crate::error::AppError;
    use crate::library::database::Database;
    use crate::library::play_history::{PlayHistoryShutdownOutcome, PlayHistoryWriter};
    use crate::models::Track;
    use crate::playback::metadata_refresh::test_support::apply_playback_alias_merge_with_install_for_tests;
    use crate::playback::transition::test_support::{
        playback_transition_is_locked, serialize_playback_transition_test,
    };
    use std::collections::HashMap;
    use std::sync::{Arc, mpsc};
    use std::thread;
    use std::time::Duration;

    let _serial = serialize_playback_transition_test();
    let (player, queue, prefs_path, duplicate, survivor) = promotion_fixture();
    let db = Database::open(":memory:").expect("open library database");
    db.upsert_track(&duplicate).expect("seed duplicate");
    db.upsert_track(&survivor).expect("seed survivor");
    let writer = Arc::new(PlayHistoryWriter::new(db.clone()).expect("start history writer"));
    let replacements = HashMap::from([(duplicate.id.clone(), survivor)]);
    let aliases = HashMap::from([(
        duplicate.id.clone(),
        replacements
            .get(&duplicate.id)
            .expect("replacement")
            .id
            .clone(),
    )]);
    let alias_keys = vec![duplicate.id.clone()];

    let (record_entered_tx, record_entered_rx) = mpsc::channel();
    let (release_record_tx, release_record_rx) = mpsc::channel();
    let (merge_started_tx, merge_started_rx) = mpsc::channel();
    let (merge_install_entered_tx, merge_install_entered_rx) = mpsc::channel();
    let (promotion_tx, promotion_rx) = mpsc::channel();
    let (merge_tx, merge_rx) = mpsc::channel();
    thread::scope(|scope| {
        let player_ref = &player;
        let queue_ref = &queue;
        let record_writer = Arc::clone(&writer);
        let promotion = scope.spawn(move || {
            let result = promote_queued_track_for_tests_with_history(
                player_ref,
                queue_ref,
                2.0,
                move |track_id| {
                    assert!(playback_transition_is_locked());
                    record_entered_tx.send(()).expect("signal record entry");
                    release_record_rx
                        .recv_timeout(Duration::from_secs(5))
                        .expect("wait for merge attempt");
                    assert!(playback_transition_is_locked());
                    record_writer
                        .try_record_play(track_id, "gapless_promotion")
                        .expect("record promotion");
                },
            )
            .expect("promotion succeeds");
            promotion_tx.send(result).expect("signal promotion result");
        });

        record_entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("promotion holds transition during history record");

        let replacements_ref = &replacements;
        let install_writer = Arc::clone(&writer);
        let rollback_writer = Arc::clone(&writer);
        let merge = scope.spawn(move || {
            merge_started_tx.send(()).expect("signal merge start");
            let result = apply_playback_alias_merge_with_install_for_tests::<()>(
                player_ref,
                queue_ref,
                replacements_ref,
                move || {
                    assert!(playback_transition_is_locked());
                    merge_install_entered_tx
                        .send(())
                        .expect("signal merge install");
                    install_writer
                        .install_track_aliases(&aliases)
                        .expect("install aliases");
                    Ok(())
                },
                move || {
                    assert!(playback_transition_is_locked());
                    rollback_writer
                        .remove_track_aliases(&alias_keys)
                        .expect("rollback aliases");
                },
                || {
                    assert!(playback_transition_is_locked());
                    Err::<((), HashMap<String, Track>), _>(AppError::Other(
                        "injected merge failure".to_string(),
                    ))
                },
            );
            merge_tx.send(result).expect("signal merge result");
        });

        merge_started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("merge started");
        assert!(
            merge_install_entered_rx
                .recv_timeout(Duration::from_millis(100))
                .is_err(),
            "alias install must wait for promotion history record under transition lock"
        );

        release_record_tx
            .send(())
            .expect("release promotion record");
        merge_install_entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("alias install proceeds after promotion releases transition lock");
        assert!(
            promotion_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("promotion completed")
        );
        assert!(
            merge_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("merge completed")
                .is_err()
        );
        promotion.join().expect("promotion join");
        merge.join().expect("merge join");
    });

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
