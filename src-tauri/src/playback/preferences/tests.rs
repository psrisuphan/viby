use super::{PlaybackPreferences, PlaybackPreferencesStore};
use std::fs;
use std::sync::{Arc, Barrier, mpsc};
use std::thread;
use std::time::Duration;

fn preferences_path() -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "viby-playback-preferences-{}.json",
        uuid::Uuid::new_v4()
    ))
}

fn legacy_preferences() -> PlaybackPreferences {
    PlaybackPreferences {
        volume: 0.35,
        is_muted: true,
        previous_volume: 0.35,
        shuffle: true,
        repeat_mode: "all".to_string(),
    }
}

#[test]
fn legacy_controls_migrate_once_and_survive_restart_with_previous_volume() {
    let path = preferences_path();
    let store = PlaybackPreferencesStore::open(&path);
    let (migrated, applied) = store
        .initialize(Some(legacy_preferences()))
        .expect("legacy controls should migrate");

    assert!(applied);
    assert_eq!(migrated.volume, 0.0);
    assert!(migrated.is_muted);
    assert_eq!(migrated.previous_volume, 0.35);
    assert!(migrated.shuffle);
    assert_eq!(migrated.repeat_mode, "all");
    store
        .mark_runtime_ready()
        .expect("startup should mark runtime settings applied");
    drop(store);

    let restarted = PlaybackPreferencesStore::open(&path);
    let (restored, applied_stale_legacy) = restarted
        .initialize(Some(PlaybackPreferences::default()))
        .expect("persisted controls should load");
    assert!(
        applied_stale_legacy,
        "runtime settings must apply after restart"
    );
    assert_eq!(restored, migrated);
    restarted
        .mark_runtime_ready()
        .expect("restarted runtime settings should be applied");

    restarted.update_volume(0.0, true, restored.previous_volume);
    restarted.flush().expect("volume preferences should flush");
    drop(restarted);
    let after_mute_restart = PlaybackPreferencesStore::open(&path).snapshot();
    assert!(after_mute_restart.is_muted);
    assert_eq!(after_mute_restart.previous_volume, 0.35);
    let _ = fs::remove_file(path);
}

#[test]
fn migration_is_queued_behind_pending_updates_so_the_migrated_snapshot_wins() {
    let path = preferences_path();
    let store = PlaybackPreferencesStore::open(&path);
    // An OS media-key change can reach the store before startup restore runs.
    store.update_volume(0.9, false, 0.9);
    let migrated = PlaybackPreferences {
        volume: 0.2,
        is_muted: false,
        previous_volume: 0.2,
        shuffle: false,
        repeat_mode: "off".to_string(),
    };

    let (restored, applied) = store
        .initialize(Some(migrated.clone()))
        .expect("migration should persist through the writer");
    assert!(applied);
    assert_eq!(restored, migrated);
    store.flush().expect("writer should drain queued updates");
    drop(store);

    assert_eq!(PlaybackPreferencesStore::open(&path).snapshot(), migrated);
    let _ = fs::remove_file(path);
}

#[test]
fn muted_low_volume_survives_restart_and_unmutes_to_previous_volume() {
    let path = preferences_path();
    let store = PlaybackPreferencesStore::open(&path);
    store
        .initialize(Some(PlaybackPreferences {
            volume: 0.2,
            is_muted: false,
            previous_volume: 0.2,
            shuffle: false,
            repeat_mode: "off".to_string(),
        }))
        .expect("low volume should migrate");
    store
        .mark_runtime_ready()
        .expect("startup should mark runtime settings applied");
    store.update_volume(0.0, true, 0.2);
    store.flush().expect("mute should persist");
    drop(store);

    let restarted = PlaybackPreferencesStore::open(&path);
    let restored = restarted.snapshot();
    assert!(restored.is_muted);
    assert_eq!(restored.volume, 0.0);
    assert_eq!(restored.previous_volume, 0.2);
    let (startup, applied) = restarted
        .initialize(None)
        .expect("restart should load saved controls");
    assert!(applied);
    assert_eq!(startup, restored);
    restarted
        .mark_runtime_ready()
        .expect("restarted runtime settings should be applied");

    restarted.update_volume(restored.previous_volume, false, restored.previous_volume);
    restarted.flush().expect("unmute should persist");
    drop(restarted);
    let unmuted = PlaybackPreferencesStore::open(&path).snapshot();
    assert!(!unmuted.is_muted);
    assert_eq!(unmuted.volume, 0.2);
    assert_eq!(unmuted.previous_volume, 0.2);
    let _ = fs::remove_file(path);
}

