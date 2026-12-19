use super::*;

#[test]
fn revocation_during_reconnect_drops_connection_without_delaying_next_attempt() {
    let rpc = DiscordRpcState(Mutex::new(DiscordRpcInner::new()));
    let quality = AtomicBool::new(false);
    let connector = CountingConnector::new();
    let authorized = AtomicBool::new(true);
    let initial_sends = Arc::new(AtomicUsize::new(0));
    rpc.0.lock().unwrap().client = Some(Box::new(FailingTransport {
        sends: Arc::clone(&initial_sends),
    }));

    assert_eq!(
        update_presence_with_connect(
            &rpc,
            PublicationToken(1),
            || authorized.load(Ordering::SeqCst),
            &quality,
            &playback_state(true),
            None,
            &|| {
                authorized.store(false, Ordering::SeqCst);
                connector.connect()
            },
        ),
        None
    );

    assert_eq!(initial_sends.load(Ordering::SeqCst), 1);
    assert_eq!(connector.calls.load(Ordering::SeqCst), 1);
    assert_eq!(connector.sends.load(Ordering::SeqCst), 0);
    let guard = rpc.0.lock().expect("rpc lock");
    assert!(guard.client.is_none());
    assert!(guard.last_connect_attempt.is_none());
    assert!(guard.pending.is_none());
}

#[test]
fn revocation_during_reconnect_after_initial_connect_allows_immediate_retry() {
    let rpc = DiscordRpcState(Mutex::new(DiscordRpcInner::new()));
    let quality = AtomicBool::new(false);
    let authorized = AtomicBool::new(true);
    let connect_calls = AtomicUsize::new(0);
    let failed_sends = Arc::new(AtomicUsize::new(0));
    let successful_sends = Arc::new(AtomicUsize::new(0));
    let clears = Arc::new(AtomicUsize::new(0));
    let state = playback_state(true);

    assert_eq!(
        update_presence_with_connect(
            &rpc,
            PublicationToken(1),
            || authorized.load(Ordering::SeqCst),
            &quality,
            &state,
            None,
            &|| {
                let call = connect_calls.fetch_add(1, Ordering::SeqCst);
                if call == 0 {
                    Some(Box::new(FailingTransport {
                        sends: Arc::clone(&failed_sends),
                    }))
                } else {
                    if call == 1 {
                        authorized.store(false, Ordering::SeqCst);
                    }
                    Some(Box::new(CountingTransport {
                        sends: Arc::clone(&successful_sends),
                        clears: Arc::clone(&clears),
                    }))
                }
            },
        ),
        None
    );

    assert_eq!(failed_sends.load(Ordering::SeqCst), 1);
    assert_eq!(connect_calls.load(Ordering::SeqCst), 2);
    assert_eq!(successful_sends.load(Ordering::SeqCst), 0);
    {
        let guard = rpc.0.lock().expect("rpc lock");
        assert!(guard.client.is_none());
        assert!(guard.last_connect_attempt.is_none());
        assert!(guard.pending.is_none());
    }

    authorized.store(true, Ordering::SeqCst);
    assert_eq!(
        update_presence_with_connect(
            &rpc,
            PublicationToken(2),
            || authorized.load(Ordering::SeqCst),
            &quality,
            &state,
            None,
            &|| {
                connect_calls.fetch_add(1, Ordering::SeqCst);
                Some(Box::new(CountingTransport {
                    sends: Arc::clone(&successful_sends),
                    clears: Arc::clone(&clears),
                }))
            },
        ),
        None
    );

    assert_eq!(connect_calls.load(Ordering::SeqCst), 3);
    assert_eq!(successful_sends.load(Ordering::SeqCst), 1);
    let guard = rpc.0.lock().expect("rpc lock");
    assert!(guard.client.is_some());
    assert!(guard.last_connect_attempt.is_some());
}

