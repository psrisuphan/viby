use super::*;
use crate::models::Track;
impl PlayHistoryWriter {
    fn sender_for_test(&self) -> Result<SyncSender<PlayHistoryCommand>, String> {
        self.sender
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .cloned()
            .ok_or_else(|| "play history writer has stopped".to_string())
    }

    pub(crate) fn flush_for_test(&self) {
        let (acknowledgement, received) = mpsc::sync_channel(0);
        self.stats.pending_commands.fetch_add(1, Ordering::SeqCst);
        self.sender_for_test()
            .expect("play history writer stopped before flush")
            .send(PlayHistoryCommand::Flush(acknowledgement))
            .unwrap_or_else(|_| {
                self.stats.pending_commands.fetch_sub(1, Ordering::SeqCst);
                panic!("play history worker stopped before flush");
            });
        received
            .recv_timeout(Duration::from_secs(2))
            .expect("play history worker did not flush in time");
    }

    pub(crate) fn pending_commands_for_test(&self) -> usize {
        self.stats.pending_commands.load(Ordering::SeqCst)
    }
}

fn sample_track(id: &str) -> Track {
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
        file_path: format!("/library/{id}.flac"),
        file_size: 2048,
        replaygain_track_gain: None,
        replaygain_track_peak: None,
        normalization_source: None,
        file_modified_unix: None,
        date_added: "2024-01-01T00:00:00Z".to_string(),
    }
}

#[test]
fn queued_history_preserves_order_duplicates_and_enqueue_timestamps() {
    let database = Database::open(":memory:").expect("in-memory database");
    database.upsert_track(&sample_track("a")).unwrap();
    database.upsert_track(&sample_track("b")).unwrap();
    let writer = PlayHistoryWriter::new(database.clone()).unwrap();

    writer.try_record_play_at("a", "test", 101).unwrap();
    writer.try_record_play_at("b", "test", 202).unwrap();
    writer.try_record_play_at("a", "test", 303).unwrap();
    writer.flush_for_test();

    assert_eq!(
        database.play_history_entries_for_test().unwrap(),
        [
            ("a".to_string(), 101),
            ("b".to_string(), 202),
            ("a".to_string(), 303)
        ]
    );
}

#[test]
fn installed_track_aliases_rekey_future_plays_and_follow_chain_updates() {
    let database = Database::open(":memory:").expect("in-memory database");
    database.upsert_track(&sample_track("survivor")).unwrap();
    let writer = PlayHistoryWriter::new(database.clone()).unwrap();

    writer
        .install_track_aliases(&HashMap::from([(
            "duplicate".to_string(),
            "middle".to_string(),
        )]))
        .unwrap();
    writer
        .install_track_aliases(&HashMap::from([(
            "middle".to_string(),
            "survivor".to_string(),
        )]))
        .unwrap();
    writer.try_record_play_at("duplicate", "test", 111).unwrap();
    writer.flush_for_test();

    assert_eq!(
        database.play_history_entries_for_test().unwrap(),
        [("survivor".to_string(), 111)]
    );
    writer.shutdown();
}

#[test]
fn removed_track_aliases_stop_redirecting_future_plays() {
    let database = Database::open(":memory:").expect("in-memory database");
    database.upsert_track(&sample_track("survivor")).unwrap();
    database.upsert_track(&sample_track("duplicate")).unwrap();
    let writer = PlayHistoryWriter::new(database.clone()).unwrap();

    writer
        .install_track_aliases(&HashMap::from([(
            "duplicate".to_string(),
            "survivor".to_string(),
        )]))
        .unwrap();
    writer
        .remove_track_aliases(&["duplicate".to_string()])
        .unwrap();
    writer.try_record_play_at("duplicate", "test", 222).unwrap();
    writer.flush_for_test();

    assert_eq!(
        database.play_history_entries_for_test().unwrap(),
        [("duplicate".to_string(), 222)]
    );
    writer.shutdown();
}

