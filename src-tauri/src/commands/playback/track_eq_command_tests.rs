use super::test_support::set_before_track_eq_runtime_apply_hook_for_test;
use super::{
    persist_track_eq_override, remove_track_eq_override, validate_eq_topology,
    validate_sound_check_target_lufs,
};
use crate::audio::eq::{BAND_COUNT, EqParams};
use crate::audio::player::AudioPlayer;
use crate::library::database::Database;
use crate::models::{Track, TrackEqOverride};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

#[test]
fn inactive_track_eq_overrides_still_persist_and_delete() {
    let db = Mutex::new(Database::open(":memory:").expect("database"));
    let track = Track {
        id: "not-playing".into(),
        title: "Not Playing".into(),
        artist: "Artist".into(),
        album: "Album".into(),
        album_artist: "Artist".into(),
        genre: String::new(),
        year: None,
        track_number: None,
        disc_number: None,
        duration_secs: 180.0,
        file_path: "/music/not-playing.flac".into(),
        file_size: 0,
        replaygain_track_gain: None,
        replaygain_track_peak: None,
        normalization_source: None,
        file_modified_unix: None,
        date_added: "2024-01-01T00:00:00Z".into(),
    };
    db.lock().unwrap().upsert_track(&track).unwrap();
    let (player, _commands) = AudioPlayer::new_for_test();
    let override_ = TrackEqOverride {
        track_id: "not-playing".into(),
        enabled: false,
        preamp_db: 1.5,
        gains: vec![-2.0; 10],
        updated_at: "2024-01-01T00:00:00Z".into(),
    };

    persist_track_eq_override(&db, &player, &override_).expect("save inactive override");
    assert!(
        db.lock()
            .unwrap()
            .get_track_eq_override("not-playing")
            .unwrap()
            .is_some()
    );

    remove_track_eq_override(&db, &player, "not-playing").expect("delete inactive override");
    assert!(
        db.lock()
            .unwrap()
            .get_track_eq_override("not-playing")
            .unwrap()
            .is_none()
    );
}

#[test]
fn concurrent_save_and_delete_keep_runtime_matched_to_persisted_override() {
    let db = Arc::new(Mutex::new(Database::open(":memory:").expect("database")));
    let track = Track {
        id: "active".into(),
        title: "Active".into(),
        artist: "Artist".into(),
        album: "Album".into(),
        album_artist: "Artist".into(),
        genre: String::new(),
        year: None,
        track_number: None,
        disc_number: None,
        duration_secs: 180.0,
        file_path: "/music/active.flac".into(),
        file_size: 0,
        replaygain_track_gain: None,
        replaygain_track_peak: None,
        normalization_source: None,
        file_modified_unix: None,
        date_added: "2024-01-01T00:00:00Z".into(),
    };
    db.lock().unwrap().upsert_track(&track).unwrap();
    let (player, _commands) = AudioPlayer::new_for_test();
    let player = Arc::new(player);
    let global = Arc::new(EqParams::new());
    global.set(true, 1.0, [0.5; BAND_COUNT]);
    let active_eq = Arc::new(EqParams::for_track(Arc::clone(&global)));
    player.seed_active_track_eq_for_tests(track, Arc::clone(&active_eq));
    let expected_global = global.snapshot();
    let override_ = TrackEqOverride {
        track_id: "active".into(),
        enabled: true,
        preamp_db: 6.0,
        gains: vec![2.0; BAND_COUNT],
        updated_at: "2024-01-01T00:00:00Z".into(),
    };

    let (save_ready_tx, save_ready_rx) = mpsc::channel();
    let (delete_attempting_tx, delete_attempting_rx) = mpsc::channel();
    let save_db = Arc::clone(&db);
    let save_player = Arc::clone(&player);
    let saver = thread::spawn(move || {
        let hook_db = Arc::clone(&save_db);
        set_before_track_eq_runtime_apply_hook_for_test(Box::new(move || {
            save_ready_tx.send(()).unwrap();
            delete_attempting_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("delete should attempt while save holds the database lock");
            assert!(
                matches!(hook_db.try_lock(), Err(std::sync::TryLockError::WouldBlock)),
                "database lock must remain held across runtime apply"
            );
        }));
        persist_track_eq_override(&save_db, &save_player, &override_).expect("save");
    });
    save_ready_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("save should reach runtime apply");

    let delete_db = Arc::clone(&db);
    let delete_player = Arc::clone(&player);
    let deleter = thread::spawn(move || {
        delete_attempting_tx.send(()).unwrap();
        remove_track_eq_override(&delete_db, &delete_player, "active").expect("delete");
    });

    saver.join().unwrap();
    deleter.join().unwrap();

    assert!(
        db.lock()
            .unwrap()
            .get_track_eq_override("active")
            .unwrap()
            .is_none()
    );
    let runtime = active_eq.snapshot();
    assert_eq!(runtime.enabled, expected_global.enabled);
    assert_eq!(runtime.preamp_db, expected_global.preamp_db);
    assert_eq!(runtime.gains_db, expected_global.gains_db);
}

#[test]
fn validates_sound_check_target_lufs_and_eq_topology() {
    for target in [-24.0, -20.0, -16.0, -12.0, -8.0] {
        assert!(validate_sound_check_target_lufs(target).is_ok());
    }
    for invalid in [
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        -24.1,
        -7.9,
        0.0,
        100.0,
    ] {
        let error = validate_sound_check_target_lufs(invalid).unwrap_err();
        assert!(error.contains("finite"), "unexpected error: {error}");
        assert!(
            error.contains("-24") && error.contains("-8"),
            "unexpected error: {error}"
        );
    }

    assert!(validate_eq_topology(0).is_ok());
    assert!(validate_eq_topology(1).is_ok());
    for invalid in [2, 3, u8::MAX] {
        let error = validate_eq_topology(invalid).unwrap_err();
        assert!(
            error.contains("TDF2") && error.contains("SVF"),
            "unexpected error: {error}"
        );
    }
}
