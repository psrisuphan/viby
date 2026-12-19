use super::*;

#[test]
fn held_writer_clear_runs_off_executor_and_preserves_fifo_order() {
    let database = Database::open(":memory:").expect("in-memory database");
    database
        .upsert_track(&track_for_path("before", Path::new("/before")))
        .unwrap();
    database
        .upsert_track(&track_for_path("after", Path::new("/after")))
        .unwrap();
    let writer = Arc::new(PlayHistoryWriter::new(database.clone()).unwrap());

    let (locked, locked_rx) = mpsc::channel();
    let (release, release_rx) = mpsc::channel();
    let lock_database = database.clone();
    let lock_thread = thread::spawn(move || {
        lock_database.with_writer_lock_for_test(|| {
            locked.send(()).unwrap();
            release_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("test should release held database writer");
        });
    });
    locked_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("test writer did not acquire database lock");

    writer.try_record_play("before", "test").unwrap();

    let clear_writer = Arc::clone(&writer);
    let (executor_thread_tx, executor_thread_rx) = mpsc::channel();
    let (clear_thread_tx, clear_thread_rx) = mpsc::channel();
    let clear = tauri::async_runtime::spawn(async move {
        executor_thread_tx.send(thread::current().id()).unwrap();
        run_clear_play_history_blocking(move || {
            clear_thread_tx.send(thread::current().id()).unwrap();
            clear_writer.clear_history().map_err(AppError::Database)
        })
        .await
    });
    let executor_thread = executor_thread_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("clear command should start on the async executor");
    let clear_thread = clear_thread_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("clear should start on a blocking worker");
    assert_ne!(clear_thread, executor_thread);

    let (responsive_tx, responsive_rx) = mpsc::channel();
    let responsive = tauri::async_runtime::spawn(async move {
        responsive_tx
            .send(())
            .expect("another async action should run while clear waits");
    });
    responsive_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("async executor stalled while clear waited on the writer");

    let deadline = Instant::now() + Duration::from_secs(2);
    while writer.pending_commands_for_test() < 2 {
        assert!(
            Instant::now() < deadline,
            "clear was not accepted behind the held record"
        );
        thread::yield_now();
    }

    writer.try_record_play("after", "test").unwrap();

    release.send(()).unwrap();
    lock_thread.join().unwrap();
    tauri::async_runtime::block_on(async {
        clear.await.expect("clear command task panicked").unwrap();
        responsive
            .await
            .expect("responsive async action task panicked");
    });
    writer.flush_for_test();

    assert_eq!(
        database.play_history_track_ids_for_test().unwrap(),
        ["after".to_string()]
    );
    writer.shutdown();
}

#[test]
fn clear_play_history_blocking_worker_preserves_errors() {
    let error = tauri::async_runtime::block_on(run_clear_play_history_blocking(|| {
        Err::<(), _>(AppError::Database("clear failed".to_string()))
    }))
    .unwrap_err();

    assert!(matches!(error, AppError::Database(message) if message == "clear failed"));
}