#[test]
fn stalled_alias_install_times_out_and_restores_previous_mapping() {
    use std::sync::mpsc;
    use std::time::Instant;

    let database = Database::open(":memory:").expect("in-memory database");
    let duplicate = sample_track("duplicate");
    let survivor = sample_track("survivor");
    database.upsert_track(&duplicate).unwrap();
    database.upsert_track(&survivor).unwrap();
    let writer = PlayHistoryWriter::new(database.clone()).unwrap();

    let (locked, locked_rx) = mpsc::channel();
    let (release, release_rx) = mpsc::channel();
    let lock_database = database.clone();
    let lock_thread = std::thread::spawn(move || {
        lock_database.with_writer_lock_for_test(|| {
            locked.send(()).unwrap();
            release_rx.recv().unwrap();
        });
    });
    locked_rx.recv_timeout(Duration::from_secs(2)).unwrap();

    writer
        .try_record_play_at("duplicate", "before-install", 100)
        .unwrap();
    let started = Instant::now();
    let result = writer.install_track_aliases_with_timeout(
        &HashMap::from([("duplicate".to_string(), "survivor".to_string())]),
        Duration::from_millis(100),
    );
    assert!(
        result.is_err(),
        "stalled worker must time out alias install"
    );
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "alias install wait must be bounded"
    );

    release.send(()).unwrap();
    lock_thread.join().unwrap();
    writer
        .try_record_play_at("duplicate", "after-timeout", 200)
        .unwrap();
    writer.flush_for_test();
    assert_eq!(
        database.play_history_entries_for_test().unwrap(),
        [
            ("duplicate".to_string(), 100),
            ("duplicate".to_string(), 200)
        ]
    );
    writer.shutdown();
}

#[test]
fn bounded_queue_reports_saturation_without_waiting_for_worker() {
    use std::sync::mpsc;
    use std::time::Instant;

    let database = Database::open(":memory:").expect("in-memory database");
    let track = sample_track("queued");
    database.upsert_track(&track).unwrap();
    let writer = PlayHistoryWriter::with_capacity(database.clone(), 0).unwrap();
    let (locked, locked_rx) = mpsc::channel();
    let (release, release_rx) = mpsc::channel();
    let lock_database = database.clone();
    let lock_thread = std::thread::spawn(move || {
        lock_database.with_writer_lock_for_test(|| {
            locked.send(()).unwrap();
            release_rx.recv().unwrap();
        });
    });
    locked_rx.recv_timeout(Duration::from_secs(2)).unwrap();

    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if writer.try_record_play("queued", "test").is_ok() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "worker did not receive test item"
        );
        std::thread::yield_now();
    }
    assert_eq!(
        writer.try_record_play("queued", "test"),
        Err(PlayHistoryQueueError::Full)
    );

    release.send(()).unwrap();
    lock_thread.join().unwrap();
    writer.flush_for_test();
    assert_eq!(
        database.play_history_track_ids_for_test().unwrap(),
        ["queued"]
    );
    writer.shutdown();
}

#[test]
fn shutdown_drains_accepted_history_before_returning() {
    use std::sync::{Arc, mpsc};

    let database = Database::open(":memory:").expect("in-memory database");
    database.upsert_track(&sample_track("queued")).unwrap();
    let writer = Arc::new(PlayHistoryWriter::with_capacity(database.clone(), 1).unwrap());

    let (locked, locked_rx) = mpsc::channel();
    let (release, release_rx) = mpsc::channel();
    let lock_database = database.clone();
    let lock_thread = std::thread::spawn(move || {
        lock_database.with_writer_lock_for_test(|| {
            locked.send(()).unwrap();
            release_rx.recv().unwrap();
        });
    });
    locked_rx.recv_timeout(Duration::from_secs(2)).unwrap();

    writer.try_record_play_at("queued", "test", 456).unwrap();
    let (shutdown_done, shutdown_done_rx) = mpsc::channel();
    let shutdown_writer = Arc::clone(&writer);
    let shutdown_thread = std::thread::spawn(move || {
        shutdown_done.send(shutdown_writer.shutdown()).unwrap();
    });
    assert!(shutdown_done_rx.try_recv().is_err());

    release.send(()).unwrap();
    lock_thread.join().unwrap();
    shutdown_thread.join().unwrap();
    let outcome = shutdown_done_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("shutdown did not join the history worker");

    assert_eq!(
        database.play_history_entries_for_test().unwrap(),
        [("queued".to_string(), 456)]
    );
    assert_eq!(
        outcome,
        PlayHistoryShutdownOutcome::Completed {
            persisted_records: 1,
            failed_records: 0,
        }
    );
    assert_eq!(
        writer.try_record_play("queued", "after-shutdown"),
        Err(PlayHistoryQueueError::Disconnected)
    );
}