#[test]
fn failed_initial_connect_revoked_reconnect_retains_backoff() {
    let rpc = DiscordRpcState(Mutex::new(DiscordRpcInner::new()));
    let quality = AtomicBool::new(false);
    let authorized = AtomicBool::new(true);
    let connect_calls = AtomicUsize::new(0);
    let successful_sends = Arc::new(AtomicUsize::new(0));
    let clears = Arc::new(AtomicUsize::new(0));
    let state = playback_state(true);

    assert_eq!(
        update_presence_with_connect(
            &rpc,
            PublicationToken(1),
            || authorized.load(Ordering::SeqCst),
            &quality,
            &state,
            None,
            &|| {
                let call = connect_calls.fetch_add(1, Ordering::SeqCst);
                if call == 0 {
                    None
                } else {
                    if call == 1 {
                        authorized.store(false, Ordering::SeqCst);
                    }
                    Some(Box::new(CountingTransport {
                        sends: Arc::clone(&successful_sends),
                        clears: Arc::clone(&clears),
                    }))
                }
            },
        ),
        None
    );

    assert_eq!(connect_calls.load(Ordering::SeqCst), 2);
    {
        let guard = rpc.0.lock().expect("rpc lock");
        assert!(guard.client.is_none());
        assert!(guard.last_connect_attempt.is_some());
        assert!(guard.pending.is_none());
    }

    authorized.store(true, Ordering::SeqCst);
    assert!(
        update_presence_with_connect(
            &rpc,
            PublicationToken(2),
            || authorized.load(Ordering::SeqCst),
            &quality,
            &state,
            None,
            &|| {
                connect_calls.fetch_add(1, Ordering::SeqCst);
                Some(Box::new(CountingTransport {
                    sends: Arc::clone(&successful_sends),
                    clears: Arc::clone(&clears),
                }))
            },
        )
        .is_some()
    );

    assert_eq!(connect_calls.load(Ordering::SeqCst), 2);
    assert_eq!(successful_sends.load(Ordering::SeqCst), 0);
}

#[test]
fn revocation_after_failed_send_drops_dead_connection_and_allows_immediate_retry() {
    let rpc = DiscordRpcState(Mutex::new(DiscordRpcInner::new()));
    let quality = AtomicBool::new(false);
    let authorized = Arc::new(AtomicBool::new(true));
    let connect_calls = AtomicUsize::new(0);
    let failed_sends = Arc::new(AtomicUsize::new(0));
    let successful_sends = Arc::new(AtomicUsize::new(0));
    let clears = Arc::new(AtomicUsize::new(0));
    let state = playback_state(true);

    assert_eq!(
        update_presence_with_connect(
            &rpc,
            PublicationToken(1),
            || authorized.load(Ordering::SeqCst),
            &quality,
            &state,
            None,
            &|| {
                connect_calls.fetch_add(1, Ordering::SeqCst);
                Some(Box::new(RevokingFailTransport {
                    sends: Arc::clone(&failed_sends),
                    authorized: Arc::clone(&authorized),
                }))
            },
        ),
        None
    );

    assert_eq!(failed_sends.load(Ordering::SeqCst), 1);
    assert_eq!(connect_calls.load(Ordering::SeqCst), 1);
    {
        let guard = rpc.0.lock().expect("rpc lock");
        assert!(guard.client.is_none());
        assert!(guard.last_connect_attempt.is_none());
        assert!(guard.pending.is_none());
    }

    authorized.store(true, Ordering::SeqCst);
    assert_eq!(
        update_presence_with_connect(
            &rpc,
            PublicationToken(2),
            || authorized.load(Ordering::SeqCst),
            &quality,
            &state,
            None,
            &|| {
                connect_calls.fetch_add(1, Ordering::SeqCst);
                Some(Box::new(CountingTransport {
                    sends: Arc::clone(&successful_sends),
                    clears: Arc::clone(&clears),
                }))
            },
        ),
        None
    );

    assert_eq!(connect_calls.load(Ordering::SeqCst), 2);
    assert_eq!(successful_sends.load(Ordering::SeqCst), 1);
    let guard = rpc.0.lock().expect("rpc lock");
    assert!(guard.client.is_some());
    assert!(guard.last_connect_attempt.is_some());
}