#[test]
fn invalid_legacy_values_are_normalized_before_persistence() {
    let path = preferences_path();
    let store = PlaybackPreferencesStore::open(&path);
    let mut legacy = legacy_preferences();
    legacy.volume = f32::NAN;
    legacy.is_muted = false;
    legacy.previous_volume = -1.0;
    legacy.repeat_mode = "invalid".to_string();

    let (normalized, _) = store
        .initialize(Some(legacy))
        .expect("normalized controls should persist");

    assert_eq!(normalized.volume, 1.0);
    assert_eq!(normalized.previous_volume, 1.0);
    assert_eq!(normalized.repeat_mode, "off");
    let _ = fs::remove_file(path);
}

#[test]
fn runtime_control_updates_are_durable_after_restart() {
    let path = preferences_path();
    let store = PlaybackPreferencesStore::open(&path);
    store
        .initialize(None)
        .expect("default preferences should initialize");
    store
        .mark_runtime_ready()
        .expect("runtime settings should be marked applied");
    store.update_volume(0.2, false, 0.2);
    store.set_shuffle(true);
    store.set_repeat_mode("one");
    store.flush().expect("runtime preferences should flush");
    drop(store);

    let restarted = PlaybackPreferencesStore::open(&path);
    let restored = restarted.snapshot();
    assert_eq!(restored.volume, 0.2);
    assert_eq!(restored.previous_volume, 0.2);
    assert!(restored.shuffle);
    assert_eq!(restored.repeat_mode, "one");
    let _ = fs::remove_file(path);
}

#[test]
fn concurrent_control_updates_persist_the_latest_store_snapshot() {
    let path = preferences_path();
    let store = PlaybackPreferencesStore::open(&path);
    store
        .initialize(None)
        .expect("preferences should initialize");
    store
        .mark_runtime_ready()
        .expect("runtime settings should be marked applied");

    let start = Arc::new(Barrier::new(9));
    let mut workers = Vec::new();
    for index in 0..8 {
        let store = store.clone();
        let start = Arc::clone(&start);
        workers.push(thread::spawn(move || {
            start.wait();
            let volume = index as f32 / 10.0;
            store.update_volume(volume, false, volume.max(0.1));
        }));
    }
    start.wait();
    for worker in workers {
        worker.join().expect("control update worker should finish");
    }

    let expected = store.snapshot();
    store
        .flush()
        .expect("latest preference update should persist");
    let persisted: PlaybackPreferences =
        serde_json::from_slice(&fs::read(&path).expect("persisted preferences should be readable"))
            .expect("persisted preferences should be valid JSON");
    assert_eq!(persisted, expected);
    let _ = fs::remove_file(path);
}