#[test]
fn shutdown_deadline_reports_pending_and_drop_does_not_join_late_worker() {
    use std::sync::mpsc;
    use std::time::Instant;

    let database = Database::open(":memory:").expect("in-memory database");
    database.upsert_track(&sample_track("queued")).unwrap();
    let writer = PlayHistoryWriter::with_capacity(database.clone(), 1).unwrap();

    let (locked, locked_rx) = mpsc::channel();
    let (release, release_rx) = mpsc::channel();
    let lock_database = database.clone();
    let lock_thread = std::thread::spawn(move || {
        lock_database.with_writer_lock_for_test(|| {
            locked.send(()).unwrap();
            release_rx.recv().unwrap();
        });
    });
    locked_rx.recv_timeout(Duration::from_secs(2)).unwrap();

    writer.try_record_play_at("queued", "test", 789).unwrap();
    let stats = std::sync::Arc::clone(&writer.stats);
    let shutdown_started = Instant::now();
    let outcome = writer.shutdown_with_timeout(Duration::from_millis(75));
    assert_eq!(
        outcome,
        PlayHistoryShutdownOutcome::TimedOut {
            pending_commands: 1,
            pending_records: 1,
            failed_records: 0,
        }
    );
    assert_eq!(
        writer.try_record_play("queued", "after-timeout"),
        Err(PlayHistoryQueueError::Disconnected)
    );
    assert!(
        shutdown_started.elapsed() < Duration::from_secs(1),
        "shutdown exceeded its bounded deadline"
    );

    let drop_started = Instant::now();
    drop(writer);
    assert!(
        drop_started.elapsed() < Duration::from_millis(500),
        "Drop waited on the detached worker after shutdown timed out"
    );

    release.send(()).unwrap();
    lock_thread.join().unwrap();
    let completion_deadline = Instant::now() + Duration::from_secs(2);
    while stats.pending_records.load(Ordering::SeqCst) != 0 {
        assert!(
            Instant::now() < completion_deadline,
            "detached history worker did not finish after the DB lock was released"
        );
        std::thread::sleep(Duration::from_millis(5));
    }

    assert_eq!(stats.persisted_records.load(Ordering::SeqCst), 1);
    assert_eq!(
        database.play_history_entries_for_test().unwrap(),
        [("queued".to_string(), 789)]
    );
}

#[test]
fn playback_timestamp_is_captured_before_a_delayed_database_write() {
    use std::sync::mpsc;
    use std::time::Instant;

    let database = Database::open(":memory:").expect("in-memory database");
    database.upsert_track(&sample_track("queued")).unwrap();
    let writer = PlayHistoryWriter::with_capacity(database.clone(), 1).unwrap();

    let (locked, locked_rx) = mpsc::channel();
    let (release, release_rx) = mpsc::channel();
    let lock_database = database.clone();
    let lock_thread = std::thread::spawn(move || {
        lock_database.with_writer_lock_for_test(|| {
            locked.send(()).unwrap();
            release_rx.recv().unwrap();
        });
    });
    locked_rx.recv_timeout(Duration::from_secs(2)).unwrap();

    let earliest_timestamp = crate::utils::current_unix_timestamp_seconds();
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if writer.try_record_play("queued", "test").is_ok() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "worker did not receive test item"
        );
        std::thread::yield_now();
    }
    let latest_enqueue_timestamp = crate::utils::current_unix_timestamp_seconds();

    let clock_deadline = Instant::now() + Duration::from_secs(3);
    while crate::utils::current_unix_timestamp_seconds() <= latest_enqueue_timestamp {
        assert!(
            Instant::now() < clock_deadline,
            "system clock did not advance"
        );
        std::thread::sleep(Duration::from_millis(5));
    }

    release.send(()).unwrap();
    lock_thread.join().unwrap();
    writer.flush_for_test();
    let entries = database.play_history_entries_for_test().unwrap();
    assert_eq!(entries.len(), 1);
    assert!((earliest_timestamp..=latest_enqueue_timestamp).contains(&entries[0].1));
}