#[test]
fn revocation_after_failed_send_drops_preexisting_connection_and_restores_baseline() {
    let rpc = DiscordRpcState(Mutex::new(DiscordRpcInner::new()));
    let quality = AtomicBool::new(false);
    let authorized = Arc::new(AtomicBool::new(true));
    let failed_sends = Arc::new(AtomicUsize::new(0));
    let connector = CountingConnector::new();
    let baseline = Instant::now()
        .checked_sub(CONNECT_RETRY_INTERVAL + Duration::from_secs(1))
        .expect("baseline instant");
    {
        let mut guard = rpc.0.lock().expect("rpc lock");
        guard.client = Some(Box::new(RevokingFailTransport {
            sends: Arc::clone(&failed_sends),
            authorized: Arc::clone(&authorized),
        }));
        guard.last_connect_attempt = Some(baseline);
    }
    let state = playback_state(true);

    assert_eq!(
        update_presence_with_connect(
            &rpc,
            PublicationToken(1),
            || authorized.load(Ordering::SeqCst),
            &quality,
            &state,
            None,
            &|| connector.connect(),
        ),
        None
    );

    assert_eq!(failed_sends.load(Ordering::SeqCst), 1);
    assert_eq!(connector.calls.load(Ordering::SeqCst), 0);
    {
        let guard = rpc.0.lock().expect("rpc lock");
        assert!(guard.client.is_none());
        assert_eq!(guard.last_connect_attempt, Some(baseline));
        assert!(guard.pending.is_none());
    }

    authorized.store(true, Ordering::SeqCst);
    assert_eq!(
        update_presence_with_connect(
            &rpc,
            PublicationToken(2),
            || authorized.load(Ordering::SeqCst),
            &quality,
            &state,
            None,
            &|| connector.connect(),
        ),
        None
    );
    assert_eq!(connector.calls.load(Ordering::SeqCst), 1);
    assert_eq!(connector.sends.load(Ordering::SeqCst), 1);
    let guard = rpc.0.lock().expect("rpc lock");
    assert!(guard.client.is_some());
    assert!(guard.last_connect_attempt.is_some());
}

#[test]
fn failed_initial_connect_revoked_after_send_attempt_retains_backoff() {
    let rpc = DiscordRpcState(Mutex::new(DiscordRpcInner::new()));
    let quality = AtomicBool::new(false);
    let connector = CountingConnector::new();
    let checks = AtomicUsize::new(0);
    let state = playback_state(true);

    assert_eq!(
        update_presence_with_connect(
            &rpc,
            PublicationToken(1),
            || checks.fetch_add(1, Ordering::SeqCst) < 3,
            &quality,
            &state,
            None,
            &|| {
                connector.calls.fetch_add(1, Ordering::SeqCst);
                None
            },
        ),
        None
    );

    assert_eq!(connector.calls.load(Ordering::SeqCst), 1);
    let baseline = {
        let guard = rpc.0.lock().expect("rpc lock");
        assert!(guard.client.is_none());
        assert!(guard.pending.is_none());
        guard
            .last_connect_attempt
            .expect("failed connect backoff should be retained")
    };

    assert!(
        update_presence_with_connect(
            &rpc,
            PublicationToken(2),
            || true,
            &quality,
            &state,
            None,
            &|| connector.connect(),
        )
        .is_some()
    );
    assert_eq!(connector.calls.load(Ordering::SeqCst), 1);
    let guard = rpc.0.lock().expect("rpc lock");
    assert_eq!(guard.last_connect_attempt, Some(baseline));
    assert!(guard.client.is_none());
}

