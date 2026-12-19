use super::*;

#[test]
fn decoder_preparation_runs_after_database_resolution() {
    let db = database_with_tracks(&["a"]);
    let ids = ["a".to_string()];

    let (_, path, prepared) = validate_and_prepare_play_tracks(&db, &ids, 0, false, |path| {
        assert!(db.get_track("a").unwrap().is_some());
        Ok(path.to_string())
    })
    .expect("track should validate and prepare");

    assert_eq!(path, "/library/a.flac");
    assert_eq!(prepared, path);
    assert!(db.get_track("a").unwrap().is_some());
}

#[test]
fn blocked_preparation_offload_leaves_async_executor_responsive() {
    let (prepare_started_tx, prepare_started_rx) = mpsc::channel();
    let (finish_prepare_tx, finish_prepare_rx) = mpsc::channel();

    tauri::async_runtime::block_on(async move {
        let preparation = tauri::async_runtime::spawn(async move {
            run_playback_blocking(move || {
                prepare_started_tx
                    .send(thread::current().id())
                    .expect("test should observe off-thread preparation");
                finish_prepare_rx
                    .recv_timeout(Duration::from_secs(2))
                    .expect("test should release the simulated blocking preparation");
            })
            .await
        });

        let preparation_thread = prepare_started_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("preparation should start on the blocking pool");
        assert_ne!(preparation_thread, thread::current().id());

        let (responsive_action_tx, responsive_action_rx) = mpsc::channel();
        let responsive_action = tauri::async_runtime::spawn(async move {
            responsive_action_tx
                .send(())
                .expect("test should observe another async action");
        });
        responsive_action_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("another async action should run while preparation is blocked");

        finish_prepare_tx
            .send(())
            .expect("preparation worker should still be waiting");
        responsive_action
            .await
            .expect("responsive async action should finish");
        preparation
            .await
            .expect("playback command future should finish")
            .expect("blocking preparation should complete");
    });
}