#[test]
fn clear_history_is_ordered_between_queued_plays() {
    use std::sync::mpsc;

    let database = Database::open(":memory:").expect("in-memory database");
    database.upsert_track(&sample_track("before")).unwrap();
    database.upsert_track(&sample_track("after")).unwrap();
    let writer = PlayHistoryWriter::with_capacity(database.clone(), 3).unwrap();

    let (locked, locked_rx) = mpsc::channel();
    let (release, release_rx) = mpsc::channel();
    let lock_database = database.clone();
    let lock_thread = std::thread::spawn(move || {
        lock_database.with_writer_lock_for_test(|| {
            locked.send(()).unwrap();
            release_rx.recv().unwrap();
        });
    });
    locked_rx.recv_timeout(Duration::from_secs(2)).unwrap();

    writer.try_record_play_at("before", "test", 100).unwrap();
    let clear_completed = writer.enqueue_clear().unwrap();
    writer.try_record_play_at("after", "test", 200).unwrap();

    release.send(()).unwrap();
    lock_thread.join().unwrap();
    clear_completed
        .recv_timeout(Duration::from_secs(2))
        .expect("clear command did not complete")
        .unwrap();
    writer.flush_for_test();

    assert_eq!(
        database.play_history_entries_for_test().unwrap(),
        [("after".to_string(), 200)]
    );
}

#[test]
fn a_blocked_clear_does_not_block_playback_history_enqueues() {
    use std::sync::{Arc, mpsc};
    use std::time::Instant;

    let database = Database::open(":memory:").expect("in-memory database");
    database.upsert_track(&sample_track("track")).unwrap();
    let writer = Arc::new(PlayHistoryWriter::with_capacity(database.clone(), 0).unwrap());

    let (locked, locked_rx) = mpsc::channel();
    let (release, release_rx) = mpsc::channel();
    let lock_database = database.clone();
    let lock_thread = std::thread::spawn(move || {
        lock_database.with_writer_lock_for_test(|| {
            locked.send(()).unwrap();
            release_rx.recv().unwrap();
        });
    });
    locked_rx.recv_timeout(Duration::from_secs(2)).unwrap();

    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if writer
            .try_record_play_at("track", "before-clear", 100)
            .is_ok()
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "worker did not receive test item"
        );
        std::thread::yield_now();
    }

    let (clear_started, clear_started_rx) = mpsc::channel();
    let (clear_done, clear_done_rx) = mpsc::channel();
    let clear_writer = Arc::clone(&writer);
    let clear_thread = std::thread::spawn(move || {
        clear_started.send(()).unwrap();
        clear_done.send(clear_writer.clear_history()).unwrap();
    });
    clear_started_rx
        .recv_timeout(Duration::from_secs(2))
        .unwrap();

    let producer_writer = Arc::clone(&writer);
    let (producer_done, producer_done_rx) = mpsc::channel();
    let producer_thread = std::thread::spawn(move || {
        producer_done
            .send(producer_writer.try_record_play_at("track", "after-clear", 200))
            .unwrap();
    });
    assert_eq!(
        producer_done_rx.recv_timeout(Duration::from_millis(100)),
        Ok(Err(PlayHistoryQueueError::Full)),
        "playback enqueue blocked behind the pending clear"
    );

    release.send(()).unwrap();
    lock_thread.join().unwrap();
    producer_thread.join().unwrap();
    clear_thread.join().unwrap();
    clear_done_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("clear did not finish")
        .unwrap();
    writer.shutdown();

    assert!(database.play_history_entries_for_test().unwrap().is_empty());
}