#[test]
fn preference_snapshots_enqueue_in_the_same_order_as_state_mutations() {
    let path = preferences_path();
    let store = PlaybackPreferencesStore::open(&path);
    store
        .initialize(None)
        .expect("preferences should initialize");
    store
        .mark_runtime_ready()
        .expect("runtime settings should be marked applied");

    let first_store = store.clone();
    let (first_snapshot_tx, first_snapshot_rx) = mpsc::channel();
    let (allow_first_send_tx, allow_first_send_rx) = mpsc::channel();
    let first = thread::spawn(move || {
        first_store.update_before_enqueue(
            |preferences| preferences.volume = 0.3,
            || {
                first_snapshot_tx.send(()).unwrap();
                allow_first_send_rx.recv().unwrap();
            },
        );
    });
    first_snapshot_rx
        .recv_timeout(Duration::from_secs(1))
        .expect("first update should reach its enqueue boundary");

    let second_store = store.clone();
    let (second_snapshot_tx, second_snapshot_rx) = mpsc::channel();
    let second = thread::spawn(move || {
        second_store.update_before_enqueue(
            |preferences| preferences.shuffle = true,
            || second_snapshot_tx.send(()).unwrap(),
        );
    });

    assert!(
        second_snapshot_rx
            .recv_timeout(Duration::from_millis(50))
            .is_err(),
        "later producer must not snapshot and enqueue ahead of the first producer"
    );
    allow_first_send_tx
        .send(())
        .expect("first producer should resume");
    first
        .join()
        .expect("first preference producer should finish");
    second
        .join()
        .expect("second preference producer should finish");
    second_snapshot_rx
        .recv_timeout(Duration::from_secs(1))
        .expect("second producer should enqueue after acquiring the state lock");

    let expected = store.snapshot();
    store.flush().expect("ordered updates should flush");
    let persisted: PlaybackPreferences =
        serde_json::from_slice(&fs::read(&path).expect("persisted preferences should be readable"))
            .expect("persisted preferences should be valid JSON");
    assert_eq!(persisted, expected);
    assert_eq!(persisted.volume, 0.3);
    assert!(persisted.shuffle);
    let _ = fs::remove_file(path);
}

#[test]
fn startup_gate_serializes_initialization_before_control_changes() {
    let path = preferences_path();
    let store = PlaybackPreferencesStore::open(&path);
    assert!(store.ensure_initialized().is_err());
    let startup_guard = store.lock_controls().expect("control gate should lock");
    let worker_store = store.clone();
    let (started_tx, started_rx) = mpsc::channel();
    let worker = thread::spawn(move || {
        started_tx.send(()).unwrap();
        let _controls = worker_store
            .lock_controls()
            .expect("control gate should unlock");
        worker_store.ensure_initialized()?;
        worker_store.set_shuffle(true);
        Ok::<_, String>(())
    });

    started_rx.recv().expect("control worker should start");
    let (restored, apply_runtime) = store.initialize(None).expect("startup should initialize");
    assert!(apply_runtime);
    store
        .mark_runtime_ready()
        .expect("startup runtime settings should apply before controls");
    drop(startup_guard);
    worker
        .join()
        .expect("control worker should finish")
        .unwrap();

    assert!(store.snapshot().shuffle);
    assert_eq!(store.snapshot().volume, restored.volume);
    store.flush().expect("control change should persist");
    let _ = fs::remove_file(path);
}

#[test]
fn flush_reports_async_writer_failure_and_later_success_clears_it() {
    let blocked_parent = std::env::temp_dir().join(format!(
        "viby-playback-preferences-blocked-{}",
        uuid::Uuid::new_v4()
    ));
    fs::create_dir_all(&blocked_parent).expect("preference directory should be created");
    let path = blocked_parent.join("preferences.json");
    let store = PlaybackPreferencesStore::open(&path);
    store
        .initialize(None)
        .expect("initial preferences should persist");
    store
        .mark_runtime_ready()
        .expect("runtime settings should be marked applied");

    fs::remove_dir_all(&blocked_parent).expect("preference directory should be removable");
    fs::write(&blocked_parent, b"blocks directory creation").expect("blocker file should write");
    store.update_volume(0.4, false, 0.4);
    assert!(
        store.flush().is_err(),
        "flush must surface the async write failure"
    );

    fs::remove_file(&blocked_parent).expect("blocker file should be removable");
    fs::create_dir_all(&blocked_parent).expect("preference directory should recover");
    store
        .flush()
        .expect("flush should retry the retained dirty snapshot after recovery");
    let persisted: PlaybackPreferences =
        serde_json::from_slice(&fs::read(&path).expect("retried preferences should be readable"))
            .expect("retried preferences should be valid JSON");
    assert_eq!(persisted.volume, 0.4);
    assert_eq!(persisted.previous_volume, 0.4);
    drop(store);
    let _ = fs::remove_dir_all(blocked_parent);
}
