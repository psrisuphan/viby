use super::*;

#[derive(Clone, Copy)]
enum LatestAction {
    Play(&'static str),
    Next,
    Previous,
    QueueIndex(usize),
    Stop,
    Clear,
}

fn transition_test_state() -> (
    Database,
    Arc<AudioPlayer>,
    mpsc::Receiver<AudioCommand>,
    Arc<QueueState>,
    Arc<PlayHistoryWriter>,
) {
    let db = database_with_tracks(&[
        "previous", "old", "next", "slow-a", "fast-b", "batch-a", "batch-b",
    ]);
    let (player, commands) = AudioPlayer::new_for_test();
    player.seed_current_track_for_tests(sample_track("old"), 0.0);
    let mut queue = PlaybackQueue::new();
    for id in ["previous", "old", "next"] {
        queue.add(sample_track(id));
    }
    queue.jump_to(1);
    let queue = Arc::new(QueueState(Mutex::new(queue)));
    let history = Arc::new(PlayHistoryWriter::new(db.clone()).unwrap());
    (db, Arc::new(player), commands, queue, history)
}

fn apply_test_action(
    action: LatestAction,
    player: &AudioPlayer,
    queue: &QueueState,
    history: &PlayHistoryWriter,
) -> Result<(), AppError> {
    let mut queue = queue
        .0
        .lock()
        .map_err(|error| AppError::Other(error.to_string()))?;
    let previous_queue = queue.clone();
    let selected = match action {
        LatestAction::Play(id) => Some(sample_track(id)),
        LatestAction::Next => queue.next(true).cloned(),
        LatestAction::Previous => queue.previous(true).cloned(),
        LatestAction::QueueIndex(index) => queue.jump_to(index).cloned(),
        LatestAction::Stop => {
            player.stop();
            None
        }
        LatestAction::Clear => {
            queue.clear_keeping_current();
            None
        }
    };

    if let Some(track) = &selected {
        if let Err(error) = player.load_track(&track.file_path, track.clone()) {
            queue.restore(previous_queue);
            return Err(AppError::Other(error));
        }
        if matches!(action, LatestAction::Play(_)) {
            queue.play_now(track.clone());
        }
    }
    drop(queue);

    if let Some(track) = selected {
        history
            .try_record_play(&track.id, "transition-ticket-test")
            .map_err(|error| AppError::Other(error.to_string()))?;
    }
    Ok(())
}

fn assert_slow_play_is_superseded_by(action: LatestAction, expected_current: &str) {
    let _serial = serialize_playback_transition_test();
    let tickets = Arc::new(PlaybackTransitionTickets::default());
    let (_db, player, commands, queue, history) = transition_test_state();
    let slow_ticket = tickets.issue_play();
    let (preparation_started, preparation_started_rx) = mpsc::channel();
    let (finish_preparation, finish_preparation_rx) = mpsc::channel();
    let (slow_result, slow_result_rx) = mpsc::channel();

    let slow_tickets = Arc::clone(&tickets);
    let slow_player = Arc::clone(&player);
    let slow_queue = Arc::clone(&queue);
    let slow_history = Arc::clone(&history);
    let slow_play = thread::spawn(move || {
        preparation_started.send(()).unwrap();
        finish_preparation_rx
            .recv_timeout(Duration::from_secs(3))
            .expect("test should release simulated slow preparation");
        let result = run_latest_transition_with_tickets(&slow_tickets, slow_ticket, || {
            apply_test_action(
                LatestAction::Play("slow-a"),
                &slow_player,
                &slow_queue,
                &slow_history,
            )
        })
        .map(|applied| applied.is_some());
        slow_result.send(result).unwrap();
    });

    preparation_started_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("slow play request should reach its preparation barrier");

    let newer_ticket = tickets.issue_play();
    let latest_result = run_latest_transition_with_tickets(&tickets, newer_ticket, || {
        apply_test_action(action, &player, &queue, &history)
    })
    .unwrap();
    assert!(latest_result.is_some(), "newer transition should commit");

    finish_preparation.send(()).unwrap();
    assert!(
        !slow_result_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("slow play request should finish")
            .expect("stale play should return successfully"),
        "stale play must be skipped before queue, player, or history mutation"
    );
    slow_play.join().unwrap();

    assert_eq!(
        queue
            .0
            .lock()
            .unwrap()
            .current()
            .map(|track| track.id.as_str()),
        Some(expected_current)
    );
    assert!(
        !queue
            .0
            .lock()
            .unwrap()
            .get_tracks()
            .iter()
            .any(|track| track.id == "slow-a"),
        "stale play should not add its track to the queue"
    );

    history.flush_for_test();
    let history_ids = _db.play_history_track_ids_for_test().unwrap();
    let expected_history = match action {
        LatestAction::Play(id) => Some(id),
        LatestAction::Next => Some("next"),
        LatestAction::Previous => Some("previous"),
        LatestAction::QueueIndex(2) => Some("next"),
        LatestAction::QueueIndex(_) | LatestAction::Stop | LatestAction::Clear => None,
    };
    assert_eq!(
        history_ids,
        expected_history
            .into_iter()
            .map(str::to_string)
            .collect::<Vec<_>>()
    );

    let player_commands = commands
        .try_iter()
        .map(|command| match command {
            AudioCommand::LoadTrack(request) => request.track.id.to_string(),
            AudioCommand::Stop(_) => "stop".to_string(),
            _ => "other".to_string(),
        })
        .collect::<Vec<_>>();
    let expected_player = match action {
        LatestAction::Play(id) => vec![id.to_string()],
        LatestAction::Next => vec!["next".to_string()],
        LatestAction::Previous => vec!["previous".to_string()],
        LatestAction::QueueIndex(2) => vec!["next".to_string()],
        LatestAction::QueueIndex(_) | LatestAction::Clear => Vec::new(),
        LatestAction::Stop => vec!["stop".to_string()],
    };
    assert_eq!(player_commands, expected_player);
    history.shutdown();
}

#[test]
fn slow_track_request_is_superseded_by_faster_track_request() {
    assert_slow_play_is_superseded_by(LatestAction::Play("fast-b"), "fast-b");
}

#[test]
fn slow_track_request_is_superseded_by_next() {
    assert_slow_play_is_superseded_by(LatestAction::Next, "next");
}

#[test]
fn slow_track_request_is_superseded_by_previous() {
    assert_slow_play_is_superseded_by(LatestAction::Previous, "previous");
}

#[test]
fn slow_track_request_is_superseded_by_play_queue_index() {
    assert_slow_play_is_superseded_by(LatestAction::QueueIndex(2), "next");
}

#[test]
fn slow_track_request_is_superseded_by_stop() {
    assert_slow_play_is_superseded_by(LatestAction::Stop, "old");
}

#[test]
fn slow_track_request_is_superseded_by_clear() {
    assert_slow_play_is_superseded_by(LatestAction::Clear, "old");
}

#[test]
fn superseded_batch_request_does_not_commit_after_preparation() {
    let _serial = serialize_playback_transition_test();
    let tickets = Arc::new(PlaybackTransitionTickets::default());
    let (_db, player, commands, queue, history) = transition_test_state();
    let batch_ticket = tickets.issue_play();
    let (preparation_started, preparation_started_rx) = mpsc::channel();
    let (finish_preparation, finish_preparation_rx) = mpsc::channel();
    let (batch_result, batch_result_rx) = mpsc::channel();
    let (latest_started, latest_started_rx) = mpsc::channel();
    let (latest_result, latest_result_rx) = mpsc::channel();

    let batch_tickets = Arc::clone(&tickets);
    let batch_player = Arc::clone(&player);
    let batch_queue = Arc::clone(&queue);
    let batch_history = Arc::clone(&history);
    let batch = thread::spawn(move || {
        let result = run_latest_prepare_and_apply_with_tickets(
            &batch_tickets,
            batch_ticket,
            || {
                preparation_started.send(()).unwrap();
                finish_preparation_rx
                    .recv_timeout(Duration::from_secs(3))
                    .expect("test should release batch preparation");
                Ok(LatestAction::Play("batch-a"))
            },
            |_| true,
            |action| apply_test_action(action, &batch_player, &batch_queue, &batch_history),
        )
        .map(|applied| applied.is_some());
        batch_result.send(result).unwrap();
    });

    preparation_started_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("batch request should enter preparation");
    let newer_ticket = tickets.issue_play();

    let latest_tickets = Arc::clone(&tickets);
    let latest_player = Arc::clone(&player);
    let latest_queue = Arc::clone(&queue);
    let latest_history = Arc::clone(&history);
    let latest = thread::spawn(move || {
        latest_started.send(()).unwrap();
        let result = run_latest_transition_with_tickets(&latest_tickets, newer_ticket, || {
            apply_test_action(
                LatestAction::Play("batch-b"),
                &latest_player,
                &latest_queue,
                &latest_history,
            )
        })
        .map(|applied| applied.is_some());
        latest_result.send(result).unwrap();
    });
    latest_started_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("newer transition should begin while batch is preparing");
    let latest_completed_before_release = matches!(
        latest_result_rx.recv_timeout(Duration::from_millis(250)),
        Ok(Ok(true))
    );

    finish_preparation.send(()).unwrap();
    assert!(
        !batch_result_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("batch request should finish")
            .expect("superseded batch should return successfully"),
        "superseded batch must remain atomic and skip its commit"
    );
    batch.join().unwrap();
    assert!(
        latest_completed_before_release,
        "newer transition should commit while batch preparation is blocked"
    );
    latest.join().unwrap();
    assert_eq!(
        queue
            .0
            .lock()
            .unwrap()
            .current()
            .map(|track| track.id.as_str()),
        Some("batch-b")
    );
    history.flush_for_test();
    assert_eq!(_db.play_history_track_ids_for_test().unwrap(), ["batch-b"]);
    let player_ids = commands
        .try_iter()
        .filter_map(|command| match command {
            AudioCommand::LoadTrack(request) => Some(request.track.id.to_string()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(player_ids, ["batch-b"]);
    history.shutdown();
}

#[test]
fn eof_retains_source_ownership_across_queue_edits_but_not_stop() {
    let _serial = crate::playback::transition::test_support::serialize_playback_transition_test();
    let tickets = PlaybackTransitionTickets::default();
    let play = tickets.issue_play();
    tickets.commit_source(play);
    let (player, commands) = AudioPlayer::new_for_test();
    let track = sample_track("source");
    player
        .load_track_with_eq_override(&track.file_path, track.clone(), None, play, false)
        .unwrap();
    let AudioCommand::LoadTrack(request) = commands.recv().unwrap() else {
        panic!("expected load");
    };
    assert_eq!(request.ticket, play);
    let queue_edit = tickets.issue_queue_edit();
    let automatic_transition = tickets.for_source(request.ticket).unwrap();
    assert_eq!(automatic_transition, queue_edit);
    assert!(
        run_latest_transition_with_tickets(&tickets, automatic_transition, || Ok(()))
            .unwrap()
            .is_some(),
        "a natural transition should still apply when no newer request exists"
    );

    let later_user_request = tickets.issue_stop();
    assert!(
        run_latest_transition_with_tickets(&tickets, automatic_transition, || Ok(()))
            .unwrap()
            .is_none(),
        "a natural transition must yield to a newer explicit request"
    );
    assert!(tickets.is_current(later_user_request));
    assert_eq!(tickets.for_source(request.ticket), None);
    tickets.issue_queue_edit();
    assert_eq!(tickets.for_source(request.ticket), None);
}

#[test]
fn failed_explicit_request_preserves_live_source_ownership() {
    let _serial = crate::playback::transition::test_support::serialize_playback_transition_test();
    let tickets = PlaybackTransitionTickets::default();
    let playing = tickets.issue_play();
    tickets.commit_source(playing);
    let failed = tickets.issue_play();

    let result = run_latest_prepare_and_apply_with_tickets(
        &tickets,
        failed,
        || Err::<(), _>(AppError::Other("missing track".to_string())),
        |_| true,
        |_| -> Result<(), AppError> { unreachable!("failed preparation must not apply") },
    );

    assert!(result.is_err());
    assert!(
        tickets.for_source(playing).is_some(),
        "a failed explicit request must not strip ownership from the playing source"
    );
}

#[test]
fn cancelled_play_tracks_preserves_live_source_ownership() {
    let _serial = crate::playback::transition::test_support::serialize_playback_transition_test();
    let tickets = PlaybackTransitionTickets::default();
    let playing = tickets.issue_play();
    tickets.commit_source(playing);
    let cancelled_batch = tickets.issue_play();
    let queue_edit = tickets.issue_queue_edit();

    let result = run_latest_prepare_and_apply_with_tickets(
        &tickets,
        cancelled_batch,
        || -> Result<(), AppError> { unreachable!("cancelled batch must not prepare") },
        |_| true,
        |_| -> Result<(), AppError> { unreachable!("cancelled batch must not apply") },
    );

    assert!(result.unwrap().is_none());
    assert_eq!(tickets.for_source(playing), Some(queue_edit));
}

#[test]
fn issuing_a_new_ticket_does_not_wait_for_transition_apply() {
    let _serial = serialize_playback_transition_test();
    use std::sync::atomic::{AtomicBool, Ordering};

    let tickets = Arc::new(PlaybackTransitionTickets::default());
    let active_ticket = tickets.issue_play();
    let (apply_started_tx, apply_started_rx) = mpsc::channel();
    let (release_apply_tx, release_apply_rx) = mpsc::channel();
    let (issue_started_tx, issue_started_rx) = mpsc::channel();
    let (new_ticket_tx, new_ticket_rx) = mpsc::channel();
    let committed = Arc::new(AtomicBool::new(false));

    let apply_tickets = Arc::clone(&tickets);
    let apply_committed = Arc::clone(&committed);
    let apply = thread::spawn(move || {
        apply_tickets.apply_if_current(active_ticket, || {
            apply_started_tx
                .send(())
                .expect("test should observe apply starting");
            release_apply_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("test should release the controlled apply");
            if apply_tickets.is_current(active_ticket) {
                apply_committed.store(true, Ordering::SeqCst);
            }
            Ok(())
        })
    });

    apply_started_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("transition apply should reach its controlled wait");

    let issue_tickets = Arc::clone(&tickets);
    let issue = thread::spawn(move || {
        issue_started_tx
            .send(())
            .expect("test should observe ticket issuance starting");
        new_ticket_tx
            .send(issue_tickets.issue_play())
            .expect("test should observe the newer ticket");
    });
    issue_started_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("ticket issuance should start");
    let ticket_before_apply_release = new_ticket_rx.recv_timeout(Duration::from_millis(500)).ok();

    release_apply_tx.send(()).unwrap();
    assert!(apply.join().unwrap().unwrap().is_some());
    let newer_ticket = ticket_before_apply_release.unwrap_or_else(|| {
        new_ticket_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("ticket issuer should finish after apply releases")
    });
    issue.join().unwrap();
    assert!(
        ticket_before_apply_release.is_some(),
        "issuing a newer intent must not wait for apply work"
    );
    assert_ne!(newer_ticket, active_ticket);
    assert!(
        !committed.load(Ordering::SeqCst),
        "the stale apply must check its ticket again before mutation"
    );
}

#[derive(Debug, PartialEq)]
struct PlaybackMutationLedger {
    queue: &'static str,
    player: &'static str,
    history: Vec<&'static str>,
}

fn delayed_ipc_play_cannot_override_stop(command: &'static str) {
    let _serial = serialize_playback_transition_test();
    let tickets = Arc::new(PlaybackTransitionTickets::default());
    let mutations = Arc::new(Mutex::new(PlaybackMutationLedger {
        queue: "playing queue",
        player: "playing track",
        history: vec!["old play"],
    }));

    // This helper is called synchronously by the production invoke-handler
    // before it schedules either command future.
    let queued_play_ticket = playback_ipc_ingress_ticket(&tickets, command)
        .expect("play IPC command should receive an ingress ticket");
    let delayed_play = {
        let tickets = Arc::clone(&tickets);
        let mutations = Arc::clone(&mutations);
        async move {
            run_latest_transition_with_tickets(&tickets, queued_play_ticket, || {
                let mut mutations = mutations.lock().unwrap();
                mutations.queue = "stale play queue";
                mutations.player = "stale play track";
                mutations.history.push("stale play recorded");
                Ok(())
            })
        }
    };

    let stop_ticket = tickets.issue_stop();
    run_latest_transition_with_tickets(&tickets, stop_ticket, || {
        let mut mutations = mutations.lock().unwrap();
        mutations.queue = "stopped queue";
        mutations.player = "stopped";
        mutations.history.push("stop applied");
        Ok(())
    })
    .unwrap();

    assert_eq!(
        tauri::async_runtime::block_on(delayed_play).unwrap(),
        None,
        "the queued play must already be stale when its first poll runs"
    );
    assert_eq!(
        *mutations.lock().unwrap(),
        PlaybackMutationLedger {
            queue: "stopped queue",
            player: "stopped",
            history: vec!["old play", "stop applied"],
        },
        "a stale play must not mutate queue, player, or history"
    );
}

#[test]
fn play_track_ticket_is_captured_before_tauri_first_poll() {
    delayed_ipc_play_cannot_override_stop("play_track");
}

#[test]
fn play_tracks_ticket_is_captured_before_tauri_first_poll() {
    delayed_ipc_play_cannot_override_stop("play_tracks");
}

#[test]
fn play_album_ticket_is_captured_before_tauri_first_poll() {
    delayed_ipc_play_cannot_override_stop("play_album");
}

#[test]
fn play_queue_index_ticket_is_captured_before_tauri_first_poll() {
    delayed_ipc_play_cannot_override_stop("play_queue_index");
}

fn album_plan_apply(
    queue: &QueueState,
    player: &AudioPlayer,
    plan: PlayTracksPlan,
) -> Result<(), AppError> {
    let mut queue = queue
        .0
        .lock()
        .map_err(|error| AppError::Other(error.to_string()))?;
    apply_play_tracks_after_handoff(&mut queue, plan, |selected| {
        player
            .load_track(&selected.file_path, selected.clone())
            .map_err(AppError::Other)?;
        Ok(true)
    })?;
    Ok(())
}

#[test]
fn older_album_play_is_superseded_by_newer_album_even_if_it_prepares_last() {
    let _serial = serialize_playback_transition_test();

    fn album_track(id: &str, album: &str) -> Track {
        let mut track = sample_track(id);
        track.album = album.to_string();
        track.album_artist = "artist".to_string();
        track
    }

    let db = Database::open(":memory:").expect("in-memory database");
    for track in [
        album_track("a-1", "Album A"),
        album_track("a-2", "Album A"),
        album_track("b-1", "Album B"),
        album_track("b-2", "Album B"),
    ] {
        db.upsert_track(&track).unwrap();
    }
    let (player, _commands) = AudioPlayer::new_for_test();
    let player = Arc::new(player);
    let mut initial_queue = PlaybackQueue::new();
    initial_queue.add(sample_track("old"));
    let queue = Arc::new(QueueState(Mutex::new(initial_queue)));

    let tickets = Arc::new(PlaybackTransitionTickets::default());
    // Album A ticket is issued at IPC ingress, before its tracks resolve.
    let ticket_a = tickets.issue_play();
    let (prepare_started_tx, prepare_started_rx) = mpsc::channel::<()>();
    let (release_prepare_tx, release_prepare_rx) = mpsc::channel::<()>();
    let (album_a_result_tx, album_a_result_rx) = mpsc::channel::<bool>();

    let album_a_tickets = Arc::clone(&tickets);
    let album_a_db = db.clone();
    let album_a_player = Arc::clone(&player);
    let album_a_queue = Arc::clone(&queue);
    let album_a = thread::spawn(move || {
        let result = run_latest_prepare_and_apply_with_tickets(
            &album_a_tickets,
            ticket_a,
            || {
                album_a_db.wait_for_track_rows_idle();
                let epoch = album_a_db.track_rows_epoch();
                let (plan, path, prepared) = validate_and_prepare_play_album(
                    &album_a_db,
                    "Album A",
                    "artist",
                    false,
                    |path| {
                        prepare_started_tx.send(()).unwrap();
                        release_prepare_rx
                            .recv_timeout(Duration::from_secs(2))
                            .expect("test should release Album A preparation");
                        Ok(path.to_string())
                    },
                )?;
                Ok((epoch, plan, path, prepared))
            },
            |(epoch, _, _, _)| album_a_db.track_rows_epoch_is_stable(*epoch),
            |(_, plan, _, _)| album_plan_apply(&album_a_queue, &album_a_player, plan),
        )
        .map(|applied| applied.is_some());
        album_a_result_tx
            .send(result.expect("Album A preparation should finish"))
            .unwrap();
    });

    prepare_started_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("Album A should enter preparation");

    // Album B is clicked after A but resolves and commits first.
    let ticket_b = tickets.issue_play();
    let album_b = run_latest_prepare_and_apply_with_tickets(
        &tickets,
        ticket_b,
        || {
            db.wait_for_track_rows_idle();
            let epoch = db.track_rows_epoch();
            let (plan, path, prepared) =
                validate_and_prepare_play_album(&db, "Album B", "artist", false, |path| {
                    Ok(path.to_string())
                })?;
            Ok((epoch, plan, path, prepared))
        },
        |(epoch, _, _, _)| db.track_rows_epoch_is_stable(*epoch),
        |(_, plan, _, _)| album_plan_apply(&queue, &player, plan),
    )
    .expect("Album B should apply");
    assert!(album_b.is_some(), "newer Album B must commit");

    release_prepare_tx.send(()).unwrap();
    album_a.join().unwrap();
    assert!(
        !album_a_result_rx.recv().unwrap(),
        "older Album A must not apply after Album B superseded it"
    );

    let queue = queue.0.lock().unwrap();
    let play_order = queue.get_play_order_tracks();
    let ids = play_order
        .iter()
        .map(|track| track.id.as_str())
        .collect::<Vec<_>>();
    assert_eq!(ids, ["b-1", "b-2"], "newest album click must win the queue");
    assert_eq!(queue.current().map(|track| track.id.as_str()), Some("b-1"));
}

#[test]
fn next_completes_while_play_tracks_preparation_is_blocked_and_supersedes_batch() {
    let _serial = serialize_playback_transition_test();
    let (db, player, commands, queue, history) = transition_test_state();
    let ids = vec!["batch-a".to_string(), "batch-b".to_string()];
    let tickets = Arc::new(PlaybackTransitionTickets::default());
    let batch_ticket = tickets.issue_play();
    let (prepare_started_tx, prepare_started_rx) = mpsc::channel();
    let (finish_prepare_tx, finish_prepare_rx) = mpsc::channel();
    let (batch_committed_tx, batch_committed_rx) = mpsc::channel();
    let (next_result_tx, next_result_rx) = mpsc::channel();

    let batch_tickets = Arc::clone(&tickets);
    let playback_db = db.clone();
    let playback_player = Arc::clone(&player);
    let playback_queue = Arc::clone(&queue);
    let playback_history = Arc::clone(&history);
    let playback = thread::spawn(move || {
        let result = run_latest_prepare_and_apply_with_tickets(
            &batch_tickets,
            batch_ticket,
            || {
                let (plan, path, prepared) =
                    validate_and_prepare_play_tracks(&playback_db, &ids, 0, false, |path| {
                        assert_eq!(path, "/library/batch-a.flac");
                        assert!(playback_db.get_track("batch-a").unwrap().is_some());
                        assert_eq!(
                            playback_queue
                                .0
                                .lock()
                                .unwrap()
                                .current()
                                .map(|track| track.id.as_str()),
                            Some("old")
                        );
                        prepare_started_tx.send(()).unwrap();
                        finish_prepare_rx
                            .recv_timeout(Duration::from_secs(2))
                            .expect("test should release decoder preparation");
                        Ok(path.to_string())
                    })?;
                Ok((plan, path, prepared))
            },
            |_| true,
            |(plan, prepared_path, _)| {
                let selected = &plan.tracks[plan.start_index];
                if selected.file_path != prepared_path {
                    return Err(AppError::Other("selected path changed".into()));
                }
                let track_id = selected.id.clone();
                let mut queue = playback_queue
                    .0
                    .lock()
                    .map_err(|error| AppError::Other(error.to_string()))?;
                apply_play_tracks_after_handoff(&mut queue, plan, |selected| {
                    playback_player
                        .load_track(&selected.file_path, selected.clone())
                        .map_err(AppError::Other)?;
                    Ok(true)
                })?;
                drop(queue);
                playback_history
                    .try_record_play(&track_id, "play_tracks-test")
                    .map_err(|error| AppError::Other(error.to_string()))?;
                batch_committed_tx.send(()).unwrap();
                Ok(())
            },
        )
        .map(|applied| applied.is_some());
        assert!(!result.expect("play_tracks preparation should finish"));
    });

    prepare_started_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("play_tracks should enter decoder preparation");

    let next_ticket = tickets.issue_play();
    let next_tickets = Arc::clone(&tickets);
    let next_player = Arc::clone(&player);
    let next_queue = Arc::clone(&queue);
    let next_history = Arc::clone(&history);
    let queue_mutation = thread::spawn(move || {
        let result = run_latest_transition_with_tickets(&next_tickets, next_ticket, || {
            apply_test_action(LatestAction::Next, &next_player, &next_queue, &next_history)
        });
        next_result_tx.send(result).unwrap();
    });
    let next_before_release = matches!(
        next_result_rx.recv_timeout(Duration::from_millis(250)),
        Ok(Ok(Some(())))
    );

    finish_prepare_tx.send(()).unwrap();
    playback.join().unwrap();
    queue_mutation.join().unwrap();

    assert!(
        next_before_release,
        "sync Next must finish while batch decoder preparation is still blocked"
    );
    assert!(
        batch_committed_rx.try_recv().is_err(),
        "superseded batch must not commit after preparation"
    );
    assert_eq!(
        queue
            .0
            .lock()
            .unwrap()
            .current()
            .map(|track| track.id.as_str()),
        Some("next")
    );
    assert!(
        !queue
            .0
            .lock()
            .unwrap()
            .get_tracks()
            .iter()
            .any(|track| track.id == "batch-a"),
        "superseded batch must not replace or append to the queue"
    );
    history.flush_for_test();
    assert_eq!(db.play_history_track_ids_for_test().unwrap(), ["next"]);
    let player_ids = commands
        .try_iter()
        .filter_map(|command| match command {
            AudioCommand::LoadTrack(request) => Some(request.track.id.to_string()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(player_ids, ["next"]);
    history.shutdown();
}
