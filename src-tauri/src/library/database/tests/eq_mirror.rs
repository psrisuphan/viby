use super::*;

#[test]
fn schema_version_5_adds_normalization_columns() {
    let db = open_in_memory();
    let t = sample_track("norm", "/music/norm.mp3");
    db.upsert_track(&t).unwrap();
    let loaded = db.get_track("norm").unwrap().unwrap();
    assert_eq!(loaded.replaygain_track_gain, None);
    assert_eq!(loaded.replaygain_track_peak, None);
}

#[test]
fn track_eq_override_round_trips_and_deletes() {
    let db = open_in_memory();
    let t = sample_track("eq", "/music/eq.mp3");
    db.upsert_track(&t).unwrap();

    let override_ = TrackEqOverride {
        track_id: "eq".to_string(),
        enabled: true,
        preamp_db: -3.0,
        gains: vec![0.0, 1.0, 2.0, 3.0, 4.0, -1.0, -2.0, -3.0, -4.0, 0.5],
        updated_at: "2024-01-02T00:00:00Z".to_string(),
    };

    db.save_track_eq_override(&override_).unwrap();
    let loaded = db.get_track_eq_override("eq").unwrap().unwrap();
    assert!(loaded.enabled);
    assert_eq!(loaded.preamp_db, -3.0);
    assert_eq!(loaded.gains, override_.gains);
    assert_eq!(
        db.cached_track_eq_profile("eq"),
        Some(TrackEqProfile::from_slice(true, -3.0, &override_.gains))
    );

    db.delete_track_eq_override("eq").unwrap();
    assert!(db.get_track_eq_override("eq").unwrap().is_none());
    assert!(db.cached_track_eq_profile("eq").is_none());
}

fn eq_override(track_id: &str, preamp_db: f32, enabled: bool) -> TrackEqOverride {
    TrackEqOverride {
        track_id: track_id.to_string(),
        enabled,
        preamp_db,
        gains: vec![preamp_db / 2.0; 10],
        updated_at: "2024-01-02T00:00:00Z".to_string(),
    }
}

#[test]
fn track_eq_mirror_stays_matched_across_concurrent_save_and_delete() {
    use std::sync::{Arc, mpsc};
    use std::thread;
    use std::time::Duration;

    let db = Arc::new(open_in_memory());
    db.upsert_track(&sample_track("eq", "/music/eq.mp3"))
        .unwrap();
    let override_ = eq_override("eq", 3.0, true);
    let (sql_done_tx, sql_done_rx) = mpsc::channel();
    let (delete_done_tx, delete_done_rx) = mpsc::channel();

    let save_db = Arc::clone(&db);
    let saver = thread::spawn(move || {
        set_after_track_eq_write_hook_for_test(Box::new(move || {
            sql_done_tx.send(()).unwrap();
            // With the writer lock held across the mirror update, a
            // concurrent delete cannot finish until this hook returns.
            let _ = delete_done_rx.recv_timeout(Duration::from_millis(200));
        }));
        save_db.save_track_eq_override(&override_).unwrap();
    });
    sql_done_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("save SQL should complete");

    let delete_db = Arc::clone(&db);
    let deleter = thread::spawn(move || {
        delete_db.delete_track_eq_override("eq").unwrap();
        let _ = delete_done_tx.send(());
    });

    saver.join().unwrap();
    deleter.join().unwrap();
    assert!(db.get_track_eq_override("eq").unwrap().is_none());
    assert!(db.cached_track_eq_profile("eq").is_none());
}

#[test]
fn track_eq_mirror_matches_sqlite_after_concurrent_profile_saves() {
    use std::sync::{Arc, Barrier};
    use std::thread;

    let db = Arc::new(open_in_memory());
    db.upsert_track(&sample_track("eq", "/music/eq.mp3"))
        .unwrap();
    for round in 0..200 {
        let barrier = Arc::new(Barrier::new(2));
        let first_db = Arc::clone(&db);
        let first_barrier = Arc::clone(&barrier);
        let first = thread::spawn(move || {
            first_barrier.wait();
            first_db
                .save_track_eq_override(&eq_override("eq", (round % 5) as f32, true))
                .unwrap();
        });
        let second_db = Arc::clone(&db);
        let second_barrier = Arc::clone(&barrier);
        let second = thread::spawn(move || {
            second_barrier.wait();
            second_db
                .save_track_eq_override(&eq_override("eq", -((round % 7) as f32), false))
                .unwrap();
        });
        first.join().unwrap();
        second.join().unwrap();

        let db_override = db.get_track_eq_override("eq").unwrap().unwrap();
        let cached = db
            .cached_track_eq_profile("eq")
            .expect("saved override remains cached");
        assert_eq!(cached.enabled, db_override.enabled);
        assert_eq!(cached.preamp_db, db_override.preamp_db);
        assert_eq!(
            cached,
            TrackEqProfile::from_slice(
                db_override.enabled,
                db_override.preamp_db,
                &db_override.gains
            )
        );
    }
}

