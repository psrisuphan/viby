use super::*;

#[test]
fn rejected_publication_does_not_start_ipc_or_queue_a_retry() {
    let rpc = DiscordRpcState(Mutex::new(DiscordRpcInner::new()));
    let quality = AtomicBool::new(true);

    assert_eq!(
        update_presence(
            &rpc,
            PublicationToken(1),
            || false,
            &quality,
            &playback_state(true),
            None
        ),
        None
    );

    let guard = rpc.0.lock().expect("rpc lock");
    assert!(guard.client.is_none());
    assert!(guard.last_track_id.is_none());
    assert!(guard.pending.is_none());
    assert!(guard.last_connect_attempt.is_none());
}

#[test]
fn timed_flush_drops_obsolete_revision_without_ipc() {
    let rpc = DiscordRpcState(Mutex::new(DiscordRpcInner::new()));
    let quality = AtomicBool::new(false);
    rpc.0.lock().unwrap().pending = Some(PendingPresence::new(
        PublicationToken(4),
        &playback_state(true),
        None,
    ));
    assert_eq!(
        flush_pending_presence(&rpc, |token| token == PublicationToken(5), &quality),
        None
    );
    let guard = rpc.0.lock().unwrap();
    assert!(guard.pending.is_none());
    assert!(guard.last_connect_attempt.is_none());
}

#[test]
fn stale_successful_send_records_received_activity_and_next_revision_reconciles() {
    let harness = BlockingRpc::new();
    let quality = AtomicBool::new(false);
    let state_a = playback_state(true);
    let mut state_b = playback_state(true);
    {
        let track = state_b.current_track.as_mut().unwrap();
        track.id = "track-2".to_string();
        track.title = "Track B".to_string();
    }
    let current = Mutex::new(PublicationToken(1));

    std::thread::scope(|scope| {
        let sender = scope.spawn(|| {
            update_presence(
                &harness.rpc,
                PublicationToken(1),
                || *current.lock().unwrap() == PublicationToken(1),
                &quality,
                &state_a,
                None,
            )
        });
        harness.release_next_send();
        assert_eq!(sender.join().unwrap(), None);
    });

    harness.backdate_rate_limit();
    let publication_b = PublicationToken(2);
    *current.lock().unwrap() = publication_b;
    std::thread::scope(|scope| {
        let sender = scope.spawn(|| {
            update_presence(
                &harness.rpc,
                publication_b,
                || *current.lock().unwrap() == publication_b,
                &quality,
                &state_b,
                None,
            )
        });
        harness.started.recv().unwrap();
        // A newer revision (A again) arrives while Discord IPC is blocked.
        *current.lock().unwrap() = PublicationToken(3);
        harness.release.send(()).unwrap();
        assert_eq!(sender.join().unwrap(), None);
    });

    assert_eq!(harness.sent_details(), vec!["Test Title", "Track B"]);
    {
        let guard = harness.rpc.0.lock().unwrap();
        assert_eq!(guard.last_track_id.as_deref(), Some("track-2"));
        assert!(guard.last_is_playing);
        assert!(guard.last_activity_update.is_some());
        assert!(guard.pending.is_none());
    }

    harness.backdate_rate_limit();
    let publication_a = PublicationToken(3);
    std::thread::scope(|scope| {
        let sender = scope.spawn(|| {
            update_presence(
                &harness.rpc,
                publication_a,
                || *current.lock().unwrap() == publication_a,
                &quality,
                &state_a,
                None,
            )
        });
        harness.release_next_send();
        assert_eq!(sender.join().unwrap(), None);
    });

    assert_eq!(
        harness.sent_details(),
        vec!["Test Title", "Track B", "Test Title"]
    );
    let guard = harness.rpc.0.lock().unwrap();
    assert_eq!(guard.last_track_id.as_deref(), Some("track-1"));
    assert!(guard.last_activity_update.is_some());
}

#[test]
fn stale_successful_flush_records_received_activity_and_next_revision_reconciles() {
    let harness = BlockingRpc::new();
    let quality = AtomicBool::new(false);
    let state_a = playback_state(true);
    let mut state_b = playback_state(true);
    {
        let track = state_b.current_track.as_mut().unwrap();
        track.id = "track-2".to_string();
        track.title = "Track B".to_string();
    }
    let publication_b = PublicationToken(2);
    harness.rpc.0.lock().unwrap().pending =
        Some(PendingPresence::new(publication_b, &state_b, None));
    let current = Mutex::new(publication_b);

    std::thread::scope(|scope| {
        let sender = scope.spawn(|| {
            flush_pending_presence(
                &harness.rpc,
                |revision| *current.lock().unwrap() == revision,
                &quality,
            )
        });
        harness.started.recv().unwrap();
        // A newer revision arrives while the flush's IPC send is blocked.
        *current.lock().unwrap() = PublicationToken(3);
        harness.release.send(()).unwrap();
        assert_eq!(sender.join().unwrap(), None);
    });

    assert_eq!(harness.sent_details(), vec!["Track B"]);
    {
        let guard = harness.rpc.0.lock().unwrap();
        assert_eq!(guard.last_track_id.as_deref(), Some("track-2"));
        assert!(guard.last_activity_update.is_some());
        assert!(guard.pending.is_none());
    }

    harness.backdate_rate_limit();
    let publication_a = PublicationToken(3);
    std::thread::scope(|scope| {
        let sender = scope.spawn(|| {
            update_presence(
                &harness.rpc,
                publication_a,
                || *current.lock().unwrap() == publication_a,
                &quality,
                &state_a,
                None,
            )
        });
        harness.release_next_send();
        assert_eq!(sender.join().unwrap(), None);
    });

    assert_eq!(harness.sent_details(), vec!["Track B", "Test Title"]);
    let guard = harness.rpc.0.lock().unwrap();
    assert_eq!(guard.last_track_id.as_deref(), Some("track-1"));
    assert!(guard.last_activity_update.is_some());
}
