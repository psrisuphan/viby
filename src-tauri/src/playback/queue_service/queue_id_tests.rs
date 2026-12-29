use super::{
    AppError, get_queue, mutate_queue_with_resolved, remove_queue_entry_from_state,
    reorder_queue_from_state, resolve_queue_track, resolve_queue_tracks,
};
use crate::library::database::Database;
use crate::models::Track;
use crate::playback::transition::PlaybackTransitionTickets;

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

    let tracks =
        resolve_queue_tracks(&db, &["b".into(), "a".into(), "b".into()]).expect("all IDs exist");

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
fn queue_add_resolves_track_without_holding_transition_lock() {
    use crate::library::database::test_support::set_before_track_read_hook_for_test;
    use crate::playback::transition::test_support::{
        playback_transition_is_locked, serialize_playback_transition_test,
    };
    use std::cell::Cell;
    use std::rc::Rc;

    let _serial = serialize_playback_transition_test();
    let db = Database::open(":memory:").expect("in-memory database");
    db.upsert_track(&sample_track("a", "/library/a.flac"))
        .unwrap();
    let queue = queue_with_track_ids(&["current"]);
    let read_under_lock = Rc::new(Cell::new(None));
    let observed = Rc::clone(&read_under_lock);
    set_before_track_read_hook_for_test(Box::new(move || {
        observed.set(Some(playback_transition_is_locked()));
    }));
    let published_under_lock = Rc::new(Cell::new(None));
    let observed_publish = Rc::clone(&published_under_lock);

    let tickets = PlaybackTransitionTickets::default();
    let payload = mutate_queue_with_resolved(
        &tickets,
        tickets.issue_queue_addition(),
        &queue,
        &db,
        || resolve_queue_track(&db, "a"),
        |queue, track| queue.add(track),
        |_| {
            observed_publish.set(Some(playback_transition_is_locked()));
        },
    )
    .expect("queue add");

    assert_eq!(
        read_under_lock.get(),
        Some(false),
        "track lookup must run before the transition lock is taken"
    );
    assert_eq!(
        published_under_lock.get(),
        Some(true),
        "queue publication must stay serialized under the transition lock"
    );
    assert_eq!(payload.tracks[1].id, "a");
}