#[test]
fn revocation_during_reconnected_send_drops_dead_connection_and_allows_immediate_retry() {
    let rpc = DiscordRpcState(Mutex::new(DiscordRpcInner::new()));
    let quality = AtomicBool::new(false);
    let authorized = Arc::new(AtomicBool::new(true));
    let connect_calls = AtomicUsize::new(0);
    let failed_sends = Arc::new(AtomicUsize::new(0));
    let revoking_failed_sends = Arc::new(AtomicUsize::new(0));
    let successful_sends = Arc::new(AtomicUsize::new(0));
    let clears = Arc::new(AtomicUsize::new(0));
    let state = playback_state(true);

    assert_eq!(
        update_presence_with_connect(
            &rpc,
            PublicationToken(1),
            || authorized.load(Ordering::SeqCst),
            &quality,
            &state,
            None,
            &|| {
                let call = connect_calls.fetch_add(1, Ordering::SeqCst);
                if call == 0 {
                    Some(Box::new(FailingTransport {
                        sends: Arc::clone(&failed_sends),
                    }))
                } else {
                    Some(Box::new(RevokingFailTransport {
                        sends: Arc::clone(&revoking_failed_sends),
                        authorized: Arc::clone(&authorized),
                    }))
                }
            },
        ),
        None
    );

    assert_eq!(failed_sends.load(Ordering::SeqCst), 1);
    assert_eq!(revoking_failed_sends.load(Ordering::SeqCst), 1);
    assert_eq!(connect_calls.load(Ordering::SeqCst), 2);
    {
        let guard = rpc.0.lock().expect("rpc lock");
        assert!(guard.client.is_none());
        assert!(guard.last_connect_attempt.is_none());
        assert!(guard.pending.is_none());
    }

    authorized.store(true, Ordering::SeqCst);
    assert_eq!(
        update_presence_with_connect(
            &rpc,
            PublicationToken(2),
            || authorized.load(Ordering::SeqCst),
            &quality,
            &state,
            None,
            &|| {
                connect_calls.fetch_add(1, Ordering::SeqCst);
                Some(Box::new(CountingTransport {
                    sends: Arc::clone(&successful_sends),
                    clears: Arc::clone(&clears),
                }))
            },
        ),
        None
    );

    assert_eq!(connect_calls.load(Ordering::SeqCst), 3);
    assert_eq!(successful_sends.load(Ordering::SeqCst), 1);
    let guard = rpc.0.lock().expect("rpc lock");
    assert!(guard.client.is_some());
    assert!(guard.last_connect_attempt.is_some());
}

#[test]
fn revocation_during_reconnected_send_after_failed_initial_connect_retains_backoff() {
    let rpc = DiscordRpcState(Mutex::new(DiscordRpcInner::new()));
    let quality = AtomicBool::new(false);
    let authorized = Arc::new(AtomicBool::new(true));
    let connect_calls = AtomicUsize::new(0);
    let revoking_failed_sends = Arc::new(AtomicUsize::new(0));
    let state = playback_state(true);

    assert_eq!(
        update_presence_with_connect(
            &rpc,
            PublicationToken(1),
            || authorized.load(Ordering::SeqCst),
            &quality,
            &state,
            None,
            &|| {
                let call = connect_calls.fetch_add(1, Ordering::SeqCst);
                if call == 0 {
                    None
                } else {
                    Some(Box::new(RevokingFailTransport {
                        sends: Arc::clone(&revoking_failed_sends),
                        authorized: Arc::clone(&authorized),
                    }))
                }
            },
        ),
        None
    );

    assert_eq!(connect_calls.load(Ordering::SeqCst), 2);
    assert_eq!(revoking_failed_sends.load(Ordering::SeqCst), 1);
    let baseline = {
        let guard = rpc.0.lock().expect("rpc lock");
        assert!(guard.client.is_none());
        assert!(guard.pending.is_none());
        guard
            .last_connect_attempt
            .expect("failed connect backoff should be retained")
    };

    authorized.store(true, Ordering::SeqCst);
    let connector = CountingConnector::new();
    assert!(
        update_presence_with_connect(
            &rpc,
            PublicationToken(2),
            || authorized.load(Ordering::SeqCst),
            &quality,
            &state,
            None,
            &|| connector.connect(),
        )
        .is_some()
    );
    assert_eq!(connector.calls.load(Ordering::SeqCst), 0);
    let guard = rpc.0.lock().expect("rpc lock");
    assert_eq!(guard.last_connect_attempt, Some(baseline));
    assert!(guard.client.is_none());
}

