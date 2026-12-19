use super::*;

#[test]
fn revocation_before_connect_prevents_update_from_connecting_or_sending() {
    let rpc = DiscordRpcState(Mutex::new(DiscordRpcInner::new()));
    let quality = AtomicBool::new(false);
    let connector = CountingConnector::new();
    let authorize_checks = AtomicUsize::new(0);
    let state = playback_state(true);

    assert_eq!(
        update_presence_with_connect(
            &rpc,
            PublicationToken(1),
            || authorize_checks.fetch_add(1, Ordering::SeqCst) == 0,
            &quality,
            &state,
            None,
            &|| connector.connect(),
        ),
        None
    );

    assert_eq!(connector.calls.load(Ordering::SeqCst), 0);
    assert_eq!(connector.sends.load(Ordering::SeqCst), 0);
    let guard = rpc.0.lock().expect("rpc lock");
    assert!(guard.client.is_none());
    assert!(guard.last_connect_attempt.is_none());
    assert!(guard.pending.is_none());
}

#[test]
fn revocation_before_connect_prevents_flush_from_connecting_or_sending() {
    let rpc = DiscordRpcState(Mutex::new(DiscordRpcInner::new()));
    let quality = AtomicBool::new(false);
    let connector = CountingConnector::new();
    let authorize_checks = AtomicUsize::new(0);
    let pending_publication = PublicationToken(3);
    rpc.0.lock().unwrap().pending = Some(PendingPresence::new(
        pending_publication,
        &playback_state(true),
        None,
    ));

    assert_eq!(
        flush_pending_presence_with_connect(
            &rpc,
            |_| authorize_checks.fetch_add(1, Ordering::SeqCst) == 0,
            &quality,
            &|| connector.connect(),
        ),
        None
    );

    assert_eq!(connector.calls.load(Ordering::SeqCst), 0);
    assert_eq!(connector.sends.load(Ordering::SeqCst), 0);
    let guard = rpc.0.lock().expect("rpc lock");
    assert!(guard.client.is_none());
    assert!(guard.last_connect_attempt.is_none());
    assert!(guard.pending.is_none());
}

#[test]
fn revocation_during_connect_prevents_update_from_sending_and_drops_connection() {
    let rpc = DiscordRpcState(Mutex::new(DiscordRpcInner::new()));
    let quality = AtomicBool::new(false);
    let connector = CountingConnector::new();
    let authorized = AtomicBool::new(true);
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
                authorized.store(false, Ordering::SeqCst);
                connector.connect()
            },
        ),
        None
    );

    assert_eq!(connector.calls.load(Ordering::SeqCst), 1);
    assert_eq!(connector.sends.load(Ordering::SeqCst), 0);
    assert_eq!(connector.clears.load(Ordering::SeqCst), 0);
    let guard = rpc.0.lock().expect("rpc lock");
    assert!(guard.client.is_none());
    assert!(guard.last_connect_attempt.is_none());
    assert!(guard.pending.is_none());
}

#[test]
fn revocation_during_connect_prevents_flush_from_sending_and_drops_connection() {
    let rpc = DiscordRpcState(Mutex::new(DiscordRpcInner::new()));
    let quality = AtomicBool::new(false);
    let connector = CountingConnector::new();
    let authorized = AtomicBool::new(true);
    let pending_publication = PublicationToken(3);
    rpc.0.lock().unwrap().pending = Some(PendingPresence::new(
        pending_publication,
        &playback_state(true),
        None,
    ));

    assert_eq!(
        flush_pending_presence_with_connect(
            &rpc,
            |_| authorized.load(Ordering::SeqCst),
            &quality,
            &|| {
                authorized.store(false, Ordering::SeqCst);
                connector.connect()
            },
        ),
        None
    );

    assert_eq!(connector.calls.load(Ordering::SeqCst), 1);
    assert_eq!(connector.sends.load(Ordering::SeqCst), 0);
    assert_eq!(connector.clears.load(Ordering::SeqCst), 0);
    let guard = rpc.0.lock().expect("rpc lock");
    assert!(guard.client.is_none());
    assert!(guard.last_connect_attempt.is_none());
    assert!(guard.pending.is_none());
}

#[test]
fn revocation_before_preexisting_send_preserves_connection() {
    let rpc = DiscordRpcState(Mutex::new(DiscordRpcInner::new()));
    let quality = AtomicBool::new(false);
    let connector = CountingConnector::new();
    let checks = AtomicUsize::new(0);
    let baseline = Instant::now()
        .checked_sub(CONNECT_RETRY_INTERVAL)
        .expect("baseline instant");
    {
        let mut guard = rpc.0.lock().expect("rpc lock");
        guard.client = Some(Box::new(CountingTransport {
            sends: Arc::clone(&connector.sends),
            clears: Arc::clone(&connector.clears),
        }));
        guard.last_connect_attempt = Some(baseline);
    }

    assert_eq!(
        update_presence_with_connect(
            &rpc,
            PublicationToken(1),
            || checks.fetch_add(1, Ordering::SeqCst) < 2,
            &quality,
            &playback_state(true),
            None,
            &|| connector.connect(),
        ),
        None
    );

    assert_eq!(connector.calls.load(Ordering::SeqCst), 0);
    assert_eq!(connector.sends.load(Ordering::SeqCst), 0);
    let guard = rpc.0.lock().expect("rpc lock");
    assert!(guard.client.is_some());
    assert_eq!(guard.last_connect_attempt, Some(baseline));
    assert!(guard.pending.is_none());
}