#[test]
fn queue_add_retries_when_track_rows_change_while_resolving() {
    use crate::playback::transition::test_support::{
        playback_transition_is_locked, serialize_playback_transition_test,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;

    let _serial = serialize_playback_transition_test();
    let db = Database::open(":memory:").expect("in-memory database");
    let seeded = sample_track("a", "/library/a.flac");
    db.upsert_track(&seeded).unwrap();
    let queue = queue_with_track_ids(&["current"]);
    let attempts = AtomicUsize::new(0);
    let (resolved_tx, resolved_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let queue_ref = &queue;
    let db_ref = &db;
    let attempts_ref = &attempts;

    thread::scope(|scope| {
        let add = scope.spawn(move || {
            let tickets = PlaybackTransitionTickets::default();
            mutate_queue_with_resolved(
                &tickets,
                tickets.issue_queue_addition(),
                queue_ref,
                db_ref,
                || {
                    let attempt = attempts_ref.fetch_add(1, Ordering::SeqCst) + 1;
                    let track = resolve_queue_track(db_ref, "a")?;
                    if attempt == 1 {
                        assert!(!playback_transition_is_locked());
                        resolved_tx.send(()).expect("signal resolved track");
                        release_rx
                            .recv_timeout(Duration::from_secs(5))
                            .expect("wait for track update");
                    }
                    Ok(track)
                },
                |queue, track| queue.add(track),
                |_| {},
            )
            .expect("queue add retries stale row")
        });
        resolved_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("add resolved first row");
        db.update_track_normalization(&seeded, -8.5, 0.75, "analysis")
            .expect("update track row");
        release_tx.send(()).expect("release first resolution");
        let payload = add.join().expect("add join");
        assert_eq!(attempts_ref.load(Ordering::SeqCst), 2);
        assert_eq!(payload.tracks.len(), 2);
        assert_eq!(payload.tracks[1].replaygain_track_gain, Some(-8.5));
        assert_eq!(payload.tracks[1].replaygain_track_peak, Some(0.75));
        assert_eq!(
            payload.tracks[1].normalization_source.as_deref(),
            Some("analysis")
        );
    });
}

#[test]
fn queue_add_before_commit_reconcile_is_rekeyed() {
    use crate::audio::player::AudioPlayer;
    use crate::library::path_identity::CanonicalTargetCache;
    use crate::playback::metadata_refresh::test_support::reconcile_playback_tracks_after_commit_for_tests;
    use crate::playback::preferences::PlaybackPreferencesStore;
    use crate::playback::transition::test_support::{
        playback_transition_is_locked, serialize_playback_transition_test,
    };
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;

    let _serial = serialize_playback_transition_test();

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
    let queue = queue_with_track_ids(&["current"]);

    let (published_tx, published_rx) = mpsc::channel();
    let (release_add_tx, release_add_rx) = mpsc::channel();
    let queue_ref = &queue;
    let db_ref = &db;
    let duplicate_id = duplicate.id.clone();
    let duplicate_id_ref = &duplicate_id;
    let player_ref = &player;
    let replacements_ref = &replacements;
    thread::scope(|scope| {
        let add = scope.spawn(move || {
            let tickets = PlaybackTransitionTickets::default();
            mutate_queue_with_resolved(
                &tickets,
                tickets.issue_queue_addition(),
                queue_ref,
                db_ref,
                || resolve_queue_track(db_ref, duplicate_id_ref),
                |queue, track| queue.add(track),
                |_| {
                    assert!(playback_transition_is_locked());
                    published_tx.send(()).expect("signal add publish");
                    release_add_rx
                        .recv_timeout(Duration::from_secs(5))
                        .expect("wait to finish add publication");
                },
            )
            .expect("add duplicate")
        });
        published_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("add reached publication under transition lock");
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
        release_add_tx.send(()).expect("release queue add");
        let payload = add.join().expect("add join");
        assert_eq!(payload.tracks.len(), 2);
        assert_eq!(payload.tracks[1].id, "duplicate");
        reconcile.join().expect("reconcile join");
    });

    let tracks = queue.0.lock().expect("queue lock").get_tracks().to_vec();
    assert_eq!(tracks.len(), 2);
    assert_eq!(tracks[1].id, "survivor");
    assert_eq!(
        tracks[1].normalization_source.as_deref(),
        Some("replaygain")
    );
    assert_eq!(tracks[1].replaygain_track_gain, Some(-5.0));

    drop(db);
    let _ = std::fs::remove_file(prefs_path);
    std::fs::remove_dir_all(directory).expect("remove temp directory");
}

#[test]
fn queue_add_publication_serializes_with_post_commit_reconcile() {
    use crate::audio::player::AudioPlayer;
    use crate::playback::metadata_refresh::test_support::reconcile_committed_playback_tracks_for_tests;
    use crate::playback::preferences::PlaybackPreferencesStore;
    use crate::playback::queue::{PlaybackQueue, QueueState};
    use crate::playback::transition::test_support::{
        playback_transition_is_locked, serialize_playback_transition_test,
    };
    use std::collections::HashMap;
    use std::sync::{Mutex, mpsc};
    use std::thread;
    use std::time::Duration;

    let _serial = serialize_playback_transition_test();
    let db = Database::open(":memory:").expect("open library database");
    let duplicate = sample_track("duplicate", "/music/duplicate.flac");
    let survivor = sample_track("survivor", "/music/survivor.flac");
    let added = sample_track("added", "/music/added.flac");
    let queue = QueueState(Mutex::new(PlaybackQueue::new()));
    queue.0.lock().expect("queue lock").add(duplicate.clone());
    let replacements = HashMap::from([(duplicate.id.clone(), survivor)]);

    let prefs_path = std::env::temp_dir().join(format!(
        "viby-queue-publish-order-{}.json",
        uuid::Uuid::new_v4()
    ));
    let preferences = PlaybackPreferencesStore::open(&prefs_path);
    let (player, _commands) = AudioPlayer::new_without_audio_thread(&preferences);

    let (published_tx, published_rx) = mpsc::channel();
    let (add_publishing_tx, add_publishing_rx) = mpsc::channel();
    let (release_add_tx, release_add_rx) = mpsc::channel();
    let (reconcile_started_tx, reconcile_started_rx) = mpsc::channel();
    let queue_ref = &queue;
    let db_ref = &db;
    let player_ref = &player;
    let replacements_ref = &replacements;
    let published = &published_tx;
    thread::scope(|scope| {
        let add = scope.spawn(move || {
            let tickets = PlaybackTransitionTickets::default();
            mutate_queue_with_resolved(
                &tickets,
                tickets.issue_queue_addition(),
                queue_ref,
                db_ref,
                || Ok(added.clone()),
                |queue, track| queue.add(track),
                |payload| {
                    assert!(playback_transition_is_locked());
                    add_publishing_tx.send(()).expect("signal add publish");
                    release_add_rx
                        .recv_timeout(Duration::from_secs(5))
                        .expect("wait to finish add publication");
                    published
                        .send((
                            "add",
                            payload
                                .tracks
                                .iter()
                                .map(|t| t.id.clone())
                                .collect::<Vec<_>>(),
                        ))
                        .expect("publish add payload");
                },
            )
            .expect("add publishes payload");
        });
        add_publishing_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("add reached publication");
        let reconcile = scope.spawn(move || {
            reconcile_started_tx
                .send(())
                .expect("signal reconcile start");
            reconcile_committed_playback_tracks_for_tests(
                player_ref,
                queue_ref,
                replacements_ref,
                || {
                    assert!(playback_transition_is_locked());
                    let tracks = queue_ref
                        .0
                        .lock()
                        .expect("queue lock")
                        .get_tracks()
                        .iter()
                        .map(|track| track.id.clone())
                        .collect::<Vec<_>>();
                    published
                        .send(("reconcile", tracks))
                        .expect("publish reconcile payload");
                },
            )
            .expect("reconcile publishes payload");
        });
        reconcile_started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("reconcile started");
        release_add_tx.send(()).expect("release add publication");
        add.join().expect("add join");
        reconcile.join().expect("reconcile join");
    });

    let first = published_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("first published payload");
    let second = published_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("second published payload");
    assert_eq!(first.0, "add");
    assert_eq!(first.1, ["duplicate", "added"]);
    assert_eq!(second.0, "reconcile");
    assert_eq!(second.1, ["survivor", "added"]);

    drop(player);
    let _ = std::fs::remove_file(prefs_path);
}

#[test]
fn queue_add_batch_dropped_when_superseded_while_resolving() {
    use crate::playback::transition::test_support::serialize_playback_transition_test;

    use std::cell::Cell;
    use std::rc::Rc;
    use std::sync::Arc;

    let _serial = serialize_playback_transition_test();
    let db = Database::open(":memory:").expect("in-memory database");
    db.upsert_track(&sample_track("a", "/library/a.flac"))
        .unwrap();
    db.upsert_track(&sample_track("b", "/library/b.flac"))
        .unwrap();
    let queue = queue_with_track_ids(&["current"]);
    let tickets = Arc::new(PlaybackTransitionTickets::default());
    let published = Rc::new(Cell::new(0usize));

    // A newer play issued while this batch resolves supersedes its ingress
    // ticket: the batch must be dropped without mutating or publishing, so
    // it cannot resurrect tracks into the superseded queue state.
    let ticket = tickets.issue_queue_addition();
    let superseding = Arc::clone(&tickets);
    let publish_count = Rc::clone(&published);
    let dropped = mutate_queue_with_resolved(
        &tickets,
        ticket,
        &queue,
        &db,
        || {
            let track = resolve_queue_track(&db, "a")?;
            superseding.issue_play();
            Ok(track)
        },
        |queue, track| queue.add(track),
        |_| publish_count.set(publish_count.get() + 1),
    )
    .expect_err("superseded queue add");
    assert_eq!(dropped.to_string(), "Playback changed. Queue unchanged.");
    assert_eq!(published.get(), 0);
    assert_eq!(queue.0.lock().expect("queue lock").len(), 1);

    // A batch that is still the latest ticket applies and publishes once.
    let ticket = tickets.issue_queue_addition();
    let publish_count = Rc::clone(&published);
    let applied = mutate_queue_with_resolved(
        &tickets,
        ticket,
        &queue,
        &db,
        || resolve_queue_tracks(&db, &["a".to_string(), "b".to_string()]),
        |queue, tracks| queue.add_many(tracks),
        |_| publish_count.set(publish_count.get() + 1),
    )
    .expect("current ticket must apply");
    assert_eq!(
        applied
            .tracks
            .iter()
            .map(|track| track.id.as_str())
            .collect::<Vec<_>>(),
        ["current", "a", "b"]
    );
    assert_eq!(published.get(), 1);
    assert_eq!(queue.0.lock().expect("queue lock").len(), 3);

    // An already-superseded ticket is rejected before any resolution work.
    let ticket = tickets.issue_queue_addition();
    tickets.issue_stop();
    let resolved = Rc::new(Cell::new(false));
    let observed_resolve = Rc::clone(&resolved);
    let skipped = mutate_queue_with_resolved(
        &tickets,
        ticket,
        &queue,
        &db,
        || {
            observed_resolve.set(true);
            resolve_queue_track(&db, "a")
        },
        |queue, track| queue.add(track),
        |_| published.set(published.get() + 1),
    )
    .expect_err("superseded queue add");
    assert_eq!(skipped.to_string(), "Playback changed. Queue unchanged.");
    assert!(!resolved.get(), "superseded batch must not resolve tracks");
    assert_eq!(published.get(), 1);
    assert_eq!(queue.0.lock().expect("queue lock").len(), 3);
}

#[test]
fn queue_add_rejects_empty_finished_and_stopped_queues_without_publishing() {
    use crate::playback::transition::test_support::serialize_playback_transition_test;

    let _serial = serialize_playback_transition_test();
    let db = Database::open(":memory:").expect("in-memory database");
    let tickets = PlaybackTransitionTickets::default();
    let assert_rejected = |queue: &crate::playback::queue::QueueState| {
        let before = get_queue(queue).unwrap();
        let error = mutate_queue_with_resolved(
            &tickets,
            tickets.issue_queue_addition(),
            queue,
            &db,
            || Ok(sample_track("new", "/new.flac")),
            |queue, track| queue.add(track),
            |_| panic!("rejected addition must not publish"),
        )
        .expect_err("no active playback");
        assert_eq!(error.to_string(), "Playback changed. Queue unchanged.");
        let after = get_queue(queue).unwrap();
        assert_eq!(after.revision, before.revision);
        assert_eq!(after.current_index, before.current_index);
        assert_eq!(after.entry_ids, before.entry_ids);
    };

    assert_rejected(&queue_with_track_ids(&[]));
    let finished = queue_with_track_ids(&["last"]);
    assert!(finished.0.lock().unwrap().next(false).is_none());
    assert_rejected(&finished);

    // Explicit Stop leaves the queue cursor intact while revoking playback.
    let stopped = queue_with_track_ids(&["current"]);
    let stop = tickets.issue_stop();
    assert_rejected(&stopped);
    tickets.source_stopped(stop);
    assert_rejected(&stopped);
}

#[test]
fn queue_blocking_worker_runs_task_and_propagates_errors() {
    let value = tauri::async_runtime::block_on(super::run_queue_blocking(|| Ok::<_, AppError>(42)))
        .expect("queue worker value");
    assert_eq!(value, 42);

    let error =
        tauri::async_runtime::block_on(super::run_queue_blocking(|| -> Result<(), AppError> {
            Err(AppError::NotFound("missing".to_string()))
        }))
        .unwrap_err();
    assert!(matches!(error, AppError::NotFound(message) if message == "missing"));
}

fn payload_track_ids(queue: &crate::playback::queue::QueueState) -> Vec<String> {
    get_queue(queue)
        .expect("queue payload")
        .tracks
        .iter()
        .map(|track| track.id.clone())
        .collect()
}

#[test]
fn queue_payload_exposes_entry_ids_parallel_to_tracks() {
    let queue = queue_with_track_ids(&["a", "a"]);

    let payload = get_queue(&queue).expect("queue payload");

    assert_eq!(payload.tracks.len(), 2);
    assert_eq!(payload.entry_ids.len(), payload.tracks.len());
    assert_eq!(payload.entry_ids, vec![1, 2]);
}

fn queue_with_track_ids(ids: &[&str]) -> crate::playback::queue::QueueState {
    use crate::playback::queue::{PlaybackQueue, QueueState};
    use std::sync::Mutex;

    let queue = QueueState(Mutex::new(PlaybackQueue::new()));
    {
        let mut locked = queue.0.lock().expect("queue lock");
        for id in ids {
            locked.add(sample_track(id, &format!("/music/{id}.flac")));
        }
    }
    queue
}

#[test]
fn remove_queue_entry_resolves_identity_after_earlier_removal() {
    use crate::playback::transition::test_support::serialize_playback_transition_test;

    let _serial = serialize_playback_transition_test();
    let queue = queue_with_track_ids(&["a", "b", "c", "d"]);
    let rendered_entry_ids = get_queue(&queue).expect("queue payload").entry_ids;

    // One window removes B; another window, still showing the rendered
    // queue, removes the entry it rendered at index 2 (C).
    remove_queue_entry_from_state(&queue, rendered_entry_ids[1]).expect("remove B");
    let payload = remove_queue_entry_from_state(&queue, rendered_entry_ids[2]).expect("remove C");

    assert_eq!(
        payload
            .tracks
            .iter()
            .map(|track| track.id.as_str())
            .collect::<Vec<_>>(),
        ["a", "d"]
    );
    assert_eq!(
        payload.entry_ids,
        vec![rendered_entry_ids[0], rendered_entry_ids[3]]
    );
}

#[test]
fn remove_queue_entry_with_stale_id_errors_without_touching_the_queue() {
    use crate::playback::transition::test_support::serialize_playback_transition_test;

    let _serial = serialize_playback_transition_test();
    let queue = queue_with_track_ids(&["a", "b"]);
    let before = get_queue(&queue).expect("queue payload");

    let error = remove_queue_entry_from_state(&queue, 999).unwrap_err();
    assert!(matches!(
        error,
        AppError::Other(message) if message.contains("already removed")
    ));
    let unchanged = get_queue(&queue).expect("queue payload");
    assert_eq!(unchanged.tracks.len(), before.tracks.len());
    assert_eq!(unchanged.entry_ids, before.entry_ids);
    assert_eq!(unchanged.revision, before.revision);

    // Removing an already-removed entry is an explicit error, not a silent
    // removal of whatever shifted into its old index.
    remove_queue_entry_from_state(&queue, before.entry_ids[0]).expect("remove A ok");
    let error = remove_queue_entry_from_state(&queue, before.entry_ids[0]).unwrap_err();
    assert!(matches!(
        error,
        AppError::Other(message) if message.contains("already removed")
    ));

    let after = get_queue(&queue).expect("queue payload");
    assert_eq!(
        after
            .tracks
            .iter()
            .map(|track| track.id.as_str())
            .collect::<Vec<_>>(),
        ["b"]
    );
    assert_eq!(after.entry_ids, vec![before.entry_ids[1]]);
}

#[test]
fn reorder_queue_rejects_stale_revision_and_accepts_current_revision() {
    use crate::playback::transition::test_support::serialize_playback_transition_test;

    let _serial = serialize_playback_transition_test();
    let queue = queue_with_track_ids(&["a", "b", "c"]);
    let rendered = get_queue(&queue).expect("queue payload");

    let error = reorder_queue_from_state(&queue, 0, 2, rendered.revision + 1).unwrap_err();
    assert!(matches!(
        error,
        AppError::Other(message) if message.contains("reorder cancelled")
    ));
    assert_eq!(payload_track_ids(&queue), ["a", "b", "c"]);

    let payload = reorder_queue_from_state(&queue, 0, 2, rendered.revision)
        .expect("current revision reorders");
    assert_eq!(
        payload
            .tracks
            .iter()
            .map(|track| track.id.as_str())
            .collect::<Vec<_>>(),
        ["b", "c", "a"]
    );
    assert_eq!(
        payload.entry_ids,
        vec![
            rendered.entry_ids[1],
            rendered.entry_ids[2],
            rendered.entry_ids[0]
        ]
    );

    // The rendered revision is now stale and must not reorder again.
    assert!(
        reorder_queue_from_state(&queue, 0, 1, rendered.revision).is_err(),
        "stale revision must be rejected"
    );
    assert_eq!(payload_track_ids(&queue), ["b", "c", "a"]);
}