#[test]
fn deleting_and_readding_a_track_clears_its_cached_eq_profile() {
    let db = open_in_memory();
    let track = sample_track("eq", "/music/eq.mp3");
    db.upsert_track(&track).unwrap();
    db.save_track_eq_override(&eq_override("eq", 4.0, true))
        .unwrap();
    assert!(db.cached_track_eq_profile("eq").is_some());

    db.delete_track("eq").unwrap();
    assert!(db.get_track_eq_override("eq").unwrap().is_none());
    assert!(db.cached_track_eq_profile("eq").is_none());

    db.upsert_track(&track).unwrap();
    assert!(db.get_track_eq_override("eq").unwrap().is_none());
    assert!(db.cached_track_eq_profile("eq").is_none());
}

#[test]
fn pruning_stale_tracks_evicts_their_cached_eq_profiles() {
    let db = open_in_memory();
    db.upsert_track(&sample_track("keep", "/music/keep.mp3"))
        .unwrap();
    db.upsert_track(&sample_track("stale", "/music/stale.mp3"))
        .unwrap();
    db.save_track_eq_override(&eq_override("keep", 2.0, true))
        .unwrap();
    db.save_track_eq_override(&eq_override("stale", -2.0, true))
        .unwrap();

    let removed = db
        .remove_missing_tracks_from_scanned_roots(
            &[("/music".to_string(), vec!["/music/keep.mp3".to_string()])],
            &[],
            &[],
            &HashSet::new(),
        )
        .unwrap();

    assert_eq!(removed, 1);
    assert!(db.get_track_eq_override("stale").unwrap().is_none());
    assert!(db.cached_track_eq_profile("stale").is_none());
    assert!(db.cached_track_eq_profile("keep").is_some());
}

#[test]
fn removing_library_folder_evicts_cached_eq_profiles_and_rollback_preserves_them() {
    let db = open_in_memory();
    db.add_library_folder("/music").unwrap();
    db.upsert_track(&sample_track("inside", "/music/inside.mp3"))
        .unwrap();
    db.upsert_track(&sample_track("outside", "/elsewhere/outside.mp3"))
        .unwrap();
    db.save_track_eq_override(&eq_override("inside", 2.0, true))
        .unwrap();
    db.save_track_eq_override(&eq_override("outside", -2.0, true))
        .unwrap();

    db.remove_library_folder("/music").unwrap();
    assert!(db.get_track_eq_override("inside").unwrap().is_none());
    assert!(db.cached_track_eq_profile("inside").is_none());
    assert!(db.cached_track_eq_profile("outside").is_some());

    db.add_library_folder("/rolled-back").unwrap();
    let rollback_track = sample_track("rollback", "/rolled-back/song.mp3");
    db.upsert_track(&rollback_track).unwrap();
    db.save_track_eq_override(&eq_override("rollback", 1.0, true))
        .unwrap();
    db.writer()
        .execute_batch(
            "CREATE TRIGGER reject_rollback_folder_delete
             BEFORE DELETE ON library_folders WHEN OLD.path='/rolled-back'
             BEGIN SELECT RAISE(ABORT, 'injected folder delete failure'); END;",
        )
        .unwrap();
    assert!(db.remove_library_folder("/rolled-back").is_err());
    assert!(db.cached_track_eq_profile("rollback").is_some());
}

#[test]
fn cached_track_eq_overrides_load_with_the_database() {
    let directory =
        std::env::temp_dir().join(format!("viby-eq-cache-test-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&directory).unwrap();
    let path = directory.join("library.sqlite");
    let override_ = TrackEqOverride {
        track_id: "eq".to_string(),
        enabled: false,
        preamp_db: 4.5,
        gains: vec![-1.0; 10],
        updated_at: "2024-01-02T00:00:00Z".to_string(),
    };
    {
        let db = Database::open(&path).unwrap();
        db.upsert_track(&sample_track("eq", "/music/eq.mp3"))
            .unwrap();
        db.save_track_eq_override(&override_).unwrap();
    }
    let reopened = Database::open(&path).unwrap();
    let cached = reopened
        .cached_track_eq_profile("eq")
        .expect("saved override loads into memory cache");
    assert!(!cached.enabled);
    assert_eq!(cached.preamp_db, 4.5);
    assert_eq!(cached.gains_db, [-1.0; crate::audio::eq::BAND_COUNT]);
    let cached_override = reopened
        .cached_track_eq_override("eq")
        .expect("saved override loads into memory cache");
    assert_eq!(cached_override.track_id, override_.track_id);
    assert_eq!(cached_override.enabled, override_.enabled);
    assert_eq!(cached_override.preamp_db, override_.preamp_db);
    assert_eq!(cached_override.gains, override_.gains);
    assert_eq!(cached_override.updated_at, override_.updated_at);
    drop(reopened);
    std::fs::remove_dir_all(directory).unwrap();
}
