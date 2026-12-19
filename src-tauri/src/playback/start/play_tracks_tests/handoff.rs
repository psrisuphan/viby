use super::*;

#[test]
fn failed_audio_handoff_leaves_queue_untouched() {
    let db = database_with_tracks(&["new-a", "new-b"]);
    let ids = ["new-a".to_string(), "new-b".to_string()];
    let plan = validate_play_tracks(&db, &ids, 1, true).unwrap();
    let mut queue = PlaybackQueue::new();
    queue.add(sample_track("old-a"));
    queue.add(sample_track("old-b"));
    queue.jump_to(1);
    let original_order: Vec<_> = queue
        .get_play_order_tracks()
        .iter()
        .map(|track| track.id.clone())
        .collect();
    let original_current = queue.current().map(|track| track.id.clone());
    let result = apply_play_tracks_after_handoff(&mut queue, plan, |_| {
        Err(AppError::Other("audio thread is closed".into()))
    });

    assert!(matches!(result, Err(AppError::Other(message)) if message == "audio thread is closed"));
    assert_eq!(
        queue
            .get_play_order_tracks()
            .iter()
            .map(|track| track.id.clone())
            .collect::<Vec<_>>(),
        original_order
    );
    assert_eq!(
        queue.current().map(|track| track.id.clone()),
        original_current
    );
    assert!(!queue.is_shuffle());
}

#[test]
fn play_track_handoff_holds_queue_lock_across_load_enqueue_and_mutation() {
    let queue = Arc::new(QueueState(Mutex::new(PlaybackQueue::new())));
    queue.0.lock().unwrap().add(sample_track("old"));
    let track = sample_track("new");
    let (load_started_tx, load_started_rx) = mpsc::channel();
    let (release_load_tx, release_load_rx) = mpsc::channel();
    let (worker_attempt_tx, worker_attempt_rx) = mpsc::channel();
    let (worker_acquired_tx, worker_acquired_rx) = mpsc::channel();

    let handoff_queue = Arc::clone(&queue);
    let handoff_track = track.clone();
    let handoff = thread::spawn(move || {
        handoff_loaded_track(&handoff_queue, &handoff_track, || {
            load_started_tx.send(()).unwrap();
            release_load_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("test should release the simulated load enqueue");
            Ok(true)
        })
        .map(|payload| payload.expect("handoff should update the queue"))
        .unwrap()
    });

    load_started_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("load enqueue should start under the queue lock");
    let worker_queue = Arc::clone(&queue);
    let worker = thread::spawn(move || {
        worker_attempt_tx.send(()).unwrap();
        let q = worker_queue.0.lock().unwrap();
        let observed = q.current().map(|track| track.id.clone());
        worker_acquired_tx.send(observed).unwrap();
    });
    worker_attempt_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("audio worker should attempt the queue lock");

    release_load_tx.send(()).unwrap();
    let payload = handoff.join().unwrap();
    assert_eq!(
        payload
            .current_index
            .and_then(|index| payload.tracks.get(index))
            .map(|track| track.id.as_str()),
        Some("new")
    );
    assert_eq!(
        worker_acquired_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("audio worker should observe the committed queue"),
        Some("new".to_string())
    );
    worker.join().unwrap();
}

#[test]
fn open_files_handoff_holds_queue_lock_across_load_enqueue_and_replacement() {
    let queue = Arc::new(QueueState(Mutex::new(PlaybackQueue::new())));
    queue.0.lock().unwrap().add(sample_track("old"));
    let tracks = vec![sample_track("new-a"), sample_track("new-b")];
    let (load_started_tx, load_started_rx) = mpsc::channel();
    let (release_load_tx, release_load_rx) = mpsc::channel();
    let (worker_attempt_tx, worker_attempt_rx) = mpsc::channel();
    let (worker_acquired_tx, worker_acquired_rx) = mpsc::channel();

    let handoff_queue = Arc::clone(&queue);
    let handoff = thread::spawn(move || {
        handoff_opened_tracks(&handoff_queue, tracks, || {
            load_started_tx.send(()).unwrap();
            release_load_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("test should release the simulated load enqueue");
            Ok(true)
        })
        .map(|payload| payload.expect("handoff should replace the queue"))
        .unwrap()
    });

    load_started_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("load enqueue should start under the queue lock");
    let worker_queue = Arc::clone(&queue);
    let worker = thread::spawn(move || {
        worker_attempt_tx.send(()).unwrap();
        let q = worker_queue.0.lock().unwrap();
        let observed = q.current().map(|track| track.id.clone());
        worker_acquired_tx.send(observed).unwrap();
    });
    worker_attempt_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("audio worker should attempt the queue lock");

    release_load_tx.send(()).unwrap();
    let payload = handoff.join().unwrap();
    assert_eq!(
        payload
            .tracks
            .iter()
            .map(|track| track.id.as_str())
            .collect::<Vec<_>>(),
        ["new-a", "new-b"]
    );
    assert_eq!(
        worker_acquired_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("audio worker should observe the replaced queue"),
        Some("new-a".to_string())
    );
    worker.join().unwrap();
}

#[test]
fn shuffle_keeps_the_selected_track_current_and_order_mode_is_restorable() {
    let db = database_with_tracks(&["a", "b", "c", "d"]);
    let ids = ["a", "b", "c", "d"].map(String::from);
    let plan = validate_play_tracks(&db, &ids, 2, true).unwrap();
    let mut queue = PlaybackQueue::new();

    replace_queue_for_play_tracks(&mut queue, plan);

    assert!(queue.is_shuffle());
    assert_eq!(queue.get_current_index(), Some(0));
    assert_eq!(queue.current().map(|track| track.id.as_str()), Some("c"));
    let shuffled_order = queue.get_play_order_tracks();
    assert_eq!(shuffled_order[0].id, "c");
    let mut upcoming: Vec<_> = shuffled_order[1..]
        .iter()
        .map(|track| track.id.clone())
        .collect();
    upcoming.sort_unstable();
    assert_eq!(
        upcoming,
        vec!["a".to_string(), "b".to_string(), "d".to_string()]
    );

    queue.set_shuffle(false);
    assert!(!queue.is_shuffle());
    assert_eq!(queue.get_current_index(), Some(2));
    assert_eq!(queue.current().map(|track| track.id.as_str()), Some("c"));
}