#[test]
fn production_preparation_failure_returns_before_queue_commit() {
    let db = database_with_tracks(&["new-a", "new-b"]);
    let ids = ["new-a".to_string(), "new-b".to_string()];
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

    let result = validate_and_prepare_play_tracks(&db, &ids, 1, true, |path| {
        assert_eq!(path, "/library/new-b.flac");
        Err::<(), _>("injected decoder initialization failure".to_string())
    });

    assert!(matches!(
        result,
        Err(AppError::Other(message))
            if message == "injected decoder initialization failure"
    ));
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
fn rejects_empty_ids_and_out_of_bounds_start_before_apply() {
    let db = database_with_tracks(&["a"]);
    let mut apply_called = false;

    let empty = validate_prepare_and_apply_play_tracks(
        &db,
        &[],
        0,
        false,
        |_| {
            apply_called = true;
            Ok(())
        },
        |_, _| Ok(()),
    );
    assert!(matches!(
        empty,
        Err(AppError::Other(message)) if message == "At least one track ID is required"
    ));

    let ids = ["a".to_string()];
    let invalid_start = validate_prepare_and_apply_play_tracks(
        &db,
        &ids,
        1,
        true,
        |_| {
            apply_called = true;
            Ok(())
        },
        |_, _| Ok(()),
    );
    assert!(matches!(
        invalid_start,
        Err(AppError::Other(message)) if message == "start_index 1 is out of bounds for 1 tracks"
    ));
    assert!(!apply_called);
}

#[test]
fn mixed_valid_and_missing_ids_leave_queue_and_playback_untouched() {
    let db = database_with_tracks(&["valid"]);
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
    let mut playback_track = Some("old-b".to_string());
    let mut prepare_called = false;
    let mut apply_called = false;
    let requested = ["valid".to_string(), "missing".to_string()];

    let result = validate_prepare_and_apply_play_tracks(
        &db,
        &requested,
        0,
        true,
        |_| {
            prepare_called = true;
            Ok(())
        },
        |plan, _| {
            apply_called = true;
            let selected_id = plan.tracks[plan.start_index].id.clone();
            replace_queue_for_play_tracks(&mut queue, plan);
            playback_track = Some(selected_id);
            Ok(())
        },
    );

    assert!(matches!(
        result,
        Err(AppError::NotFound(message))
            if message == "Track 'missing' not found in library"
    ));
    assert!(!prepare_called);
    assert!(!apply_called);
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
    assert_eq!(playback_track.as_deref(), Some("old-b"));
}

#[test]
fn failed_audio_preparation_leaves_queue_and_playback_side_effects_untouched() {
    let db = database_with_tracks(&["old-a", "old-b"]);
    let fixture_dir =
        std::env::temp_dir().join(format!("viby-corrupt-play-track-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&fixture_dir).unwrap();
    let corrupt_path = fixture_dir.join("corrupt.flac");
    std::fs::write(&corrupt_path, b"not an audio container").unwrap();
    let mut unavailable = sample_track("unavailable");
    unavailable.file_path = corrupt_path.to_string_lossy().into_owned();
    db.upsert_track(&unavailable).unwrap();
    db.record_play("old-b").unwrap();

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
    let old_track = sample_track("old-b");
    let mut player_state = AudioPlayerInner {
        load_id: LoadId::INITIAL,
        is_playing: true,
        current_track: Some(old_track.clone()),
        current_path: Some(old_track.file_path.clone()),
        pending_load: None,
        queued_track: Some(sample_track("old-a")),
        active_track_eq: None,
        queued_track_eq: None,
        queued_path: Some(sample_track("old-a").file_path),
        position_secs: 14.0,
        duration_secs: old_track.duration_secs,
        progress_generation: 7,
        track_revision: 0,
        progress_sequence: 11,
        volume: 0.55,
        is_muted: false,
        previous_volume: 0.55,
        sample_rate: 48_000,
        channels: 2,
        bits_per_sample: Some(16),
        queued_sample_rate: Some(48_000),
        queued_channels: Some(2),
        queued_bits_per_sample: Some(16),
        output_sample_rate: Some(48_000),
        output_channels: Some(2),
        output_sample_format: Some("f32".to_string()),
        output_fallback_reason: None,
        seek_position_offset: 0.0,
        sink_baseline_secs: 0.0,
        seek_guard_until: Some(Instant::now()),
    };
    let mut current_eq = Some(TrackEqOverride {
        track_id: "old-b".to_string(),
        enabled: true,
        preamp_db: -2.0,
        gains: vec![0.5; 10],
        updated_at: "2024-01-01T00:00:00Z".to_string(),
    });
    let original_eq = current_eq.clone();
    let history_before = db
        .get_recently_played(10)
        .unwrap()
        .iter()
        .map(|track| track.id.clone())
        .collect::<Vec<_>>();
    let original_player_track = player_state.current_track.as_ref().unwrap().id.clone();
    let original_player_path = player_state.current_path.clone();
    let original_queued_track = player_state.queued_track.as_ref().unwrap().id.clone();
    let original_queued_path = player_state.queued_path.clone();
    let original_playing = player_state.is_playing;
    let original_position = player_state.position_secs;
    let original_duration = player_state.duration_secs;
    let original_volume = player_state.volume;
    let mut commit_called = false;
    let requested = ["unavailable".to_string()];

    let result = prepare_then_apply_play_tracks(
        &db,
        &requested,
        0,
        false,
        crate::audio::decoder::open_track,
        |prepared_path, _prepared_source| {
            let plan = validate_play_tracks(&db, &requested, 0, false).unwrap();
            assert_eq!(plan.tracks[plan.start_index].file_path, prepared_path);
            commit_called = true;
            player_state.current_track = Some(unavailable.clone());
            player_state.current_path = Some(unavailable.file_path.clone());
            player_state.is_playing = true;
            player_state.position_secs = 0.0;
            current_eq = None;
            replace_queue_for_play_tracks(&mut queue, plan);
            db.record_play("unavailable").unwrap();
            Ok(())
        },
    );

    assert!(matches!(
        result,
        Err(AppError::Other(message)) if message.contains("Failed to decode")
    ));
    assert!(!commit_called);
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
    assert_eq!(
        player_state.current_track.as_ref().unwrap().id,
        original_player_track
    );
    assert_eq!(player_state.current_path, original_player_path);
    assert_eq!(
        player_state.queued_track.as_ref().unwrap().id,
        original_queued_track
    );
    assert_eq!(player_state.queued_path, original_queued_path);
    assert_eq!(player_state.is_playing, original_playing);
    assert_eq!(player_state.position_secs, original_position);
    assert_eq!(player_state.duration_secs, original_duration);
    assert_eq!(player_state.volume, original_volume);
    assert_eq!(
        serde_json::to_value(&current_eq).unwrap(),
        serde_json::to_value(&original_eq).unwrap()
    );
    assert_eq!(
        db.get_recently_played(10)
            .unwrap()
            .iter()
            .map(|track| track.id.clone())
            .collect::<Vec<_>>(),
        history_before
    );
    std::fs::remove_dir_all(fixture_dir).unwrap();
}

#[test]
fn injected_audio_preparation_failure_keeps_the_previous_playback_transaction() {
    let db = database_with_tracks(&["new-a", "new-b"]);
    let ids = ["new-a".to_string(), "new-b".to_string()];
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
    let mut playback_track = original_current.clone();
    let mut history_writes = 0;
    let mut eq_updates = 0;
    let mut queue_events = 0;

    let result = validate_prepare_and_apply_play_tracks(
        &db,
        &ids,
        1,
        true,
        |path| {
            assert_eq!(path, "/library/new-b.flac");
            Err::<(), _>("injected decoder initialization failure".to_string())
        },
        |plan, _prepared_source| {
            history_writes += 1;
            eq_updates += 1;
            replace_queue_for_play_tracks(&mut queue, plan);
            playback_track = queue.current().map(|track| track.id.clone());
            queue_events += 1;
            Ok(())
        },
    );

    assert!(matches!(
        result,
        Err(AppError::Other(message))
            if message == "injected decoder initialization failure"
    ));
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
    assert_eq!(playback_track, original_current);
    assert!(!queue.is_shuffle());
    assert_eq!(history_writes, 0);
    assert_eq!(eq_updates, 0);
    assert_eq!(queue_events, 0);
}
