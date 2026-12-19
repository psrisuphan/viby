use super::*;

#[test]
fn blocking_send_does_not_hold_the_lifecycle_lock() {
    let harness = BlockingRpc::new();
    let authorization = Mutex::new(true);
    let quality = AtomicBool::new(false);
    let state = playback_state(true);
    let publication = PublicationToken(1);

    std::thread::scope(|scope| {
        let sender = scope.spawn(|| {
            update_presence(
                &harness.rpc,
                publication,
                || *authorization.lock().unwrap(),
                &quality,
                &state,
                None,
            )
        });
        harness.started.recv().unwrap();
        assert!(
            authorization.try_lock().is_ok(),
            "lifecycle lock must not be held across Discord IPC"
        );
        harness.release.send(()).unwrap();
        assert_eq!(sender.join().unwrap(), None);
    });

    let guard = harness.rpc.0.lock().unwrap();
    assert_eq!(guard.last_track_id.as_deref(), Some("track-1"));
}

#[test]
fn clear_disabled_presence_evaluates_disabled_after_acquiring_the_lock() {
    let rpc = DiscordRpcState(Mutex::new(DiscordRpcInner::new()));
    rpc.0.lock().unwrap().last_track_id = Some("track-1".to_string());

    clear_disabled_presence(&rpc, || {
        assert!(
            rpc.0.try_lock().is_err(),
            "disabled state must be checked while holding the RPC lock"
        );
        false
    });

    let guard = rpc.0.lock().unwrap();
    assert_eq!(guard.last_track_id.as_deref(), Some("track-1"));
}

#[test]
fn disabled_clear_resets_recorded_presence_and_pending_flush() {
    let harness = BlockingRpc::new();
    {
        let mut guard = harness.rpc.0.lock().unwrap();
        guard.last_track_id = Some("track-1".to_string());
        guard.last_is_playing = true;
        guard.pending = Some(PendingPresence::new(
            PublicationToken(2),
            &playback_state(true),
            None,
        ));
    }

    clear_disabled_presence(&harness.rpc, || true);

    let guard = harness.rpc.0.lock().unwrap();
    assert_eq!(harness.cleared.load(Ordering::SeqCst), 1);
    assert!(guard.last_track_id.is_none());
    assert!(!guard.last_is_playing);
    assert!(guard.pending.is_none());
}