#[test]
fn revocation_during_reconnected_send_drops_preexisting_connection_and_restores_baseline() {
    let rpc = DiscordRpcState(Mutex::new(DiscordRpcInner::new()));
    let quality = AtomicBool::new(false);
    let authorized = Arc::new(AtomicBool::new(true));
    let failed_sends = Arc::new(AtomicUsize::new(0));
    let revoking_failed_sends = Arc::new(AtomicUsize::new(0));
    let connect_calls = AtomicUsize::new(0);
    let baseline = Instant::now()
        .checked_sub(CONNECT_RETRY_INTERVAL + Duration::from_secs(1))
        .expect("baseline instant");
    {
        let mut guard = rpc.0.lock().expect("rpc lock");
        guard.client = Some(Box::new(FailingTransport {
            sends: Arc::clone(&failed_sends),
        }));
        guard.last_connect_attempt = Some(baseline);
    }
    let state = playback_state(true);

    assert_eq!(
        update_presence_with_connect(
            &rpc,
            PublicationToken(1),
            || authorized.load(Ordering::SeqCst),
            &quality,
            &state,
            None,
            &|| {
                connect_calls.fetch_add(1, Ordering::SeqCst);
                Some(Box::new(RevokingFailTransport {
                    sends: Arc::clone(&revoking_failed_sends),
                    authorized: Arc::clone(&authorized),
                }))
            },
        ),
        None
    );

    assert_eq!(failed_sends.load(Ordering::SeqCst), 1);
    assert_eq!(revoking_failed_sends.load(Ordering::SeqCst), 1);
    assert_eq!(connect_calls.load(Ordering::SeqCst), 1);
    let guard = rpc.0.lock().expect("rpc lock");
    assert!(guard.client.is_none());
    assert_eq!(guard.last_connect_attempt, Some(baseline));
    assert!(guard.pending.is_none());
}

#[test]
fn failed_initial_connect_revoked_during_connect_retains_backoff() {
    let rpc = DiscordRpcState(Mutex::new(DiscordRpcInner::new()));
    let quality = AtomicBool::new(false);
    let authorized = AtomicBool::new(true);
    let connect_calls = AtomicUsize::new(0);
    let successful_sends = Arc::new(AtomicUsize::new(0));
    let clears = Arc::new(AtomicUsize::new(0));
    let state = playback_state(true);

    assert_eq!(
        update_presence_with_connect(
            &rpc,
            PublicationToken(1),
            || authorized.load(Ordering::SeqCst),
            &quality,
            &state,
            None,
            &|| {
                connect_calls.fetch_add(1, Ordering::SeqCst);
                authorized.store(false, Ordering::SeqCst);
                None
            },
        ),
        None
    );

    assert_eq!(connect_calls.load(Ordering::SeqCst), 1);
    {
        let guard = rpc.0.lock().expect("rpc lock");
        assert!(guard.client.is_none());
        assert!(guard.last_connect_attempt.is_some());
        assert!(guard.pending.is_none());
    }

    authorized.store(true, Ordering::SeqCst);
    assert!(
        update_presence_with_connect(
            &rpc,
            PublicationToken(2),
            || authorized.load(Ordering::SeqCst),
            &quality,
            &state,
            None,
            &|| {
                connect_calls.fetch_add(1, Ordering::SeqCst);
                Some(Box::new(CountingTransport {
                    sends: Arc::clone(&successful_sends),
                    clears: Arc::clone(&clears),
                }))
            },
        )
        .is_some()
    );

    assert_eq!(connect_calls.load(Ordering::SeqCst), 1);
    assert_eq!(successful_sends.load(Ordering::SeqCst), 0);
}
